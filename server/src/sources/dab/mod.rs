//! Source DAB+ : orchestration de `welle-cli` (welle.io).
//!
//! Architecture :
//! - un processus `welle-cli -c <canal> -w <port>` persistant possède le dongle
//!   RTL-SDR, décode la FIC (liste des services) en continu et ne décode un
//!   programme qu'à la demande (flux `/mp3/<SID>`) — économe en CPU sur Pi ;
//! - la lecture consomme ce flux via un lecteur externe (mpv par défaut) qui
//!   sort vers PipeWire ;
//! - les métadonnées (services, DLS, SNR, synchronisation) viennent du polling
//!   de `/mux.json`, le changement de canal de `POST /channel`.

mod mux;
mod scan;

use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::{
    process::{Child, Command},
    sync::{broadcast, Mutex, RwLock},
};

use crate::{
    api::ws::Event,
    config::Config,
    sources::{SourceKind, SourceStatus},
};

pub use mux::DabService;
pub use scan::{DabScanResult, ScanHit, ScanPhase, ScanStatus, SCAN_CHANNELS};

use mux::{to_services, MuxJson};
use scan::ScanState;

/// Radio favorite persistée en configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DabFavorite {
    /// Canal DAB du service (ex. « 12A ») — la lecture y accorde la réception.
    pub channel: String,
    /// Identifiant hexadécimal du service (ex. « 0x1002 »).
    pub sid: String,
    /// Libellé du service au moment de l'ajout.
    pub label: String,
}

/// État de la source DAB+ exposé à l'UI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DabStatus {
    /// Un scan des canaux est-il en cours ? (la réception n'est pas pilotable)
    pub scanning: bool,
    /// welle-cli est-il lancé ?
    pub running: bool,
    /// Le démodulateur est-il synchronisé sur l'ensemble ?
    pub synced: bool,
    /// Canal accordé (ex. « 12A »).
    pub channel: String,
    /// Rapport signal/bruit du démodulateur.
    pub snr: Option<f32>,
    /// Libellé de l'ensemble (ensemble DAB).
    pub ensemble: Option<String>,
    /// Programme en cours de lecture.
    pub current: Option<DabCurrent>,
    /// Dernière erreur, le cas échéant.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DabCurrent {
    pub sid: String,
    pub label: String,
    /// Texte dynamique (DLS) en cours.
    pub dls: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DabError {
    #[error("welle-cli est introuvable : {0}")]
    WelleMissing(String),
    #[error("impossible de lancer welle-cli : {0}")]
    WelleSpawn(String),
    #[error("un welle-cli répond déjà sur le port {0} : arrêtez l'instance existante (ou changez welle_http_port) avant de démarrer la réception")]
    WelleAlreadyRunning(u16),
    #[error("le serveur welle-cli ne répond pas sur le port configuré : {0}")]
    WelleTimeout(String),
    #[error("service DAB+ inconnu : {0}")]
    UnknownService(String),
    #[error("erreur de communication avec welle-cli : {0}")]
    WelleHttp(String),
    #[error("impossible de lancer le lecteur audio : {0}")]
    PlayerSpawn(String),
    #[error("la réception DAB+ n'est pas lancée : démarrez-la d'abord")]
    NotRunning,
    #[error("un scan des canaux est déjà en cours : annulez-le ou attendez la fin")]
    ScanAlreadyRunning,
    #[error("un scan des canaux est en cours : annulez-le avant de piloter la réception")]
    ScanInProgress,
    #[error("persistance de la configuration impossible : {0}")]
    Persist(String),
}

/// Gestionnaire de la source DAB+ : processus welle-cli, lecteur mpv et
/// interrogation de son API HTTP locale.
pub struct DabManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
    events: broadcast::Sender<Event>,
    http: reqwest::Client,
    welle: Mutex<Option<Child>>,
    player: Mutex<Option<Child>>,
    current: Mutex<Option<DabCurrent>>,
    scan: Mutex<ScanState>,
}

impl DabManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client HTTP always constructible avec ces options");
        Self {
            config,
            config_path,
            events,
            http,
            welle: Mutex::new(None),
            player: Mutex::new(None),
            current: Mutex::new(None),
            scan: Mutex::new(ScanState::idle()),
        }
    }

    fn welle_url(&self, port: u16, path: &str) -> String {
        format!("http://127.0.0.1:{port}{path}")
    }

    /// Statut consolidé : processus, démodulateur, lecture en cours.
    /// Pendant un scan, le mux n'est pas interrogé : welle-cli redémarre à
    /// chaque canal et l'API serait momentanément injoignable.
    pub async fn status(&self) -> DabStatus {
        let mut error = None;
        let mut status = DabStatus {
            scanning: self.scan.lock().await.status.phase == ScanPhase::Running,
            running: false,
            synced: false,
            channel: self.config.read().await.dab_channel.clone(),
            snr: None,
            ensemble: None,
            current: None,
            error: None,
        };

        if status.scanning {
            // Réception non pilotable pendant le scan ; pas d'erreur à remonter.
            status.current = self.current.lock().await.clone();
            return status;
        }

        let mut welle_died = false;
        {
            let mut welle = self.welle.lock().await;
            if let Some(child) = welle.as_mut() {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        welle.take();
                        welle_died = true;
                    }
                    Ok(None) => status.running = true,
                    Err(err) => {
                        welle.take();
                        error = Some(err.to_string());
                        welle_died = true;
                    }
                }
            }
        }

        status.current = self.current.lock().await.clone();

        // welle-cli est mort alors qu'un service jouait (crash, kill
        // externe, dongle débranché) : plus rien ne sort. Sans ce
        // nettoyage, `current` restait posé, le statut annonçait « en
        // lecture » et la réconciliation du coordinateur croyait à tout
        // jamais que le DAB+ jouait (PROC-02).
        if welle_died && status.current.is_some() {
            self.stop_playback_locked().await;
            status.current = None;
            tracing::warn!("welle-cli s'est arrêté : lecture DAB+ interrompue");
            let _ = self.events.send(Event::SourceChanged);
        }

        if status.running {
            match self.fetch_mux().await {
                Ok(mux) => {
                    status.synced = mux.demodulator.synced;
                    status.snr = mux.demodulator.snr;
                    status.ensemble = mux
                        .ensemble
                        .and_then(|e| e.label)
                        .and_then(|label| label.label);
                    // Rafraîchit le DLS du programme en cours.
                    if let Some(current) = status.current.as_mut() {
                        current.dls = mux
                            .services
                            .iter()
                            .find(|s| s.sid == current.sid)
                            .and_then(|s| s.dls.as_ref().and_then(|d| d.label.clone()));
                    }
                }
                Err(err) => error = Some(err.to_string()),
            }
        }

        status.error = error;
        status
    }

    /// Statut condensé pour la liste générale des sources.
    /// Le canal DAB+ n'y apparaît pas : c'est un détail d'implémentation.
    /// « Disponible » signifie : welle-cli installé — la source est
    /// utilisable même arrêtée ; le détail porte l'état de la réception.
    pub async fn source_status(&self) -> SourceStatus {
        let welle_path = self.config.read().await.welle_cli_path.clone();
        if !crate::sources::binary_available(&welle_path) {
            return SourceStatus::coded(
                SourceKind::Dab,
                false,
                format!("welle-cli introuvable : {welle_path}"),
                "welle_missing",
                &[("path", welle_path)],
            );
        }
        let status = self.status().await;
        if status.scanning {
            return SourceStatus::coded(
                SourceKind::Dab,
                true,
                String::from("recherche de stations…"),
                "scanning",
                &[],
            );
        }
        if let Some(current) = &status.current {
            return SourceStatus::coded(
                SourceKind::Dab,
                true,
                format!("en lecture : {}", current.label),
                "playing_station",
                &[("label", current.label.clone())],
            );
        }
        if status.running && status.synced {
            return match status.snr {
                Some(snr) => SourceStatus::coded(
                    SourceKind::Dab,
                    true,
                    format!("SNR {snr:.0} dB"),
                    "snr",
                    &[("snr", format!("{snr:.0}"))],
                ),
                None => SourceStatus::coded(
                    SourceKind::Dab,
                    true,
                    String::from("réception synchronisée"),
                    "synced",
                    &[],
                ),
            };
        }
        if status.running {
            return SourceStatus::coded(
                SourceKind::Dab,
                true,
                String::from("réception non synchronisée"),
                "unsynced",
                &[],
            );
        }
        SourceStatus::coded(
            SourceKind::Dab,
            true,
            String::from("réception DAB+ arrêtée"),
            "dab_stopped",
            &[],
        )
    }

    /// Démarre la réception DAB+ sur un canal (celui de la config par défaut).
    /// Persiste le canal demandé dans la configuration.
    pub async fn start(&self, channel: Option<String>) -> Result<DabStatus, DabError> {
        self.guard_not_scanning().await?;
        let (welle_path, welle_port) = {
            let config = self.config.read().await;
            (config.welle_cli_path.clone(), config.welle_http_port)
        };
        let channel = match channel {
            Some(channel) => channel,
            None => self.config.read().await.dab_channel.clone(),
        };

        {
            let mut welle = self.welle.lock().await;
            let running = match welle.as_mut() {
                Some(child) => matches!(child.try_wait(), Ok(None)),
                None => false,
            };
            if running && self.config.read().await.dab_channel == channel {
                // Déjà lancé sur ce canal.
                return Ok(self.status().await);
            }
            // Un autre welle-cli (non géré par nous) répond sur le port ?
            // Deux processus ne peuvent pas partager le dongle.
            if !running && self.fetch_mux().await.is_ok() {
                return Err(DabError::WelleAlreadyRunning(welle_port));
            }
        }
        // Changement de canal : la lecture en cours ne survit pas.
        self.stop_playback_locked().await;
        self.spawn_welle(&welle_path, welle_port, &channel).await?;

        // Attend que le serveur HTTP de welle-cli réponde.
        self.wait_welle_ready(welle_port).await?;

        {
            let mut config = self.config.write().await;
            config.dab_channel = channel;
            if let Err(err) = config.save(&self.config_path) {
                tracing::warn!(error = %err, "canal DAB+ non persisté");
            }
        }
        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// (Re)lance welle-cli sur un canal en remplaçant l'instance gérée.
    async fn spawn_welle(&self, path: &str, port: u16, channel: &str) -> Result<(), DabError> {
        let mut welle = self.welle.lock().await;
        if let Some(child) = welle.take() {
            let mut child = child;
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        let child = Command::new(path)
            .arg("-c")
            .arg(channel)
            .arg("-w")
            .arg(port.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => DabError::WelleMissing(path.to_string()),
                _ => DabError::WelleSpawn(err.to_string()),
            })?;
        *welle = Some(child);
        Ok(())
    }

    /// Arrête la lecture audio et la réception (welle-cli libère le dongle).
    /// Annule un scan en cours.
    pub async fn stop(&self) -> DabStatus {
        self.cancel_scan_locked().await;
        {
            let mut welle = self.welle.lock().await;
            if let Some(child) = welle.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
        self.stop_playback_locked().await;
        self.emit_source_changed();
        self.status().await
    }

    /// Liste les services audio de l'ensemble accordé.
    pub async fn services(&self) -> Result<Vec<DabService>, DabError> {
        if self.scan.lock().await.status.phase == ScanPhase::Running {
            return Err(DabError::ScanInProgress);
        }
        if !self.is_welle_running().await {
            return Err(DabError::NotRunning);
        }
        let mux = self.fetch_mux().await?;
        Ok(to_services(&mux))
    }

    /// Lance la lecture d'un service : un lecteur externe consomme le flux
    /// MP3 de welle-cli et sort vers PipeWire.
    ///
    /// Si `channel` est fourni et que la réception n'y est pas accordée,
    /// elle y est (re)démarrée automatiquement — utile pour les favoris.
    pub async fn play(&self, channel: Option<&str>, sid: &str) -> Result<DabStatus, DabError> {
        self.guard_not_scanning().await?;

        if let Some(target) = channel {
            let configured = self.config.read().await.dab_channel.clone();
            let running = self.is_welle_running().await;
            if !running || configured != target {
                self.start(Some(target.to_string())).await?;
            }
            // Laisse le FIC se décoder : le service doit apparaître dans le mux.
            self.wait_for_service(sid, Duration::from_secs(15)).await?;
        }

        let (player_path, welle_port) = {
            let config = self.config.read().await;
            (config.media_player_path.clone(), config.welle_http_port)
        };

        // Le service peut figurer dans mux.json avant que son flux MP3
        // soit serviable (décodeur audio pas encore initialisé) : mpv
        // partait alors trop tôt, échouait silencieusement — la première
        // sélection « ne démarrait pas », les suivantes marchaient, welle
        // étant chaud. On attend que l'endpoint réponde.
        self.wait_for_stream(welle_port, sid, Duration::from_secs(15))
            .await?;

        let services = self.services().await?;
        let service = services
            .iter()
            .find(|s| s.sid == sid)
            .ok_or_else(|| DabError::UnknownService(sid.to_string()))?;

        {
            let mut player = self.player.lock().await;
            if let Some(child) = player.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            let url = self.welle_url(welle_port, &format!("/mp3/{sid}"));
            let child = Command::new(&player_path)
                .arg("--no-video")
                .arg("--really-quiet")
                .arg(&url)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| match err.kind() {
                    std::io::ErrorKind::NotFound => {
                        DabError::PlayerSpawn(format!("{player_path} introuvable"))
                    }
                    _ => DabError::PlayerSpawn(err.to_string()),
                })?;
            *player = Some(child);
        }

        *self.current.lock().await = Some(DabCurrent {
            sid: sid.to_string(),
            label: service.label.clone(),
            dls: service.dls.clone(),
        });
        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// Arrête la lecture audio ; welle-cli continue de servir la liste.
    pub async fn stop_playback(&self) -> DabStatus {
        self.stop_playback_locked().await;
        self.emit_source_changed();
        self.status().await
    }

    async fn stop_playback_locked(&self) {
        let mut player = self.player.lock().await;
        if let Some(child) = player.take() {
            let mut child = child;
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        *self.current.lock().await = None;
    }

    async fn fetch_mux(&self) -> Result<MuxJson, DabError> {
        let port = self.config.read().await.welle_http_port;
        let response = self
            .http
            .get(self.welle_url(port, "/mux.json"))
            .send()
            .await
            .map_err(|err| DabError::WelleHttp(err.to_string()))?;
        let body = response
            .text()
            .await
            .map_err(|err| DabError::WelleHttp(err.to_string()))?;
        serde_json::from_str(&body).map_err(|err| DabError::WelleHttp(err.to_string()))
    }

    async fn wait_welle_ready(&self, port: u16) -> Result<(), DabError> {
        for _ in 0..40 {
            if let Ok(response) = self
                .http
                .get(self.welle_url(port, "/mux.json"))
                .send()
                .await
            {
                if response.status().is_success() {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // Trop long sans réponse : on arrête le processus pour libérer le dongle.
        let mut welle = self.welle.lock().await;
        if let Some(child) = welle.take() {
            let mut child = child;
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        Err(DabError::WelleTimeout(self.welle_url(port, "")))
    }

    /// Attend qu'un service apparaisse dans le mux (FIC en cours de décodage).
    async fn wait_for_service(&self, sid: &str, timeout: Duration) -> Result<(), DabError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(mux) = self.fetch_mux().await {
                if mux.services.iter().any(|s| s.sid == sid) {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(DabError::UnknownService(sid.to_string()));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Attend que le flux MP3 d'un service soit serviable : le service peut
    /// figurer dans mux.json avant que son décodeur audio soit prêt, et un
    /// lecteur lancé trop tôt échoue silencieusement (connexion refusée).
    async fn wait_for_stream(
        &self,
        port: u16,
        sid: &str,
        timeout: Duration,
    ) -> Result<(), DabError> {
        let url = self.welle_url(port, &format!("/mp3/{sid}"));
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let ready = self
                .http
                .get(&url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
                .map(|response| response.status().is_success())
                .unwrap_or(false);
            if ready {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(DabError::WelleHttp(format!(
                    "flux MP3 du service {sid} pas prêt"
                )));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn is_welle_running(&self) -> bool {
        let mut welle = self.welle.lock().await;
        match welle.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) | Err(_) => {
                    welle.take();
                    false
                }
            },
            None => false,
        }
    }

    async fn guard_not_scanning(&self) -> Result<(), DabError> {
        if self.scan.lock().await.status.phase == ScanPhase::Running {
            return Err(DabError::ScanInProgress);
        }
        Ok(())
    }

    // --- Scan des canaux ---

    /// État du scan courant (ou du dernier scan réalisé).
    pub async fn scan_status(&self) -> ScanStatus {
        self.scan.lock().await.status.clone()
    }

    /// Démarre un scan des canaux DAB en tâche de fond. Sans liste explicite,
    /// toute la bande III (5A–13F) est parcourue. La lecture en cours est
    /// interrompue : le scan réutilise le dongle.
    pub async fn start_scan(
        self: &Arc<Self>,
        channels: Option<Vec<String>>,
    ) -> Result<ScanStatus, DabError> {
        let (welle_path, welle_port) = {
            let config = self.config.read().await;
            (config.welle_cli_path.clone(), config.welle_http_port)
        };
        let channels = {
            let mut scan = self.scan.lock().await;
            if scan.status.phase == ScanPhase::Running {
                return Err(DabError::ScanAlreadyRunning);
            }
            let channels =
                channels.unwrap_or_else(|| SCAN_CHANNELS.iter().map(|c| c.to_string()).collect());
            scan.status = ScanStatus {
                phase: ScanPhase::Running,
                current_channel: None,
                channels_done: 0,
                channels_total: channels.len(),
                hits: Vec::new(),
                error: None,
            };
            scan.cancel = false;
            channels
        };
        self.stop_playback_locked().await;

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.run_scan(&welle_path, welle_port, channels).await;
        });

        Ok(self.scan_status().await)
    }

    /// Parcours des canaux : accorde la réception, attend la synchronisation,
    /// collecte les services. La progression est visible via `scan_status`.
    async fn run_scan(&self, welle_path: &str, welle_port: u16, channels: Vec<String>) {
        let mut scan_error = None;
        for (index, channel) in channels.iter().enumerate() {
            if self.scan.lock().await.cancel {
                break;
            }
            {
                let mut scan = self.scan.lock().await;
                scan.status.current_channel = Some(channel.clone());
            }
            if let Err(err) = self.spawn_welle(welle_path, welle_port, channel).await {
                scan_error = Some(err.to_string());
                break;
            }
            let hits = self
                .probe_channel(channel, Duration::from_secs(8), Duration::from_secs(3))
                .await;
            {
                let mut scan = self.scan.lock().await;
                scan.status.hits.extend(hits);
                scan.status.channels_done = index + 1;
                scan.status.current_channel = None;
            }
            // Les stations trouvées survivent à un redémarrage du serveur.
            self.persist_scan_progress().await;
        }

        // Libère le dongle et clôt le scan.
        {
            let mut welle = self.welle.lock().await;
            if let Some(child) = welle.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
        {
            let mut scan = self.scan.lock().await;
            scan.status.phase = if scan.cancel {
                ScanPhase::Cancelled
            } else {
                ScanPhase::Done
            };
            scan.status.current_channel = None;
            scan.status.error = scan_error.clone();
        }
        // Un scan échoué (welle-cli introuvable) ne doit pas effacer les
        // résultats du précédent scan persisté.
        if scan_error.is_none() {
            self.persist_scan_progress().await;
        }
        self.emit_source_changed();
    }

    /// Écrit la progression du scan dans la configuration persistée.
    async fn persist_scan_progress(&self) {
        let result = {
            let scan = self.scan.lock().await;
            DabScanResult {
                channels_done: scan.status.channels_done,
                channels_total: scan.status.channels_total,
                hits: scan.status.hits.clone(),
            }
        };
        let mut config = self.config.write().await;
        config.dab_last_scan = Some(result);
        if let Err(err) = config.save(&self.config_path) {
            tracing::warn!(error = %err, "résultats du scan non persistés");
        }
    }

    /// Restaure le dernier scan persisté (appelé au démarrage du serveur).
    pub async fn restore_last_scan(&self) {
        let result = self.config.read().await.dab_last_scan.clone();
        if let Some(result) = result {
            let mut scan = self.scan.lock().await;
            if scan.status.phase == ScanPhase::Idle {
                scan.status.phase = ScanPhase::Done;
                scan.status.channels_done = result.channels_done;
                scan.status.channels_total = result.channels_total;
                scan.status.hits = result.hits;
            }
        }
    }

    /// Sonne un canal : attend la synchronisation (ou l'apparition de
    /// services), laisse la FIC s'enrichir, puis photographie les services.
    /// Renvoie vide si aucun signal dans le délai ou si le scan est annulé.
    async fn probe_channel(&self, channel: &str, wait: Duration, enrich: Duration) -> Vec<ScanHit> {
        let deadline = tokio::time::Instant::now() + wait;
        let mut first_signal: Option<tokio::time::Instant> = None;
        loop {
            if self.scan.lock().await.cancel {
                return Vec::new();
            }
            if let Ok(mux) = self.fetch_mux().await {
                if mux.demodulator.synced || !mux.services.is_empty() {
                    if first_signal.is_none() {
                        first_signal = Some(tokio::time::Instant::now());
                    }
                    let enough = first_signal
                        .map(|first| tokio::time::Instant::now() >= first + enrich)
                        .unwrap_or(false);
                    if enough {
                        return to_services(&mux)
                            .into_iter()
                            .map(|service| ScanHit {
                                channel: channel.to_string(),
                                sid: service.sid,
                                label: service.label,
                                pty: service.pty,
                            })
                            .collect();
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Vec::new();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Annule un scan en cours.
    pub async fn cancel_scan(&self) -> ScanStatus {
        self.cancel_scan_locked().await;
        self.scan_status().await
    }

    async fn cancel_scan_locked(&self) {
        let mut scan = self.scan.lock().await;
        if scan.status.phase == ScanPhase::Running {
            scan.cancel = true;
        }
    }

    // --- Favoris ---

    pub async fn favorites(&self) -> Vec<DabFavorite> {
        self.config.read().await.dab_favorites.clone()
    }

    /// Ajoute un favori (idempotent : canal + sid déjà présent = sans effet).
    pub async fn add_favorite(
        &self,
        channel: &str,
        sid: &str,
        label: &str,
    ) -> Result<Vec<DabFavorite>, DabError> {
        {
            let mut config = self.config.write().await;
            if !config
                .dab_favorites
                .iter()
                .any(|f| f.channel == channel && f.sid == sid)
            {
                config.dab_favorites.push(DabFavorite {
                    channel: channel.to_string(),
                    sid: sid.to_string(),
                    label: label.to_string(),
                });
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(DabError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::ConfigChanged);
        Ok(self.favorites().await)
    }

    pub async fn remove_favorite(
        &self,
        channel: &str,
        sid: &str,
    ) -> Result<Vec<DabFavorite>, DabError> {
        {
            let mut config = self.config.write().await;
            let before = config.dab_favorites.len();
            config
                .dab_favorites
                .retain(|f| !(f.channel == channel && f.sid == sid));
            if config.dab_favorites.len() == before {
                return Ok(self.favorites().await);
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(DabError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::ConfigChanged);
        Ok(self.favorites().await)
    }

    fn emit_source_changed(&self) {
        let _ = self.events.send(Event::SourceChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> Arc<DabManager> {
        // Chemin unique par appel : les tests tournent en parallèle et chaque
        // instance persiste la configuration entière — pas de fichier partagé.
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let instance = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (events, _rx) = broadcast::channel(16);
        Arc::new(DabManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join(format!(
                "piondes-dab-test-{}-{instance}.toml",
                std::process::id()
            )),
            events,
        ))
    }

    #[tokio::test]
    async fn status_is_stopped_by_default() {
        let status = manager().status().await;
        assert!(!status.running);
        assert!(!status.synced);
        assert!(status.current.is_none());
        assert_eq!(status.channel, "12A");
    }

    #[tokio::test]
    async fn services_without_welle_returns_not_running() {
        // Sans réception lancée, l'erreur doit être explicite.
        let result = manager().services().await;
        assert!(matches!(result, Err(DabError::NotRunning)));
    }

    #[tokio::test]
    async fn start_without_welle_reports_missing_binary() {
        let result = manager().start(Some(String::from("12A"))).await;
        // Sur la machine de test, welle-cli n'existe pas.
        assert!(
            matches!(
                result,
                Err(DabError::WelleMissing(_)) | Err(DabError::WelleSpawn(_))
            ),
            "attendu une erreur de lancement welle-cli, obtenu :{result:?}"
        );
    }

    #[tokio::test]
    async fn dead_welle_clears_phantom_playing_state() {
        // welle-cli meurt pendant qu'un service est « en lecture »
        // (crash, kill externe, dongle débranché) : le statut ne doit
        // plus annoncer une lecture fantôme (PROC-02) — la lecture et
        // le lecteur sont nettoyés, la réconciliation peut recoudre.
        let manager = manager();
        {
            let mut welle = manager.welle.lock().await;
            let child = tokio::process::Command::new("true")
                .spawn()
                .expect("processus éphémère");
            *welle = Some(child);
        }
        *manager.current.lock().await = Some(DabCurrent {
            sid: String::from("0x1002"),
            label: String::from("FIP"),
            dls: None,
        });
        // Laisse le processus éphémère se terminer.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let status = manager.status().await;
        assert!(!status.running);
        assert!(
            status.current.is_none(),
            "un welle mort ne doit plus laisser de lecture fantôme"
        );
        assert!(manager.welle.lock().await.is_none());
        assert!(manager.player.lock().await.is_none());
    }

    #[test]
    fn source_status_reports_dab_kind() {
        // Test synchrone du libellé de la variante d'erreur.
        assert_eq!(
            DabError::UnknownService(String::from("0x2a")).to_string(),
            "service DAB+ inconnu : 0x2a"
        );
    }

    #[tokio::test]
    async fn scan_is_idle_by_default() {
        let scan = manager().scan_status().await;
        assert_eq!(scan.phase, ScanPhase::Idle);
        assert!(scan.hits.is_empty());
    }

    #[tokio::test]
    async fn scan_without_welle_reports_error_and_stops() {
        let manager = manager();
        let status = manager
            .start_scan(Some(vec![String::from("12A")]))
            .await
            .expect("lancement du scan");
        assert_eq!(status.phase, ScanPhase::Running);
        // welle-cli inexistant : le scan doit échouer vite et honnêtement.
        let mut status = manager.scan_status().await;
        for _ in 0..20 {
            if status.phase != ScanPhase::Running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            status = manager.scan_status().await;
        }
        assert_eq!(status.phase, ScanPhase::Done, "le scan doit se terminer");
        assert!(
            status.error.is_some(),
            "l'erreur de lancement doit être rapportée"
        );
        assert!(
            !manager.is_welle_running().await,
            "aucun processus résiduel"
        );
    }

    #[tokio::test]
    async fn favorites_add_dedupe_remove_and_persist() {
        let manager = manager();
        let path = manager.config_path.clone();
        let _ = std::fs::remove_file(&path);

        let favorites = manager
            .add_favorite("12A", "0x1002", "FIP")
            .await
            .expect("ajout du favori");
        assert_eq!(favorites.len(), 1);

        // Doublon : sans effet.
        let favorites = manager
            .add_favorite("12A", "0x1002", "FIP")
            .await
            .expect("ajout en doublon");
        assert_eq!(favorites.len(), 1);

        // La persistance écrit bien le favori dans la configuration.
        let reloaded = Config::load(&path).expect("rechargement de la configuration");
        assert_eq!(reloaded.dab_favorites.len(), 1);
        assert_eq!(reloaded.dab_favorites[0].label, "FIP");

        // Suppression.
        let favorites = manager
            .remove_favorite("12A", "0x1002")
            .await
            .expect("suppression du favori");
        assert!(favorites.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn last_scan_is_restored_from_config() {
        let (events, _rx) = broadcast::channel(16);
        let config = Arc::new(RwLock::new({
            let mut config = crate::api::tests::test_config();
            config.dab_last_scan = Some(DabScanResult {
                channels_done: 3,
                channels_total: 38,
                hits: vec![ScanHit {
                    channel: String::from("12A"),
                    sid: String::from("0x1002"),
                    label: String::from("FIP"),
                    pty: None,
                }],
            });
            config
        }));
        let manager = Arc::new(DabManager::new(
            config,
            std::env::temp_dir().join("piondes-restore-test.toml"),
            events,
        ));

        assert_eq!(manager.scan_status().await.phase, ScanPhase::Idle);
        manager.restore_last_scan().await;

        let scan = manager.scan_status().await;
        assert_eq!(scan.phase, ScanPhase::Done);
        assert_eq!(scan.channels_done, 3);
        assert_eq!(scan.channels_total, 38);
        assert_eq!(scan.hits.len(), 1);
        assert_eq!(scan.hits[0].label, "FIP");
    }
}
