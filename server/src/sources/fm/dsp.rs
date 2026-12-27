//! DSP FM maison : du multiplex brut (MPX, s16 de rtl_fm) vers le PCM
//! stéréo 48 kHz pour PipeWire.
//!
//! rtl_fm est accordé en mode FM étroit (`-s 171k`, sans `-M wbfm` : ce
//! mode est mono et détruirait le pilote stéréo et le RDS) et sort le
//! MPX démodulé en s16 LE : audio L+R (0–15 kHz), pilote (19 kHz),
//! sous-porteuse L−R DSB-SC (38 kHz) et RDS (57 kHz). Ce module en
//! extrait l'audio :
//!
//! 1. **FIR passe-bas** fenêtré (sinc + Hamming, 63 taps) : garde le
//!    L+R, supprime pilote/sous-porteuse/RDS — sur le signal direct
//!    (voie M) comme sur la sous-porteuse démodulée (voie S) ;
//! 2. **PLL pilote** : un passe-bande autour de 19 kHz alimente un NCO
//!    dont la phase suit le pilote ; la sous-porteuse est démodulée en
//!    multipliant le MPX par 2·sin(2φ) (cohérence pilote/sous-porteuse
//!    du broadcast : le pilote verrouillé donne la phase exacte) ;
//! 3. **matrice** L = (M+S)/2, R = (M−S)/2, avec un **fondu** vers la
//!    stéréo piloté par l'amplitude du pilote (hystérésis, ~0,5 s) :
//!    pas de clic au basculement mono/stéréo, retour au mono (L=R=M)
//!    quand le signal est faible ;
//! 4. **rééchantillonnage** 171 kHz → 48 kHz par interpolation
//!    linéaire (le signal est déjà filtré à 15 kHz : l'erreur
//!    d'interpolation y est négligeable) ;
//! 5. **désaccentuation** (une pôle, 50 µs Europe / 75 µs USA-Japon)
//!    par canal.

/// Fréquence d'échantillonnage du MPX capté par rtl_fm.
pub const MPX_RATE_HZ: f64 = 171_000.0;
/// Fréquence d'échantillonnage du PCM produit (entrée standard PipeWire).
pub const OUT_RATE_HZ: f64 = 48_000.0;
/// Largeur de bande audio de la FM broadcast (borne CCIR).
const AUDIO_CUTOFF_HZ: f64 = 15_000.0;
/// Nombre de coefficients du passe-bas (impair, phase linéaire).
const FIR_TAPS: usize = 63;
/// L'audio L+R n'occupe qu'environ la moitié de la déviation pleine du
/// MPX (±75 kHz normalisés à ±1,0) : un gain le ramène au niveau des
/// autres sources. À affiner à l'écoute sur le Pi.
const MONO_GAIN: f32 = 2.0;
/// Fréquence du pilote stéréo dans le MPX.
const PILOT_HZ: f64 = 19_000.0;
/// Seuils d'amplitude du pilote (MPX normalisé ±1) avec hystérésis :
/// en dessous de OFF → mono, au-dessus de ON → stéréo.
const PILOT_ON: f32 = 0.03;
const PILOT_OFF: f32 = 0.015;
/// Gain de boucle de la PLL pilote et lissage de son erreur de phase.
const PLL_GAIN: f32 = 0.004;
const PLL_FILTER_ALPHA: f32 = 0.005;
/// Lissage de l'amplitude mesurée du pilote (~10 ms) et du fondu
/// mono/stéréo (~0,5 s à 171 kHz).
const PILOT_ALPHA: f32 = 1.0e-3;
const BLEND_ALPHA: f32 = 1.2e-5;

/// Coefficients d'un FIR passe-bas fenêtré (sinc × Hamming), normalisés
/// pour un gain exactement unitaire à DC.
pub fn lowpass_taps(cutoff_hz: f64, rate_hz: f64, taps: usize) -> Vec<f32> {
    let half = (taps - 1) as f64 / 2.0;
    let mut coefficients = Vec::with_capacity(taps);
    for n in 0..taps {
        let x = n as f64 - half;
        let sinc = if x.abs() < f64::EPSILON {
            2.0 * cutoff_hz / rate_hz
        } else {
            let phase = std::f64::consts::PI * x * 2.0 * cutoff_hz / rate_hz;
            (2.0 * cutoff_hz / rate_hz) * phase.sin() / phase
        };
        let window =
            0.54 - 0.46 * (2.0 * std::f64::consts::PI * n as f64 / (taps - 1) as f64).cos();
        coefficients.push((sinc * window) as f32);
    }
    let sum: f32 = coefficients.iter().sum();
    for coefficient in coefficients.iter_mut() {
        *coefficient /= sum;
    }
    coefficients
}

/// FIR à fenêtre glissante : le plus récent échantillon en dernier,
/// `taps[0]` multiplie l'échantillon courant.
fn fir_eval(taps: &[f32], window: &mut std::collections::VecDeque<f32>, sample: f32) -> f32 {
    window.push_back(sample);
    if window.len() > taps.len() {
        window.pop_front();
    }
    let mut acc = 0.0f32;
    for (index, value) in window.iter().rev().enumerate() {
        acc += taps[index] * value;
    }
    acc
}

/// Désaccentuation FM : passe-bas une pôle de constante de temps τ
/// (50 µs Europe, 75 µs USA/Japon), appliquée au flux 48 kHz.
#[derive(Debug, Clone)]
pub struct Deemphasis {
    beta: f32,
    state: f32,
}

impl Deemphasis {
    pub fn new(time_constant_us: u32, rate_hz: f64) -> Self {
        let tau = f64::from(time_constant_us) * 1e-6;
        let beta = f64::exp(-1.0 / (rate_hz * tau)) as f32;
        Self { beta, state: 0.0 }
    }

    pub fn process(&mut self, x: f32) -> f32 {
        self.state = self.beta * self.state + (1.0 - self.beta) * x;
        self.state
    }
}

/// Passe-bande biquad (formules RBJ) autour du pilote 19 kHz : isole le
/// pilote pour la PLL sans toucher au reste du MPX.
#[derive(Debug, Clone)]
struct Bandpass {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Bandpass {
    fn new(center_hz: f64, rate_hz: f64, q: f64) -> Self {
        let omega = 2.0 * std::f64::consts::PI * center_hz / rate_hz;
        let alpha = omega.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (alpha / a0) as f32,
            b2: (-alpha / a0) as f32,
            a1: (-2.0 * omega.cos() / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Décodeur FM MPX → PCM stéréo 48 kHz : FIR M/S, PLL pilote,
/// démodulation DSB-SC 38 kHz, matrice avec fondu mono/stéréo,
/// rééchantillonnage, désaccentuation par canal.
///
/// Sans pilote (station mono, signal faible) ou avec `force_mono`, la
/// sortie est du mono dupiqué : L = R = M/2. La sortie est
/// **interlaçée** (gauche, droite, gauche, droite…).
#[derive(Debug)]
pub struct FmDecoder {
    taps: Vec<f32>,
    m_window: std::collections::VecDeque<f32>,
    s_window: std::collections::VecDeque<f32>,
    /// Pas du rééchantillonnage : échantillons d'entrée par échantillon
    /// de sortie (171/48 ≈ 3,5625) et position fractionnaire de la
    /// prochaine sortie.
    step: f64,
    frac: f64,
    /// Derniers échantillons M et S filtrés (interpolation).
    last_m: f32,
    last_s: f32,
    have_last: bool,
    deemphasis_l: Deemphasis,
    deemphasis_r: Deemphasis,
    gain: f32,
    pilot_bpf: Bandpass,
    /// Phase du NCO (radians) ; avance de `omega_pilot` corrigée par la
    /// PLL.
    nco_phase: f32,
    omega_pilot: f32,
    loop_filter: f32,
    pilot_amp: f32,
    blend: f32,
    stereo: bool,
    force_mono: bool,
}

impl FmDecoder {
    pub fn new(deemphasis_us: u32, force_mono: bool) -> Self {
        Self {
            taps: lowpass_taps(AUDIO_CUTOFF_HZ, MPX_RATE_HZ, FIR_TAPS),
            m_window: std::collections::VecDeque::with_capacity(FIR_TAPS),
            s_window: std::collections::VecDeque::with_capacity(FIR_TAPS),
            step: MPX_RATE_HZ / OUT_RATE_HZ,
            frac: 0.0,
            last_m: 0.0,
            last_s: 0.0,
            have_last: false,
            deemphasis_l: Deemphasis::new(deemphasis_us, OUT_RATE_HZ),
            deemphasis_r: Deemphasis::new(deemphasis_us, OUT_RATE_HZ),
            gain: MONO_GAIN,
            pilot_bpf: Bandpass::new(PILOT_HZ, MPX_RATE_HZ, 25.0),
            nco_phase: 0.0,
            omega_pilot: (2.0 * std::f64::consts::PI * PILOT_HZ / MPX_RATE_HZ) as f32,
            loop_filter: 0.0,
            pilot_amp: 0.0,
            blend: 0.0,
            stereo: false,
            force_mono,
        }
    }

    /// Décodage stéréo actif (pilote présent, fondu majoritairement
    /// réalisé) ?
    pub fn stereo(&self) -> bool {
        self.stereo
    }

    /// Traite un échantillon MPX et pousse les sorties 48 kHz
    /// interlacées produites.
    fn push_mpx(&mut self, x: f32, out: &mut Vec<f32>) {
        // Voie M : passe-bas du MPX direct (L+R).
        let m = fir_eval(&self.taps, &mut self.m_window, x);

        // PLL pilote : l'erreur de phase pilote×cos(φ_NCO), lissée,
        // corrige la fréquence du NCO.
        let pilot = self.pilot_bpf.process(x);
        let cos_phase = self.nco_phase.cos();
        let sin_phase = self.nco_phase.sin();
        let error = pilot * cos_phase;
        self.loop_filter += (error - self.loop_filter) * PLL_FILTER_ALPHA;
        self.nco_phase += self.omega_pilot + PLL_GAIN * self.loop_filter;
        if self.nco_phase >= std::f32::consts::TAU {
            self.nco_phase -= std::f32::consts::TAU;
        }
        self.pilot_amp += (pilot.abs() - self.pilot_amp) * PILOT_ALPHA;

        // Fondu mono/stéréo avec hystérésis : pas de clic au basculement.
        let target = if self.force_mono {
            0.0
        } else if self.pilot_amp >= PILOT_ON {
            1.0
        } else if self.pilot_amp < PILOT_OFF {
            0.0
        } else {
            self.blend
        };
        self.blend += (target - self.blend) * BLEND_ALPHA;
        self.stereo = self.blend > 0.5;

        // Voie S : démodulation DSB-SC par 2·sin(2φ) — le pilote
        // verrouillé donne la phase de la sous-porteuse — puis passe-bas.
        let demod = 2.0 * (2.0 * sin_phase * cos_phase);
        let s = fir_eval(&self.taps, &mut self.s_window, x * demod);

        if self.have_last {
            while self.frac < 1.0 {
                let t = self.frac as f32;
                let m_i = self.last_m + (m - self.last_m) * t;
                let s_i = self.last_s + (s - self.last_s) * t;
                let left = (m_i + self.blend * s_i) * 0.5 * self.gain;
                let right = (m_i - self.blend * s_i) * 0.5 * self.gain;
                out.push(self.deemphasis_l.process(left));
                out.push(self.deemphasis_r.process(right));
                self.frac += self.step;
            }
            self.frac -= 1.0;
        }
        self.last_m = m;
        self.last_s = s;
        self.have_last = true;
    }

    /// Traite un lot d'échantillons MPX f32 (tests, DSP vérifié isolément).
    #[cfg(test)]
    pub fn process_f32(&mut self, mpx: &[f32], out: &mut Vec<f32>) {
        for sample in mpx {
            self.push_mpx(*sample, out);
        }
    }

    /// Traite un lot d'octets MPX s16 LE (stdout brut de rtl_fm).
    pub fn process_s16le(&mut self, input: &[u8], out: &mut Vec<f32>) {
        for chunk in input.as_chunks::<2>().0 {
            let raw = i16::from_le_bytes(*chunk);
            self.push_mpx(f32::from(raw) / 32768.0, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sinusoïde d'amplitude et fréquence données, en MPX f32.
    fn sine(freq_hz: f64, amplitude: f32, samples: usize) -> Vec<f32> {
        sine_at(MPX_RATE_HZ, freq_hz, amplitude, samples)
    }

    /// Sinusoïde à une fréquence d'échantillonnage explicite.
    fn sine_at(rate_hz: f64, freq_hz: f64, amplitude: f32, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|n| {
                amplitude * (2.0 * std::f64::consts::PI * freq_hz * n as f64 / rate_hz).sin() as f32
            })
            .collect()
    }

    /// MPX stéréo synthétique : signaux L et R (en fonction du temps),
    /// pilote 9 % et sous-porteuse DSB-SC, comme en broadcast.
    fn mpx_stereo<F, G>(left: F, right: G, samples: usize) -> Vec<f32>
    where
        F: Fn(f64) -> f32,
        G: Fn(f64) -> f32,
    {
        (0..samples)
            .map(|n| {
                let t = n as f64 / MPX_RATE_HZ;
                let pilot_phase = 2.0 * std::f64::consts::PI * PILOT_HZ * t;
                let pilot = (0.09 * pilot_phase.sin()) as f32;
                let m = (left(t) + right(t)) * 0.45;
                let s = (left(t) - right(t)) * 0.45;
                m + s * ((2.0 * pilot_phase).sin() as f32) + pilot
            })
            .collect()
    }

    /// Sépare les canaux d'une sortie interlacée.
    fn channels(out: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut left = Vec::with_capacity(out.len() / 2);
        let mut right = Vec::with_capacity(out.len() / 2);
        for chunk in out.as_chunks::<2>().0 {
            left.push(chunk[0]);
            right.push(chunk[1]);
        }
        (left, right)
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len() as f32).sqrt()
    }

    /// Corrélation normalisée de deux segments (±1 : opposition/identité).
    fn correlation(a: &[f32], b: &[f32]) -> f32 {
        let n = a.len().min(b.len()) as f32;
        let mut num = 0.0f32;
        for i in 0..a.len().min(b.len()) {
            num += a[i] * b[i];
        }
        num / (n * rms(a) * rms(b)).max(f32::EPSILON)
    }

    #[test]
    fn lowpass_taps_have_unit_dc_gain() {
        let taps = lowpass_taps(AUDIO_CUTOFF_HZ, MPX_RATE_HZ, FIR_TAPS);
        let sum: f32 = taps.iter().sum();
        assert!(
            (sum - 1.0).abs() < 1e-4,
            "gain DC attendu 1,0, obtenu {sum}"
        );
    }

    #[test]
    fn decoder_keeps_audio_band_and_rejects_rds() {
        // L'audio (1 kHz) traverse ; le RDS (57 kHz) est supprimé.
        let mut decoder = FmDecoder::new(50, false);
        let mut audio = Vec::new();
        decoder.process_f32(&sine(1_000.0, 0.5, 171_000), &mut audio);
        let mut rds = Vec::new();
        decoder.process_f32(&sine(57_000.0, 0.5, 171_000), &mut rds);

        // On ignore la montée du filtre (première demi-seconde). Le
        // seuil tient compte de la matrice : L = M/2·gain — un MPX
        // d'amplitude 0,5 donne un audio RMS ≈ 0,34 (0,25 après
        // désaccentuation à 1 kHz).
        let (audio_l, _) = channels(&audio[audio.len() / 2..]);
        let (rds_l, _) = channels(&rds[rds.len() / 2..]);
        let audio_level = rms(&audio_l);
        let rds_level = rms(&rds_l);
        assert!(
            audio_level > 0.25,
            "l'audio 1 kHz doit passer (RMS {audio_level})"
        );
        assert!(
            rds_level < audio_level / 10.0,
            "le 57 kHz doit être fortement atténué (RMS {rds_level})"
        );
    }

    #[test]
    fn decoder_output_rate_is_48k_stereo() {
        // 1 s de MPX à 171 kHz → ~48 000 échantillons par canal.
        let mut decoder = FmDecoder::new(50, false);
        let mut out = Vec::new();
        decoder.process_f32(&sine(440.0, 0.3, 171_000), &mut out);
        let expected = (171_000.0 * OUT_RATE_HZ / MPX_RATE_HZ) as usize;
        assert_eq!(out.len() % 2, 0, "sortie interlacée");
        assert!(
            (out.len() / 2).abs_diff(expected) <= 2,
            "attendu ~{expected} échantillons par canal, obtenu {}",
            out.len() / 2
        );
    }

    #[test]
    fn decoder_preserves_tone_frequency() {
        // Un 1 kHz démodulé reste un 1 kHz : comptage des passages à
        // zéro sur la seconde stabilisée (48 échantillons par période à
        // 48 kHz → un passage montant par période).
        let mut decoder = FmDecoder::new(50, false);
        let mut out = Vec::new();
        decoder.process_f32(&sine(1_000.0, 0.5, 171_000), &mut out);
        let (left, _) = channels(&out);
        let half = left.len() / 2;
        let stable = &left[half..];
        let mut crossings = 0;
        for pair in stable.windows(2) {
            if pair[0] < 0.0 && pair[1] >= 0.0 {
                crossings += 1;
            }
        }
        let expected = stable.len() / 48;
        assert_eq!(crossings, expected, "le 1 kHz doit rester un 1 kHz");
    }

    #[test]
    fn process_s16le_matches_f32() {
        // Le chemin octets (rtl_fm) et le chemin f32 produisent le
        // même audio.
        let raw: Vec<i16> = (0..1710)
            .map(|n| {
                ((2.0 * std::f64::consts::PI * 1000.0 * n as f64 / MPX_RATE_HZ).sin()
                    * 0.5
                    * 32767.0) as i16
            })
            .collect();
        let bytes: Vec<u8> = raw.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mpx: Vec<f32> = raw.iter().map(|s| f32::from(*s) / 32768.0).collect();

        let mut from_bytes = Vec::new();
        FmDecoder::new(50, false).process_s16le(&bytes, &mut from_bytes);
        let mut from_f32 = Vec::new();
        FmDecoder::new(50, false).process_f32(&mpx, &mut from_f32);

        assert_eq!(from_bytes.len(), from_f32.len());
        for (a, b) in from_bytes.iter().zip(from_f32.iter()) {
            assert!((a - b).abs() < 1e-5, "{a} vs {b}");
        }
    }

    #[test]
    fn deemphasis_attenuates_highs_more_than_lows() {
        // Une pôle à τ=50 µs : |H(10 kHz)| ≈ 0,30, |H(100 Hz)| ≈ 1.
        // La désaccentuation vit au flux 48 kHz : les sinusoïdes sont
        // générées à cette fréquence-là.
        let mut deemph = Deemphasis::new(50, OUT_RATE_HZ);
        let low: Vec<f32> = sine_at(OUT_RATE_HZ, 100.0, 1.0, 24_000)
            .into_iter()
            .map(|mut s| {
                s = deemph.process(s);
                s
            })
            .collect();
        let mut deemph = Deemphasis::new(50, OUT_RATE_HZ);
        let high: Vec<f32> = sine_at(OUT_RATE_HZ, 10_000.0, 1.0, 24_000)
            .into_iter()
            .map(|mut s| {
                s = deemph.process(s);
                s
            })
            .collect();
        let low_level = rms(&low[low.len() / 2..]);
        let high_level = rms(&high[high.len() / 2..]);
        let expected = 1.0 / (1.0 + (2.0 * std::f64::consts::PI * 10_000.0 * 50e-6).powi(2)).sqrt();
        assert!(
            (high_level / low_level - expected as f32).abs() < 0.05,
            "rapport attendu ~{expected:.3}, obtenu {}",
            high_level / low_level
        );
    }

    #[test]
    fn stereo_engages_with_pilot_and_separates_antiphase() {
        // L et R en opposition (M ≈ 0, tout passe par la voie S) : la
        // PLL doit verrouiller le pilote et la matrice produire des
        // canaux opposés — L = +S/2, R = −S/2.
        let mut decoder = FmDecoder::new(50, false);
        let mpx = mpx_stereo(
            |t| (2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32,
            |t| -(2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32,
            171_000,
        );
        let mut out = Vec::new();
        decoder.process_f32(&mpx, &mut out);
        assert!(decoder.stereo(), "le pilote doit être verrouillé");

        let (left, right) = channels(&out);
        let half = left.len() / 2;
        let (l, r) = (&left[half..], &right[half..]);
        assert!(rms(l) > 0.1, "la voie S doit produire de l'audio");
        let corr = correlation(l, r);
        assert!(
            corr < -0.8,
            "L et R doivent être en opposition (corrélation {corr})"
        );
    }

    #[test]
    fn stereo_matrix_keeps_identical_channels_in_phase() {
        // L = R (voie S vide) : les deux canaux restent identiques même
        // en stéréo — la voie S démodulée doit être proche de zéro.
        let mut decoder = FmDecoder::new(50, false);
        let mpx = mpx_stereo(
            |t| (2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32,
            |t| (2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32,
            171_000,
        );
        let mut out = Vec::new();
        decoder.process_f32(&mpx, &mut out);
        assert!(decoder.stereo());

        let (left, right) = channels(&out);
        let half = left.len() / 2;
        let (l, r) = (&left[half..], &right[half..]);
        let corr = correlation(l, r);
        assert!(
            corr > 0.9,
            "L = R à l'entrée doit donner L = R en sortie (corrélation {corr})"
        );
    }

    #[test]
    fn mono_fallback_without_pilot() {
        // Sans pilote (station mono ou signal faible) : pas de
        // stéréo, L = R = M/2, l'audio passe.
        let mut decoder = FmDecoder::new(50, false);
        let mut out = Vec::new();
        decoder.process_f32(&sine(1_000.0, 0.5, 171_000), &mut out);
        assert!(!decoder.stereo());
        let (left, right) = channels(&out);
        let half = left.len() / 2;
        let (l, r) = (&left[half..], &right[half..]);
        assert!(rms(l) > 0.25, "l'audio doit passer en mono (matrice M/2)");
        let corr = correlation(l, r);
        assert!(corr > 0.99, "mono = canaux identiques (corrélation {corr})");
    }

    #[test]
    fn force_mono_stays_mono_with_pilot() {
        // Basculé en mono forcé, un signal stéréo sort en mono
        // dupliqué même avec le pilote présent.
        let mut decoder = FmDecoder::new(50, true);
        let mpx = mpx_stereo(
            |t| (2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32,
            |t| -(2.0 * std::f64::consts::PI * 1000.0 * t).sin() as f32,
            171_000,
        );
        let mut out = Vec::new();
        decoder.process_f32(&mpx, &mut out);
        assert!(!decoder.stereo(), "mono forcé = jamais stéréo");
        let (left, right) = channels(&out);
        let half = left.len() / 2;
        let (l, r) = (&left[half..], &right[half..]);
        let corr = correlation(l, r);
        assert!(corr > 0.99, "mono forcé = canaux identiques ({corr})");
    }
}
