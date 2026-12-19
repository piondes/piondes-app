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
    #[error("PipeWire/pactl indisponible : {0}")]
    Pactl(String),
    #[error("impossible de sauvegarder la configuration : {0}")]
    Persist(String),
}

/// Nom du sink virtuel qui reçoit les sources locales en mode partage.
const SINK_NAME: &str = "piondes_multiroom";

/// État du mode « partage » (sources locales poussées au snapserver).
#[derive(Debug, Clone, Serialize)]
pub struct ShareStatus {
    /// Partage configuré (persisté).
    pub enabled: bool,
    /// Sink virtuel et pompe PCM actifs.
    pub running: bool,
    /// Connecté à la source TCP du snapserver.
    pub connected: bool,
    /// Port de la source TCP du snapserver.
    pub port: u16,
    /// Dernier évènement informatif.
    pub detail: Option<String>,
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
    /// Mode partage (sources locales -> snapserver).
    pub sharing: ShareStatus,
}

/// État observé du processus.
#[derive(Default)]
struct MultiroomState {
    child: Option<Child>,
    connected: bool,
    detail: Option<String>,
    // Mode partage
    share_module: Option<String>,
    share_prev_sink: Option<String>,
    parec: Option<Child>,
    share_connected: bool,
    share_detail: Option<String>,
}

pub struct MultiroomManager {
    config: Arc<RwLock<Config>>,
    config_path: std::path::PathBuf,
    events: broadcast::Sender<Event>,
    state: Mutex<MultiroomState>,
    /// Sérialise les (re)démarrages (même principe que Soloist).
    starting: Mutex<()>,
    /// Tâche pompe PCM (parec -> TCP snapserver), à arrêter au partage off.
    pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl MultiroomManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: std::path::PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            config_path,
            events,
            state: Mutex::new(MultiroomState::default()),
            starting: Mutex::new(()),
            pump: Mutex::new(None),
        })
    }

    /// État complet.
    pub async fn status(&self) -> MultiroomStatus {
        let (running, connected, detail, sharing) = {
            let mut state = self.state.lock().await;
            let share_running = self.parec_alive(&mut state).await;
            let (enabled, share_port) = {
                let config = self.config.read().await;
                (config.multiroom_sharing, config.snapserver_share_port)
            };
            let sharing = ShareStatus {
                enabled,
                running: share_running,
                connected: state.share_connected,
                port: share_port,
                detail: state.share_detail.clone(),
            };
            (
                self.child_alive(&mut state).await,
                state.connected,
                state.detail.clone(),
                sharing,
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
            sharing,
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

        let (host, port, latency, path, player) = {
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
                config.snapclient_player.trim().to_string(),
            )
        };
        // Cible matérielle : le multiroom doit toujours sortir sur le DAC.
        // Jamais sur le sink virtuel du mode partage (l'audio multiroom y
        // serait re-capturé et rebouclerait vers le snapserver), et jamais
        // en « follow default » qui suivrait le sink virtuel.
        let target = {
            let state = self.state.lock().await;
            state.share_prev_sink.clone()
        };
        let target = match target {
            Some(target) => Some(target),
            None => match pactl(&["get-default-sink"]).await {
                // Partage actif : le défaut EST le sink virtuel.
                Ok(current) if current != SINK_NAME => Some(current),
                _ => None,
            },
        };

        let mut command = Command::new(&path);
        command.arg(format!("tcp://{host}:{port}"));
        // Logs forcés sur stderr : sans TTY, snapclient ne loggue rien et
        // l'état de connexion serait invisible.
        command.arg("--logsink").arg("stderr");
        if !player.is_empty() {
            command.arg("--player").arg(&player);
        }
        if latency > 0 {
            command.arg("--latency").arg(latency.to_string());
        }
        if let Some(target) = &target {
            command.env("PIPEWIRE_PROPS", format!("target.object={target}"));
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

    // --- Mode « partage » : sources locales -> snapserver ---

    /// Active ou désactive le partage des sources locales, et persiste le
    /// réglage (autostart au boot suivant).
    pub async fn set_sharing(
        self: &Arc<Self>,
        enabled: bool,
    ) -> Result<MultiroomStatus, MultiroomError> {
        if enabled {
            self.enable_sharing().await?;
            let mut config = self.config.write().await;
            config.multiroom_sharing = true;
            if let Err(err) = config.save(&self.config_path) {
                return Err(MultiroomError::Persist(err.to_string()));
            }
        } else {
            self.disable_sharing().await;
            let mut config = self.config.write().await;
            config.multiroom_sharing = false;
            if let Err(err) = config.save(&self.config_path) {
                return Err(MultiroomError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Partage actif : sink virtuel par défaut + monitor poussé en PCM
    /// (48 kHz, s16, stéréo) vers la source TCP du snapserver.
    async fn enable_sharing(self: &Arc<Self>) -> Result<(), MultiroomError> {
        let (host, port) = {
            let config = self.config.read().await;
            let host = config
                .snapserver_host
                .clone()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
                .ok_or(MultiroomError::NoHost)?;
            (host, config.snapserver_share_port)
        };
        {
            let mut state = self.state.lock().await;
            if self.parec_alive(&mut state).await {
                return Ok(()); // déjà actif
            }
        }

        // 0. Restes d'un crash précédent : le sink virtuel survivant est
        //    déchargé (PipeWire re-sélectionne automatiquement un sink par
        //    défaut matériel quand il disparaît).
        self.unload_leftover_sink().await;

        // 1. Sink virtuel « multiroom » : il devient le sink par défaut,
        //    toutes les sources locales y sont routées.
        let previous = match pactl(&["get-default-sink"]).await {
            Ok(current) if current != SINK_NAME => Some(current),
            _ => None,
        };
        let module = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={SINK_NAME}"),
            "sink_properties=node.description=PiOndes Multiroom",
        ])
        .await?;
        pactl(&["set-default-sink", SINK_NAME]).await?;

        // 2. Capture du monitor, PCM brut 48000 Hz s16 stéréo (le
        //    snapserver doit déclarer sampleformat=48000:16:2, codec=pcm).
        let mut parec = tokio::process::Command::new("parec")
            .arg("-d")
            .arg(format!("{SINK_NAME}.monitor"))
            .arg("--rate=48000")
            .arg("--format=s16le")
            .arg("--channels=2")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| MultiroomError::Spawn(format!("parec : {err}")))?;
        let stdout = parec
            .stdout
            .take()
            .ok_or_else(|| MultiroomError::Spawn(String::from("sortie parec inaccessible")))?;

        {
            let mut state = self.state.lock().await;
            state.share_module = Some(module);
            state.share_prev_sink = previous;
            state.parec = Some(parec);
            state.share_connected = false;
            state.share_detail = Some(format!("PCM poussé vers {host}:{port}"));
        }

        // 3. Pompe : connecte la source TCP du snapserver, retransmet le
        //    monitor, se reconnecte en cas de coupure (fin = parec mort).
        let manager = Arc::clone(self);
        let pump_host = host.clone();
        let handle = tokio::spawn(async move {
            manager.share_pump(stdout, &pump_host, port).await;
        });
        *self.pump.lock().await = Some(handle);

        // Le snapclient suit le sink par défaut : s'il tourne, on le
        // redémarre pour le re-cibler sur le DAC (sinon l'audio multiroom
        // tomberait dans le sink virtuel et rebouclerait vers le snapserver).
        let client_running = {
            let mut state = self.state.lock().await;
            self.child_alive(&mut state).await
        };
        if client_running {
            tracing::info!("snapclient redémarré : sortie ciblée sur le DAC");
            if let Err(err) = self.start().await {
                tracing::warn!(error = %err, "redémarrage du snapclient impossible");
            }
        }

        tracing::info!(host = %host, port, "mode partage : sources locales poussées au snapserver");
        let _ = self.events.send(Event::SourceChanged);
        Ok(())
    }

    /// Coupe le partage : pompe, sink virtuel, sink par défaut restauré.
    pub async fn disable_sharing(&self) {
        if let Some(handle) = self.pump.lock().await.take() {
            handle.abort();
        }
        let (module, previous) = {
            let mut state = self.state.lock().await;
            if let Some(mut child) = state.parec.take() {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            state.share_connected = false;
            state.share_detail = None;
            (state.share_module.take(), state.share_prev_sink.take())
        };
        if let Some(previous) = previous {
            let _ = pactl(&["set-default-sink", &previous]).await;
        }
        if let Some(module) = module {
            // Le sink disparaît avec son module : PipeWire re-sélectionne
            // automatiquement un sink matériel par défaut.
            let _ = pactl(&["unload-module", &module]).await;
        }
        tracing::info!("mode partage : sources locales de retour en local");
        let _ = self.events.send(Event::SourceChanged);
    }

    /// Décharge un éventuel sink virtuel « multiroom » resté d'une
    /// exécution précédente (crash, arrêt brutal).
    async fn unload_leftover_sink(&self) {
        let Ok(modules) = pactl(&["list", "short", "modules"]).await else {
            return;
        };
        for line in modules.lines() {
            let mut columns = line.split('\t');
            let (Some(index), Some(argument)) = (columns.next(), line.split('\t').nth(2)) else {
                continue;
            };
            if argument.contains(SINK_NAME) {
                let _ = pactl(&["unload-module", index]).await;
                tracing::info!("sink virtuel « {SINK_NAME} » résiduel déchargé");
            }
        }
    }

    /// Relais monitor -> source TCP du snapserver, avec reconnexion.
    async fn share_pump(
        self: &Arc<Self>,
        mut stdout: tokio::process::ChildStdout,
        host: &str,
        port: u16,
    ) {
        loop {
            match tokio::net::TcpStream::connect((host, port)).await {
                Ok(mut socket) => {
                    self.set_share_connected(true, &format!("PCM poussé vers {host}:{port}"))
                        .await;
                    // Fin (Ok(0)) = parec est mort : le monitor n'existe plus.
                    let result = tokio::io::copy(&mut stdout, &mut socket).await;
                    self.set_share_connected(false, &format!("connexion à {host}:{port} perdue"))
                        .await;
                    if matches!(result, Ok(0)) {
                        self.mark_share_stopped("parec s'est arrêté").await;
                        return;
                    }
                }
                Err(err) => {
                    self.set_share_connected(
                        false,
                        &format!("source TCP {host}:{port} injoignable ({err})"),
                    )
                    .await;
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }

    async fn set_share_connected(&self, connected: bool, detail: &str) {
        {
            let mut state = self.state.lock().await;
            state.share_connected = connected;
            state.share_detail = Some(detail.to_string());
        }
        let _ = self.events.send(Event::SourceChanged);
    }

    async fn mark_share_stopped(&self, detail: &str) {
        {
            let mut state = self.state.lock().await;
            state.share_connected = false;
            state.share_detail = Some(detail.to_string());
        }
        let _ = self.events.send(Event::SourceChanged);
    }

    /// parec vit-il encore ? Nettoie la référence s'il est mort.
    async fn parec_alive(&self, state: &mut MultiroomState) -> bool {
        match state.parec.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) | Err(_) => {
                    state.parec.take();
                    state.share_connected = false;
                    false
                }
            },
            None => false,
        }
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

/// Exécute pactl et retourne sa sortie standard trimée.
async fn pactl(args: &[&str]) -> Result<String, MultiroomError> {
    let output = tokio::process::Command::new("pactl")
        .args(args)
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|err| MultiroomError::Pactl(format!("pactl : {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(MultiroomError::Pactl(stderr.trim().to_string()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> Arc<MultiroomManager> {
        let (events, _rx) = broadcast::channel(16);
        MultiroomManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-multiroom-test.toml"),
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
