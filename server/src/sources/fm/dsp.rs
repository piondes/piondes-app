//! DSP FM maison : du multiplex brut (MPX, s16 de rtl_fm) vers le PCM
//! mono 48 kHz pour PipeWire.
//!
//! rtl_fm est accordé en mode FM étroit (`-s 171k`, sans `-M wbfm` : ce
//! mode est mono et détruirait le pilote stéréo et le RDS) et sort le
//! MPX démodulé en s16 LE : audio L+R (0–15 kHz), pilote (19 kHz),
//! sous-porteuse L−R (38 kHz) et RDS (57 kHz). Ce module en extrait
//! l'audio :
//!
//! 1. **FIR passe-bas** fenêtré (sinc + Hamming, 63 taps) : garde le
//!    L+R, supprime pilote/sous-porteuse/RDS ;
//! 2. **rééchantillonnage** 171 kHz → 48 kHz par interpolation
//!    linéaire (le signal est déjà filtré à 15 kHz : l'erreur
//!    d'interpolation y est négligeable) ;
//! 3. **désaccentuation** (une pôle, 50 µs Europe / 75 µs USA-Japon).
//!
//! La stéréo (PLL pilote + démodulation DSB-SC 38 kHz) viendra en
//! phase 4 : la topologie du pipeline ne changera pas, seul ce module
//! s'enrichira.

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

/// Coefficients d'un FIR passe-bas fenêtré (sinc × Hamming), normalisés
/// pour un gain exactement unitaire à DC.
pub fn lowpass_taps(cutoff_hz: f64, rate: f64, taps: usize) -> Vec<f32> {
    let half = (taps - 1) as f64 / 2.0;
    let mut coefficients = Vec::with_capacity(taps);
    for n in 0..taps {
        let x = n as f64 - half;
        let sinc = if x.abs() < f64::EPSILON {
            2.0 * cutoff_hz / rate
        } else {
            let phase = std::f64::consts::PI * x * 2.0 * cutoff_hz / rate;
            (2.0 * cutoff_hz / rate) * phase.sin() / phase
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

/// Décodeur mono MPX → PCM 48 kHz : FIR, rééchantillonnage, gain.
///
/// Traite le MPX par échantillons f32 (tests) ou par octets s16 LE
/// (stdout de rtl_fm) et produit l'audio mono désaccentué.
#[derive(Debug)]
pub struct MonoDecoder {
    taps: Vec<f32>,
    /// Fenêtre glissante des derniers échantillons MPX (taps au total,
    /// plus récent en dernier).
    window: std::collections::VecDeque<f32>,
    /// Pas du rééchantillonnage : échantillons d'entrée par échantillon
    /// de sortie (171/48 ≈ 3,5625).
    step: f64,
    /// Position fractionnaire de la prochaine sortie entre l'échantillon
    /// filtré précédent et le courant (0 inclus, 1 exclu).
    frac: f64,
    /// Dernier échantillon filtré (interpolation).
    last: f32,
    have_last: bool,
    deemphasis: Deemphasis,
    gain: f32,
}

impl MonoDecoder {
    pub fn new(deemphasis_us: u32) -> Self {
        Self {
            taps: lowpass_taps(AUDIO_CUTOFF_HZ, MPX_RATE_HZ, FIR_TAPS),
            window: std::collections::VecDeque::with_capacity(FIR_TAPS),
            step: MPX_RATE_HZ / OUT_RATE_HZ,
            frac: 0.0,
            last: 0.0,
            have_last: false,
            deemphasis: Deemphasis::new(deemphasis_us, OUT_RATE_HZ),
            gain: MONO_GAIN,
        }
    }

    /// Traite un échantillon MPX et pousse les sorties 48 kHz produites.
    fn push_mpx(&mut self, sample: f32, out: &mut Vec<f32>) {
        // FIR : la fenêtre reçoit l'échantillon courant, le plus ancien
        // sort ; le produit scalaire aligne taps[0] sur le plus récent.
        self.window.push_back(sample);
        if self.window.len() > self.taps.len() {
            self.window.pop_front();
        }
        let mut filtered = 0.0f32;
        for (index, value) in self.window.iter().rev().enumerate() {
            filtered += self.taps[index] * value;
        }

        if self.have_last {
            while self.frac < 1.0 {
                let t = self.frac as f32;
                let interpolated = self.last + (filtered - self.last) * t;
                out.push(self.deemphasis.process(interpolated) * self.gain);
                self.frac += self.step;
            }
            self.frac -= 1.0;
        }
        self.last = filtered;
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

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len() as f32).sqrt()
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
        let mut decoder = MonoDecoder::new(50);
        let mut audio = Vec::new();
        decoder.process_f32(&sine(1_000.0, 0.5, 171_000), &mut audio);
        let mut rds = Vec::new();
        decoder.process_f32(&sine(57_000.0, 0.5, 171_000), &mut rds);

        // On ignore la montée du filtre (première demi-seconde).
        let audio_level = rms(&audio[audio.len() / 2..]);
        let rds_level = rms(&rds[rds.len() / 2..]);
        assert!(
            audio_level > 0.4,
            "l'audio 1 kHz doit passer (RMS {audio_level})"
        );
        assert!(
            rds_level < audio_level / 10.0,
            "le 57 kHz doit être fortement atténué (RMS {rds_level})"
        );
    }

    #[test]
    fn decoder_output_rate_is_48k() {
        // 1 s de MPX à 171 kHz → ~48 000 échantillons (±2 : dérive
        // fractionnaire bornée par l'accumulateur).
        let mut decoder = MonoDecoder::new(50);
        let mut out = Vec::new();
        decoder.process_f32(&sine(440.0, 0.3, 171_000), &mut out);
        let expected = (171_000.0 * OUT_RATE_HZ / MPX_RATE_HZ) as usize;
        assert!(
            (out.len() as isize - expected as isize).abs() <= 2,
            "attendu ~{expected} échantillons, obtenu {}",
            out.len()
        );
    }

    #[test]
    fn decoder_preserves_tone_frequency() {
        // Un 1 kHz démodulé reste un 1 kHz : comptage des passages à
        // zéro sur la seconde stabilisée (~2 000 : deux par période).
        let mut decoder = MonoDecoder::new(50);
        let mut out = Vec::new();
        decoder.process_f32(&sine(1_000.0, 0.5, 171_000), &mut out);
        let half = out.len() / 2;
        let stable = &out[half..];
        let mut crossings = 0;
        for pair in stable.windows(2) {
            if pair[0] < 0.0 && pair[1] >= 0.0 {
                crossings += 1;
            }
        }
        // 48 échantillons par période à 48 kHz → un passage à zéro
        // montant par période.
        let expected = stable.len() / 48;
        assert_eq!(crossings, expected, "le 1 kHz doit rester un 1 kHz");
    }

    #[test]
    fn process_s16le_matches_f32() {
        // Le chemin octets (rtl_fm) et le chemin f32 produisent le
        // même audio : même s16 → même f32 → même sorties.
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
        MonoDecoder::new(50).process_s16le(&bytes, &mut from_bytes);
        let mut from_f32 = Vec::new();
        MonoDecoder::new(50).process_f32(&mpx, &mut from_f32);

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
}
