//! Source Cast : vibecast en sous-processus + joueur audio du pont.
//!
//! vibecast (MIT, Rust pur) est un récepteur Google Cast : il tient
//! CastV2 (TLS, authentification de device), les « apps » (YouTube…)
//! et l'annonce mDNS. Il ne joue pas : les joueurs s'enregistrent sur
//! son pont WebSocket et reçoivent les flux. piondes est ce joueur,
//! **audio-only** (aucun codec vidéo, aucune DRM) : chaque `load` est
//! décodé par mpv vers le sink PipeWire par défaut — le DSP et le
//! partage multiroom s'appliquent comme à toute source locale.
//!
//! L'authentification Cast exige un certificat de device Google que
//! vibecast ne contient pas : l'utilisateur fournit un `certs.json`
//! (bundle multi-fenêtres, cf. `plans/CAST_CERTS.md`) déposé dans le
//! répertoire de données de vibecast. Sans lui, le daemon démarre
//! mais refuse d'ouvrir le récepteur — le statut l'expose honnêtement.
//!
//! Architecture des tâches (une seule boucle `watch`, cf. main.rs) :
//! maintien du daemon (relance sur crash, arrêt si désactivé), puis
//! connexion du pont : enregistrement, réception des commandes,
//! rapport d'état chaque seconde (position réelle lue par l'IPC mpv).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::sync::{broadcast, watch, Mutex, RwLock};
use tokio_tungstenite::tungstenite::Message;
use utoipa::ToSchema;

use super::{binary_available, SourceKind, SourceStatus};
use crate::config::Config;

pub mod install;
use install::VibecastInstallError;
mod player;

use player::{choose_stream, CastPlayer, PlayerError};

/// Nom du joueur enregistré auprès du pont vibecast (l'appareil
/// annoncé mDNS porte le nom configuré + un suffixe vibecast).
const PLAYER_ID: &str = "piondes";

/// Relance automatique : délai initial et borne du backoff
/// exponentiel après crashs répétés du daemon.
const SPAWN_BACKOFF_MIN: Duration = Duration::from_secs(5);
const SPAWN_BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Durée de vie au-delà de laquelle un daemon mort est considéré
/// sain : le backoff repart au minimum.
const SPAWN_HEALTHY_LIFETIME: Duration = Duration::from_secs(30);

/// État du bundle de certificats, exposé par l'API.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CastCertsState {
    /// Le fichier certs.json existe dans le répertoire de vibecast.
    pub present: bool,
    /// Nombre de fenêtres de certificats contenues dans le bundle.
    pub windows: usize,
    /// Date de fin de couverture du bundle (dernière fenêtre),
    /// « AAAA-MM-JJ » — rien si illisible.
    pub covered_until: Option<String>,
    /// Aucune fenêtre n'est valide à la date du jour : les senders
    /// vont rejeter l'appareil.
    pub expired: bool,
}

impl CastCertsState {
    fn absent() -> Self {
        Self {
            present: false,
            windows: 0,
            covered_until: None,
            expired: false,
        }
    }
}

/// Session Cast en cours, exposée par l'API pour la vue.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct CastSession {
    /// Titre du média en cours (titre de la vidéo YouTube…).
    pub title: Option<String>,
    /// Sous-titre (artiste, chaîne…).
    pub subtitle: Option<String>,
    /// URL de la jaquette.
    pub image_url: Option<String>,
    /// Durée en secondes, si connue.
    pub duration: Option<f64>,
    /// Position courante en secondes (dernière rapportée).
    pub position: Option<f64>,
    /// « playing » ou « paused ».
    pub state: String,
}

/// État de la source Cast, exposé par l'API.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CastStatus {
    /// vibecast est installé et exécutable.
    pub available: bool,
    /// Activée dans la configuration.
    pub enabled: bool,
    /// Le daemon vibecast tourne.
    pub running: bool,
    /// Le pont joueur est connecté (l'appareil est castable).
    pub connected: bool,
    /// État du bundle de certificats de device.
    pub certs: CastCertsState,
    /// Grâce de reconnexion (s) pour un sender disparu sans CLOSE.
    pub sender_grace_secs: f64,
    /// Grâce étendue (s) pour les apps média.
    pub media_grace_secs: f64,
    /// Ids d'apps DMR supplémentaires.
    pub dmr_app_ids: Vec<String>,
    /// L'alias « speaker » est-il annoncé ?
    pub alias_enabled: bool,
    /// Version du binaire vibecast installé (drapeau --version) ;
    /// `None` si absent ou d'une build sans le drapeau.
    pub installed_version: Option<String>,
    /// Version attendue (constante VIBECAST_VERSION, release publiée).
    pub expected_version: String,
    /// Session en cours (média en lecture ou en pause).
    pub session: Option<CastSession>,
    /// Nom annoncé sur le réseau (configuration ou hostname).
    pub device_name: String,
    /// Détail d'état (français, comme les autres sources).
    pub detail: Option<String>,
}

pub struct CastManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
    events: broadcast::Sender<crate::api::ws::Event>,
    daemon: crate::process::ProcessSupervisor,
    player: CastPlayer,
    /// État partagé de la session (affichage) + l'identifiant de
    /// session vibecast sous-jacent.
    session: Mutex<CastInternal>,
    /// Pont WebSocket connecté (l'appareil est castable).
    connected: AtomicBool,
    /// Instant du dernier lancement du daemon (par `apply()` comme par
    /// la boucle de surveillance) — sert de délai de grâce pour que la
    /// boucle ne relance pas un daemon tout juste démarré ailleurs.
    last_daemon_spawn: Mutex<Instant>,
    /// Délai courant avant une relance par la boucle (backoff
    /// exponentiel en cas de crashs répétés ; remis au minimum après
    /// une période de vie saine du daemon ou un `apply()`).
    spawn_backoff: Mutex<Duration>,
    /// Identifiant de session pour lequel un rapport IDLE est dû
    /// (arrêt demandé hors du pont : exclusivité, veille UNDOK).
    pending_idle: Mutex<Option<String>>,
    /// Un `load` est en cours de préchauffage (l'URL attend son
    /// activation sur le CDN) ou de lancement : mpv ne tourne pas
    /// encore, mais la session vit — le tick ne doit pas la déclarer
    /// morte (IDLE) pendant cette fenêtre.
    warming: AtomicBool,
    /// Déclenché quand un `load` arrive : coupe les autres sources.
    /// Câblé par main.rs.
    streaming_started_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Application du volume Cast (volume global PiOndes, décision
    /// CAST_HARDENING S2.5) : câblé par main.rs. Regroupé (rafales du
    /// slider du sender), cf. `spawn_volume_applier`.
    volume_hook: Mutex<Option<VolumeHook>>,
    /// Dernier volume demandé par le sender (pourcent 0-100 + muet),
    /// vers la tâche d'application regroupée.
    volume_updates: watch::Sender<CastVolumeUpdate>,
    /// Récepteur pas encore consommé par la tâche d'application
    /// (démarrée dans `watch()`).
    volume_rx: Mutex<Option<watch::Receiver<CastVolumeUpdate>>>,
    last_error: RwLock<Option<String>>,
}

/// Volume demandé par le sender Cast (0-100) et état muet associé.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct CastVolumeUpdate {
    percent: u8,
    muted: bool,
}

/// Application du volume Cast (pourcentage, muet) — volume global
/// PiOndes, câblé par main.rs.
type VolumeHook = Arc<dyn Fn(u8, bool) + Send + Sync>;

/// État interne de la session : ce que le pont connaît (sessionId
/// vibecast) plus ce que l'API expose.
#[derive(Default)]
struct CastInternal {
    /// Identifiant de session vibecast (pour les rapports d'état).
    session_id: Option<String>,
    /// Session exposée (None = rien en lecture).
    public: Option<CastSession>,
}

impl CastManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<crate::api::ws::Event>,
    ) -> Self {
        let (volume_updates, volume_rx) = watch::channel(CastVolumeUpdate::default());
        Self {
            config,
            config_path,
            events,
            daemon: crate::process::ProcessSupervisor::new("vibecast")
                .with_restart_policy(crate::process::RestartPolicy::OnCrash {
                    initial_backoff: Duration::from_secs(1),
                    max_backoff: Duration::from_secs(8),
                    max_restarts: 5,
                })
                .with_stderr_trace(),
            player: CastPlayer::new(),
            session: Mutex::new(CastInternal::default()),
            connected: AtomicBool::new(false),
            last_daemon_spawn: Mutex::new(Instant::now() - Duration::from_secs(10)),
            spawn_backoff: Mutex::new(SPAWN_BACKOFF_MIN),
            pending_idle: Mutex::new(None),
            warming: AtomicBool::new(false),
            streaming_started_hook: Mutex::new(None),
            volume_hook: Mutex::new(None),
            volume_updates,
            volume_rx: Mutex::new(Some(volume_rx)),
            last_error: RwLock::new(None),
        }
    }

    pub async fn set_streaming_started_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.streaming_started_hook.lock().await = Some(hook);
    }

    /// Câble l'application du volume Cast (volume global PiOndes) :
    /// appelée avec le pourcentage 0-100 et l'état muet, au plus
    /// 10 fois par seconde (regroupement des rafales du sender).
    pub async fn set_volume_hook(&self, hook: VolumeHook) {
        *self.volume_hook.lock().await = Some(hook);
    }

    /// Tâche d'application du volume : consomme le flux des demandes
    /// du sender en ne gardant que la dernière valeur par fenêtre de
    /// 100 ms (le slider Android émet en rafale ; CAST_PLAN §16 a
    /// déjà gelé le hub avec 221 SET_VOLUME consécutifs).
    async fn spawn_volume_applier(self: &Arc<Self>) {
        let Some(mut rx) = self.volume_rx.lock().await.take() else {
            return;
        };
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            // Le canal watch naît avec une valeur par défaut (percent 0,
            // muet faux) qui n'est pas une demande du sender : ne réagir
            // qu'aux vrais envois (`changed`), jamais à la valeur
            // initiale — sinon le hook s'applique une fois à chaque
            // démarrage et écrase le volume configuré (config.volume
            // persisté à 0, silence au boot suivant).
            let mut last_applied: Option<CastVolumeUpdate> = None;
            loop {
                if rx.changed().await.is_err() {
                    return;
                }
                let value = *rx.borrow_and_update();
                if Some(value) == last_applied {
                    continue;
                }
                if let Some(hook) = manager.volume_hook.lock().await.clone() {
                    hook(value.percent, value.muted);
                }
                last_applied = Some(value);
                // Fenêtre de regroupement : les valeurs intermédiaires
                // de la rafale tombent ici, seule la dernière compte.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
    }

    /// Répertoire de données de vibecast : à côté de la config, dans
    /// `cast/` (le daemon y lit son `certs.json` et son état).
    pub fn cast_dir(&self) -> PathBuf {
        self.config_path
            .parent()
            .map(|dir| dir.join("cast"))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn certs_path(&self) -> PathBuf {
        self.cast_dir().join("certs.json")
    }

    /// Nom annoncé : le nom configuré, sinon le hostname du Pi.
    async fn announced_name(&self) -> String {
        let config = self.config.read().await;
        let name = config.cast_device_name.trim();
        if name.is_empty() {
            crate::fsapi::hostname()
        } else {
            name.to_string()
        }
    }

    /// Lance le daemon vibecast (binaire et répertoire configurés).
    /// Le répertoire de données existe au préalable (y compris vide :
    /// vibecast refusera juste d'ouvrir le récepteur sans certificat).
    async fn spawn_daemon(&self) {
        // Horodate la tentative (partagée avec la boucle de
        // surveillance) : un `apply()` récent suffit à différer la
        // relance automatique.
        {
            *self.last_daemon_spawn.lock().await = Instant::now();
        }
        let binary = self.config.read().await.vibecast_path.clone();
        if !binary_available(&binary) {
            tracing::warn!(
                binary = %binary,
                "Cast : vibecast introuvable — source non démarrée (bouton d'installation de la vue Cast)"
            );
            *self.last_error.write().await = Some(format!("binaire introuvable : {binary}"));
            return;
        }
        let data_dir = self.cast_dir();
        let (port, sender_grace, media_grace, dmr_ids, alias_enabled) = {
            let config = self.config.read().await;
            (
                config.cast_player_port,
                config.cast_sender_grace_secs,
                config.cast_media_grace_secs,
                config.cast_dmr_app_ids.join(","),
                config.cast_alias_enabled,
            )
        };
        if let Err(err) = ensure_cast_dir(&data_dir) {
            tracing::warn!(error = %err, "Cast : préparation du répertoire de données impossible");
            *self.last_error.write().await = Some(err.to_string());
            return;
        }
        if let Err(err) = self
            .daemon
            .spawn(move || {
                let mut command = tokio::process::Command::new(&binary);
                command
                    .arg("--data-dir")
                    .arg(&data_dir)
                    .arg("--player-port")
                    .arg(port.to_string())
                    // Réglages du récepteur (patch dmr11) : grâces de
                    // reconnexion, ids d'apps DMR supplémentaires, alias.
                    .arg("--sender-grace-secs")
                    .arg(sender_grace.to_string())
                    .arg("--media-grace-secs")
                    .arg(media_grace.to_string());
                if !dmr_ids.is_empty() {
                    command.arg("--dmr-app-ids").arg(&dmr_ids);
                }
                if !alias_enabled {
                    command.arg("--no-alias");
                }
                command
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null());
                command
            })
            .await
        {
            tracing::warn!(error = %err, "Cast : lancement de vibecast impossible");
            *self.last_error.write().await = Some(err.to_string());
            return;
        }
        tracing::info!("Cast : vibecast lancé");
        *self.last_error.write().await = None;
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
    }

    /// Applique la configuration : redémarre le daemon (activation,
    /// désactivation, changement de certificat ou de port).
    pub async fn apply(self: &Arc<Self>) {
        self.daemon.stop().await;
        self.connected.store(false, Ordering::Relaxed);
        self.clear_session().await;
        // Lancement demandé par l'utilisateur ou l'import de certificats :
        // le backoff de crash-loop ne s'applique pas.
        *self.spawn_backoff.lock().await = SPAWN_BACKOFF_MIN;
        self.spawn_daemon().await;
    }

    /// Coupe la lecture Cast en cours (exclusivité des sources, veille) :
    /// mpv est arrêté, la session est libérée — le rapport IDLE part au
    /// tick suivant et le sender voit la lecture s'arrêter proprement.
    /// Le daemon reste actif : l'appareil reste castable.
    pub async fn stop_playback(&self) {
        let session_id = {
            let mut session = self.session.lock().await;
            session.public = None;
            session.session_id.take()
        };
        self.player.stop().await;
        if session_id.is_some() {
            *self.pending_idle.lock().await = session_id;
        }
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
    }

    async fn clear_session(&self) {
        let mut session = self.session.lock().await;
        session.public = None;
        session.session_id = None;
        self.player.stop().await;
    }

    /// État du bundle de certificats : présence, nombre de fenêtres,
    /// fin de couverture (notAfter du dernier certificat pair),
    /// expiration à la date du jour.
    pub fn certs_state(&self) -> CastCertsState {
        let Ok(raw) = std::fs::read_to_string(self.certs_path()) else {
            return CastCertsState::absent();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            let mut state = CastCertsState::absent();
            state.present = true;
            return state;
        };
        let windows = value
            .get("certs")
            .and_then(|certs| certs.as_array())
            .map(|entries| entries.len())
            .unwrap_or(0);
        // Dates de validité de chaque fenêtre (certificat pair `pu`) :
        // la dernière borne est la fin de couverture du bundle.
        let mut not_after: Vec<i64> = Vec::new();
        if let Some(entries) = value.get("certs").and_then(|certs| certs.as_array()) {
            for entry in entries {
                if let Some(pem) = entry.get("pu").and_then(|pu| pu.as_str()) {
                    if let Some(not_after_ts) = peer_cert_not_after(pem) {
                        not_after.push(not_after_ts);
                    }
                }
            }
        }
        let now = chrono::Utc::now().timestamp();
        let expired = !not_after.is_empty() && not_after.iter().all(|ts| *ts < now);
        let covered_until = not_after
            .iter()
            .max()
            .and_then(|ts| chrono::DateTime::from_timestamp(*ts, 0))
            .map(|date| date.format("%Y-%m-%d").to_string());
        CastCertsState {
            present: true,
            windows,
            covered_until,
            expired,
        }
    }

    /// Valide et écrit le `certs.json` fourni (contenu complet du
    /// bundle), mode 0600, puis relance le daemon pour le charger.
    /// Retour : état des certificats après écriture.
    pub async fn import_certs(
        self: &Arc<Self>,
        content: &str,
    ) -> Result<CastCertsState, CertsError> {
        let value: serde_json::Value = serde_json::from_str(content)
            .map_err(|err| CertsError::Invalid(format!("JSON invalide : {err}")))?;
        let has_keys = value.get("cpu").is_some()
            && value.get("ica").is_some()
            && value
                .get("certs")
                .and_then(|certs| certs.as_array())
                .is_some_and(|entries| !entries.is_empty());
        if !has_keys {
            return Err(CertsError::Invalid(
                "structure inattendue : les clés cpu, ica et certs[] (non vide) sont attendues"
                    .to_string(),
            ));
        }
        let dir = self.cast_dir();
        ensure_cast_dir(&dir).map_err(CertsError::Write)?;
        let path = self.certs_path();
        write_private(&path, content.as_bytes()).map_err(CertsError::Write)?;
        tracing::info!(path = %path.display(), "Cast : certificats de device importés");
        self.apply().await;
        Ok(self.certs_state())
    }

    /// Compare le binaire installé à la version attendue et installe
    /// la release épinglée s'ils diffèrent (`--version` manquant = pas
    /// à jour). Met à jour `vibecast_path` et persiste la config, comme
    /// le bouton d'installation de la vue Cast.
    async fn ensure_current_vibecast(self: &Arc<Self>) -> Result<(), VibecastInstallError> {
        if !self.config.read().await.cast_enabled {
            return Ok(());
        }
        let binary = self.config.read().await.vibecast_path.clone();
        if !binary_available(&binary) {
            // Absent : le bouton d'installation de la vue reste le
            // chemin explicite — rien à mettre à jour.
            return Ok(());
        }
        let expected = install::VIBECAST_VERSION;
        if install::installed_version(&binary).await.as_deref() == Some(expected) {
            return Ok(());
        }
        let installed = install::installed_version(&binary)
            .await
            .unwrap_or_else(|| String::from("inconnue"));
        tracing::info!(expected, %installed, "Cast : vibecast obsolète — mise à jour automatique");
        let http = reqwest::Client::new();
        let path = install::install(&http).await?;
        let config_path = self.config_path.clone();
        {
            let mut config = self.config.write().await;
            if config.vibecast_path != path.to_string_lossy() {
                config.vibecast_path = path.to_string_lossy().to_string();
                let _ = config.save(&config_path);
            }
        }
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        Ok(())
    }

    /// Boucle de surveillance : maintient le daemon vivant tant que la
    /// source est activée, et connecte le pont joueur dès que le daemon
    /// écoute (reconnexion automatique, y compris après un crash du
    /// daemon relayé par le superviseur).
    pub async fn watch(self: Arc<Self>) {
        // Mise à jour automatique : si le binaire installé n'est pas la
        // version attendue (absente du drapeau --version = build
        // ancienne), la release épinglée est téléchargée et installée
        // AVANT le premier lancement du daemon — au prochain démarrage
        // du serveur. Échec réseau : simple avertissement, l'ancien
        // binaire continue de servir.
        if let Err(err) = self.ensure_current_vibecast().await {
            tracing::warn!(error = %err, "Cast : mise à jour automatique de vibecast impossible");
        }
        self.spawn_volume_applier().await;
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        loop {
            interval.tick().await;
            let enabled = self.config.read().await.cast_enabled;
            let daemon_alive = self.daemon.running().await;

            if !enabled {
                if daemon_alive || self.connected.load(Ordering::Relaxed) {
                    self.daemon.stop().await;
                    self.connected.store(false, Ordering::Relaxed);
                    self.clear_session().await;
                    let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                }
                continue;
            }
            // vibecast refuse d'ouvrir le récepteur sans bundle de
            // certificats valide (absent ou expiré) : le lancer ne mènerait
            // qu'à un crash-loop. Le statut expose déjà cast_no_certs /
            // cast_certs_expired ; un import relancera via `apply()`.
            let certs = self.certs_state();
            if !certs.present || certs.expired {
                if daemon_alive {
                    self.daemon.stop().await;
                    self.connected.store(false, Ordering::Relaxed);
                    self.clear_session().await;
                    let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                }
                continue;
            }
            if !daemon_alive {
                // Backoff exponentiel en cas de crashs répétés (5 s → 60 s),
                // remis au minimum après SPAWN_HEALTHY_LIFETIME de vie. Un
                // daemon mort d'un crash récent n'est relancé qu'après le
                // délai courant ; un `apply()` récent l'a déjà remis à zéro.
                let last_spawn = { *self.last_daemon_spawn.lock().await };
                let mut backoff = self.spawn_backoff.lock().await;
                if last_spawn.elapsed() >= SPAWN_HEALTHY_LIFETIME {
                    *backoff = SPAWN_BACKOFF_MIN;
                }
                if last_spawn.elapsed() < *backoff {
                    continue;
                }
                drop(backoff);
                // Re-vérifie : un `apply()` concurrent a pu lancer le
                // daemon depuis la lecture de `daemon_alive` ci-dessus.
                if !self.daemon.running().await {
                    self.spawn_daemon().await;
                    let mut backoff = self.spawn_backoff.lock().await;
                    *backoff = (*backoff * 2).min(SPAWN_BACKOFF_MAX);
                }
                continue;
            }
            if daemon_alive && !self.connected.load(Ordering::Relaxed) {
                self.bridge_session().await;
            }
        }
    }

    /// Une session de pont : connexion WebSocket au daemon, enregistre
    /// le joueur audio-only, traite les commandes et rapporte l'état
    /// chaque seconde. Retourne quand la connexion tombe (reconnexion
    /// par la boucle `watch`).
    /// Fenêtre maximale d'attente de l'activation d'une URL fraîche sur
    /// son CDN (propagation des jetons googlevideo : ~30–60 s observés).
    const WARM_UP_TIMEOUT: Duration = Duration::from_secs(75);
    /// Période entre deux sondes d'une URL en cours d'activation.
    const WARM_UP_PROBE_PERIOD: Duration = Duration::from_secs(3);
    /// Délai de réponse accordé à chaque sonde.
    const WARM_UP_PROBE_TIMEOUT: Duration = Duration::from_secs(4);

    /// Une réponse de sonde qui autorise la lecture : succès, plage
    /// partielle ou redirection (le CDN redirige vers un nœud prêt).
    fn warm_up_probe_ready(status: u16) -> bool {
        (200..300).contains(&status) || (300..400).contains(&status)
    }

    /// Le préchauffage ne concerne que les URL dont les jetons mettent
    /// du temps à propager sur le CDN (googlevideo : 403 à toute requête
    /// pendant ~30–60 s après émission). Toute autre source — radio
    /// internet, podcast, fichier local — répond dès la première sonde
    /// ou refuse pour une autre raison (en-têtes, géoblocage) : attendre
    /// 75 s ne ferait que laisser le sender abandonner (Radio France).
    fn needs_warm_up(url: &str) -> bool {
        url.contains(".googlevideo.com/")
    }

    /// Sonde l'URL jusqu'à ce que le CDN la serve. Les URL fraîchement
    /// émises par certains providers (googlevideo) répondent 403 à toute
    /// requête tant que le jeton n'a pas propagé (~30–60 s) : lancer mpv
    /// avant ne peut que le tuer à l'ouverture. Au bout du délai, on
    /// tente la lecture quand même.
    async fn warm_up_media(&self, url: &str, headers: &[(String, String)]) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        let Ok(client) = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .timeout(Self::WARM_UP_PROBE_TIMEOUT)
            .build()
        else {
            return;
        };
        let deadline = tokio::time::Instant::now() + Self::WARM_UP_TIMEOUT;
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let mut request = client.get(url).header("Range", "bytes=0-0");
            for (name, value) in headers {
                request = request.header(name, value);
            }
            if let Ok(response) = request.send().await {
                if Self::warm_up_probe_ready(response.status().as_u16()) {
                    if attempt > 1 {
                        tracing::info!(attempt, "Cast : flux activé sur le CDN, lecture");
                    }
                    return;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    attempt,
                    "Cast : flux jamais activé sur le CDN, tentative de lecture quand même"
                );
                return;
            }
            if attempt == 1 {
                tracing::info!("Cast : flux pas encore actif sur le CDN, attente de propagation");
            }
            tokio::time::sleep(Self::WARM_UP_PROBE_PERIOD).await;
        }
    }

    async fn bridge_session(self: &Arc<Self>) {
        let port = self.config.read().await.cast_player_port;
        let name = self.announced_name().await;
        let url = format!("ws://127.0.0.1:{port}/player");
        let ws = match tokio_tungstenite::connect_async(&url).await {
            Ok((ws, _)) => ws,
            Err(err) => {
                tracing::debug!(error = %err, "Cast : pont joueur injoignable");
                return;
            }
        };
        let (mut sink, mut stream) = ws.split();
        let register = serde_json::json!({
            "type": "register",
            "player": {
                "playerId": PLAYER_ID,
                "name": name,
                "capabilities": {
                    "platform": "piondes",
                    "drm": [],
                    "videoCodecs": [],
                    "audioCodecs": ["aac", "mp3", "opus", "vorbis", "flac", "ac3"],
                    "maxResolution": null,
                    "hdrFormats": [],
                    "frameRates": [],
                    "subtitleFormats": [],
                    "hdcpLevel": null,
                },
            },
        });
        if sink
            .send(Message::Text(register.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
        tracing::info!("Cast : joueur enregistré auprès de vibecast");
        self.connected.store(true, Ordering::Relaxed);
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);

        let mut report_tick = tokio::time::interval(Duration::from_secs(1));
        report_tick.tick().await; // le premier tick est immédiat
        loop {
            tokio::select! {
                message = stream.next() => {
                    match message {
                        Some(Ok(Message::Text(text))) => {
                            self.handle_bridge_message(&mut sink, &text).await;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            tracing::debug!(error = %err, "Cast : erreur du pont joueur");
                            break;
                        }
                        None => break,
                    }
                }
                _ = report_tick.tick() => {
                    self.report_tick(&mut sink).await;
                }
            }
        }
        // Le pont est tombé : le daemon est mort ou a redémarré, la
        // session vibecast n'existe plus — on arrête la lecture.
        self.connected.store(false, Ordering::Relaxed);
        self.clear_session().await;
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
    }

    /// Traite un message du pont (commande du sender via vibecast).
    async fn handle_bridge_message(
        self: &Arc<Self>,
        sink: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
        text: &str,
    ) {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let session_id = message
            .get("sessionId")
            .and_then(|id| id.as_str())
            .unwrap_or_default()
            .to_string();
        match kind {
            "load" => {
                let media = message.get("media").cloned().unwrap_or_default();
                // Flux à jouer : le premier dont le contentType est
                // audio/* (l'appareil est audio-only), sinon le
                // premier — avec ses en-têtes HTTP (P12).
                let Some((url, headers)) = media
                    .get("streams")
                    .and_then(|streams| streams.as_array())
                    .and_then(|streams| choose_stream(streams))
                else {
                    let _ = send_error(sink, &session_id, "LOAD_FAILED", "aucun flux").await;
                    return;
                };
                let url = url.as_str();
                let start_time = media
                    .get("startTime")
                    .and_then(|t| t.as_f64())
                    .unwrap_or(0.0);
                let duration = media.get("duration").and_then(|d| d.as_f64());
                let title = media
                    .get("title")
                    .and_then(|t| t.as_str())
                    .map(str::to_string);
                let subtitle = media
                    .get("subtitle")
                    .and_then(|s| s.as_str())
                    .map(str::to_string);
                let image_url = media
                    .get("images")
                    .and_then(|images| images.as_array())
                    .and_then(|images| images.first())
                    .and_then(|image| image.get("url"))
                    .and_then(|url| url.as_str())
                    .map(str::to_string);
                let mpv_path = self.config.read().await.media_player_path.clone();
                tracing::info!(title = ?title, "Cast : session de lecture démarrée");
                {
                    let mut session = self.session.lock().await;
                    session.session_id = Some(session_id.clone());
                    session.public = Some(CastSession {
                        title: title.clone(),
                        subtitle,
                        image_url,
                        duration,
                        position: Some(start_time),
                        state: String::from("playing"),
                    });
                }
                // Les jetons de certains CDN (googlevideo) mettent ~30–60 s
                // à propager après résolution : une URL fraîche répond 403
                // à toute requête pendant cette fenêtre et mpv mourrait
                // avant le premier octet. Le préchauffage ne concerne QUE
                // ces URL : toute autre source (radio, podcast, fichier
                // local) doit partir immédiatement — l'attendre 75 s
                // déclenche l'abandon côté sender (Radio France). La sonde
                // ne doit pas bloquer la boucle du pont (P8) : elle vit
                // dans sa propre tâche.
                if !Self::needs_warm_up(url) {
                    // Lecture immédiate, réponse au pont sans délai.
                    match self
                        .player
                        .play(&mpv_path, url, start_time, title.as_deref(), &headers)
                        .await
                    {
                        Ok(()) => {}
                        Err(err) => {
                            tracing::warn!(error = %err, "Cast : lancement de mpv impossible");
                            self.clear_session().await;
                            let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                            return;
                        }
                    }
                    if let Some(hook) = self.streaming_started_hook.lock().await.clone() {
                        hook();
                    }
                } else {
                    let manager = Arc::clone(self);
                    let warm_url = url.to_string();
                    let warm_headers = headers.clone();
                    let warm_title = title.clone();
                    let warm_session = session_id.clone();
                    self.warming.store(true, Ordering::Relaxed);
                    tokio::spawn(async move {
                        manager.warm_up_media(&warm_url, &warm_headers).await;
                        // La session a pu être arrêtée ou remplacée pendant le
                        // préchauffage : ne pas lancer un mpv orphelin.
                        let still_current = manager
                            .session
                            .lock()
                            .await
                            .session_id
                            .as_deref()
                            .is_some_and(|id| id == warm_session);
                        if !still_current {
                            tracing::debug!(
                                "Cast : session remplacée pendant le préchauffage, lecture annulée"
                            );
                            manager.warming.store(false, Ordering::Relaxed);
                            return;
                        }
                        match manager
                            .player
                            .play(
                                &mpv_path,
                                &warm_url,
                                start_time,
                                warm_title.as_deref(),
                                &warm_headers,
                            )
                            .await
                        {
                            Ok(()) => {
                                manager.warming.store(false, Ordering::Relaxed);
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "Cast : lancement de mpv impossible");
                                manager.warming.store(false, Ordering::Relaxed);
                                manager.clear_session().await;
                                let _ = manager.events.send(crate::api::ws::Event::SourceChanged);
                                return;
                            }
                        }
                        if let Some(hook) = manager.streaming_started_hook.lock().await.clone() {
                            hook();
                        }
                        let _ = manager.events.send(crate::api::ws::Event::SourceChanged);
                    });
                }
                let _ = send_state(sink, &session_id, "PLAYING", Some(start_time), duration).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "play" => {
                let _ = self.player.set_paused(false).await;
                self.set_session_state("playing").await;
                let _ = send_state(sink, &session_id, "PLAYING", None, None).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "pause" => {
                let _ = self.player.set_paused(true).await;
                self.set_session_state("paused").await;
                let _ = send_state(sink, &session_id, "PAUSED", None, None).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "seek" => {
                let position = message
                    .get("position")
                    .and_then(|p| p.as_f64())
                    .unwrap_or_default();
                let _ = self.player.seek(position).await;
                // État réel observé, pas une constante : un seek en
                // lecture en pause reste PAUSED (P11).
                let state = if self.player.paused().await {
                    "PAUSED"
                } else {
                    "PLAYING"
                };
                let _ = send_state(sink, &session_id, state, Some(position), None).await;
            }
            "stop" => {
                self.clear_session().await;
                let _ = send_state(sink, &session_id, "IDLE", None, None).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "volume" => {
                // Décision S2.5 : le volume Cast pilote le volume
                // global PiOndes (PipeWire), comme l'IHM et FSAPI —
                // vibecast ne renvoie pas le volume au chargement
                // d'une session, il n'y a pas de volume mpv à
                // restaurer. Les rafales du slider sont regroupées
                // (100 ms) par la tâche d'application.
                let level = message.get("level").and_then(|l| l.as_f64()).unwrap_or(1.0);
                let muted = message
                    .get("muted")
                    .and_then(|m| m.as_bool())
                    .unwrap_or(false);
                let percent = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
                let _ = self
                    .volume_updates
                    .send(CastVolumeUpdate { percent, muted });
                // État réel observé (P11) : le volume ne force pas PLAYING.
                let state = if self.player.paused().await {
                    "PAUSED"
                } else {
                    "PLAYING"
                };
                let _ = send_state(sink, &session_id, state, None, None).await;
            }
            _ => {}
        }
    }

    async fn set_session_state(&self, state: &str) {
        let mut session = self.session.lock().await;
        if let Some(public) = session.public.as_mut() {
            public.state = state.to_string();
        }
    }

    /// Tick d'état : rapport de position pendant la lecture, IDLE à
    /// l'arrêt externe (exclusivité), IDLE à la fin naturelle.
    async fn report_tick(
        self: &Arc<Self>,
        sink: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
    ) {
        // Arrêt demandé hors du pont (exclusivité, veille) : le
        // rapport IDLE est dû pour la session enregistrée.
        if let Some(session_id) = self.pending_idle.lock().await.take() {
            let _ =
                send_state_with_reason(sink, &session_id, "IDLE", None, None, Some("CANCELLED"))
                    .await;
            let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            return;
        }
        let session_id = self.session.lock().await.session_id.clone();
        let Some(session_id) = session_id else {
            return;
        };
        if self.warming.load(Ordering::Relaxed) {
            // Préchauffage en cours : mpv ne tourne pas encore mais la
            // session vit. Rapporter l'état courant sans le déclarer
            // mort — vibecast croirait la chanson finie et le sender
            // sauterait à la suivante.
            let (position, duration, state) = {
                let mut session = self.session.lock().await;
                match session.public.as_mut() {
                    Some(public) => (public.position, public.duration, public.state.clone()),
                    None => return,
                }
            };
            let vibecast_state = if state == "paused" {
                "PAUSED"
            } else {
                "PLAYING"
            };
            let _ = send_state(sink, &session_id, vibecast_state, position, duration).await;
            return;
        }
        if !self.player.running().await {
            // mpv est mort (fin naturelle ou crash) : la session est
            // finie, le sender doit le savoir.
            self.clear_session().await;
            let _ = send_state(sink, &session_id, "IDLE", None, None).await;
            let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            return;
        }
        if self.player.eof_reached().await {
            self.clear_session().await;
            let _ = send_state_with_reason(sink, &session_id, "IDLE", None, None, Some("FINISHED"))
                .await;
            let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            return;
        }
        let (position, duration) = self.player.position().await;
        let state = {
            let mut session = self.session.lock().await;
            match session.public.as_mut() {
                Some(public) => {
                    if let Some(position) = position {
                        public.position = Some(position);
                    }
                    if let Some(duration) = duration {
                        public.duration = Some(duration);
                    }
                    public.state.clone()
                }
                None => return,
            }
        };
        let vibecast_state = if state == "paused" {
            "PAUSED"
        } else {
            "PLAYING"
        };
        let _ = send_state(sink, &session_id, vibecast_state, position, duration).await;
    }

    pub async fn status(&self) -> CastStatus {
        let config = self.config.read().await;
        let enabled = config.cast_enabled;
        let binary = config.vibecast_path.clone();
        let sender_grace_secs = config.cast_sender_grace_secs;
        let media_grace_secs = config.cast_media_grace_secs;
        let dmr_app_ids = config.cast_dmr_app_ids.clone();
        let alias_enabled = config.cast_alias_enabled;
        drop(config);
        let available = binary_available(&binary);
        let installed_version = if available {
            install::installed_version(&binary).await
        } else {
            None
        };
        let running = self.daemon.running().await;
        let connected = self.connected.load(Ordering::Relaxed);
        let certs = self.certs_state();
        let session = self.session.lock().await.public.clone();
        let device_name = self.announced_name().await;
        let detail = if !enabled {
            Some(String::from("source désactivée"))
        } else if !available {
            Some(format!("vibecast introuvable : {binary}"))
        } else if !certs.present {
            Some(String::from(
                "certificat de device absent — importez un certs.json",
            ))
        } else if certs.expired {
            Some(String::from(
                "certificat de device expiré — renouvelez le bundle",
            ))
        } else if session.is_some() {
            Some(String::from("un appareil caste"))
        } else if connected {
            Some(String::from("en attente d'un cast"))
        } else if running {
            Some(String::from("connexion du pont joueur…"))
        } else {
            Some(
                self.daemon
                    .last_exit()
                    .await
                    .map(|exit| exit.detail)
                    .unwrap_or_else(|| String::from("démarrage…")),
            )
        };
        CastStatus {
            available,
            enabled,
            running,
            connected,
            certs,
            sender_grace_secs,
            media_grace_secs,
            dmr_app_ids,
            alias_enabled,
            installed_version,
            expected_version: install::VIBECAST_VERSION.to_string(),
            session,
            device_name,
            detail,
        }
    }

    pub async fn source_status(&self) -> SourceStatus {
        let status = self.status().await;
        let code = if !status.enabled {
            "cast_disabled"
        } else if !status.available {
            "cast_missing"
        } else if !status.certs.present {
            "cast_no_certs"
        } else if status.certs.expired {
            "cast_certs_expired"
        } else if status.session.is_some() {
            "cast_playing"
        } else if status.connected {
            "cast_waiting"
        } else {
            "cast_starting"
        };
        SourceStatus {
            kind: SourceKind::Cast,
            available: status.enabled && status.available && status.certs.present,
            detail: status.detail.clone(),
            code: Some(code),
            params: Some(
                [("name".to_string(), status.device_name)]
                    .into_iter()
                    .collect(),
            ),
            phase: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CertsError {
    #[error("certificats invalides : {0}")]
    Invalid(String),
    #[error("écriture impossible : {0}")]
    Write(std::io::Error),
}

/// Crée (si besoin) le répertoire de données de vibecast en 0700 et
/// resserre un répertoire existant aux mêmes droits : il contient
/// l'identité de device (`certs.json`, clés privées).
fn ensure_cast_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .or_else(|err| {
                // Répertoire existant : DirBuilder ne touche pas ses
                // droits, la création peut juste échouer pour cause
                // d'existence (pas une erreur ici).
                if dir.is_dir() {
                    Ok(())
                } else {
                    Err(err)
                }
            })?;
        let mode = std::fs::metadata(dir)?.permissions().mode();
        if mode & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Écrit un fichier secret en mode 0600 (identité de device) : le
/// fichier temporaire est créé directement avec ses droits finaux (pas
/// de fenêtre lisible), puis renommé — écriture atomique, jamais de
/// `certs.json` partiel ni de résidu temporaire en cas d'échec.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("piondes");
        let tmp = dir.join(format!(".{file_name}.tmp.{}", std::process::id()));
        let result = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
    }
}

/// Date de fin de validité (timestamp Unix) du certificat pair PEM,
/// par décodage base64 + parsing X.509 — best-effort (None si le
/// PEM est malformé : le bundle reste utilisable, seule la date
/// d'affichage manque).
fn peer_cert_not_after(pem: &str) -> Option<i64> {
    let body = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect::<String>();
    use base64::Engine;
    let der = base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .ok()?;
    let (_, cert) = x509_parser::parse_x509_certificate(&der).ok()?;
    Some(cert.validity().not_after.timestamp())
}

/// Rapport d'état au pont vibecast (joueur → bridge).
async fn send_state<E>(
    sink: &mut (impl SinkExt<Message, Error = E> + Unpin),
    session_id: &str,
    player_state: &str,
    current_time: Option<f64>,
    duration: Option<f64>,
) -> Result<(), E> {
    send_state_with_reason(sink, session_id, player_state, current_time, duration, None).await
}

/// Rapport d'état avec motif d'arrêt (protocole Cast : `idleReason` —
/// « FINISHED » à la fin naturelle déclenche l'avance de file côté
/// vibecast, « CANCELLED » distingue l'arrêt demandé par le sender).
async fn send_state_with_reason<E>(
    sink: &mut (impl SinkExt<Message, Error = E> + Unpin),
    session_id: &str,
    player_state: &str,
    current_time: Option<f64>,
    duration: Option<f64>,
    idle_reason: Option<&str>,
) -> Result<(), E> {
    let mut report = serde_json::json!({
        "type": "state",
        "sessionId": session_id,
        "playerState": player_state,
    });
    if let Some(idle_reason) = idle_reason {
        report["idleReason"] = idle_reason.into();
    }
    if let Some(current_time) = current_time {
        report["currentTime"] = current_time.into();
    }
    if let Some(duration) = duration {
        report["duration"] = duration.into();
    }
    sink.send(Message::Text(report.to_string().into())).await
}

/// Rapport d'erreur au pont vibecast (échec de chargement).
async fn send_error<E>(
    sink: &mut (impl SinkExt<Message, Error = E> + Unpin),
    session_id: &str,
    code: &str,
    message: &str,
) -> Result<(), E> {
    let report = serde_json::json!({
        "type": "error",
        "sessionId": session_id,
        "code": code,
        "message": message,
    });
    sink.send(Message::Text(report.to_string().into())).await
}

impl From<PlayerError> for String {
    fn from(err: PlayerError) -> Self {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Les sondes de préchauffage acceptent les succès, les plages
    /// partielles et les redirections ; refusent les erreurs client
    /// (403 pendant la propagation du jeton) et serveur.
    #[test]
    fn warm_up_probe_ready_classe_les_statuts() {
        for ok in [200u16, 206, 302, 308] {
            assert!(CastManager::warm_up_probe_ready(ok), "{ok} doit passer");
        }
        for ko in [403u16, 404, 429, 500, 503] {
            assert!(!CastManager::warm_up_probe_ready(ko), "{ko} doit refuser");
        }
    }

    /// Répertoire temporaire unique par test : les tests qui touchent
    /// `cast_dir()` (lecture ou écriture de `certs.json`) ne doivent
    /// pas partager `temp_dir()/cast/` — la suite est parallèle et un
    /// bundle importé par un test rendrait `certs_state()` d'un autre
    /// non nul (course déjà observée).
    fn isolated_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "piondes-cast-{tag}-{pid}-{nanos}",
            pid = std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn status_disabled_par_defaut() {
        let (events, _rx) = broadcast::channel(16);
        let manager = CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            isolated_dir("status").join("piondes.toml"),
            events,
        );
        let status = manager.status().await;
        assert!(!status.enabled);
        assert!(!status.available);
        assert!(!status.session.is_some());
        assert!(!status.certs.present);
    }

    /// Configuration de test pointant vers un faux vibecast (script qui
    /// enregistre ses lancements dans un compteur), source activée.
    async fn manager_with_fake_daemon(tag: &str) -> (Arc<CastManager>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "piondes-cast-watch-{tag}-{pid}",
            pid = std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let counter = dir.join("spawns.txt");
        let script = dir.join("fake-vibecast.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = \"--version\" ]; then\n\
                 \techo \"vibecast {version}\"\n\
                 \texit 0\n\
                 fi\n\
                 echo spawn >> {counter:?}\n\
                 sleep 30\n",
                version = super::install::VIBECAST_VERSION,
                counter = counter,
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut config = crate::api::tests::test_config();
        config.cast_enabled = true;
        config.vibecast_path = script.display().to_string();
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(config)),
            dir.join("piondes.toml"),
            events,
        ));
        (manager, counter)
    }

    fn spawn_count(counter: &PathBuf) -> usize {
        std::fs::read_to_string(counter)
            .map(|content| content.lines().filter(|l| !l.is_empty()).count())
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn watch_ne_lance_pas_le_daemon_sans_certs() {
        let (manager, counter) = manager_with_fake_daemon("nocerts").await;
        let watcher = {
            let manager = Arc::clone(&manager);
            tokio::spawn(async move { manager.watch().await })
        };
        // Trois ticks de la boucle (2 s chacun) : aucun lancement —
        // vibecast refuserait de démarrer sans bundle.
        tokio::time::sleep(Duration::from_secs(7)).await;
        watcher.abort();
        assert_eq!(spawn_count(&counter), 0, "spawn attendu : 0");
        let _ = manager.stop_playback().await;
    }

    #[tokio::test]
    async fn watch_lance_le_daemon_avec_bundle_valide() {
        let (manager, counter) = manager_with_fake_daemon("certs").await;
        // Import → apply() lance le daemon tout de suite.
        manager
            .import_certs(r#"{"cpu":"x","ica":"y","certs":[{}]}"#)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            spawn_count(&counter),
            1,
            "le daemon doit être lancé une fois"
        );
        let _ = manager.stop_playback().await;
    }

    #[tokio::test]
    async fn volume_rafale_regroupee_vers_le_hook() {
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            isolated_dir("volume").join("piondes.toml"),
            events,
        ));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = Arc::clone(&calls);
        manager
            .set_volume_hook(Arc::new(move |percent, muted| {
                recorder.lock().unwrap().push((percent, muted));
            }))
            .await;
        manager.spawn_volume_applier().await;
        // 200 demandes en rafale (slider Android), sans délai réel :
        // yield_now laisse la tâche d'application s'intercaler sans
        // étaler la rafale dans le temps.
        for i in 0..200 {
            let percent = (i % 100) as u8;
            let _ = manager.volume_updates.send(CastVolumeUpdate {
                percent,
                muted: false,
            });
            tokio::task::yield_now().await;
        }
        // Laisse la fenêtre de regroupement passer.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let applied = calls.lock().unwrap().clone();
        assert!(
            applied.len() <= 2,
            "la rafale doit être regroupée, pas {} applications",
            applied.len()
        );
        assert_eq!(
            applied.last(),
            Some(&(99, false)),
            "la dernière valeur doit être appliquée"
        );
    }

    #[tokio::test]
    async fn volume_valeur_initiale_pas_appliquee_au_hook() {
        // Régression : le canal watch naît avec CastVolumeUpdate::default()
        // (percent 0) — cette valeur initiale n'est pas une demande du
        // sender. Si l'appliqueur la traitait comme telle, le hook (qui
        // persiste config.volume) écraserait le volume configuré à 0 à
        // chaque démarrage du serveur.
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            isolated_dir("volume-init").join("piondes.toml"),
            events,
        ));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = Arc::clone(&calls);
        manager
            .set_volume_hook(Arc::new(move |percent, muted| {
                recorder.lock().unwrap().push((percent, muted));
            }))
            .await;
        manager.spawn_volume_applier().await;
        // Aucun envoi : la valeur initiale ne doit jamais déclencher le
        // hook, même après plusieurs fenêtres de regroupement.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            calls.lock().unwrap().is_empty(),
            "la valeur initiale du canal ne doit pas être appliquée : {:?}",
            calls.lock().unwrap()
        );
        // Un vrai « volume 0 » du sender, en revanche, doit passer
        // (c'est une demande explicite, pas la valeur par défaut).
        let _ = manager.volume_updates.send(CastVolumeUpdate {
            percent: 0,
            muted: false,
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[(0, false)],
            "un envoi explicite de 0 doit être appliqué"
        );
    }

    #[tokio::test]
    async fn import_certs_ecrit_fichier_0600_et_dir_0700() {
        let dir = std::env::temp_dir().join(format!(
            "piondes-cast-perms-{pid}",
            pid = std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            dir.join("piondes.toml"),
            events,
        ));
        manager
            .import_certs(r#"{"cpu":"x","ica":"y","certs":[{}]}"#)
            .await
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let cast_dir = dir.join("cast");
            let dir_mode = std::fs::metadata(&cast_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "cast/ doit être en 0700");
            let file_mode = std::fs::metadata(cast_dir.join("certs.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600, "certs.json doit être en 0600");
            // Aucun résidu temporaire.
            let leftovers: Vec<_> = std::fs::read_dir(&cast_dir)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
                .collect();
            assert!(leftovers.is_empty(), "résidu temporaire : {leftovers:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn certs_state_absent_sans_fichier() {
        let (events, _rx) = broadcast::channel(16);
        let manager = CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            isolated_dir("certs").join("piondes.toml"),
            events,
        );
        let state = manager.certs_state();
        assert!(!state.present);
        assert_eq!(state.windows, 0);
    }

    #[tokio::test]
    async fn import_certs_rejette_structure_vide() {
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            isolated_dir("import").join("piondes.toml"),
            events,
        ));
        assert!(manager.import_certs("{}").await.is_err());
        assert!(manager.import_certs("pas du json").await.is_err());
        // Clés présentes mais fenêtre vide : refusé.
        assert!(manager
            .import_certs(r#"{"cpu":"x","ica":"y","certs":[]}"#)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn import_certs_accepte_et_masque() {
        let (events, _rx) = broadcast::channel(16);
        // Répertoire isolé (cf. isolated_dir) : ce test écrit certs.json,
        // il ne doit pas le faire dans le cast/ partagé de temp_dir().
        let path = isolated_dir("write").join("piondes.toml");
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            path,
            events,
        ));
        let bundle = serde_json::json!({
            "cpu": "-----BEGIN CERTIFICATE-----",
            "ica": "-----BEGIN CERTIFICATE-----",
            "certs": [{ "pu": "-----BEGIN CERTIFICATE-----", "pr": "k", "sig_sha1": "s", "sig_sha256": "s" }]
        });
        let state = manager.import_certs(&bundle.to_string()).await.unwrap();
        assert!(state.present);
        assert_eq!(state.windows, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(manager.certs_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_file(manager.certs_path()).ok();
    }

    #[tokio::test]
    async fn stop_playback_demande_un_rapport_idle() {
        let (events, _rx) = broadcast::channel(16);
        let manager = CastManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            isolated_dir("stop").join("piondes.toml"),
            events,
        );
        {
            let mut session = manager.session.lock().await;
            session.session_id = Some(String::from("s1"));
            session.public = Some(CastSession::default());
        }
        manager.stop_playback().await;
        assert_eq!(manager.pending_idle.lock().await.as_deref(), Some("s1"));
        assert!(manager.session.lock().await.session_id.is_none());
    }

    #[test]
    fn peer_cert_not_after_renvoie_none_sur_pem_invalide() {
        assert!(peer_cert_not_after("n'importe quoi").is_none());
    }
}
