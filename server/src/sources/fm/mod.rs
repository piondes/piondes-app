//! Source FM : réception RTL-SDR via `rtl_fm`, RDS via `redsea`.
//!
//! Architecture (cf. `plans/FM_RADIO_PLAN.md`) :
//! - un processus `rtl_fm -f <fréquence>M -s 171k -` persistant possède
//!   le dongle RTL-SDR (le même que le DAB+ : l'exclusivité passe par
//!   le coordinateur de sources) et sort le **multiplex FM brut** en
//!   s16 LE à 171 kHz — audio L+R, pilote stéréo, sous-porteuse et RDS ;
//! - un thread dédié (le « pump ») lit ce MPX et le distribue :
//!   - tel quel vers `redsea` (si installé) pour le décodage RDS
//!     (JSON Lines, consommé par [`rds`]) ;
//!   - vers le DSP maison ([`dsp`]) qui en tire l'audio mono 48 kHz,
//!     écrit sur l'entrée standard de `pw-play` (s16 stéréo, PCM brut) ;
//! - sans `redsea`, la FM fonctionne sans métadonnées (dégradation
//!   gracieuse) ; sans `rtl_fm`, la source est indisponible.
//!
//! Le mode `-M wbfm` de rtl_fm est volontairement absent : mono, il
//! détruirait pilote stéréo et RDS (phase 4 : DSP stéréo maison).

pub mod dsp;
pub mod install;
pub mod rds;
pub mod scan;

use std::{
    io::{BufRead, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::AsyncReadExt,
    sync::{broadcast, Mutex, RwLock},
};

use crate::{
    api::ws::Event,
    config::Config,
    sources::{binary_available, SourceKind, SourceStatus},
};

pub use rds::FmRds;
pub use scan::{FmScanPhase, FmScanStatus};

use scan::scan_output_to_stations;

/// Fréquence d'échantillonnage du MPX de rtl_fm (référence partagée
/// avec le module DSP et l'argument `-r` de redsea).
pub const MPX_RATE_HZ: u32 = 171_000;
/// Marge de détection des stations au-dessus du plancher de bruit
/// local à chaque saut de rtl_power.
const SCAN_MARGIN_DB: f32 = 12.0;
/// Délai maximum d'un balayage de bande complet (annulé au-delà).
const SCAN_DEADLINE: Duration = Duration::from_secs(90);

/// rtl_power vit dans le paquet rtl-sdr aux côtés de rtl_fm : le
/// jumeau est cherché dans le même répertoire que le binaire configuré
/// (chemin absolu) ou via le PATH (nom nu).
fn rtl_power_sibling(rtl_fm_path: &str) -> String {
    let sibling = std::path::Path::new(rtl_fm_path)
        .parent()
        .map(|parent| parent.join("rtl_power"))
        .unwrap_or_else(|| std::path::PathBuf::from("rtl_power"));
    sibling.to_string_lossy().to_string()
}

/// Preset FM persisté en configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FmPreset {
    pub name: String,
    /// Fréquence en MHz (ex. 98,5).
    pub freq_mhz: f64,
}

/// État de la source FM exposé à l'UI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FmStatus {
    /// Le pipeline de réception (rtl_fm + audio) est-il lancé ?
    pub running: bool,
    /// Fréquence accordée (MHz).
    pub freq_mhz: f64,
    /// Décodage stéréo actif (faux tant que la phase stéréo n'est pas
    /// implémentée : le pipeline sort du mono dupliqué).
    pub stereo: bool,
    /// Dernier état RDS consolidé (champs vides tant que rien n'est
    /// décodé ou que redsea est absent).
    pub rds: FmRds,
    /// `redsea` est-il installé ? (sinon : FM sans métadonnées).
    pub rds_available: bool,
    /// Dernière erreur, le cas échéant.
    pub error: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum FmError {
    #[error("rtl_fm est introuvable : {0} (paquet rtl-sdr)")]
    RtlFmMissing(String),
    #[error("impossible de lancer rtl_fm : {0}")]
    RtlFmSpawn(String),
    #[error("le pipeline FM s'est arrêté immédiatement : dongle RTL-SDR absent ou occupé (DAB+ en cours ?), lecteur audio indisponible ?")]
    RtlFmExited,
    #[error("impossible de lancer le lecteur audio : {0}")]
    PlayerSpawn(String),
    #[error("rtl_power est introuvable : {0} (paquet rtl-sdr)")]
    RtlPowerMissing(String),
    #[error("impossible de lancer rtl_power : {0}")]
    ScanSpawn(String),
    #[error("rtl_power a échoué ou n'a rien mesuré : dongle RTL-SDR absent ?")]
    ScanFailed,
    #[error("le scan de bande dépasse le délai imparti")]
    ScanTimeout,
    #[error("un scan de bande FM est déjà en cours : annulez-le ou attendez la fin")]
    ScanAlreadyRunning,
    #[error("un scan de bande est en cours : attendez la fin ou annulez-le avant de piloter la réception")]
    ScanInProgress,
    #[error("fréquence {freq} MHz hors de la bande FM ({min}–{max} MHz)")]
    InvalidFrequency { freq: f64, min: f64, max: f64 },
    #[error("persistance de la configuration impossible : {0}")]
    Persist(String),
}

/// Pipeline de réception en cours : handles des processus et drapeau
/// de vie du thread pump.
struct Pipeline {
    freq_mhz: f64,
    /// Processus rtl_fm (handle de contrôle : tué pour arrêter la
    /// réception ; son stdout appartient au pump).
    rtl_fm: Arc<std::sync::Mutex<Option<Child>>>,
    /// Mis à false par le pump à sa sortie (EOF rtl_fm, mort du
    /// lecteur) : c'est le signal de mort du pipeline.
    alive: Arc<AtomicBool>,
    /// Décodage stéréo actif (mis à jour par le pump à chaque lot :
    /// pilote verrouillé et fondu réalisé).
    stereo: Arc<AtomicBool>,
}

/// Gestionnaire de la source FM : processus rtl_fm + lecteur pw-play +
/// décodage RDS redsea, présets persistés.
pub struct FmManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
    events: broadcast::Sender<Event>,
    pipeline: Mutex<Option<Pipeline>>,
    /// Dernier état RDS consolidé (partagé avec le thread de lecture
    /// de redsea : mutex standard, verrous courts).
    rds: Arc<std::sync::Mutex<FmRds>>,
    /// État du scan de bande (rtl_power, tâche de fond).
    scan: Mutex<ScanState>,
}

/// État du scan de bande : le verrou ne couvre que l'écriture des
/// champs — le balayage rtl_power vit dans la tâche de fond, le
/// processus y est tuable pour l'annulation.
struct ScanState {
    status: FmScanStatus,
    cancel: Arc<AtomicBool>,
    child: Arc<std::sync::Mutex<Option<tokio::process::Child>>>,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            status: FmScanStatus::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            child: Arc::new(std::sync::Mutex::new(None)),
        }
    }
}

impl FmManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Self {
        Self {
            config,
            config_path,
            events,
            pipeline: Mutex::new(None),
            rds: Arc::new(std::sync::Mutex::new(FmRds::default())),
            scan: Mutex::new(ScanState::default()),
        }
    }

    /// Statut consolidé : pipeline vivant, RDS, disponibilité redsea.
    /// Un pipeline mort depuis l'extérieur (dongle débranché, rtl_fm
    /// tué) est récolté ici : pas d'état fantôme « en lecture » (même
    /// leçon que le DAB+, PROC-02).
    pub async fn status(&self) -> FmStatus {
        let mut died = false;
        {
            let mut pipeline = self.pipeline.lock().await;
            if let Some(current) = pipeline.as_ref() {
                if !current.alive.load(Ordering::Relaxed) {
                    died = true;
                }
            }
            if died {
                let dead = pipeline.take();
                drop(pipeline);
                if let Some(dead) = dead {
                    if let Some(mut child) = dead.rtl_fm.lock().expect("rtl_fm").take() {
                        let _ = child.wait();
                    }
                }
            }
        }
        if died {
            tracing::warn!("pipeline FM arrêté : réception interrompue");
            *self.rds.lock().expect("état RDS") = FmRds::default();
            let _ = self.events.send(Event::SourceChanged);
        }

        let (freq, redsea_path, running, stereo) = {
            let pipeline = self.pipeline.lock().await;
            let running = pipeline
                .as_ref()
                .is_some_and(|current| current.alive.load(Ordering::Relaxed));
            let stereo = pipeline
                .as_ref()
                .is_some_and(|current| current.stereo.load(Ordering::Relaxed));
            let freq = match pipeline.as_ref() {
                Some(current) => current.freq_mhz,
                None => self.config.read().await.fm_freq_mhz,
            };
            (
                freq,
                self.config.read().await.fm_redsea_path.clone(),
                running,
                stereo,
            )
        };
        FmStatus {
            running,
            freq_mhz: freq,
            stereo: running && stereo,
            rds: self.rds.lock().expect("état RDS").clone(),
            rds_available: binary_available(&redsea_path),
            error: None,
        }
    }

    /// Statut condensé pour la liste générale des sources.
    /// « Disponible » signifie : rtl_fm installé — la source est
    /// utilisable même arrêtée ; le détail porte la réception.
    pub async fn source_status(&self) -> SourceStatus {
        let rtl_fm_path = self.config.read().await.fm_rtl_fm_path.clone();
        if !binary_available(&rtl_fm_path) {
            return SourceStatus::coded(
                SourceKind::Fm,
                false,
                format!("rtl_fm introuvable : {rtl_fm_path}"),
                "rtl_fm_missing",
                &[("path", rtl_fm_path)],
            );
        }
        if self.scan.lock().await.status.phase == FmScanPhase::Running {
            return SourceStatus::coded(
                SourceKind::Fm,
                true,
                String::from("scan de la bande FM en cours…"),
                "fm_scanning",
                &[],
            );
        }
        let status = self.status().await;
        if status.running {
            let freq = format!("{:.1}", status.freq_mhz);
            let (detail, ps) = match status.rds.ps.as_deref() {
                Some(ps) => (format!("{} MHz — {ps}", freq), Some(ps.to_string())),
                None => (format!("{freq} MHz"), None),
            };
            let mut params = vec![("freq", freq)];
            if let Some(ps) = ps {
                params.push(("ps", ps));
            }
            return SourceStatus::coded(SourceKind::Fm, true, detail, "playing_fm", &params);
        }
        SourceStatus::coded(
            SourceKind::Fm,
            true,
            String::from("réception FM arrêtée"),
            "fm_stopped",
            &[],
        )
    }

    /// Démarre la réception FM sur une fréquence (celle de la config
    /// par défaut) et joue l'audio. La fréquence est persistée.
    pub async fn start(&self, freq_mhz: Option<f64>) -> Result<FmStatus, FmError> {
        let (rtl_fm_path, player_path, redsea_path, deemphasis, min, max, default_freq, force_mono) = {
            let config = self.config.read().await;
            (
                config.fm_rtl_fm_path.clone(),
                config.fm_player_path.clone(),
                config.fm_redsea_path.clone(),
                config.fm_deemphasis_us,
                config.fm_min_freq_mhz,
                config.fm_max_freq_mhz,
                config.fm_freq_mhz,
                config.fm_force_mono,
            )
        };
        let freq = freq_mhz.unwrap_or(default_freq);
        if !(min..=max).contains(&freq) {
            return Err(FmError::InvalidFrequency { freq, min, max });
        }
        if self.scan.lock().await.status.phase == FmScanPhase::Running {
            return Err(FmError::ScanInProgress);
        }
        self.stop_pipeline().await;
        if !binary_available(&rtl_fm_path) {
            return Err(FmError::RtlFmMissing(rtl_fm_path));
        }

        // rtl_fm : capture du MPX brut (s16 LE, 171 kHz) sur stdout.
        let mut rtl_fm = Command::new(&rtl_fm_path)
            .arg("-f")
            .arg(format!("{freq}M"))
            .arg("-s")
            .arg("171k")
            .arg("-")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => FmError::RtlFmMissing(rtl_fm_path.clone()),
                _ => FmError::RtlFmSpawn(err.to_string()),
            })?;
        let rtl_stdout: ChildStdout = rtl_fm.stdout.take().expect("stdout piped");

        // pw-play : PCM brut s16 stéréo 48 kHz sur stdin. `--raw` est
        // indispensable : sans lui, pw-play passe l'entrée à libsndfile
        // qui échoue sur un flux sans en-tête (« Format not recognised »)
        // et meurt aussitôt — le pump voit alors un broken pipe.
        let mut player = Command::new(&player_path)
            .arg("--raw")
            .arg("--format")
            .arg("s16")
            .arg("--rate")
            .arg("48000")
            .arg("--channels")
            .arg("2")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                let _ = rtl_fm.kill();
                let _ = rtl_fm.wait();
                match err.kind() {
                    std::io::ErrorKind::NotFound => {
                        FmError::PlayerSpawn(format!("{player_path} introuvable"))
                    }
                    _ => FmError::PlayerSpawn(err.to_string()),
                }
            })?;
        let player_stdin: ChildStdin = player.stdin.take().expect("stdin piped");

        // redsea (optionnel) : RDS depuis le même MPX, dupliqué par le pump.
        let mut redsea = if binary_available(&redsea_path) {
            Command::new(&redsea_path)
                .arg("--input")
                .arg("mpx")
                .arg("-r")
                .arg(MPX_RATE_HZ.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        } else {
            None
        };
        let redsea_stdin: Option<ChildStdin> = redsea.as_mut().and_then(|child| child.stdin.take());
        let redsea_stdout = redsea.as_mut().and_then(|child| child.stdout.take());

        let alive = Arc::new(AtomicBool::new(true));
        let rtl_fm_handle = Arc::new(std::sync::Mutex::new(Some(rtl_fm)));
        let rds_active = redsea.is_some();

        // Lecture du JSON Lines de redsea : consolide l'état RDS et
        // prévient le front au premier changement (PS, RadioText…).
        if let Some(stdout) = redsea_stdout {
            let rds_state = Arc::clone(&self.rds);
            let events = self.events.clone();
            std::thread::spawn(move || {
                let reader = std::io::BufReader::new(stdout);
                for line in reader.lines() {
                    match line {
                        Ok(line) => {
                            let mut state = rds_state.lock().expect("état RDS");
                            if rds::apply_line(&mut state, &line) {
                                drop(state);
                                let _ = events.send(Event::SourceChanged);
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }

        // Pump : MPX → tee redsea + DSP → pw-play. Thread bloquant
        // dédié : ~171 000 échantillons/s de FIR n'ont rien à faire
        // dans le runtime async.
        let stereo = Arc::new(AtomicBool::new(false));
        {
            let decoder = dsp::FmDecoder::new(deemphasis, force_mono);
            let events = self.events.clone();
            let pump_rtl_fm = Arc::clone(&rtl_fm_handle);
            let pump_alive = Arc::clone(&alive);
            let pump_stereo = Arc::clone(&stereo);
            std::thread::spawn(move || {
                pump(
                    rtl_stdout,
                    player,
                    player_stdin,
                    redsea,
                    redsea_stdin,
                    decoder,
                    pump_rtl_fm,
                    pump_alive,
                    pump_stereo,
                    events,
                );
            });
        }

        *self.pipeline.lock().await = Some(Pipeline {
            freq_mhz: freq,
            rtl_fm: rtl_fm_handle,
            alive: Arc::clone(&alive),
            stereo,
        });

        // Un dongle absent ou occupé (DAB+ en cours) fait mourir
        // rtl_fm presque immédiatement : sans ce contrôle, la source
        // répondait « ok » pour une réception morte.
        tokio::time::sleep(Duration::from_millis(400)).await;
        {
            let pipeline = self.pipeline.lock().await;
            if let Some(current) = pipeline.as_ref() {
                let rtl_fm_alive = current
                    .rtl_fm
                    .lock()
                    .expect("rtl_fm")
                    .as_mut()
                    .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
                if !rtl_fm_alive || !current.alive.load(Ordering::Relaxed) {
                    drop(pipeline);
                    self.stop_pipeline().await;
                    return Err(FmError::RtlFmExited);
                }
            }
        }

        {
            let mut config = self.config.write().await;
            config.fm_freq_mhz = freq;
            if let Err(err) = config.save(&self.config_path) {
                tracing::warn!(error = %err, "fréquence FM non persistée");
            }
        }
        tracing::info!(freq_mhz = freq, rds_active, "réception FM démarrée");
        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// Arrête la réception (rtl_fm relâche le dongle, audio et RDS coupés).
    pub async fn stop(&self) -> FmStatus {
        self.stop_pipeline().await;
        *self.rds.lock().expect("état RDS") = FmRds::default();
        self.emit_source_changed();
        self.status().await
    }

    /// Tue rtl_fm (le pump voit l'EOF et ferme tout l'aval par
    /// lui-même), puis attend la fin du pump pour un état cohérent.
    async fn stop_pipeline(&self) {
        let Some(pipeline) = self.pipeline.lock().await.take() else {
            return;
        };
        if let Some(mut child) = pipeline.rtl_fm.lock().expect("rtl_fm").take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while pipeline.alive.load(Ordering::Relaxed) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        *self.rds.lock().expect("état RDS") = FmRds::default();
    }

    // --- Scan de bande et seek ---

    /// État du scan courant (ou du dernier réalisé).
    pub async fn scan_status(&self) -> FmScanStatus {
        self.scan.lock().await.status.clone()
    }

    /// Démarre un scan de la bande FM en tâche de fond. La réception en
    /// cours est interrompue : rtl_power réutilise le dongle.
    pub async fn start_scan(self: &Arc<Self>) -> Result<FmScanStatus, FmError> {
        let (rtl_fm_path, min, max) = {
            let config = self.config.read().await;
            (
                config.fm_rtl_fm_path.clone(),
                config.fm_min_freq_mhz,
                config.fm_max_freq_mhz,
            )
        };
        // rtl_power vit dans le paquet rtl-sdr, à côté de rtl_fm :
        // même répertoire (ou PATH) que le binaire configuré.
        let rtl_power_path = rtl_power_sibling(&rtl_fm_path);
        if !binary_available(&rtl_power_path) {
            return Err(FmError::RtlPowerMissing(rtl_power_path));
        }
        {
            let mut scan = self.scan.lock().await;
            if scan.status.phase == FmScanPhase::Running {
                return Err(FmError::ScanAlreadyRunning);
            }
            scan.status = FmScanStatus {
                phase: FmScanPhase::Running,
                hits: Vec::new(),
                error: None,
            };
            scan.cancel.store(false, Ordering::Relaxed);
        }
        // Le dongle passe à rtl_power : la réception s'arrête.
        self.stop_pipeline().await;
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.run_band_scan(&rtl_power_path, min, max).await;
        });
        Ok(self.scan_status().await)
    }

    /// Balayage complet de la bande : rtl_power en single-shot, CSV
    /// parsé en stations (pics au-dessus du plancher de bruit local).
    /// L'état et l'annulation vivent dans `scan`.
    async fn run_band_scan(&self, rtl_power_path: &str, min: f64, max: f64) {
        let (cancel, child_slot) = {
            let scan = self.scan.lock().await;
            (Arc::clone(&scan.cancel), Arc::clone(&scan.child))
        };
        let result = self
            .run_rtl_power(rtl_power_path, min, max, &cancel, &child_slot)
            .await;
        let mut scan = self.scan.lock().await;
        scan.status.phase = if cancel.load(Ordering::Relaxed) {
            FmScanPhase::Cancelled
        } else {
            FmScanPhase::Done
        };
        match result {
            Ok(output) => {
                scan.status.hits = scan_output_to_stations(&output, SCAN_MARGIN_DB);
                tracing::info!(hits = scan.status.hits.len(), "scan FM terminé");
            }
            Err(err) => {
                scan.status.error = Some(err.to_string());
                tracing::warn!(error = %err, "scan FM échoué");
            }
        }
        drop(scan);
        self.emit_source_changed();
    }

    /// Exécute rtl_power (single-shot, 1 s d'intégration par saut) et
    /// renvoie son CSV. Annulable via le drapeau : le processus est
    /// tué, la tâche voit l'arrêt.
    async fn run_rtl_power(
        &self,
        path: &str,
        min: f64,
        max: f64,
        cancel: &Arc<AtomicBool>,
        child_slot: &Arc<std::sync::Mutex<Option<tokio::process::Child>>>,
    ) -> Result<String, FmError> {
        let mut child = tokio::process::Command::new(path)
            .arg("-f")
            .arg(format!("{min}M:{max}M:100k"))
            .arg("-i")
            .arg("1")
            .arg("-1")
            .arg("-")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => FmError::RtlPowerMissing(path.to_string()),
                _ => FmError::ScanSpawn(err.to_string()),
            })?;
        let mut stdout = child.stdout.take().expect("stdout piped");
        *child_slot.lock().expect("rtl_power") = Some(child);
        let mut output = String::new();
        // Le balayage prend ~1 s d'intégration par saut de 2,8 MHz
        // (limite du RTL2832U) : ~20 MHz de bande → ~10 s ; borné large.
        let read = tokio::time::timeout(SCAN_DEADLINE, stdout.read_to_string(&mut output)).await;
        // Récolte le processus (tué ici ou par l'annulation). Le garde
        // std n'est pas tenu à travers l'attente.
        let child = child_slot.lock().expect("rtl_power").take();
        if let Some(mut child) = child {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill().await;
            }
            let _ = child.wait().await;
        }
        match read {
            Err(_) => return Err(FmError::ScanTimeout),
            Ok(Err(err)) => return Err(FmError::ScanSpawn(err.to_string())),
            Ok(Ok(_)) => {}
        }
        if output.trim().is_empty() {
            return Err(FmError::ScanFailed);
        }
        Ok(output)
    }

    /// Annule un scan en cours (rtl_power est tué, la tâche finalise).
    pub async fn cancel_scan(&self) -> FmScanStatus {
        {
            let scan = self.scan.lock().await;
            if scan.status.phase == FmScanPhase::Running {
                scan.cancel.store(true, Ordering::Relaxed);
            }
            // Le garde std est libéré à la fin de l'instruction : il ne
            // survit pas au kill().await (le future doit rester Send).
            let child = scan.child.lock().expect("rtl_power").take();
            if let Some(mut child) = child {
                let _ = child.kill().await;
            }
        }
        self.scan_status().await
    }

    /// Station suivante/précédente : balayage complet (le dongle passe
    /// à rtl_power, l'audio s'arrête le temps du scan) puis accord sur
    /// la première station au-delà de la fréquence courante dans la
    /// direction demandée (bouclage en fin/beginning de bande). Rien
    /// trouvé : la fréquence courante reprend — l'auditeur ne reste
    /// pas dans le silence.
    pub async fn seek(&self, up: bool) -> Result<FmStatus, FmError> {
        if self.scan.lock().await.status.phase == FmScanPhase::Running {
            return Err(FmError::ScanInProgress);
        }
        let (rtl_power_path, min, max, current) = {
            let config = self.config.read().await;
            (
                config.fm_rtl_fm_path.clone(),
                config.fm_min_freq_mhz,
                config.fm_max_freq_mhz,
                config.fm_freq_mhz,
            )
        };
        let rtl_power_path = rtl_power_sibling(&rtl_power_path);
        if !binary_available(&rtl_power_path) {
            return Err(FmError::RtlPowerMissing(rtl_power_path));
        }
        // Le dongle passe à rtl_power : la réception en cours s'arrête.
        self.stop_pipeline().await;
        let cancel = Arc::new(AtomicBool::new(false));
        let child_slot = Arc::new(std::sync::Mutex::new(None));
        let output = self
            .run_rtl_power(&rtl_power_path, min, max, &cancel, &child_slot)
            .await?;
        let hits = scan_output_to_stations(&output, SCAN_MARGIN_DB);
        let target = if up {
            hits.iter()
                .find(|hit| hit.freq_mhz > current + 0.05)
                .map(|hit| hit.freq_mhz)
                .or_else(|| hits.first().map(|hit| hit.freq_mhz))
        } else {
            hits.iter()
                .rev()
                .find(|hit| hit.freq_mhz < current - 0.05)
                .map(|hit| hit.freq_mhz)
                .or_else(|| hits.last().map(|hit| hit.freq_mhz))
        };
        match target {
            Some(freq) => self.start(Some(freq)).await,
            None => self.start(Some(current)).await,
        }
    }

    // --- Presets ---

    pub async fn presets(&self) -> Vec<FmPreset> {
        self.config.read().await.fm_presets.clone()
    }

    /// Ajoute ou met à jour un preset (le nom est la clé : changer la
    /// fréquence d'un preset existant le met à jour).
    pub async fn upsert_preset(&self, name: &str, freq_mhz: f64) -> Result<Vec<FmPreset>, FmError> {
        {
            let mut config = self.config.write().await;
            let (min, max) = (config.fm_min_freq_mhz, config.fm_max_freq_mhz);
            if !(min..=max).contains(&freq_mhz) {
                return Err(FmError::InvalidFrequency {
                    freq: freq_mhz,
                    min,
                    max,
                });
            }
            if name.trim().is_empty() {
                return Err(FmError::InvalidFrequency {
                    freq: freq_mhz,
                    min,
                    max,
                });
            }
            if let Some(preset) = config
                .fm_presets
                .iter_mut()
                .find(|preset| preset.name == name)
            {
                preset.freq_mhz = freq_mhz;
            } else {
                config.fm_presets.push(FmPreset {
                    name: name.trim().to_string(),
                    freq_mhz,
                });
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(FmError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::ConfigChanged);
        Ok(self.presets().await)
    }

    pub async fn remove_preset(&self, name: &str) -> Result<Vec<FmPreset>, FmError> {
        {
            let mut config = self.config.write().await;
            let before = config.fm_presets.len();
            config.fm_presets.retain(|preset| preset.name != name);
            if config.fm_presets.len() == before {
                return Ok(config.fm_presets.clone());
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(FmError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::ConfigChanged);
        Ok(self.presets().await)
    }

    fn emit_source_changed(&self) {
        let _ = self.events.send(Event::SourceChanged);
    }
}

/// Boucle de pompage (thread dédié, bloquant) :
/// MPX s16 de rtl_fm → tee vers redsea + DSP stéréo → pw-play.
///
/// À l'EOF de rtl_fm (arrêt demandé, dongle débranché, crash) ou à la
/// mort du lecteur : ferme les entrées aval (pw-play et redsea
/// sortent sur EOF), récolte les processus, tue rtl_fm s'il vit
/// encore (lecteur mort en premier : le dongle doit être libéré) et
/// signale la fin au manager via le drapeau `alive`. Le décodage
/// stéréo (pilote verrouillé) est publié dans `stereo` à chaque lot.
#[allow(clippy::too_many_arguments)]
fn pump(
    mut rtl_stdout: ChildStdout,
    mut player: Child,
    player_stdin: ChildStdin,
    mut redsea: Option<Child>,
    mut redsea_stdin: Option<ChildStdin>,
    mut decoder: dsp::FmDecoder,
    rtl_fm: Arc<std::sync::Mutex<Option<Child>>>,
    alive: Arc<AtomicBool>,
    stereo: Arc<AtomicBool>,
    events: broadcast::Sender<Event>,
) {
    let mut player_stdin = player_stdin;
    let mut input = [0u8; 8192];
    let mut samples: Vec<f32> = Vec::with_capacity(4096 * 2);
    let mut pcm: Vec<u8> = Vec::with_capacity(8192 * 2 * 2);
    loop {
        let read = match rtl_stdout.read(&mut input) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        if let Some(child) = redsea.as_mut() {
            if let Some(stdin) = redsea_stdin.as_mut() {
                // redsea mort : on abandonne le tee sans casser la chaîne.
                if stdin.write_all(&input[..read]).is_err() {
                    redsea_stdin = None;
                    let _ = child.kill();
                }
            }
        }
        samples.clear();
        decoder.process_s16le(&input[..read], &mut samples);
        stereo.store(decoder.stereo(), Ordering::Relaxed);
        pcm.clear();
        for chunk in samples.as_chunks::<2>().0 {
            for channel in chunk {
                let value = (channel * 32767.0).clamp(-32768.0, 32767.0) as i16;
                pcm.extend_from_slice(&value.to_le_bytes());
            }
        }
        if player_stdin.write_all(&pcm).is_err() {
            break;
        }
    }
    // Fermeture de l'aval : les processus sortent sur EOF, puis sont
    // récoltés. rtl_fm peut encore vivre (lecteur mort en premier) :
    // il faut libérer le dongle.
    drop(player_stdin);
    drop(redsea_stdin);
    let _ = player.wait();
    if let Some(mut child) = redsea.take() {
        let _ = child.wait();
    }
    if let Some(mut child) = rtl_fm.lock().expect("rtl_fm").take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    alive.store(false, Ordering::Relaxed);
    let _ = events.send(Event::SourceChanged);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager_with(config: Config) -> Arc<FmManager> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let instance = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (events, _rx) = broadcast::channel(16);
        Arc::new(FmManager::new(
            Arc::new(RwLock::new(config)),
            std::env::temp_dir().join(format!(
                "piondes-fm-test-{}-{instance}.toml",
                std::process::id()
            )),
            events,
        ))
    }

    fn manager() -> Arc<FmManager> {
        // rtl_fm volontairement introuvable : les tests de démarrage
        // échouent honnêtement sans toucher au matériel.
        let mut config = crate::api::tests::test_config();
        config.fm_rtl_fm_path = String::from("/nonexistent/piondes-test-rtl_fm");
        config.fm_player_path = String::from("/nonexistent/piondes-test-pw-play");
        manager_with(config)
    }

    #[tokio::test]
    async fn status_is_stopped_by_default() {
        let status = manager().status().await;
        assert!(!status.running);
        assert!(!status.stereo);
        assert_eq!(status.freq_mhz, 98.5);
        assert_eq!(status.rds, FmRds::default());
    }

    #[tokio::test]
    async fn start_without_rtl_fm_reports_missing_binary() {
        let result = manager().start(Some(98.5)).await;
        assert!(
            matches!(result, Err(FmError::RtlFmMissing(_))),
            "attendu rtl_fm introuvable, obtenu :{result:?}"
        );
    }

    #[tokio::test]
    async fn start_rejects_out_of_band_frequency() {
        // 108,5 MHz est hors bande européenne (87,5–108).
        let result = manager().start(Some(108.5)).await;
        assert!(matches!(
            result,
            Err(FmError::InvalidFrequency { freq: 108.5, .. })
        ));
    }

    #[tokio::test]
    async fn start_with_missing_player_fails_and_cleans_up() {
        // « true » est un binaire valide : rtl_fm se lance, puis meurt
        // immédiatement ; le lecteur introuvable doit faire échouer le
        // démarrage sans laisser de processus rtl_fm derrière lui.
        let mut config = crate::api::tests::test_config();
        config.fm_rtl_fm_path = String::from("true");
        config.fm_player_path = String::from("/nonexistent/piondes-test-pw-play");
        let manager = manager_with(config);
        let result = manager.start(Some(98.5)).await;
        assert!(
            matches!(result, Err(FmError::PlayerSpawn(_))),
            "lecteur introuvable attendu, obtenu :{result:?}"
        );
        let status = manager.status().await;
        assert!(!status.running);
    }

    #[tokio::test]
    async fn start_with_exiting_rtl_fm_fails_honestly() {
        // rtl_fm et lecteur valides mais morts immédiatement : le
        // contrôle post-lancement doit rapporter l'échec au lieu d'un
        // succès fantôme, et ne laisser aucun pipeline vivant.
        let mut config = crate::api::tests::test_config();
        config.fm_rtl_fm_path = String::from("true");
        config.fm_player_path = String::from("true");
        let manager = manager_with(config);
        let result = manager.start(Some(98.5)).await;
        assert!(
            matches!(result, Err(FmError::RtlFmExited)),
            "échec de réception attendu, obtenu :{result:?}"
        );
        let status = manager.status().await;
        assert!(!status.running, "aucun pipeline résiduel");
    }

    #[tokio::test]
    async fn presets_upsert_remove_and_persist() {
        let manager = manager();
        let path = manager.config_path.clone();
        let _ = std::fs::remove_file(&path);

        let presets = manager
            .upsert_preset("FIP", 105.7)
            .await
            .expect("ajout du preset");
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].name, "FIP");

        // Mise à jour par nom (même clé, nouvelle fréquence).
        let presets = manager
            .upsert_preset("FIP", 105.7)
            .await
            .expect("mise à jour du preset");
        assert_eq!(presets.len(), 1);
        let presets = manager
            .upsert_preset("France Inter", 87.8)
            .await
            .expect("second preset");
        assert_eq!(presets.len(), 2);

        let reloaded = Config::load(&path).expect("rechargement de la configuration");
        assert_eq!(reloaded.fm_presets.len(), 2);
        assert_eq!(reloaded.fm_presets[0].freq_mhz, 105.7);

        let presets = manager.remove_preset("FIP").await.expect("suppression");
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].name, "France Inter");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn preset_rejects_out_of_band_frequency() {
        let manager = manager();
        let result = manager.upsert_preset("Hors bande", 200.0).await;
        assert!(matches!(result, Err(FmError::InvalidFrequency { .. })));
    }

    #[test]
    fn source_kind_is_fm() {
        assert_eq!(serde_json::to_string(&SourceKind::Fm).unwrap(), "\"fm\"");
    }

    #[tokio::test]
    async fn scan_is_idle_by_default() {
        let scan = manager().scan_status().await;
        assert_eq!(scan.phase, FmScanPhase::Idle);
        assert!(scan.hits.is_empty());
        assert!(scan.error.is_none());
    }

    #[tokio::test]
    async fn scan_without_rtl_power_reports_missing_binary() {
        // rtl_fm introuvable dans la config de test → son jumeau
        // rtl_power non plus : échec honnête, pas de scan fantôme.
        let result = manager().start_scan().await;
        assert!(
            matches!(result, Err(FmError::RtlPowerMissing(_))),
            "attendu rtl_power introuvable, obtenu :{result:?}"
        );
    }

    #[tokio::test]
    async fn seek_without_rtl_power_reports_missing_binary() {
        let result = manager().seek(true).await;
        assert!(
            matches!(result, Err(FmError::RtlPowerMissing(_))),
            "attendu rtl_power introuvable, obtenu :{result:?}"
        );
    }

    #[test]
    fn rtl_power_sibling_lives_next_to_rtl_fm() {
        assert_eq!(
            rtl_power_sibling("/usr/local/bin/rtl_fm"),
            "/usr/local/bin/rtl_power"
        );
        assert_eq!(rtl_power_sibling("rtl_fm"), "rtl_power");
    }
}
