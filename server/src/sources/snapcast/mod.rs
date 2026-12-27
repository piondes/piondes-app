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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MultiroomAutostart {
    /// Pas de démarrage automatique : l'IHM pilote (défaut).
    #[default]
    Off,
    /// Au lancement de piondes, rejoint le snapserver configuré.
    Host,
    /// Au lancement de piondes, cherche un snapserver sur le réseau
    /// (mDNS, service « _snapcast._tcp ») et le rejoint dès qu'il paraît.
    Mdns,
}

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
pub const SINK_NAME: &str = "piondes_multiroom";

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
    /// Le snapserver diffuse : le client reçoit un flux audio.
    pub receiving: bool,
    /// Recherche mDNS d'un snapserver en cours (mode « mdns »).
    pub discovery: bool,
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
    // Flux reçu du snapserver (battement « No chunks available »).
    receiving: bool,
    // Recherche mDNS en cours (annulée par un lancement manuel).
    discovery: bool,
    // Hôte effectivement rejoint (configuré ou découvert en mDNS).
    joined_host: Option<String>,
    // Port effectivement rejoint (découvert en mDNS le cas échéant).
    joined_port: Option<u16>,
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
    /// Appelé quand un flux arrive du snapserver : l'exclusivité des
    /// sources coupe les autres flux (câblé dans main.rs).
    stream_started_hook: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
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
            stream_started_hook: RwLock::new(None),
        })
    }

    /// Hook « un flux arrive du snapserver » : câblé dans main.rs pour
    /// couper les autres sources (même principe que Spotify/Bluetooth).
    pub async fn set_stream_started_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.stream_started_hook.write().await = Some(hook);
    }

    /// État complet.
    pub async fn status(&self) -> MultiroomStatus {
        let (
            running,
            connected,
            detail,
            receiving,
            discovery,
            joined_host,
            joined_port,
            server,
            sharing,
        ) = {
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
                state.receiving,
                state.discovery,
                state.joined_host.clone(),
                state.joined_port,
                server,
                sharing,
            )
        };
        let config = self.config.read().await;
        MultiroomStatus {
            running,
            connected,
            host: joined_host.or_else(|| {
                config
                    .snapserver_host
                    .clone()
                    .map(|h| h.trim().to_string())
                    .filter(|h| !h.is_empty())
            }),
            port: joined_port.unwrap_or(config.snapserver_port),
            latency: config.snapclient_latency,
            detail,
            receiving,
            discovery,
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
        if status.discovery && !status.running {
            return SourceStatus::coded(
                SourceKind::Multiroom,
                true,
                String::from("recherche d'un snapserver sur le réseau (mDNS)…"),
                "multiroom_searching",
                &[],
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
        if status.receiving {
            return SourceStatus::coded(
                SourceKind::Multiroom,
                true,
                String::from("reçoit un flux du snapserver"),
                "multiroom_receiving",
                &[("host", status.host.clone().unwrap_or_default())],
            );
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
        let (host, port) = {
            let config = self.config.read().await;
            let host = config
                .snapserver_host
                .clone()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
                .ok_or(MultiroomError::NoHost)?;
            (host, config.snapserver_port)
        };
        self.join_host(host, port).await
    }

    /// Rejoint un snapserver précis (hôte configuré ou découvert en mDNS).
    async fn join_host(
        self: &Arc<Self>,
        host: String,
        port: u16,
    ) -> Result<MultiroomStatus, MultiroomError> {
        let _guard = self.starting.lock().await;
        // Un POST redémarre avec les réglages courants.
        self.stop().await;

        let (latency, path) = {
            let config = self.config.read().await;
            (config.snapclient_latency, config.snapclient_path.clone())
        };
        // Cible matérielle : le multiroom doit toujours sortir sur le
        // DAC — jamais sur un sink virtuel (partage ou DSP, cf.
        // `hardware_sink`) et jamais le marqueur « @DEFAULT_SINK@ » que
        // pactl renvoie juste après un restart PipeWire.
        let previous = {
            let state = self.state.lock().await;
            state.share_prev_sink.clone()
        };
        // Le watcher relance le client juste après un restart PipeWire
        // (activation du DSP…) : pactl peut ne pas répondre tout de
        // suite. Sans cible résolue, le flux suivrait le défaut — un
        // sink virtuel — on retente donc quelques secondes avant
        // d'abandonner.
        let mut target = hardware_sink(previous).await;
        if target.is_none() {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                target = hardware_sink(None).await;
                if target.is_some() || tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
        }

        let mut command = Command::new(&path);
        command.arg(format!("tcp://{host}:{port}"));
        // Logs forcés sur stderr : sans TTY, snapclient ne loggue rien et
        // l'état de connexion serait invisible.
        command.arg("--logsink").arg("stderr");
        // Toujours le lecteur PipeWire : c'est le seul où le ciblage
        // `PIPEWIRE_PROPS=target.object` vers le DAC agit, le seul que
        // le DSP peut traiter, et le seul qui ne reboucle pas sur le
        // sink virtuel en mode partage (le lecteur alsa contourne
        // PipeWire, « pulse » n'existe même pas dans le build
        // with-pipewire déployé par le playbook). Full PipeWire, sans
        // option — le réglage snapclient_player est retiré (une valeur
        // héritée dans config.toml est ignorée comme champ inconnu).
        command.arg("--player").arg("pipewire");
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

        {
            let mut state = self.state.lock().await;
            state.child = Some(child);
            state.connected = false;
            state.receiving = false;
            // Un lancement manuel annule une recherche mDNS en cours.
            state.discovery = false;
            state.joined_host = Some(host.clone());
            state.joined_port = Some(port);
            state.detail = Some(format!("connexion à {host}:{port} en cours"));
        }
        tracing::info!(host = %host, port, "snapclient lancé : rejoint le multiroom");

        if let Some(stderr) = stderr {
            // Tâche détachée : vit aussi longtemps que le processus et
            // maintient l'état de connexion + la détection de flux.
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                manager.watch_logs(stderr).await;
            });
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Démarrage automatique selon la configuration : appelé au lancement
    /// du serveur. « host » rejoint le snapserver configuré, « mdns »
    /// cherche un snapserver sur le réseau jusqu'à en trouver un.
    pub async fn autostart(self: &Arc<Self>) {
        let mode = self.config.read().await.multiroom_autostart;
        match mode {
            MultiroomAutostart::Off => {}
            MultiroomAutostart::Host => {
                tracing::info!("démarrage automatique du multiroom (hôte configuré)");
                if let Err(err) = self.start().await {
                    tracing::warn!(error = %err, "démarrage automatique du multiroom impossible");
                }
            }
            MultiroomAutostart::Mdns => {
                tracing::info!("démarrage automatique du multiroom (recherche mDNS)");
                self.start_mdns().await;
            }
        }
    }

    /// Cherche un snapserver sur le réseau (mDNS « _snapcast._tcp ») et
    /// le rejoint dès qu'il apparaît. La recherche persiste jusqu'à
    /// trouver un serveur — ou jusqu'à ce qu'un lancement manuel prenne
    /// la main (drapeau « discovery » retiré).
    pub async fn start_mdns(self: &Arc<Self>) {
        {
            let mut state = self.state.lock().await;
            state.discovery = true;
            state.detail = Some(String::from(
                "recherche d'un snapserver sur le réseau (mDNS)…",
            ));
        }
        let _ = self.events.send(Event::SourceChanged);
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let found = tokio::task::spawn_blocking(discover_snapserver)
                    .await
                    .unwrap_or(None);
                let searching = {
                    let state = manager.state.lock().await;
                    state.discovery
                };
                if !searching {
                    // Un lancement manuel a pris la main : la recherche
                    // s'arrête là.
                    return;
                }
                match found {
                    Some((host, port)) => {
                        tracing::info!(host = %host, port, "snapserver découvert sur le réseau");
                        {
                            let mut state = manager.state.lock().await;
                            state.discovery = false;
                        }
                        if let Err(err) = manager.join_host(host, port).await {
                            tracing::warn!(error = %err, "connexion au snapserver découvert impossible");
                        }
                        return;
                    }
                    None => {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    }
                }
            }
        });
    }

    /// Sink de sortie matériel (DAC) : la cible du volume global. En mode
    /// partage, le sink par défaut est le sink virtuel — le monitor de ce
    /// dernier capture AVANT l'application du volume, donc piloter le
    /// virtuel ne changerait ni le son local, ni le PCM envoyé aux
    /// pièces. Le slider vise ainsi toujours le DAC : chaque pièce règle
    /// son propre volume, le PCM reste à pleine échelle.
    pub async fn output_sink(&self) -> Option<String> {
        let previous = {
            let state = self.state.lock().await;
            state.share_prev_sink.clone()
        };
        hardware_sink(previous).await
    }

    /// Quitte le multiroom : arrête snapclient et toute recherche mDNS.
    pub async fn stop(&self) -> MultiroomStatus {
        {
            let mut state = self.state.lock().await;
            if let Some(mut child) = state.child.take() {
                let _ = child.start_kill();
                let _ = child.wait().await;
                tracing::info!("snapclient arrêté");
            }
            state.connected = false;
            state.receiving = false;
            // Un arrêt manuel annule aussi une recherche mDNS en cours.
            state.discovery = false;
            state.joined_host = None;
            state.joined_port = None;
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
    /// « Connected to » / « Failed to connect » / déconnexions, et la
    /// réception d'un flux.
    ///
    /// Détection de flux : connecté mais silencieux, snapclient émet
    /// « No chunks available » chaque seconde tant qu'aucun chunk
    /// n'arrive ; quand le serveur diffuse, ces lignes cessent. Un
    /// silence de plus de `IDLE_TICK_TIMEOUT` équivaut donc à « un flux
    /// est reçu » (front montant : le hook coupe les autres sources).
    async fn watch_logs(self: &Arc<Self>, stderr: tokio::process::ChildStderr) {
        const IDLE_TICK_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2600);
        let mut reader = BufReader::new(stderr).lines();
        loop {
            let line = tokio::time::timeout(IDLE_TICK_TIMEOUT, reader.next_line()).await;
            let line = match line {
                Ok(Ok(Some(line))) => line,
                Ok(Ok(None)) | Ok(Err(_)) => return, // fin du processus
                Err(_) => {
                    // Pas de ligne depuis IDLE_TICK_TIMEOUT : connecté, le
                    // flux circule (sinon « No chunks available » aurait
                    // été émis chaque seconde).
                    self.set_receiving(true).await;
                    continue;
                }
            };
            if line.contains("No chunks available") {
                // Battement d'inactivité : aucun flux en cours.
                self.set_receiving(false).await;
                continue;
            }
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
                // snapclient retente la connexion chaque seconde tant que le
                // serveur manque : ne notifier que les transitions réelles,
                // sinon un événement par seconde fait clignoter l'IHM.
                {
                    let mut state = self.state.lock().await;
                    if state.connected == connected {
                        continue;
                    }
                    state.connected = connected;
                    state.receiving = false;
                    state.detail = Some(
                        line.split_once(") ")
                            .map(|(_, rest)| rest.to_string())
                            .unwrap_or(line.clone()),
                    );
                }
                let _ = self.events.send(Event::SourceChanged);
            }
        }
    }

    /// Transitions du flux reçu : front montant = hook d'exclusivité
    /// (sauf si le partage est actif : le flux serait alors notre propre
    /// écho poussé au snapserver, et couper les sources tuerait la
    /// diffusion partagée).
    async fn set_receiving(self: &Arc<Self>, receiving: bool) {
        let hook = {
            let mut state = self.state.lock().await;
            if state.receiving == receiving {
                return;
            }
            state.receiving = receiving;
            let share_active = state.parec.is_some();
            let hook = if receiving && !share_active {
                self.stream_started_hook.read().await.clone()
            } else {
                None
            };
            hook
        };
        let _ = self.events.send(Event::SourceChanged);
        if receiving {
            tracing::info!("multiroom : un flux arrive du snapserver");
            if let Some(hook) = hook {
                hook();
            }
        } else {
            tracing::info!("multiroom : le flux du snapserver s'est arrêté");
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

/// Cherche un snapserver sur le réseau via mDNS (service « _snapcast._tcp »,
/// annoncé par tout snapserver via Avahi). Bloquant (~20 s max) : appelé
/// depuis un `spawn_blocking`. Retourne (adresse, port) du premier trouvé.
fn discover_snapserver() -> Option<(String, u16)> {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    use std::time::Duration;

    let daemon = ServiceDaemon::new().ok()?;
    let receiver = daemon
        .browse("_snapcast._tcp.local.")
        .inspect_err(
            |err| tracing::warn!(error = %err, "démarrage de la recherche mDNS impossible"),
        )
        .ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut found = None;
    while found.is_none() && std::time::Instant::now() < deadline {
        let timeout = deadline.saturating_duration_since(std::time::Instant::now());
        match receiver.recv_timeout(timeout) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                // Adresse IPv4 de préférence (snapclient la gère mieux).
                let address = info
                    .get_addresses()
                    .iter()
                    .find_map(|ip| match ip.to_ip_addr() {
                        std::net::IpAddr::V4(v4) => Some(v4.to_string()),
                        std::net::IpAddr::V6(_) => None,
                    })
                    .or_else(|| {
                        info.get_addresses()
                            .iter()
                            .next()
                            .map(|ip| ip.to_ip_addr().to_string())
                    });
                if let Some(address) = address {
                    tracing::info!(service = %info.get_fullname(), "service snapcast mDNS résolu");
                    found = Some((address, info.get_port()));
                }
            }
            Ok(_) => {}
            Err(_) => break, // délai dépassé ou canal fermé
        }
    }
    let _ = daemon.shutdown();
    found
}

/// Un sink « matériel » (DAC/HDMI/Bluetooth) : jamais un sink virtuel
/// piondes (partage ou DSP), et jamais le marqueur littéral
/// « @DEFAULT_SINK@ » que `pactl get-default-sink` peut renvoyer juste
/// après un redémarrage de PipeWire (avant qu'un défaut soit épinglé).
pub fn is_hardware_sink(name: &str) -> bool {
    name.starts_with("alsa_output") || name.starts_with("bluez_output")
}

/// Résout le sink matériel de sortie (DAC) : le mémorisé du mode partage
/// s'il est matériel, sinon le sink par défaut s'il est matériel, sinon
/// le premier sink matériel de la session. None si aucun trouvé — le
/// flux suivra alors le défaut (comportement PipeWire).
///
/// Le multiroom doit TOUJOURS sortir sur un sink matériel : le défaut
/// peut être un sink virtuel — `piondes_multiroom` en mode partage (le
/// PCM y serait re-capturé et rebouclerait vers le snapserver) ou
/// `piondes_dsp` quand l'égaliseur est actif (l'audio multiroom
/// repasserait dans la chaîne de filtrage, et en mode partage
/// rebouclerait aussi vers le snapserver).
pub(crate) async fn hardware_sink(previous: Option<String>) -> Option<String> {
    if let Some(previous) = previous {
        if is_hardware_sink(&previous) {
            return Some(previous);
        }
    }
    if let Ok(current) = pactl(&["get-default-sink"]).await {
        if is_hardware_sink(&current) {
            return Some(current);
        }
    }
    let sinks = pactl(&["list", "short", "sinks"]).await.ok()?;
    sinks
        .lines()
        .filter_map(|line| line.split('\t').nth(1))
        .find(|name| is_hardware_sink(name))
        .map(String::from)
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

    #[test]
    fn sinks_materiels_vs_virtuels() {
        assert!(is_hardware_sink(
            "alsa_output.platform-soc_sound.stereo-fallback"
        ));
        assert!(is_hardware_sink("bluez_output.00_11_22_33_44_55"));
        // Sinks virtuels piondes : jamais une cible multiroom.
        assert!(!is_hardware_sink("piondes_multiroom"));
        assert!(!is_hardware_sink("piondes_dsp"));
        // Marqueur littéral renvoyé par pactl juste après un restart.
        assert!(!is_hardware_sink("@DEFAULT_SINK@"));
        assert!(!is_hardware_sink(""));
        assert!(!is_hardware_sink("auto"));
    }
}
