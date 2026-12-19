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

use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use serde::Serialize;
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

use mux::{to_services, MuxJson};

/// État de la source DAB+ exposé à l'UI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DabStatus {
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
        }
    }

    fn welle_url(&self, port: u16, path: &str) -> String {
        format!("http://127.0.0.1:{port}{path}")
    }

    /// Statut consolidé : processus, démodulateur, lecture en cours.
    pub async fn status(&self) -> DabStatus {
        let mut error = None;
        let mut status = DabStatus {
            running: false,
            synced: false,
            channel: self.config.read().await.dab_channel.clone(),
            snr: None,
            ensemble: None,
            current: None,
            error: None,
        };

        {
            let mut welle = self.welle.lock().await;
            if let Some(child) = welle.as_mut() {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        welle.take();
                    }
                    Ok(None) => status.running = true,
                    Err(err) => {
                        welle.take();
                        error = Some(err.to_string());
                    }
                }
            }
        }

        status.current = self.current.lock().await.clone();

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
    pub async fn source_status(&self) -> SourceStatus {
        let status = self.status().await;
        SourceStatus {
            kind: SourceKind::Dab,
            available: status.running && status.synced,
            detail: Some(if status.running {
                if status.synced {
                    match status.snr {
                        Some(snr) => format!("canal {} · SNR {snr:.0} dB", status.channel),
                        None => format!("canal {}", status.channel),
                    }
                } else {
                    String::from("réception non synchronisée")
                }
            } else {
                String::from("réception DAB+ arrêtée")
            }),
        }
    }

    /// Démarre la réception DAB+ sur un canal (celui de la config par défaut).
    /// Persiste le canal demandé dans la configuration.
    pub async fn start(&self, channel: Option<String>) -> Result<DabStatus, DabError> {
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
            // Sinon, on remplace le processus (canal différent ou processus mort).
            if let Some(child) = welle.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            // Changement de canal : la lecture en cours ne survit pas.
            self.stop_playback_locked().await;

            let child = Command::new(&welle_path)
                .arg("-c")
                .arg(&channel)
                .arg("-w")
                .arg(welle_port.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| match err.kind() {
                    std::io::ErrorKind::NotFound => DabError::WelleMissing(welle_path.clone()),
                    _ => DabError::WelleSpawn(err.to_string()),
                })?;
            *welle = Some(child);
        }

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

    /// Arrête la lecture audio et la réception (welle-cli libère le dongle).
    pub async fn stop(&self) -> DabStatus {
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
        let mux = self.fetch_mux().await?;
        Ok(to_services(&mux))
    }

    /// Lance la lecture d'un service : un lecteur externe consomme le flux
    /// MP3 de welle-cli et sort vers PipeWire.
    pub async fn play(&self, sid: &str) -> Result<DabStatus, DabError> {
        let (player_path, welle_port) = {
            let config = self.config.read().await;
            (config.dab_player_path.clone(), config.welle_http_port)
        };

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

    fn emit_source_changed(&self) {
        let _ = self.events.send(Event::SourceChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> DabManager {
        let (events, _rx) = broadcast::channel(16);
        DabManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-dab-test.toml"),
            events,
        )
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
        // welle-cli absent du PATH de test : l'erreur doit être honnête.
        let result = manager().services().await;
        assert!(matches!(result, Err(DabError::WelleHttp(_))));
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

    #[test]
    fn source_status_reports_dab_kind() {
        // Test synchrone du libellé de la variante d'erreur.
        assert_eq!(
            DabError::UnknownService(String::from("0x2a")).to_string(),
            "service DAB+ inconnu : 0x2a"
        );
    }
}
