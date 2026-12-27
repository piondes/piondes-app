//! Analyseur de spectre « maison » : piondes capte le monitor du sink
//! par défaut (`parec`, s16le/48 kHz, stdout raw) et calcule la
//! FFT en Rust pur ([rustfft](https://github.com/awworall/rustfft),
//! zéro dépendance C). Activable à la demande
//! (`dsp_spectrum_enabled`, défaut false) : sans activation, aucun
//! processus ni cycle CPU.
//!
//! Le signal analysé est l'**entrée** de la chaîne (même sémantique
//! que les mesures camillaDSP) : le monitor du sink par défaut couvre
//! tous les états — moteur camillaDSP actif (le défaut est
//! `piondes_camilla_in`), moteur interne (`piondes_dsp`) ou DSP
//! coupé (le DAC, l'analyseur reste un outil général).
//!
//! ```text
//! sink par défaut (monitor) ──▶ parec (enfant, stdout raw)
//!                                  └─▶ 4096 échantillons mono
//!                                        └─▶ fenêtre de Hann + FFT
//!                                            └─▶ 64 bandes log (20 Hz–20 kHz)
//! ```
//!
//! Le front récupère le dernier frame par `GET /api/dsp/spectrum`
//! (~10 Hz) : le bus d'événements WebSocket coalesce avec fenêtre de
//! calme 150 ms qui se réinitialise à chaque événement — y pousser
//! 10 fps par seconde bloquerait la distribution ; les événements WS
//! ne portent que les changements d'état (activé/arrêté).

use std::sync::Arc;

use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::config::Config;

/// Taille de la FFT : 4096 échantillons à 48 kHz → ~11,7 Hz/bin,
/// ~85 ms de fenêtre — bonne résolution dans le grave, fluide à
/// l'affichage.
pub const FFT_SIZE: usize = 4096;
/// Fréquence de travail (celle de la session PipeWire).
pub const SAMPLE_RATE: u32 = 48000;
/// Nombre de bandes affichées (échelle log 20 Hz → 20 kHz).
pub const BAND_COUNT: usize = 64;
/// Plage affichée en dB sous la pleine échelle.
pub const FLOOR_DB: f32 = -60.0;
/// Échantillons jetés au lancement du tap : le premier buffer d'un
/// monitor fraîchement câblé peut contenir des valeurs non
/// initialisées (pleine échelle) — ~170 ms suffisent.
const WARMUP_SAMPLES: usize = 8192;

/// État de l'analyseur exposé par l'API : `bands` est le dernier
/// frame calculé (0.0 partout quand rien ne tourne).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct SpectrumStatus {
    /// Activé dans la configuration (demande de l'utilisateur).
    pub enabled: bool,
    /// Le tap et le calcul tournent.
    pub running: bool,
    /// Dernier incident informatif.
    pub detail: Option<String>,
    /// Dernier frame : `BAND_COUNT` valeurs en dB (FLOOR_DB..0).
    pub bands: Vec<f32>,
}

/// Fenêtre de Hann (formule exacte, testée).
pub fn hann_window(size: usize) -> Vec<f32> {
    (0..size)
        .map(|n| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / size as f32).cos())
        .collect()
}

/// Fréquences de bord des bandes : `BAND_COUNT + 1` valeurs en
/// échelle log de 20 Hz à 20 kHz.
pub fn band_edges() -> Vec<f32> {
    const FMIN: f32 = 20.0;
    const FMAX: f32 = 20000.0;
    let ratio = (FMAX / FMIN).powf(1.0 / BAND_COUNT as f32);
    (0..=BAND_COUNT)
        .map(|k| FMIN * ratio.powi(k as i32))
        .collect()
}

/// Regroupe les magnitudes FFT (bins 1..=N/2, DC exclu) en bandes
/// log : chaque bande prend le maximum des bins qu'elle couvre.
/// Rend des dB relatifs à la pleine échelle (0 dBFS), plancher
/// `FLOOR_DB`.
pub fn bands_from_magnitudes(magnitudes: &[f32], window_gain: f32) -> Vec<f32> {
    let edges = band_edges();
    let bin_hz = SAMPLE_RATE as f32 / FFT_SIZE as f32;
    let mut bands = Vec::with_capacity(BAND_COUNT);
    for window in edges.windows(2) {
        let (low, high) = (window[0], window[1]);
        let first = ((low / bin_hz).ceil() as usize).max(1);
        let last = ((high / bin_hz).floor() as usize)
            .min(magnitudes.len())
            .max(first);
        let peak = magnitudes[first..last]
            .iter()
            .fold(0.0f32, |acc, value| acc.max(*value));
        // Normalisation : amplitude d'entrée pleine échelle (±1.0)
        // fenêtrée Hann → pic FFT ≈ window_gain ; dB relatif à ça.
        let db = 20.0 * (peak / window_gain).log10();
        bands.push(db.clamp(FLOOR_DB, 0.0));
    }
    bands
}

/// Amplitude du pic FFT pour un sinus pleine échelle fenêtré Hann :
/// N/4 (cohérent de Hann), en float.
pub const WINDOW_GAIN: f32 = FFT_SIZE as f32 / 4.0;

/// Moyenne des canaux d'un tampon s16 LE intercalé → mono f32
/// normalisé (-1.0..1.0).
pub fn s16_to_mono(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|quad| {
            let left = i16::from_le_bytes([quad[0], quad[1]]) as f32 / 32768.0;
            let right = i16::from_le_bytes([quad[2], quad[3]]) as f32 / 32768.0;
            (left + right) * 0.5
        })
        .collect()
}

/// Spectre d'un tampon mono : fenêtre de Hann, FFT réelle (rustfft),
/// magnitudes des bins 1..=N/2 → `bands_from_magnitudes`.
/// Fonction pure (testée) : le manager l'appelle par frame.
pub fn compute_spectrum(
    samples: &[f32],
    window: &[f32],
    fft: &dyn rustfft::Fft<f32>,
    scratch: &mut [rustfft::num_complex::Complex32],
    buffer: &mut [rustfft::num_complex::Complex32],
) -> Vec<f32> {
    debug_assert_eq!(samples.len(), FFT_SIZE);
    for (index, slot) in buffer.iter_mut().enumerate() {
        let raw = samples.get(index).copied().unwrap_or(0.0);
        slot.re = raw * window.get(index).copied().unwrap_or(0.0);
        slot.im = 0.0;
    }
    fft.process_with_scratch(buffer, scratch);
    let magnitudes: Vec<f32> = buffer[1..=FFT_SIZE / 2]
        .iter()
        .map(|bin| bin.norm())
        .collect();
    bands_from_magnitudes(&magnitudes, WINDOW_GAIN)
}

/// Gestionnaire de l'analyseur : processus `parec` enfant, tâche
/// de lecture/FFT et dernier frame mémorisé.
pub struct SpectrumManager {
    config: Arc<RwLock<Config>>,
    events: broadcast::Sender<crate::api::ws::Event>,
    /// Processus enfant (tué à l'arrêt).
    child: Mutex<Option<Child>>,
    /// Tap + calcul en place.
    running: Mutex<bool>,
    detail: Mutex<Option<String>>,
    bands: Mutex<Vec<f32>>,
    /// Génération du tap : incrémentée à chaque arrêt, une tâche de
    /// relance ne ressuscite jamais un tap désactivé entre-temps.
    generation: std::sync::atomic::AtomicU64,
}

impl SpectrumManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        events: broadcast::Sender<crate::api::ws::Event>,
    ) -> Self {
        Self {
            config,
            events,
            child: Mutex::new(None),
            running: Mutex::new(false),
            detail: Mutex::new(None),
            bands: Mutex::new(vec![FLOOR_DB; BAND_COUNT]),
            generation: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// État courant : configuration, runtime et dernier frame.
    pub async fn status(&self) -> SpectrumStatus {
        SpectrumStatus {
            enabled: self.config.read().await.dsp_spectrum_enabled,
            running: *self.running.lock().await,
            detail: self.detail.lock().await.clone(),
            bands: self.bands.lock().await.clone(),
        }
    }

    /// Démarre l'analyseur (idempotent). La persistance de la clé de
    /// configuration est à la charge de l'appelant (route API).
    pub async fn enable(self: &Arc<Self>) {
        {
            let mut running = self.running.lock().await;
            if *running {
                return;
            }
            *running = true;
            *self.detail.lock().await = None;
        }
        let generation = self
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.run_tap(generation).await;
        });
        let _ = self.events.send(crate::api::ws::Event::SpectrumChanged);
        tracing::info!("analyseur de spectre activé");
    }

    /// Arrête l'analyseur (processus + calcul) et vide le frame.
    pub async fn disable(&self) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        *self.running.lock().await = false;
        *self.bands.lock().await = vec![FLOOR_DB; BAND_COUNT];
        let _ = self.events.send(crate::api::ws::Event::SpectrumChanged);
        tracing::info!("analyseur de spectre arrêté");
    }

    /// Arrêt propre au shutdown du serveur.
    pub async fn shutdown(&self) {
        self.disable().await;
    }

    /// Boucle du tap : résout le monitor du sink par défaut, lance
    /// `parec` (chemin PulseAudio : le flux natif pw-record atténue
    /// d'environ 11 dB sur les monitors des null-sinks, parec est
    /// à gain unitaire), lit le flux, calcule un frame par fenêtre
    /// de 4096 échantillons et relance le processus s'il meurt
    /// (restart PipeWire, sink disparu) tant que la génération est
    /// la dernière.
    async fn run_tap(self: &Arc<Self>, generation: u64) {
        let mut warmup = WARMUP_SAMPLES;
        let mut pending: Vec<f32> = Vec::with_capacity(FFT_SIZE);
        let window = hann_window(FFT_SIZE);
        let mut planner = rustfft::FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let mut buffer = vec![rustfft::num_complex::Complex32::default(); FFT_SIZE];
        let mut scratch =
            vec![rustfft::num_complex::Complex32::default(); fft.get_inplace_scratch_len()];

        loop {
            if self.current_generation() != generation {
                return;
            }
            if !self.config.read().await.dsp_spectrum_enabled {
                return;
            }
            let sink = match default_sink().await {
                Some(sink) => sink,
                None => {
                    *self.detail.lock().await = Some(String::from(
                        "aucun sink par défaut dans la session PipeWire",
                    ));
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    continue;
                }
            };
            let target = format!("{sink}.monitor");
            let mut child = match Command::new("parec")
                .arg("--device")
                .arg(&target)
                .arg("--rate")
                .arg(SAMPLE_RATE.to_string())
                .arg("--channels")
                .arg("2")
                .arg("--format")
                .arg("s16le")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => child,
                Err(err) => {
                    *self.detail.lock().await = Some(format!("parec introuvable : {err}"));
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    continue;
                }
            };
            *self.detail.lock().await = None;
            let mut stdout = child.stdout.take().expect("stdout piped");
            // 4096 échantillons mono = 4096 frames stéréo = 16 Ko.
            let mut chunk = vec![0u8; FFT_SIZE * 4];
            loop {
                if self.current_generation() != generation {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return;
                }
                match stdout.read_exact(&mut chunk).await {
                    Ok(_) => {
                        let samples = s16_to_mono(&chunk);
                        if warmup >= samples.len() {
                            // Tampons de câblage : valeurs non
                            // initialisées possibles.
                            warmup -= samples.len();
                            continue;
                        }
                        pending.extend_from_slice(&samples);
                        while pending.len() >= FFT_SIZE {
                            let frame: Vec<f32> = pending.drain(..FFT_SIZE).collect();
                            let bands =
                                compute_spectrum(&frame, &window, &*fft, &mut scratch, &mut buffer);
                            *self.bands.lock().await = bands;
                        }
                    }
                    Err(_) => break,
                }
            }
            if self.current_generation() != generation || !*self.running.lock().await {
                return;
            }
            // Restart PipeWire, sink disparu, crash de parec :
            // réessayer (le monitor est re-résolu).
            tracing::info!("tap du spectre interrompu : relance");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    fn current_generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Sink par défaut de la session (`pactl get-default-sink`).
async fn default_sink() -> Option<String> {
    let output = Command::new("pactl").arg("get-default-sink").output().await;
    let output = output.ok()?;
    if !output.status.success() {
        return None;
    }
    let sink = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if sink.is_empty() {
        None
    } else {
        Some(sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hann_est_symetrique_et_unitaire_aux_bords() {
        let window = hann_window(FFT_SIZE);
        assert!((window[0] - 0.0).abs() < 1e-6);
        assert!((window[FFT_SIZE / 2] - 1.0).abs() < 1e-6);
        assert!((window[FFT_SIZE - 1] - 0.0).abs() < 1e-6);
        // Symétrie w[n] = w[N-n].
        for n in 1..16 {
            assert!((window[n] - window[FFT_SIZE - n]).abs() < 1e-5);
        }
    }

    #[test]
    fn bords_de_bandes_log_20hz_20khz() {
        let edges = band_edges();
        assert_eq!(edges.len(), BAND_COUNT + 1);
        assert!((edges[0] - 20.0).abs() < 1e-3);
        assert!((edges[BAND_COUNT] - 20000.0).abs() < 1.0);
        // Progression géométrique.
        for triple in edges.windows(3) {
            let ratio = triple[1] / triple[0];
            assert!((triple[2] / triple[1] - ratio).abs() < 1e-4);
        }
    }

    #[test]
    fn s16_mono_moyenne_les_canaux() {
        // L = pleine échelle, R = silence → mono = -6 dB.
        let bytes: Vec<u8> = vec![0, 128, 0, 0];
        let mono = s16_to_mono(&bytes);
        assert_eq!(mono.len(), 1);
        assert!((mono[0] + 0.5).abs() < 1e-4);
    }

    #[test]
    fn spectre_sinus_1khz_pic_dans_la_bonne_bande() {
        let window = hann_window(FFT_SIZE);
        let mut planner = rustfft::FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let mut buffer = vec![rustfft::num_complex::Complex32::default(); FFT_SIZE];
        let samples: Vec<f32> = (0..FFT_SIZE)
            .map(|n| {
                (2.0 * std::f32::consts::PI * 1000.0 * n as f32 / SAMPLE_RATE as f32).sin() * 0.5
            })
            .collect();
        let mut scratch =
            vec![rustfft::num_complex::Complex32::default(); fft.get_inplace_scratch_len()];
        let bands = compute_spectrum(&samples, &window, &*fft, &mut scratch, &mut buffer);
        assert_eq!(bands.len(), BAND_COUNT);
        // 1 kHz tombe dans la bande ~36 (20·10^(3·36/64) ≈ 974 Hz sur
        // l'échelle log 20 Hz → 20 kHz) ; vérifier que c'est le
        // maximum net.
        let peak = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert!((32..=40).contains(&peak), "pic dans la bande {peak}");
        // Amplitude 0.5 fenêtrée → ~-6 dBFS.
        assert!(bands[peak] > -12.0 && bands[peak] < 0.0);
    }

    #[test]
    fn silence_plancher_et_dc_ignores() {
        let window = hann_window(FFT_SIZE);
        let mut planner = rustfft::FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let mut buffer = vec![rustfft::num_complex::Complex32::default(); FFT_SIZE];
        // DC pleine échelle (le déchets de câblage du monitor) : bin
        // 0 exclu, toutes les bandes au plancher.
        let samples = vec![1.0; FFT_SIZE];
        let mut scratch =
            vec![rustfft::num_complex::Complex32::default(); fft.get_inplace_scratch_len()];
        let bands = compute_spectrum(&samples, &window, &*fft, &mut scratch, &mut buffer);
        assert!(bands.iter().all(|b| (*b - FLOOR_DB).abs() < 1e-3));
    }
}
