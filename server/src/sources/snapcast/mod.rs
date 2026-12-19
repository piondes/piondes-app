//! Multiroom Snapcast, mode « client » : le Pi rejoint un snapserver
//! existant — l'audio du multiroom sort sur le DAC du Pi.
//!
//! Le backend gère le processus `snapclient` (chemin configurable) qui se
//! connecte au snapserver distant (`tcp://<hôte>:<port>`). L'état réel est
//! observé depuis ses logs : « Connected to » / « Failed to connect ».
//! Le mode « partage » (pousser les sources locales vers le snapserver)
//! reste à venir.
//!
//! Le multiroom n'est pas exclusif : il peut jouer en parallèle des
//! sources locales (l'audio est mixé par PipeWire).

use std::{process::Stdio, sync::Arc};

use serde::Serialize;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{broadcast, Mutex, RwLock},
};

use crate::{
    api::ws::Event,
    config::Config,
    sources::{SourceKind, SourceStatus},
};

#[derive(Debug, thiserror::Error)]
pub enum MultiroomError {
    #[error("aucun snapserver configuré : renseignez son adresse dans les réglages")]
    NoHost,
    #[error("snapclient introuvable : {0} (installé par le script d'installation ?)")]
    Missing(String),
    #[error("impossible de lancer snapclient : {0}")]
    Spawn(String),
}

/// État du multiroom, exposé par l'API.
#[derive(Debug, Clone, Serialize)]
pub struct MultiroomStatus {
    /// Le processus snapclient vit.
    pub running: bool,
    /// Connecté au snapserver (vu dans ses logs).
    pub connected: bool,
    /// Snapserver rejoint (ou à rejoindre).
    pub host: Option<String>,
    pub port: u16,
    /// Latence demandée au client (0 = défaut serveur).
    pub latency: u16,
    /// Dernier évènement de connexion informatif.
    pub detail: Option<String>,
}

/// État observé du processus.
#[derive(Default)]
struct MultiroomState {
    child: Option<Child>,
    connected: bool,
    detail: Option<String>,
}

pub struct MultiroomManager {
    config: Arc<RwLock<Config>>,
    events: broadcast::Sender<Event>,
    state: Mutex<MultiroomState>,
    /// Sérialise les (re)démarrages (même principe que Soloist).
    starting: Mutex<()>,
}

impl MultiroomManager {
    pub fn new(config: Arc<RwLock<Config>>, events: broadcast::Sender<Event>) -> Arc<Self> {
        Arc::new(Self {
            config,
            events,
            state: Mutex::new(MultiroomState::default()),
            starting: Mutex::new(()),
        })
    }

    /// État complet.
    pub async fn status(&self) -> MultiroomStatus {
        let (running, connected, detail) = {
            let mut state = self.state.lock().await;
            (
                self.child_alive(&mut state).await,
                state.connected,
                state.detail.clone(),
            )
        };
        let config = self.config.read().await;
        MultiroomStatus {
            running,
            connected,
            host: config
                .snapserver_host
                .clone()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty()),
            port: config.snapserver_port,
            latency: config.snapclient_latency,
            detail,
        }
    }

    /// Statut condensé pour la liste générale des sources.
    pub async fn source_status(&self) -> SourceStatus {
        let status = self.status().await;
        let detail = if !status.running {
            match &status.host {
                Some(host) => format!("non démarré (snapserver {host})"),
                None => String::from("aucun snapserver configuré"),
            }
        } else if status.connected {
            format!("connecté à {}", status.host.as_deref().unwrap_or("?"))
        } else {
            format!(
                "connexion à {} en cours d'échec, le client réessaie",
                status.host.as_deref().unwrap_or("?")
            )
        };
        SourceStatus {
            kind: SourceKind::Multiroom,
            available: status.running && status.connected,
            detail: Some(detail),
        }
    }

    /// Rejoint le snapserver configuré. Redémarre le client s'il tournait
    /// déjà : un POST applique les réglages courants.
    pub async fn start(self: &Arc<Self>) -> Result<MultiroomStatus, MultiroomError> {
        let _guard = self.starting.lock().await;
        // Un POST redémarre avec les réglages courants.
        self.stop().await;

        let (host, port, latency, path) = {
            let config = self.config.read().await;
            let host = config
                .snapserver_host
                .clone()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
                .ok_or(MultiroomError::NoHost)?;
            (
                host,
                config.snapserver_port,
                config.snapclient_latency,
                config.snapclient_path.clone(),
            )
        };

        let mut command = Command::new(&path);
        command.arg(format!("tcp://{host}:{port}"));
        // Logs forcés sur stderr : sans TTY, snapclient ne loggue rien et
        // l'état de connexion serait invisible.
        command.arg("--logsink").arg("stderr");
        if latency > 0 {
            command.arg("--latency").arg(latency.to_string());
        }
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        let child = command.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => MultiroomError::Missing(path.clone()),
            _ => MultiroomError::Spawn(err.to_string()),
        })?;
        let mut child = child;
        let stderr = child.stderr.take();

        let mut state = self.state.lock().await;
        state.child = Some(child);
        state.connected = false;
        state.detail = Some(format!("connexion à {host}:{port} en cours"));
        drop(state);
        tracing::info!(host = %host, port, "snapclient lancé : rejoint le multiroom");

        if let Some(stderr) = stderr {
            // Tâche détachée : vit aussi longtemps que le processus et
            // maintient l'état de connexion.
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                manager.watch_logs(stderr).await;
            });
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Quitte le multiroom : arrête snapclient.
    pub async fn stop(&self) -> MultiroomStatus {
        {
            let mut state = self.state.lock().await;
            if let Some(mut child) = state.child.take() {
                let _ = child.start_kill();
                let _ = child.wait().await;
                tracing::info!("snapclient arrêté");
            }
            state.connected = false;
            state.detail = None;
        }
        let _ = self.events.send(Event::SourceChanged);
        self.status().await
    }

    /// Consomme les logs de snapclient pour maintenir l'état réel :
    /// « Connected to » / « Failed to connect » / déconnexions.
    async fn watch_logs(&self, stderr: tokio::process::ChildStderr) {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            let connected = if line.contains("Connected to") {
                Some(true)
            } else if line.contains("Failed to connect")
                || line.to_lowercase().contains("connection closed")
            {
                Some(false)
            } else {
                None
            };
            if let Some(connected) = connected {
                let mut state = self.state.lock().await;
                state.connected = connected;
                state.detail = Some(
                    line.split_once(") ")
                        .map(|(_, rest)| rest.to_string())
                        .unwrap_or(line.clone()),
                );
                drop(state);
                let _ = self.events.send(Event::SourceChanged);
            }
        }
    }

    /// L'enfant vit-il encore ? Nettoie la référence s'il est mort.
    async fn child_alive(&self, state: &mut MultiroomState) -> bool {
        match state.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) | Err(_) => {
                    state.child.take();
                    state.connected = false;
                    false
                }
            },
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> Arc<MultiroomManager> {
        let (events, _rx) = broadcast::channel(16);
        MultiroomManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            events,
        )
    }

    #[tokio::test]
    async fn status_stopped_without_host() {
        let status = manager().status().await;
        assert!(!status.running);
        assert!(!status.connected);
        assert!(status.host.is_none());
    }

    #[tokio::test]
    async fn start_without_host_is_rejected() {
        let result = manager().start().await;
        assert!(matches!(result, Err(MultiroomError::NoHost)));
    }

    #[tokio::test]
    async fn start_with_missing_binary_is_rejected() {
        let manager = manager();
        {
            let mut config = manager.config.write().await;
            config.snapserver_host = Some(String::from("192.168.1.10"));
            config.snapclient_path = String::from("/chemin/inexistant/snapclient");
        }
        let result = manager.start().await;
        assert!(matches!(result, Err(MultiroomError::Missing(_))));
        // L'état reste propre après l'échec.
        assert!(!manager.status().await.running);
    }
}
