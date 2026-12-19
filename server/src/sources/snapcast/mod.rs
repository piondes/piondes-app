//! Multiroom Snapcast, mode « client » : le Pi rejoint un snapserver
//! existant — l'audio du multiroom sort sur le DAC du Pi.
//!
//! Le backend gère le processus `snapclient` (chemin configurable) qui se
//! connecte au snapserver distant (`tcp://<hôte>:<port>`). L'état réel est
//! observé depuis ses logs : « Connected to » / « Failed to connect ».
//!
//! Le mode « serveur local » lance un snapserver sur le Pi lui-même : sa
//! configuration est générée (source TCP `mode=server` sur le port de
//! partage, flux sur le port snapserver) et les autres pièces de la maison
//! s'y raccordent avec leur propre snapclient. Combiné au mode « partage »,
//! le Pi diffuse ses sources locales vers tout le multiroom.
//!
//! Le multiroom n'est pas exclusif : il peut jouer en parallèle des
//! sources locales (l'audio est mixé par PipeWire).

use std::{path::PathBuf, process::Stdio, sync::Arc};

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
    #[error("snapserver introuvable : {0} (installé par le script d'installation ?)")]
    MissingServer(String),
    #[error("impossible de lancer snapclient : {0}")]
    Spawn(String),
    #[error("impossible de lancer snapserver : {0}")]
    SpawnServer(String),
    #[error("génération de la configuration snapserver impossible : {0}")]
    ServerConfig(String),
    #[error("PipeWire/pactl indisponible : {0}")]
    Pactl(String),
}

/// Nom du sink virtuel qui reçoit les sources locales en mode partage.
const SINK_NAME: &str = "piondes_multiroom";

/// État du snapserver local lancé par piondes.
#[derive(Debug, Clone, Serialize)]
pub struct ServerStatus {
    /// Le processus snapserver vit.
    pub running: bool,
    /// Dernier évènement informatif (ex. écoute, erreur).
    pub detail: Option<String>,
}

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
    /// Snapserver local lancé par piondes (mode « serveur »).
    pub server: ServerStatus,
    /// Mode partage (sources locales -> snapserver).
    pub sharing: ShareStatus,
}

/// État observé du processus.
#[derive(Default)]
struct MultiroomState {
    child: Option<Child>,
    connected: bool,
    detail: Option<String>,
    // Serveur local
    server_child: Option<Child>,
    server_detail: Option<String>,
    // Mode partage
    share_module: Option<String>,
    share_prev_sink: Option<String>,
    parec: Option<Child>,
    share_connected: bool,
    share_detail: Option<String>,
}

pub struct MultiroomManager {
    config: Arc<RwLock<Config>>,
    /// Chemin du fichier de configuration piondes : la configuration
    /// générée du snapserver est écrite à côté.
    config_path: PathBuf,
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
        config_path: PathBuf,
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
        let (running, connected, detail, server, sharing) = {
            let mut state = self.state.lock().await;
            let share_running = self.parec_alive(&mut state).await;
            let share_port = self.config.read().await.snapserver_share_port;
            let sharing = ShareStatus {
                enabled: share_running,
                running: share_running,
                connected: state.share_connected,
                port: share_port,
                detail: state.share_detail.clone(),
            };
            let server = ServerStatus {
                running: self.server_alive(&mut state).await,
                detail: state.server_detail.clone(),
            };
            (
                self.child_alive(&mut state).await,
                state.connected,
                state.detail.clone(),
                server,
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
            server,
            sharing,
        }
    }

    /// Statut condensé pour la liste générale des sources.
    /// « Disponible » signifie : au moins un binaire snapcast installé
    /// (client ou serveur) — le mode correspondant est utilisable même
    /// arrêté ; le détail porte l'état de connexion.
    pub async fn source_status(&self) -> SourceStatus {
        let status = self.status().await;
        let (client_path, server_path) = {
            let config = self.config.read().await;
            (
                config.snapclient_path.clone(),
                config.snapserver_path.clone(),
            )
        };
        let client_ok = crate::sources::binary_available(&client_path);
        let server_ok = crate::sources::binary_available(&server_path);
        if !client_ok && !server_ok {
            return SourceStatus::coded(
                SourceKind::Multiroom,
                false,
                format!("snapclient et snapserver introuvables ({client_path}, {server_path})"),
                "multiroom_missing",
                &[("client", client_path), ("server", server_path)],
            );
        }
        if !status.running {
            return match &status.host {
                Some(host) => SourceStatus::coded(
                    SourceKind::Multiroom,
                    true,
                    format!("non démarré (snapserver {host})"),
                    "multiroom_not_started",
                    &[("host", host.clone())],
                ),
                None => SourceStatus::coded(
                    SourceKind::Multiroom,
                    true,
                    String::from("aucun snapserver configuré"),
                    "multiroom_no_server",
                    &[],
                ),
            };
        }
        if status.connected {
            return SourceStatus::coded(
                SourceKind::Multiroom,
                true,
                format!("connecté à {}", status.host.as_deref().unwrap_or("?")),
                "multiroom_connected",
                &[("host", status.host.clone().unwrap_or_default())],
            );
        }
        SourceStatus::coded(
            SourceKind::Multiroom,
            true,
            format!(
                "connexion à {} en cours d'échec, le client réessaie",
                status.host.as_deref().unwrap_or("?")
            ),
            "multiroom_failing",
            &[("host", status.host.clone().unwrap_or_default())],
        )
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

    // --- Mode « serveur local » : snapserver lancé par piondes ---

    /// Lance le snapserver local. Un POST redémarre avec les réglages
    /// courants (ports), comme pour le client.
    pub async fn start_server(self: &Arc<Self>) -> Result<MultiroomStatus, MultiroomError> {
        let _guard = self.starting.lock().await;
        self.stop_server().await;

        let (path, stream_port, share_port) = {
            let config = self.config.read().await;
            (
                config.snapserver_path.trim().to_string(),
                config.snapserver_port,
                config.snapserver_share_port,
            )
        };

        // Configuration générée à côté de celle de piondes : source TCP
        // « server » (le mode partage s'y branche) + flux pour les
        // snapclients des autres pièces de la maison.
        let conf_path = self.config_path.with_file_name("snapserver.conf");
        let conf = format!(
            "[server]\n\
             [tcp-streaming]\n\
             bind_to_address = 0.0.0.0\n\
             port = {stream_port}\n\
             [tcp-control]\n\
             [stream]\n\
             stream = tcp://0.0.0.0:{share_port}?name=PiOndes&mode=server&sampleformat=48000:16:2&codec=pcm\n\
             [http]\n\
             doc_root = /usr/share/snapserver/snapweb\n"
        );
        std::fs::write(&conf_path, conf).map_err(|err| {
            MultiroomError::ServerConfig(format!("{} : {err}", conf_path.display()))
        })?;

        let mut command = Command::new(&path);
        command.arg("-c").arg(&conf_path);
        // snapserver loggue sur sa sortie standard (pas d'option logsink).
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let child = command.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => MultiroomError::MissingServer(path.clone()),
            _ => MultiroomError::SpawnServer(err.to_string()),
        })?;
        let mut child = child;
        let stdout = child.stdout.take();

        {
            let mut state = self.state.lock().await;
            state.server_child = Some(child);
            state.server_detail = Some(format!(
                "démarrage : flux {stream_port}, source TCP {share_port}"
            ));
        }
        tracing::info!(stream_port, share_port, "snapserver local lancé");

        if let Some(stdout) = stdout {
            // Consomme les logs (sinon le processus se bloquerait sur le
            // tuyau plein) et maintient l'état « en écoute » / erreurs.
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                manager.watch_server_logs(stdout).await;
            });
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Arrête le snapserver local.
    pub async fn stop_server(&self) -> MultiroomStatus {
        {
            let mut state = self.state.lock().await;
            if let Some(mut child) = state.server_child.take() {
                let _ = child.start_kill();
                let _ = child.wait().await;
                tracing::info!("snapserver local arrêté");
            }
            state.server_detail = None;
        }
        let _ = self.events.send(Event::SourceChanged);
        self.status().await
    }

    /// Consomme les logs du snapserver local : « acceptor » = écoute
    /// effective, « [Error] » = dernière erreur visible dans l'IHM.
    async fn watch_server_logs(&self, stdout: tokio::process::ChildStdout) {
        let mut reader = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            let detail = if line.contains("Creating TCP stream acceptor") {
                let port = line.rsplit("port: ").next().map(|p| p.trim().to_string());
                port.map(|p| format!("en écoute, flux sur le port {p}"))
            } else if line.contains("[Error]") {
                line.split_once("] ").map(|(_, rest)| rest.to_string())
            } else {
                None
            };
            if let Some(detail) = detail {
                let mut state = self.state.lock().await;
                state.server_detail = Some(detail);
                drop(state);
                let _ = self.events.send(Event::SourceChanged);
            }
        }
    }

    // --- Mode « partage » : sources locales -> snapserver ---

    /// Active ou désactive le partage des sources locales. État purement
    /// runtime : rien ne se relance tout seul au démarrage du serveur,
    /// c'est l'IHM qui pilote.
    pub async fn set_sharing(
        self: &Arc<Self>,
        enabled: bool,
    ) -> Result<MultiroomStatus, MultiroomError> {
        if enabled {
            self.enable_sharing().await?;
        } else {
            self.disable_sharing().await;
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
                .filter(|h| !h.is_empty());
            (host, config.snapserver_share_port)
        };
        let host = match host {
            Some(host) => host,
            // Serveur local actif : le partage s'y branche par défaut.
            None => {
                let mut state = self.state.lock().await;
                if self.server_alive(&mut state).await {
                    String::from("127.0.0.1")
                } else {
                    return Err(MultiroomError::NoHost);
                }
            }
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

    /// Le snapserver local vit-il encore ? Nettoie la référence s'il est
    /// mort (ex. port déjà occupé par un snapserver système).
    async fn server_alive(&self, state: &mut MultiroomState) -> bool {
        match state.server_child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) | Err(_) => {
                    state.server_child.take();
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
            std::env::temp_dir().join("piondes-snapcast-test.toml"),
            events,
        )
    }

    #[tokio::test]
    async fn status_stopped_without_host() {
        let status = manager().status().await;
        assert!(!status.running);
        assert!(!status.connected);
        assert!(status.host.is_none());
        assert!(!status.server.running);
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

    #[tokio::test]
    async fn start_server_with_missing_binary_is_rejected() {
        let manager = manager();
        {
            let mut config = manager.config.write().await;
            config.snapserver_path = String::from("/chemin/inexistant/snapserver");
        }
        let result = manager.start_server().await;
        assert!(matches!(result, Err(MultiroomError::MissingServer(_))));
        // L'état reste propre après l'échec.
        assert!(!manager.status().await.server.running);
    }

    #[tokio::test]
    async fn start_server_generates_config() {
        let manager = manager();
        let result = manager.start_server().await;
        if let Err(err) = &result {
            // Machine de test sans snapserver : seul l'échec de spawn est
            // acceptable, pas un problème de génération de configuration.
            assert!(matches!(
                err,
                MultiroomError::MissingServer(_) | MultiroomError::SpawnServer(_)
            ));
        }
        let conf_path = manager.config_path.with_file_name("snapserver.conf");
        let content = std::fs::read_to_string(&conf_path).expect("configuration générée");
        assert!(content.contains("[tcp-streaming]"));
        assert!(content.contains("port = 1704"));
        assert!(content.contains("mode=server"));
        let _ = manager.stop_server().await;
        let _ = std::fs::remove_file(&conf_path);
    }
}
