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

#[cfg(test)]
use std::future::Future;
use std::path::PathBuf;
#[cfg(test)]
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
mod manifest;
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
    /// Note d'auto-mise-à-jour (G4/F6.2.2) : pourquoi le binaire
    /// installé diffère de `expected_version` sans auto-installation
    /// (chemin personnalisé, version plus récente, release publiée
    /// désalignée) — contrairement à `detail`, ce message survit au
    /// lancement du daemon.
    pub update_note: Option<String>,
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
    /// Génération du dernier `load` reçu (commence à 1) : chaque
    /// tâche de lecture/préchauffage capture sa génération et n'agit
    /// que si elle est encore la dernière. Le sessionId Cast est
    /// CONSTANT entre deux LOAD d'une même session (CAST_PLAN §28) :
    /// c'est la génération, et non le sessionId, qui distingue deux
    /// chargements consécutifs.
    load_generation: AtomicU64,
    /// Génération dont le lancement (préchauffage OU lecture
    /// immédiate) est en vol (0 = aucune) : le tick traite la session
    /// comme vivante et pause/seek sont mémorisés jusqu'à la fin du
    /// lancement. Une tâche périmée ne peut jamais l'effacer : la
    /// remise à zéro est gardée par comparaison de génération.
    pending_load_generation: AtomicU64,
    /// Seam de test (`#[cfg(test)]`, G8/F6.2.6) : quand présent,
    /// chaque préchauffage attend `true` sur ce canal au lieu de
    /// sonder l'URL par HTTP (les tests contrôlent la durée de
    /// propagation, sans réseau). Zéro coût en production.
    #[cfg(test)]
    warm_up_release: Mutex<Option<tokio::sync::watch::Receiver<bool>>>,
    /// Seam de test (`#[cfg(test)]`, G8/F6.2.6) : quand présent,
    /// remplace le lancement de mpv — enregistre (URL, commandes
    /// mémorisées) sans lecteur. Zéro coût en production.
    #[cfg(test)]
    play_recorder: Mutex<Option<PlayRecorder>>,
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
    /// Cible de seek regroupée (S-debounce) : (position, génération du
    /// load au moment du seek) — la génération évite d'appliquer un
    /// seek d'une piste remplacée entre-temps.
    seek_updates: watch::Sender<(f64, u64)>,
    /// Récepteur pas encore consommé par la tâche de regroupement des
    /// seeks (démarrée dans `watch()`).
    seek_rx: Mutex<Option<watch::Receiver<(f64, u64)>>>,
    /// Suivi du gel de position (watchdog), par session de lecture.
    stall: Mutex<StallTracker>,
    /// Seam de test (S-debounce) : quand présent, remplace
    /// `player.seek` — enregistre la position sans lecteur.
    #[cfg(test)]
    seek_recorder: Mutex<Option<SeekRecorder>>,
    /// Une tentative d'auto-mise à jour par démarrage (F2.4/R3e) :
    /// jamais deux téléchargements dans la même vie du serveur.
    auto_update_attempted: AtomicBool,
    /// Note d'auto-mise-à-jour (G4/F6.2.2) : contrairement à
    /// `last_error`, jamais effacée au lancement du daemon — la
    /// cause (chemin personnalisé, version désalignée) persiste tant
    /// qu'elle existe.
    update_note: RwLock<Option<String>>,
    /// Seam de test (G8) : quand présent, remplace le téléchargement
    /// réel de l'auto-mise-à-jour et retourne la version « installée
    /// » — les scénarios (chemin personnalisé, anti-boucle, une
    /// seule tentative) sont couverts sans réseau.
    #[cfg(test)]
    install_hook: Mutex<Option<InstallHook>>,
    last_error: RwLock<Option<String>>,
}

/// Suivi du gel de position pour le watchdog de relance : pure et
/// testée seule — `report_tick` l'alimente chaque seconde.
#[derive(Debug, Default)]
struct StallTracker {
    /// Dernière position observée en lecture.
    last_position: Option<f64>,
    /// Gel constaté depuis cet instant.
    frozen_since: Option<Instant>,
    /// Relances consécutives sans progression.
    relaunches: u32,
}

impl StallTracker {
    /// Observe une position : retourne la position de relance quand
    /// le gel dure trop (lecture, position gelée, budget de relances
    /// non épuisé). Remet le compteur à zéro dès que la lecture
    /// progresse (ou qu'on sort de la lecture).
    fn observe(
        &mut self,
        playing: bool,
        position: Option<f64>,
        now: Instant,
        after: Duration,
        max_relaunches: u32,
        epsilon: f64,
    ) -> Option<f64> {
        // Aucune position : le lecteur démarre (relance du watchdog,
        // ouverture du flux). Ne ni mettre à jour l'état ni remettre le
        // budget à zéro — sinon chaque relance repart avec un budget
        // neuf et le watchdog boucle à l'infini sur un flux que le
        // sender ne peut pas servir (§34).
        let position = position?;
        let frozen = playing
            && matches!(self.last_position, Some(last) if (position - last).abs() < epsilon);
        if !frozen {
            if self.last_position != Some(position) {
                self.relaunches = 0;
            }
            self.last_position = Some(position);
            self.frozen_since = None;
            return None;
        }
        let since = self.frozen_since.get_or_insert(now);
        if now.duration_since(*since) >= after && self.relaunches < max_relaunches {
            self.relaunches += 1;
            *since = now;
            Some(position)
        } else {
            None
        }
    }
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

/// Seam de test : enregistre (URL, commandes mémorisées) à la place
/// du lancement de mpv (F1.4).
#[cfg(test)]
type PlayRecorder = Arc<dyn Fn(&str, PendingWarmCommands) + Send + Sync>;

/// Seam de test (S-debounce) : enregistreur de seeks sans lecteur.
#[cfg(test)]
type SeekRecorder = Arc<dyn Fn(f64) + Send + Sync>;
/// Seam de test (G8/F6.2.1) : remplace le téléchargement de
/// l'auto-mise-à-jour et retourne la version « installée » après
/// coup (`None` = illisible).
#[cfg(test)]
pub(crate) type InstallHook = std::sync::Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<String>, VibecastInstallError>> + Send>>
        + Send
        + Sync,
>;

/// État interne de la session : ce que le pont connaît (sessionId
/// vibecast) plus ce que l'API expose.
#[derive(Default)]
struct CastInternal {
    /// Identifiant de session vibecast (pour les rapports d'état).
    session_id: Option<String>,
    /// Session exposée (None = rien en lecture).
    public: Option<CastSession>,
    /// Pause/seek reçus pendant un préchauffage : mpv ne tourne pas
    /// encore, la commande est mémorisée puis appliquée au
    /// lancement du média concerné (remise à zéro à chaque `load`).
    pending: PendingWarmCommands,
    /// Flux en lecture (URL + en-têtes) : le watchdog de gel
    /// relance mpv dessus, à la position figée.
    media_url: Option<String>,
    media_headers: Vec<(String, String)>,
    /// Manifest DASH réécrit audio seul (§34/§35, option A) : servi à
    /// mpv par l'API (`/api/cast/manifest/<token>.mpd`). Remplacé au
    /// `load` suivant, vidé avec la session.
    manifest_rewrite: Option<ManifestRewrite>,
}

/// Manifest DASH audio seul en attente d'être servi à mpv par la
/// route `GET /api/cast/manifest/<name>` (cf. `manifest::Rewritten`).
struct ManifestRewrite {
    /// Nom de fichier servi (`<token>.mpd`) — sert de jeton.
    name: String,
    /// MPD audio seul (adaptation sets vidéo retirés).
    content: String,
}

/// Commande à appliquer au mpv lancé en fin de préchauffage.
#[derive(Default, Clone, Copy, Debug)]
struct PendingWarmCommands {
    paused: Option<bool>,
    seek: Option<f64>,
}

impl CastManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<crate::api::ws::Event>,
    ) -> Self {
        let (volume_updates, volume_rx) = watch::channel(CastVolumeUpdate::default());
        let (seek_updates, seek_rx) = watch::channel((0.0_f64, 0_u64));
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
            load_generation: AtomicU64::new(0),
            pending_load_generation: AtomicU64::new(0),
            #[cfg(test)]
            warm_up_release: Mutex::new(None),
            #[cfg(test)]
            play_recorder: Mutex::new(None),
            auto_update_attempted: AtomicBool::new(false),
            update_note: RwLock::new(None),
            #[cfg(test)]
            install_hook: Mutex::new(None),
            streaming_started_hook: Mutex::new(None),
            volume_hook: Mutex::new(None),
            volume_updates,
            volume_rx: Mutex::new(Some(volume_rx)),
            seek_updates,
            seek_rx: Mutex::new(Some(seek_rx)),
            stall: Mutex::new(StallTracker::default()),
            #[cfg(test)]
            seek_recorder: Mutex::new(None),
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
        // R15/F2.5 : les réglages du récepteur (grâces, ids DMR,
        // alias) n'existent que depuis 0.2.2-dmr11 — un binaire plus
        // ancien (chemin personnalisé, mise à jour réseau échouée)
        // les refuse et meurt aussitôt. Ne pas les passer, le
        // récepteur démarre alors sur ses défauts ; le statut expose
        // cast_daemon_old pour le signaler.
        let supports_settings = !install::is_outdated(
            tokio::time::timeout(Duration::from_secs(5), install::installed_version(&binary))
                .await
                .ok()
                .flatten()
                .as_deref(),
            install::VIBECAST_SETTINGS_MIN_VERSION,
        );
        if !supports_settings {
            tracing::warn!(
                binary = %binary,
                "Cast : vibecast trop ancien pour les réglages du récepteur (dmr11 requis) — lancement avec les défauts"
            );
        }
        if let Err(err) = self
            .daemon
            .spawn(move || {
                let mut command = tokio::process::Command::new(&binary);
                command
                    .arg("--data-dir")
                    .arg(&data_dir)
                    .arg("--player-port")
                    .arg(port.to_string());
                if supports_settings {
                    // Réglages du récepteur (patch dmr11) : grâces de
                    // reconnexion, ids d'apps DMR supplémentaires, alias.
                    command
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
        // G1/F6.1.1 : toute tâche de lancement/préchauffage en vol
        // devient périmée — sinon, réveillée par sa porte, elle
        // lancerait un mpv orphelin et le hook streaming_started
        // couperait la source qui vient d'être démarrée.
        self.invalidate_pending_loads().await;
        self.player.stop().await;
        if session_id.is_some() {
            *self.pending_idle.lock().await = session_id;
        }
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
    }

    /// Rend périmées toutes les tâches de lancement/préchauffage en
    /// vol (G1/F6.1.1) : la génération avance (les gardes échouent),
    /// la fenêtre de lancement se referme et les commandes
    /// mémorisées tombent. **Tout chemin qui vide la session doit
    /// passer par ici** (grep : `clear_session`, `stop_playback`).
    async fn invalidate_pending_loads(&self) {
        self.load_generation.fetch_add(1, Ordering::Relaxed);
        self.pending_load_generation.store(0, Ordering::Relaxed);
        self.session.lock().await.pending = PendingWarmCommands::default();
    }

    async fn clear_session(&self) {
        // Le verrou n'est tenu ni pendant l'arrêt SIGTERM de mpv ni
        // pendant la suppression de la socket (R14/F1.6) : report_tick
        // et le pont restent servis pendant l'arrêt.
        {
            let mut session = self.session.lock().await;
            session.public = None;
            session.session_id = None;
            session.media_url = None;
            session.media_headers = Vec::new();
            session.manifest_rewrite = None;
        }
        // Rend périmée toute tâche de lecture/préchauffage en vol
        // (elle ne lancera pas de mpv orphelin) et referme la
        // fenêtre de lancement.
        self.invalidate_pending_loads().await;
        self.player.stop().await;
    }

    /// Contenu du manifest DASH réécrit pour le nom demandé
    /// (`<token>.mpd`), s'il existe — servi par
    /// `GET /api/cast/manifest/<name>`. `None` : mauvais jeton ou
    /// plus de manifest en cours (la session a changé ou cessé).
    pub(crate) async fn rewritten_manifest(&self, name: &str) -> Option<String> {
        let session = self.session.lock().await;
        session
            .manifest_rewrite
            .as_ref()
            .filter(|manifest| manifest.name == name)
            .map(|manifest| manifest.content.clone())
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
    /// la release épinglée s'il est **strictement plus ancien**
    /// (F2.1–F2.4/R3) :
    /// - seuls les binaires que PiOndes a installés
    ///   (`~/.local/bin/vibecast`) sont mis à jour : un chemin
    ///   personnalisé (playbook, build locale) n'est ni remplacé ni
    ///   réécrit — le badge de la vue Cast reste la seule signalétique ;
    /// - une version plus récente n'est jamais rétrogradée ;
    /// - client HTTP borné (connexion 10 s, total 120 s) et sonde
    ///   `--version` bornée (5 s) : un réseau bloqué ne gèle pas le
    ///   superviseur ;
    /// - une seule tentative par démarrage : si la release publiée
    ///   n'annonce pas `VIBECAST_VERSION`, l'écart remonte dans
    ///   `last_error` au lieu de re-télécharger en boucle.
    async fn ensure_current_vibecast(self: &Arc<Self>) -> Result<(), VibecastInstallError> {
        if !self.config.read().await.cast_enabled {
            return Ok(());
        }
        if self.auto_update_attempted.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        // Nom nu résolu via le PATH (G4/F6.2.3) : le défaut
        // `vibecast` devient le chemin réel avant la décision « géré
        // ou personnalisé ».
        let raw = self.config.read().await.vibecast_path.clone();
        let binary = install::resolve_binary_path(&raw);
        let managed_path = install::install_path();
        self.update_if_needed(
            &binary,
            &managed_path.display().to_string(),
            install::VIBECAST_VERSION,
        )
        .await
    }

    /// Cœur testable de l'auto-mise-à-jour (G4/F6.2.1) : la décision
    /// est pure (`install::update_decision`), le téléchargement est
    /// derrière un seam `#[cfg(test)]`, et les chemins sont des
    /// paramètres — les tests n'approchent jamais le vrai
    /// `~/.local/bin`. Jamais `block_in_place` (qui panique sous le
    /// runtime `current_thread` des tests) : la comparaison de
    /// chemins passe par `spawn_blocking`.
    async fn update_if_needed(
        self: &Arc<Self>,
        binary: &str,
        managed_path: &str,
        expected: &str,
    ) -> Result<(), VibecastInstallError> {
        let available = binary_available(binary);
        // Sonde --version bornée (F2.1/R3d) : un binaire qui pend ne
        // gèle pas la décision.
        let probe = if available {
            tokio::time::timeout(Duration::from_secs(5), install::installed_version(binary))
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let managed = {
            let binary = binary.to_string();
            let managed_path = managed_path.to_string();
            tokio::task::spawn_blocking(move || install::same_path(&binary, &managed_path))
                .await
                .unwrap_or(false)
        };
        match install::update_decision(available, managed, probe.as_deref(), expected) {
            install::UpdateDecision::Skip(note) => {
                if let Some(note) = note {
                    tracing::info!("Cast : vibecast — {note}");
                    *self.update_note.write().await = Some(note);
                }
                return Ok(());
            }
            install::UpdateDecision::Install => {}
        }
        tracing::info!(
            expected,
            installed = probe.as_deref().unwrap_or("inconnue"),
            path = %binary,
            "Cast : vibecast obsolète — mise à jour automatique"
        );
        let now_installed = self.fetch_and_install(managed_path).await?;
        // Anti-boucle (F2.4) : si la release publiée n'annonce pas la
        // version attendue, le dire une fois pour toutes au lieu de
        // re-télécharger à chaque démarrage. Dans `update_note`
        // (F6.2.2) : `last_error` est effacé au lancement suivant du
        // daemon et le message disparaissait.
        if now_installed.as_deref() != Some(expected) {
            let message = format!(
                "la release publiée annonce {}, attendu {expected} — empreintes ou release à corriger",
                now_installed.as_deref().unwrap_or("une version illisible"),
            );
            tracing::error!("Cast : {message}");
            *self.update_note.write().await = Some(message);
            return Ok(());
        }
        // Le daemon tourne peut-être sur l'ancien binaire : l'arrêter,
        // la boucle de surveillance le relance sur le nouveau.
        self.daemon.stop().await;
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        Ok(())
    }

    /// Télécharge la release épinglée puis sonde la version
    /// effectivement installée. Seam de test (G8/F6.2.1) : quand
    /// `install_hook` est posé, il remplace le téléchargement et
    /// fournit la version « installée » — sans réseau.
    async fn fetch_and_install(
        self: &Arc<Self>,
        managed_path: &str,
    ) -> Result<Option<String>, VibecastInstallError> {
        #[cfg(test)]
        {
            let hook = self.install_hook.lock().await.clone();
            if let Some(hook) = hook {
                return hook().await;
            }
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|err| VibecastInstallError::Download(err.to_string()))?;
        install::install(&http).await?;
        Ok(tokio::time::timeout(
            Duration::from_secs(5),
            install::installed_version(managed_path),
        )
        .await
        .ok()
        .flatten())
    }

    /// Tâche de regroupement des seeks (S-debounce) : démarvée par
    /// `watch()` — attend l'accalmie (SEEK_DEBOUNCE sans nouveau seek)
    /// puis n'applique que la dernière cible au lecteur.
    async fn spawn_seek_debouncer(self: &Arc<Self>) {
        let Some(mut rx) = self.seek_rx.lock().await.take() else {
            return;
        };
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if rx.changed().await.is_err() {
                    return;
                }
                let (mut target, mut generation) = *rx.borrow_and_update();
                // Fenêtre de regroupement : tout nouveau seek re-arme
                // le compte à rebours ; seule la dernière cible part
                // au lecteur.
                loop {
                    match tokio::time::timeout(Self::SEEK_DEBOUNCE, rx.changed()).await {
                        Ok(Ok(())) => {
                            let latest = *rx.borrow_and_update();
                            target = latest.0;
                            generation = latest.1;
                        }
                        Ok(Err(_)) => return,
                        Err(_) => break,
                    }
                }
                // Un load plus récent est arrivé entre-temps : le seek
                // visait l'ancienne piste, ne pas déplacer la nouvelle.
                if manager.load_generation.load(Ordering::Relaxed) != generation {
                    tracing::debug!("Cast : seek périmé ignoré (load remplacé)");
                    continue;
                }
                #[cfg(test)]
                {
                    let recorder = manager.seek_recorder.lock().await.clone();
                    if let Some(recorder) = recorder {
                        recorder(target);
                        continue;
                    }
                }
                let _ = manager.player.seek(target).await;
            }
        });
    }

    /// Boucle de surveillance : maintient le daemon vivant tant que la
    /// source est activée, et connecte le pont joueur dès que le daemon
    /// écoute (reconnexion automatique, y compris après un crash du
    /// daemon relayé par le superviseur).
    pub async fn watch(self: Arc<Self>) {
        // Mise à jour automatique (détachée, F2.1/R3c) : un
        // téléchargement lent ou bloqué ne retarde PAS le démarrage du
        // daemon — il démarre sur l'ancien binaire ; l'installation
        // réussie l'arrête et la boucle ci-dessous le relance sur le
        // nouveau. Échec réseau : avertissement, l'ancien binaire
        // continue de servir.
        {
            let manager = Arc::clone(&self);
            tokio::spawn(async move {
                if let Err(err) = manager.ensure_current_vibecast().await {
                    tracing::warn!(error = %err, "Cast : mise à jour automatique de vibecast impossible");
                }
            });
        }
        self.spawn_volume_applier().await;
        self.spawn_seek_debouncer().await;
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
                // Mort-né (R15/F2.5) : le daemon est mort en moins de
                // 2 s — exposer la cause (première ligne de son
                // stderr) au lieu d'une boucle de relance muette.
                if let Some(exit) = self.daemon.last_exit().await {
                    let last_spawn = *self.last_daemon_spawn.lock().await;
                    if !exit.intentional && last_spawn.elapsed() < Duration::from_secs(2) {
                        let stderr = self
                            .daemon
                            .first_stderr_line()
                            .await
                            .map(|line| format!(" : {line}"))
                            .unwrap_or_default();
                        let message =
                            format!("vibecast mort aussitôt lancé ({}){stderr}", exit.detail);
                        tracing::warn!("Cast : {message}");
                        *self.last_error.write().await = Some(message);
                    }
                }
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

    /// Regroupement des seeks (S-debounce) : un scrub rapide émet un
    /// seek par image de drag ; ne transmettre à mpv que le dernier
    /// après cette accalmie — chaque seek intermédiaire forcerait le
    /// lecteur à re-demander ses segments (storm observé : ~30 seeks
    /// d'affilée figent le flux DASH servi par le proxy du sender).
    const SEEK_DEBOUNCE: Duration = Duration::from_millis(500);
    /// Watchdog de gel : position immobile depuis ce délai en lecture
    /// (mpv vivant, pas en pause, pas en fin de piste, pas de
    /// lancement en vol) → le flux ne vient plus, relancer mpv.
    const STALL_RELAUNCH_AFTER: Duration = Duration::from_secs(15);
    /// Watchdog de gel : au plus ce nombre de relances consécutives
    /// sans progression — au-delà, abandon (le flux ne vient pas)
    /// sans boucler à l'infini.
    const STALL_MAX_RELAUNCHES: u32 = 3;
    /// Watchdog de gel : deux positions à moins de cet écart (s)
    /// sont « gelées » (1 s de tick, la lecture avance ~1 s/tick).
    const STALL_EPSILON: f64 = 0.25;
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
    /// L'URL vise-t-elle le CDN googlevideo (jeton à propagation
    /// différée) ? Le test porte sur le **nom d'hôte** (R12/F1.5) :
    /// `url.contains(".googlevideo.com/")` laissait passer
    /// `http://x/?a=.googlevideo.com/` et tout argument contenant
    /// la chaîne.
    fn needs_warm_up(url: &str) -> bool {
        let Ok(parsed) = reqwest::Url::parse(url) else {
            return false;
        };
        parsed.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("googlevideo.com")
                || host
                    .strip_suffix(".googlevideo.com")
                    .is_some_and(|sub| !sub.is_empty() && !sub.contains('.'))
        })
    }

    /// Applique les pause/seek mémorisés pendant un préchauffage
    /// (parking F1.3) — factored pour le seam `play_recorder`.
    async fn apply_pending_warm_commands(player: &CastPlayer, pending: &PendingWarmCommands) {
        if let Some(paused) = pending.paused {
            let _ = player.set_paused(paused).await;
        }
        if let Some(position) = pending.seek {
            let _ = player.seek(position).await;
        }
    }

    /// Préchauffage : sonde HTTP réelle, ou porte de test si un
    /// canal de libération est installé (F1.4 : les tests contrôlent
    /// la durée de propagation sans réseau ni CDN).
    async fn run_warm_up(&self, url: &str, headers: &[(String, String)]) {
        #[cfg(test)]
        {
            let gate = self.warm_up_release.lock().await.clone();
            if let Some(mut gate) = gate {
                loop {
                    if *gate.borrow_and_update() {
                        return;
                    }
                    if gate.changed().await.is_err() {
                        return;
                    }
                }
            }
        }
        self.warm_up_media(url, headers).await;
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

    /// Une session de pont : connexion WebSocket au daemon, enregistre
    /// le joueur audio-only, traite les commandes et rapporte l'état
    /// chaque seconde. Retourne quand la connexion tombe (reconnexion
    /// par la boucle `watch`).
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
                    // Flux courant pour le watchdog de gel : relance de
                    // mpv à la position figée sur la même URL.
                    session.media_url = Some(url.to_string());
                    session.media_headers = headers.clone();
                    // Nouveau média : le manifest réécrit éventuel de
                    // l'ancien ne doit plus être servi (celui du
                    // nouveau flux, s'il réussit, le remplacera).
                    session.manifest_rewrite = None;
                    session.public = Some(CastSession {
                        title: title.clone(),
                        subtitle,
                        image_url,
                        duration,
                        position: Some(start_time),
                        state: String::from("playing"),
                    });
                }
                // Nouveau média : le watchdog repart de zéro.
                {
                    let mut stall = self.stall.lock().await;
                    *stall = StallTracker::default();
                }
                // Les jetons de certains CDN (googlevideo) mettent ~30–60 s
                // à propager après résolution : une URL fraîche répond 403
                // à toute requête pendant cette fenêtre et mpv mourrait
                // avant le premier octet. Le préchauffage ne concerne QUE
                // ces URL : toute autre source (radio, podcast, fichier
                // local) doit partir immédiatement — l'attendre 75 s
                // déclenche l'abandon côté sender (Radio France).
                //
                // Le lancement vit dans sa propre tâche (P8/F1.6) : même
                // la branche immédiate attend la socket IPC (jusqu'à 5 s)
                // et ne doit pas bloquer la boucle du pont (pause, seek,
                // stop, tick). Chaque tâche capture sa génération : si
                // un `load` plus récent arrive entre-temps, la tâche
                // périmée ne lance RIEN (le sessionId est constant entre
                // deux LOAD, CAST_PLAN §28 — c'est la génération qui
                // protège).
                let generation = self.load_generation.fetch_add(1, Ordering::Relaxed) + 1;
                {
                    let mut session = self.session.lock().await;
                    session.pending = PendingWarmCommands::default();
                }
                if Self::needs_warm_up(url) {
                    // Pendant la fenêtre de propagation (30-75 s),
                    // l'ancien mpv continuerait de jouer l'ancienne
                    // piste : l'arrêter immédiatement.
                    self.player.stop().await;
                }
                // Génération en vol (préchauffage OU lancement
                // immédiat) : le tick la traitera comme vivante et
                // pause/seek seront mémorisés tant qu'elle n'a pas
                // fini.
                self.pending_load_generation
                    .store(generation, Ordering::Relaxed);
                let manager = Arc::clone(self);
                let load_url = url.to_string();
                let load_headers = headers.clone();
                let load_title = title.clone();
                tokio::spawn(async move {
                    if Self::needs_warm_up(&load_url) {
                        manager.run_warm_up(&load_url, &load_headers).await;
                    }
                    // Garde de génération : une tâche périmée ne doit
                    // ni lancer un mpv orphelin, ni toucher l'état
                    // d'une tâche plus récente (pending_load_generation
                    // compris). Le test porte sur la génération, pas
                    // sur le sessionId.
                    if manager.load_generation.load(Ordering::Relaxed) != generation {
                        tracing::debug!("Cast : load remplacé avant le lancement, lecture annulée");
                        return;
                    }
                    // Manifest DASH audio seul (§34-§36, option A) :
                    // les adaptation sets vidéo sont retirés — PiOndes
                    // ne diffuse jamais la vidéo. Quand le manifest se
                    // réduit à un fichier audio unique, il est joué
                    // directement : le demuxer DASH de lavf ouvre ses
                    // médias dans des sous-flux NON cherchables (tout
                    // seek éloigné y meurt en « partial file », §36).
                    // Le MPD multi-représentations restant est servi
                    // par l'API — un fichier local serait bloqué par la
                    // whitelist de protocoles de lavf (§35). Tout échec
                    // se replie silencieusement sur l'URL d'origine
                    // (leçon §31).
                    let load_url = {
                        let api_base =
                            format!("http://127.0.0.1:{}", manager.config.read().await.http_port);
                        match manifest::audio_only(&load_url, &load_headers, &api_base).await {
                            Some(rewritten) => {
                                // Le téléchargement (borné) a pris du
                                // temps : une tâche plus récente a pu
                                // passer — sa session ne doit pas être
                                // écrasée.
                                if manager.load_generation.load(Ordering::Relaxed) != generation {
                                    tracing::debug!(
                                        "Cast : load remplacé pendant la réécriture du manifest, lecture annulée"
                                    );
                                    return;
                                }
                                match rewritten {
                                    manifest::Rewritten::Direct(url) => {
                                        let mut session = manager.session.lock().await;
                                        session.media_url = Some(url.clone());
                                        session.manifest_rewrite = None;
                                        url
                                    }
                                    manifest::Rewritten::Manifest { url, name, content } => {
                                        let mut session = manager.session.lock().await;
                                        session.media_url = Some(url.clone());
                                        session.manifest_rewrite =
                                            Some(ManifestRewrite { name, content });
                                        tracing::info!(
                                            "Cast : manifest réécrit audio seul (adaptation set vidéo retiré)"
                                        );
                                        url
                                    }
                                }
                            }
                            None => load_url,
                        }
                    };
                    // Seam de test : lecteur remplacé par un
                    // enregistreur, sans mpv (cf. tests F1.4,
                    // `#[cfg(test)]` G8/F6.2.6).
                    #[cfg(test)]
                    let recording = manager.play_recorder.lock().await.clone().is_some();
                    #[cfg(not(test))]
                    let recording = false;
                    if !recording {
                        match manager
                            .player
                            .play(
                                &mpv_path,
                                &load_url,
                                start_time,
                                load_title.as_deref(),
                                &load_headers,
                            )
                            .await
                        {
                            Ok(()) => {}
                            Err(err) => {
                                tracing::warn!(error = %err, "Cast : lancement de mpv impossible");
                                // G2/F6.1.4 : une tâche périmée (un load
                                // plus récent est arrivé) n'efface ni la
                                // session ni le lecteur de la tâche
                                // récente.
                                if manager.load_generation.load(Ordering::Relaxed) != generation {
                                    tracing::debug!(
                                        "Cast : lancement périmé échoué — session récente préservée"
                                    );
                                    return;
                                }
                                if manager.pending_load_generation.load(Ordering::Relaxed)
                                    == generation
                                {
                                    manager.pending_load_generation.store(0, Ordering::Relaxed);
                                }
                                // DIAG 0.7.22-noF6.1.6 : plus de
                                // rapport LOAD_FAILED (G3/F6.1.6 retiré
                                // — soupçon de régression YTM : le sender
                                // sautait à la piste suivante sur un
                                // échec même transitoire). L'échec reste
                                // journalisé (warn), la session est
                                // libérée, sans erreur envoyée.
                                manager.clear_session().await;
                                let _ = manager.events.send(crate::api::ws::Event::SourceChanged);
                                return;
                            }
                        }
                    }
                    // G2/F6.1.3 : la garde est évaluée *avant*
                    // play() — un load plus récent a pu arriver
                    // *pendant* (play() tient le verrou de
                    // lancement, pas la queue). Ne toucher l'état
                    // que si la génération est encore la nôtre.
                    if manager.load_generation.load(Ordering::Relaxed) != generation {
                        tracing::debug!(
                            "Cast : load remplacé pendant le lancement — état préservé"
                        );
                        return;
                    }
                    // Fermer la fenêtre de lancement de cette
                    // génération : les pause/seek suivants iront
                    // directement au lecteur. La remise à zéro
                    // reste gardée par génération — une tâche
                    // périmée ne peut pas refermer celle d'une autre.
                    if manager.pending_load_generation.load(Ordering::Relaxed) == generation {
                        manager.pending_load_generation.store(0, Ordering::Relaxed);
                    }
                    // Pause/seek reçus pendant le préchauffage : les
                    // appliquer maintenant, pas de commande perdue.
                    let pending = {
                        let mut session = manager.session.lock().await;
                        std::mem::take(&mut session.pending)
                    };
                    #[cfg(test)]
                    if let Some(recorder) = manager.play_recorder.lock().await.clone() {
                        recorder(&load_url, pending);
                    } else {
                        Self::apply_pending_warm_commands(&manager.player, &pending).await;
                    }
                    #[cfg(not(test))]
                    Self::apply_pending_warm_commands(&manager.player, &pending).await;
                    if let Some(hook) = manager.streaming_started_hook.lock().await.clone() {
                        hook();
                    }
                    let _ = manager.events.send(crate::api::ws::Event::SourceChanged);
                });
                let _ = send_state(sink, &session_id, "PLAYING", Some(start_time), duration).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "play" => {
                self.park_or_apply_paused(false).await;
                self.set_session_state("playing").await;
                let _ = send_state(sink, &session_id, "PLAYING", None, None).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "pause" => {
                self.park_or_apply_paused(true).await;
                self.set_session_state("paused").await;
                let _ = send_state(sink, &session_id, "PAUSED", None, None).await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
            "seek" => {
                let position = message
                    .get("position")
                    .and_then(|p| p.as_f64())
                    .unwrap_or_default();
                if self.pending_load_generation.load(Ordering::Relaxed) != 0 {
                    // Lancement en vol : mémoriser (le dernier gagne),
                    // appliqué au lancement — pas de regroupement ici,
                    // le parking ne garde de toute façon qu'une valeur.
                    self.session.lock().await.pending.seek = Some(position);
                } else {
                    // Regroupement (S-debounce) : un scrub rapide émet
                    // un seek par image de drag ; chaque seek forcerait
                    // mpv à re-demander ses segments. Seul le dernier
                    // part au lecteur après l'accalmie, gardé par
                    // génération (un seek d'une piste remplacée
                    // entre-temps ne s'applique pas à la nouvelle).
                    let generation = self.load_generation.load(Ordering::Relaxed);
                    let _ = self.seek_updates.send((position, generation));
                }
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

    /// Pause/reprise : direct si un mpv tourne, mémorisée si un
    /// préchauffage est en cours (mpv pas encore lancé — la commande
    /// sera appliquée au lancement, F1.3/R2).
    async fn park_or_apply_paused(&self, paused: bool) {
        if self.pending_load_generation.load(Ordering::Relaxed) != 0 {
            self.session.lock().await.pending.paused = Some(paused);
        } else {
            let _ = self.player.set_paused(paused).await;
        }
    }

    /// Seek : direct si un mpv tourne, mémorisé pendant un
    /// préchauffage (F1.3/R2).
    /// Tick d'état : rapport de position pendant la lecture, IDLE à
    /// l'arrêt externe (exclusivité), IDLE à la fin naturelle.
    async fn report_tick(
        self: &Arc<Self>,
        sink: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
    ) {
        // DIAG 0.7.22-noF6.1.6 : le rapport LOAD_FAILED (G3/F6.1.6)
        // est retiré — soupçon de régression YTM (le sender sautait à
        // la piste suivante sur un échec de lancement même
        // transitoire, cf. section précédente).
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
        if self.pending_load_generation.load(Ordering::Relaxed) != 0 {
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

        // Watchdog de gel (S-stall) : mpv vivant, pas en pause, pas en
        // fin de piste — et position figée : le flux ne vient plus
        // (proxy du sender saturé par une rafale de seeks, CDN
        // bloqué). Relancer mpv sur le même flux à la position figée,
        // borné pour ne pas boucler. L'esprit P8 : un lecteur bloqué ne
        // fige jamais le pont.
        let playing = state == "playing";
        let relaunch_at = {
            let mut stall = self.stall.lock().await;
            stall.observe(
                playing,
                position,
                Instant::now(),
                Self::STALL_RELAUNCH_AFTER,
                Self::STALL_MAX_RELAUNCHES,
                Self::STALL_EPSILON,
            )
        };
        if let Some(position) = relaunch_at {
            tracing::warn!(
                position,
                "Cast : position figée en lecture — relance du flux"
            );
            let (url, headers, alive) = {
                let session = self.session.lock().await;
                (
                    session.media_url.clone(),
                    session.media_headers.clone(),
                    session.session_id.is_some(),
                )
            };
            if let (Some(url), true) = (url, alive) {
                let manager = Arc::clone(self);
                let mpv_path = self.config.read().await.media_player_path.clone();
                tokio::spawn(async move {
                    // Pas de LOAD_FAILED au sender sur échec (CAST_PLAN
                    // §31 : jamais d'error sur un échec possiblement
                    // transitoire) — journalisé, session inchangée.
                    if let Err(err) = manager
                        .player
                        .play(&mpv_path, &url, position, None, &headers)
                        .await
                    {
                        tracing::warn!(error = %err, "Cast : relance après gel impossible");
                    }
                });
            }
        }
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
        let update_note = self.update_note.read().await.clone();
        CastStatus {
            update_note,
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
        } else if install::is_outdated(
            status.installed_version.as_deref(),
            install::VIBECAST_SETTINGS_MIN_VERSION,
        ) {
            // R15 : le daemon tourne (ou va tourner) sur ses défauts,
            // trop ancien pour les réglages du récepteur.
            "cast_daemon_old"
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

    /// Sink de test pour le pont : enregistre les messages texte
    /// envoyés à vibecast, sans réseau (F1.4).
    #[derive(Default)]
    struct RecordingSink {
        sent: Vec<String>,
    }

    impl futures_util::Sink<Message> for RecordingSink {
        type Error = tokio_tungstenite::tungstenite::Error;

        fn poll_ready(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn start_send(self: std::pin::Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            if let Message::Text(text) = item {
                self.get_mut().sent.push(text.to_string());
            }
            Ok(())
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// Manager de pont de test : préchauffage piloté par une porte
    /// `watch` (aucun réseau), lecteur remplacé par un enregistreur
    /// (aucun mpv). Retourne le manager, l'émetteur de libération et
    /// les lancements enregistrés (url, commandes mémorisées).
    async fn bridged_manager(
        tag: &str,
    ) -> (
        Arc<CastManager>,
        watch::Sender<bool>,
        std::sync::Arc<std::sync::Mutex<Vec<(String, PendingWarmCommands)>>>,
    ) {
        let dir = isolated_dir(tag);
        let mut config = crate::api::tests::test_config();
        config.cast_enabled = true;
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(config)),
            dir.join("piondes.toml"),
            events,
        ));
        let (release_tx, release_rx) = watch::channel(false);
        *manager.warm_up_release.lock().await = Some(release_rx);
        let recorded: std::sync::Arc<std::sync::Mutex<Vec<(String, PendingWarmCommands)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = std::sync::Arc::clone(&recorded);
        *manager.play_recorder.lock().await = Some(Arc::new(move |url, pending| {
            rec.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((url.to_string(), pending));
        }));
        (manager, release_tx, recorded)
    }

    /// Variante de `bridged_manager` sans enregistreur de lancement
    /// (G2/F6.1.5) : le vrai chemin `CastPlayer::play` tourne, avec
    /// un lanceur de test injecté — la course de lancement est
    /// couverte sans mpv ni réseau.
    async fn bridged_player_manager(tag: &str) -> (Arc<CastManager>, watch::Sender<bool>) {
        let dir = isolated_dir(tag);
        let mut config = crate::api::tests::test_config();
        config.cast_enabled = true;
        let (events, _rx) = broadcast::channel(16);
        let manager = Arc::new(CastManager::new(
            Arc::new(RwLock::new(config)),
            dir.join("piondes.toml"),
            events,
        ));
        let (release_tx, release_rx) = watch::channel(false);
        *manager.warm_up_release.lock().await = Some(release_rx);
        (manager, release_tx)
    }

    /// G2 (F6.0.3) : deux LOAD rapprochés — le 1er lancement est
    /// lent puis échoue, le 2e réussit. La branche d'erreur de la
    /// tâche périmée ne doit PAS détruire la session du lancement
    /// le plus récent.
    #[tokio::test]
    async fn tache_perimee_ne_detruit_pas_la_session_recente() {
        let (manager, _release) = bridged_player_manager("g2-race").await;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_hook = std::sync::Arc::clone(&calls);
        manager
            .player
            .set_test_launcher(std::sync::Arc::new(move || {
                let hook = std::sync::Arc::clone(&calls_hook);
                Box::pin(async move {
                    let n = hook.fetch_add(1, Ordering::Relaxed);
                    if n == 0 {
                        // Premier lancement : lent, puis échec — la
                        // tâche de la 2e URL aura déjà pris le dessus.
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        Err(PlayerError::Spawn("lent et échoué".into()))
                    } else {
                        Ok(())
                    }
                })
            }))
            .await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://stream.example/a.mp3"))
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        manager
            .handle_bridge_message(&mut sink, &load_message("https://stream.example/b.mp3"))
            .await;
        // Laisse le lancement lent échouer APRÈS le succès du 2e.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "les deux lancements ont eu lieu"
        );
        let session = manager.session.lock().await;
        assert!(
            session.public.is_some(),
            "la session du 2e load a été détruite par la branche d'erreur de la tâche périmée"
        );
        assert_eq!(manager.load_generation.load(Ordering::Relaxed), 2);
    }

    fn load_message(url: &str) -> String {
        serde_json::json!({
            "type": "load",
            "sessionId": "session-constante",
            "media": {"streams": [{"url": url, "contentType": "audio/mp4"}]},
        })
        .to_string()
    }

    /// (a) Deux LOAD googlevideo enchaînés (même sessionId, cf.
    /// CAST_PLAN §28) : seule l'URL du second doit être lancée — la
    /// garde de génération invalide la première tâche.
    #[tokio::test]
    async fn deux_loads_googlevideo_seule_la_derniere_url_est_jouee() {
        let (manager, release, recorded) = bridged_manager("gen-two-loads").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        // Laisser la première tâche entrer dans son préchauffage.
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r2.googlevideo.com/v2"))
            .await;
        let _ = release.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(recorded.len(), 1, "une seule lecture : {recorded:?}");
        assert_eq!(recorded[0].0, "https://r2.googlevideo.com/v2");
        assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
    }

    /// G1 (F6.0.2) : stop_playback (exclusivité des sources,
    /// POST /api/cast/stop) pendant un préchauffage ne doit rien
    /// lancer une fois la porte ouverte — sinon la tâche réveillée
    /// lancerait un mpv orphelin et le hook streaming_started
    /// couperait la source qui vient d'être démarrée.
    #[tokio::test]
    async fn stop_playback_pendant_prechauffage_ne_lance_rien() {
        let (manager, release, recorded) = bridged_manager("f6-stop-playback").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager.stop_playback().await;
        let _ = release.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            recorded.is_empty(),
            "lancement après stop_playback : {recorded:?}"
        );
        assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
    }

    /// §36 option A : un manifest DASH audio+vidéo mono-fichier est
    /// contourné — mpv reçoit l'URL du fichier audio DIRECTEMENT (le
    /// demuxer DASH de lavf ouvre ses médias dans des sous-flux non
    /// cherchables : tout seek éloigné y meurt).
    #[tokio::test]
    async fn load_mpd_mono_fichier_joue_laudio_directement() {
        let url = manifest::serve_forever(manifest::FIXTURE_MPD).await;
        let (manager, _release, recorded) = bridged_manager("mpd-audio-only").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message(&url))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(recorded.len(), 1, "un lancement : {recorded:?}");
        let played = recorded[0].0.clone();
        assert_eq!(
            played, "http://media.example/audio-ece1c5e3",
            "mpv joue le fichier audio directement, sans demuxer DASH"
        );
        // La vidéo n'est plus du tout tirée, et le watchdog relancera
        // sur cette même URL directe.
        {
            let session = manager.session.lock().await;
            assert_eq!(session.media_url.as_deref(), Some(played.as_str()));
            assert!(session.manifest_rewrite.is_none());
        }
    }

    /// §36 option A : manifest à plusieurs représentations audio — le
    /// contournement direct ne s'applique pas, le manifest réécrit
    /// (audio seul) est servi par l'API de PiOndes.
    #[tokio::test]
    async fn load_mpd_multi_representations_sert_le_manifest() {
        let url = manifest::serve_forever(manifest::FIXTURE_MPD_TWO_AUDIO).await;
        let (manager, _release, recorded) = bridged_manager("mpd-audio-multi").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message(&url))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(recorded.len(), 1, "un lancement : {recorded:?}");
        let played = recorded[0].0.clone();
        assert!(
            played.starts_with("http://127.0.0.1:") && played.contains("/api/cast/manifest/"),
            "mpv joue l'URL servie par l'API : {played}"
        );
        // Le manifest servi ne contient plus la vidéo…
        let name = played.rsplit('/').next().expect("nom de fichier");
        let content = manager
            .rewritten_manifest(name)
            .await
            .expect("manifest servi par l'API");
        assert!(!content.contains("video/mp4"), "vidéo retirée du manifest");
        assert!(content.contains("audio-low"));
        // …le watchdog relancera sur cette URL…
        {
            let session = manager.session.lock().await;
            assert_eq!(session.media_url.as_deref(), Some(played.as_str()));
        }
        // …et vider la session cesse de le servir (404).
        manager.clear_session().await;
        assert!(
            manager.rewritten_manifest(name).await.is_none(),
            "le manifest n'est plus servi après clear_session"
        );
        let session = manager.session.lock().await;
        assert!(session.manifest_rewrite.is_none());
    }

    /// §34/§35 option A : un média non-MPD (radio, googlevideo, mp3)
    /// n'est pas du tout concerné — aucune réécriture.
    #[tokio::test]
    async fn load_non_mpd_ne_cree_pas_de_manifest() {
        let (manager, _release, recorded) = bridged_manager("mpd-no-rewrite").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://stream.example/a.mp3"))
            .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "https://stream.example/a.mp3");
        let session = manager.session.lock().await;
        assert!(session.manifest_rewrite.is_none());
    }

    /// §36 option A : deux `load` MPD successifs — l'ancien manifest
    /// n'est plus servi quand le nouveau le remplace.
    #[tokio::test]
    async fn deux_loads_mpd_ancien_manifest_plus_servi() {
        let url = manifest::serve_forever(manifest::FIXTURE_MPD_TWO_AUDIO).await;
        let (manager, _release, _recorded) = bridged_manager("mpd-two").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message(&url))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let first = {
            let session = manager.session.lock().await;
            session
                .manifest_rewrite
                .as_ref()
                .expect("premier manifest réécrit")
                .name
                .clone()
        };
        manager
            .handle_bridge_message(&mut sink, &load_message(&url))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            manager.rewritten_manifest(&first).await.is_none(),
            "l'ancien manifest n'est plus servi au profit du nouveau"
        );
        // Le garde de session doit être relâché avant le second appel :
        // rewritten_manifest prend le même verrou (non réentrant).
        let current_name = {
            let session = manager.session.lock().await;
            session
                .manifest_rewrite
                .as_ref()
                .expect("nouveau manifest")
                .name
                .clone()
        };
        assert_ne!(current_name, first);
        assert!(manager.rewritten_manifest(&current_name).await.is_some());
    }

    /// G1 (F6.1.2) : `apply()` (reconfiguration, désactivation de la
    /// source) vide la session pendant un préchauffage — rien ne
    /// doit être lancé ensuite. Le chemin passe par `clear_session`,
    /// comme la chute du pont dans `bridge_session` et la
    /// désactivation dans `watch` (grep-vérifié).
    #[tokio::test]
    async fn apply_pendant_prechauffage_ne_lance_rien() {
        let (manager, release, recorded) = bridged_manager("f6-apply").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Binaire factice : spawn_daemon ne fait que journaliser.
        manager.apply().await;
        let _ = release.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(recorded.is_empty(), "lancement après apply : {recorded:?}");
        assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
    }

    /// Binaire factice exécutable (G4/F6.2.1) : présent sur le
    /// disque, mais son `--version` échoue (pas un vibecast réel) —
    /// la sonde renvoie `None`, sans approcher `~/.local/bin`.
    fn fake_executable(tag: &str) -> PathBuf {
        let dir = isolated_dir(tag);
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join("vibecast");
        std::fs::write(&path, b"#!/bin/sh\nexit 1\n").ok();
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
        }
        path
    }

    /// G4/F6.2.1 : un chemin personnalisé n'est jamais téléchargé ni
    /// réécrit — l'écart est signalé dans `update_note`.
    #[tokio::test]
    async fn chemin_personnalise_jamais_telecharge_ni_reecrit() {
        let (manager, _release) = bridged_player_manager("g4-custom").await;
        let binary = fake_executable("g4-custom-bin");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook_calls = std::sync::Arc::clone(&calls);
        *manager.install_hook.lock().await = Some(std::sync::Arc::new(move || {
            let calls = std::sync::Arc::clone(&hook_calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::Relaxed);
                Err(VibecastInstallError::Download(
                    "ne doit jamais être appelé sur un chemin personnalisé".into(),
                ))
            })
        }));
        let path = binary.display().to_string();
        manager
            .update_if_needed(
                &path,
                "/tmp/piondes-managed-inexistant/vibecast",
                "9.9.9-dmr99",
            )
            .await
            .expect("skip sans erreur");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "aucun téléchargement sur un chemin personnalisé"
        );
        let note = manager.update_note.read().await.clone().unwrap_or_default();
        assert!(note.contains("personnalisé"), "update_note : {note}");
        // Le binaire est intact.
        assert!(binary.is_file());
    }

    /// G4/F6.2.2 : version annoncée ≠ attendue après installation →
    /// anti-boucle, le message va dans `update_note` (pas dans
    /// `last_error`, effacé au lancement suivant du daemon).
    #[tokio::test]
    async fn anti_boucle_note_persistante_pas_dans_last_error() {
        let (manager, _release) = bridged_player_manager("g4-antiboucle").await;
        let binary = fake_executable("g4-antiboucle-bin");
        *manager.install_hook.lock().await = Some(std::sync::Arc::new(|| {
            Box::pin(async move { Ok(Some(String::from("0.1.0-dmr1"))) })
        }));
        // Binaire « géré » : même chemin pour les deux.
        let path = binary.display().to_string();
        manager
            .update_if_needed(&path, &path, "9.9.9-dmr99")
            .await
            .expect("anti-boucle sans erreur");
        let note = manager.update_note.read().await.clone().unwrap_or_default();
        assert!(note.contains("annonce"), "update_note : {note}");
        assert!(note.contains("attendu 9.9.9-dmr99"), "update_note : {note}");
        assert!(
            manager.last_error.read().await.is_none(),
            "F6.2.2 : le message ne va plus dans last_error"
        );
    }

    /// S-debounce : une rafale de seeks (un par image de drag, comme
    /// le scrub GrayJay) ne doit envoyer au lecteur QUE le dernier —
    /// chaque seek intermédiaire force mpv à re-demander ses segments
    /// et fige le flux DASH.
    #[tokio::test]
    async fn rafale_de_seeks_nenvoie_que_le_dernier_au_lecteur() {
        let (manager, _release) = bridged_player_manager("seek-debounce").await;
        manager.spawn_seek_debouncer().await;
        let recorded: std::sync::Arc<std::sync::Mutex<Vec<f64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = std::sync::Arc::clone(&recorded);
        *manager.seek_recorder.lock().await = Some(std::sync::Arc::new(move |position| {
            rec.lock().unwrap_or_else(|e| e.into_inner()).push(position);
        }));
        let mut sink = RecordingSink::default();
        for i in 0..50u16 {
            let message = serde_json::json!({
                "type": "seek",
                "sessionId": "session-constante",
                "position": (100 + i) as f64,
            })
            .to_string();
            manager.handle_bridge_message(&mut sink, &message).await;
        }
        // Laisser le debounce expirer (500 ms sans nouveau seek).
        tokio::time::sleep(Duration::from_millis(700)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(
            recorded,
            vec![149.0],
            "seul le dernier seek doit atteindre le lecteur : {recorded:?}"
        );
    }

    /// S-debounce : un seek pendant un lancement en vol est mémorisé
    /// (le dernier gagne), pas envoyé au debouncer.
    #[tokio::test]
    async fn seek_pendant_fenetre_est_parque_pas_debounce() {
        let (manager, release, _recorded) = bridged_manager("seek-park").await;
        manager.spawn_seek_debouncer().await;
        let recorded: std::sync::Arc<std::sync::Mutex<Vec<f64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = std::sync::Arc::clone(&recorded);
        *manager.seek_recorder.lock().await = Some(std::sync::Arc::new(move |position| {
            rec.lock().unwrap_or_else(|e| e.into_inner()).push(position);
        }));
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        for position in [10.0, 20.0, 30.0] {
            let message = serde_json::json!({
                "type": "seek",
                "sessionId": "session-constante",
                "position": position,
            })
            .to_string();
            manager.handle_bridge_message(&mut sink, &message).await;
        }
        assert_eq!(
            manager.session.lock().await.pending.seek,
            Some(30.0),
            "le dernier seek est mémorisé pour le lancement"
        );
        tokio::time::sleep(Duration::from_millis(700)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            recorded.is_empty(),
            "rien ne part au lecteur pendant la fenêtre : {recorded:?}"
        );
        let _ = release.send(true);
    }

    /// S-debounce : un seek d'une piste remplacée (nouveau `load`
    /// avant la fin du délai) ne doit pas déplacer la nouvelle piste.
    #[tokio::test]
    async fn seek_perime_apres_changement_de_piste_nest_pas_applique() {
        let (manager, release, _recorded) = bridged_manager("seek-stale").await;
        manager.spawn_seek_debouncer().await;
        let recorded: std::sync::Arc<std::sync::Mutex<Vec<f64>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let rec = std::sync::Arc::clone(&recorded);
        *manager.seek_recorder.lock().await = Some(std::sync::Arc::new(move |position| {
            rec.lock().unwrap_or_else(|e| e.into_inner()).push(position);
        }));
        let mut sink = RecordingSink::default();
        // Seek sur la piste en cours…
        let message = serde_json::json!({
            "type": "seek", "sessionId": "session-constante", "position": 300.0,
        })
        .to_string();
        manager.handle_bridge_message(&mut sink, &message).await;
        // … puis changement de piste AVANT la fin du debounce.
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v2"))
            .await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            recorded.is_empty(),
            "le seek périmé ne doit pas être appliqué : {recorded:?}"
        );
        let _ = release.send(true);
    }

    /// Watchdog de gel : échéance, budget borné, remise à zéro sur
    /// progression — pure, sans lecteur.
    #[test]
    fn stall_tracker_detecte_le_gel_borne_les_relances() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        let after = Duration::from_secs(15);
        let observe =
            |tracker: &mut StallTracker, playing: bool, position: Option<f64>, t: Instant| {
                tracker.observe(playing, position, t, after, 3, 0.25)
            };
        // Lecture qui progresse : jamais de relance.
        assert_eq!(observe(&mut tracker, true, Some(10.0), t0), None);
        assert_eq!(
            observe(&mut tracker, true, Some(11.0), t0 + Duration::from_secs(1)),
            None
        );
        // Gel qui s'installe : rien avant l'échéance…
        assert_eq!(
            observe(&mut tracker, true, Some(11.1), t0 + Duration::from_secs(2)),
            None
        );
        assert_eq!(
            observe(&mut tracker, true, Some(11.2), t0 + Duration::from_secs(3)),
            None
        );
        // … puis relance à l'échéance.
        assert_eq!(
            observe(&mut tracker, true, Some(11.2), t0 + Duration::from_secs(18)),
            Some(11.2)
        );
        // Le budget se consomme puis s'épuise.
        assert_eq!(
            observe(&mut tracker, true, Some(11.2), t0 + Duration::from_secs(40)),
            Some(11.2)
        );
        assert_eq!(
            observe(&mut tracker, true, Some(11.2), t0 + Duration::from_secs(60)),
            Some(11.2)
        );
        assert_eq!(
            observe(&mut tracker, true, Some(11.2), t0 + Duration::from_secs(80)),
            None,
            "budget de relances épuisé : plus de boucle"
        );
        // Progression (ou pause puis reprise ailleurs) : remise à zéro.
        assert_eq!(
            observe(&mut tracker, true, Some(12.0), t0 + Duration::from_secs(81)),
            None
        );
        assert_eq!(tracker.relaunches, 0);
        // En pause : jamais de relance.
        assert_eq!(
            observe(
                &mut tracker,
                false,
                Some(12.1),
                t0 + Duration::from_secs(82)
            ),
            None
        );
    }

    /// La fenêtre de redémarrage de mpv (position `None` pendant que le
    /// lecteur démarre après une relance) ne doit pas remettre le budget
    /// de relances à zéro : sinon le watchdog boucle à l'infini sur un
    /// flux que le sender ne peut pas servir (constat §34, Salon).
    #[test]
    fn stall_tracker_budget_survit_au_redemarrage_du_lecteur() {
        let mut tracker = StallTracker::default();
        let t0 = Instant::now();
        let after = Duration::from_secs(15);
        let observe =
            |tracker: &mut StallTracker, playing: bool, position: Option<f64>, t: Instant| {
                tracker.observe(playing, position, t, after, 1, 0.25)
            };
        // Gel qui s'installe puis première relance (budget 1 consommé).
        assert_eq!(observe(&mut tracker, true, Some(100.0), t0), None);
        assert_eq!(
            observe(&mut tracker, true, Some(100.0), t0 + after),
            None,
            "gel constaté, échéance armée"
        );
        assert_eq!(
            observe(&mut tracker, true, Some(100.0), t0 + 2 * after),
            Some(100.0)
        );
        assert_eq!(tracker.relaunches, 1);
        // Fenêtre de redémarrage : mpv boote, aucune position encore.
        assert_eq!(
            observe(
                &mut tracker,
                true,
                None,
                t0 + 2 * after + Duration::from_secs(2)
            ),
            None
        );
        // mpv revient, toujours gelé à la même position : le budget,
        // déjà consommé, ne doit pas repartir de zéro.
        let t2 = t0 + 2 * after + Duration::from_secs(3);
        assert_eq!(observe(&mut tracker, true, Some(100.0), t2), None);
        let t3 = t2 + after;
        assert_eq!(
            observe(&mut tracker, true, Some(100.0), t3),
            None,
            "budget épuisé : la fenêtre de démarrage ne doit pas l'annuler"
        );
        // Une progression réelle remet le budget à zéro, comme avant.
        assert_eq!(
            observe(&mut tracker, true, Some(105.0), t3 + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            observe(&mut tracker, true, Some(105.5), t3 + Duration::from_secs(2)),
            None
        );
        assert_eq!(tracker.relaunches, 0);
        // Et un nouveau gel peut relancer à nouveau.
        assert_eq!(
            observe(&mut tracker, true, Some(105.5), t3 + Duration::from_secs(3)),
            None,
            "nouveau gel, échéance armée"
        );
        assert_eq!(
            observe(
                &mut tracker,
                true,
                Some(105.5),
                t3 + after + Duration::from_secs(3)
            ),
            Some(105.5)
        );
    }

    /// G4 (F2.4) : une seule tentative d'auto-mise-à-jour par
    /// démarrage — le drapeau coupe court au second appel.
    #[tokio::test]
    async fn une_seule_tentative_dauto_mise_a_jour() {
        let (manager, _release) = bridged_player_manager("g4-once").await;
        let binary = fake_executable("g4-once-bin");
        manager.config.write().await.vibecast_path = binary.display().to_string();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook_calls = std::sync::Arc::clone(&calls);
        *manager.install_hook.lock().await = Some(std::sync::Arc::new(move || {
            let calls = std::sync::Arc::clone(&hook_calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::Relaxed);
                Err(VibecastInstallError::Download("une seule tentative".into()))
            })
        }));
        manager.ensure_current_vibecast().await.expect("ok");
        assert!(manager.auto_update_attempted.load(Ordering::Relaxed));
        // Même en re-pointant la config : le drapeau coupe.
        manager.config.write().await.vibecast_path =
            fake_executable("g4-once-other").display().to_string();
        manager.ensure_current_vibecast().await.expect("ok");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "une seule tentative par démarrage"
        );
    }

    /// (b) STOP pendant un préchauffage : aucun mpv lancé, la
    /// fenêtre de préchauffage est refermée.
    #[tokio::test]
    async fn stop_pendant_prechauffage_ne_lance_rien() {
        let (manager, release, recorded) = bridged_manager("gen-stop").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager
            .handle_bridge_message(
                &mut sink,
                &serde_json::json!({"type": "stop", "sessionId": "session-constante"}).to_string(),
            )
            .await;
        let _ = release.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(recorded.is_empty(), "aucun lancement : {recorded:?}");
        assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
        assert!(manager.session.lock().await.session_id.is_none());
    }

    /// (c) PAUSE pendant un préchauffage : mémorisée, appliquée au
    /// lancement — pas de commande perdue.
    #[tokio::test]
    async fn pause_pendant_prechauffage_est_memoorisee() {
        let (manager, release, recorded) = bridged_manager("gen-pause").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager
            .handle_bridge_message(
                &mut sink,
                &serde_json::json!({"type": "pause", "sessionId": "session-constante"}).to_string(),
            )
            .await;
        let _ = release.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].1.paused, Some(true));
    }

    /// (d) Une tâche périmée (préchauffage d'un LOAD remplacé par un
    /// LOAD immédiat) ne referme pas la fenêtre d'une tâche plus
    /// récente : la génération en vol reste cohérente.
    #[tokio::test]
    async fn tache_périmee_ne_remet_pas_la_generation_a_zero() {
        let (manager, release, recorded) = bridged_manager("gen-stale").await;
        let mut sink = RecordingSink::default();
        manager
            .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        // LOAD immédiat : la deuxième tâche joue et referme la
        // fenêtre ; la première attend toujours sa porte.
        manager
            .handle_bridge_message(&mut sink, &load_message("https://stream.radio.fr/x.aac"))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
        // La tâche périmée se réveille : elle ne doit ni jouer ni
        // rouvrir/toucher la fenêtre.
        let _ = release.send(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "https://stream.radio.fr/x.aac");
        assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
    }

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

    /// F1.5/R12 : le préchauffage se décide sur le nom d'hôte, pas
    /// sur une sous-chaîne de l'URL.
    #[test]
    fn needs_warm_up_teste_le_nom_d_hote() {
        assert!(CastManager::needs_warm_up(
            "https://r1---sn-4g5ed.googlevideo.com/videoplayback?mime=audio"
        ));
        assert!(CastManager::needs_warm_up(
            "https://googlevideo.com/videoplayback?x=1"
        ));
        // Le domaine dans un paramètre, pas dans l'hôte.
        assert!(!CastManager::needs_warm_up("http://x/?a=.googlevideo.com/"));
        assert!(!CastManager::needs_warm_up(
            "https://evil.example/video?url=.googlevideo.com/"
        ));
        // Domaine ressemblant, autre hôte.
        assert!(!CastManager::needs_warm_up(
            "https://googlevideo.com.evil.tld/videoplayback"
        ));
        assert!(!CastManager::needs_warm_up("https://evilgooglevideo.com/v"));
        // Flux ordinaires : jamais de préchauffage.
        assert!(!CastManager::needs_warm_up(
            "https://stream.radio.fr/fip.aac"
        ));
        assert!(!CastManager::needs_warm_up("file:///tmp/x.mp3"));
        assert!(!CastManager::needs_warm_up("pas une url"));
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
