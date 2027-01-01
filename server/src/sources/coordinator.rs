//! Orchestrateur central des sources audio (SourceCoordinator).
//!
//! Une seule source « principale » joue à la fois : toutes les demandes de
//! changement de source passent par un acteur Tokio qui les traite **en
//! série** (canal `mpsc`). Supprime les courses entre :
//!
//! - deux requêtes REST simultanées (`/api/dab/play` + `/api/radio/play`) ;
//! - un ordre de démarrage et un hook « streaming commencé » (Bluetooth,
//!   AirPlay, Spotify-app, multiroom) qui, avant, coupaient les sources
//!   dans des tâches détachées sans ordre garanti.
//!
//! Chaque transition porte une **génération** (compteur croissant) : les
//! réponses indiquent à quelle génération elles ont été traitées, et tout
//! résultat produit après une transition plus récente est ignoré.
//!
//! ## Règles de priorité entre sources
//!
//! - Exclusivité : quand une source démarre (pull : REST/MCP/réveil) ou
//!   commence à streamer (push : Bluetooth A2DP, AirPlay, Spotify lancé
//!   depuis l'app, flux snapcast reçu), les autres sont coupées.
//! - Spotify est **mis en pause** (reprenable depuis l'app), les radios
//!   (DAB+ et internet) et AirPlay sont **arrêtées**, le Bluetooth est
//!   **déconnecté** (le téléphone se reconnecte d'un tap).
//! - Un flux reçu du snapserver (multiroom) coupe toutes les sources
//!   locales.
//! - L'arrêt d'une source (`SourceOp::Stop`) est local : il ne coupe pas
//!   les autres, mais est sérialisé comme toute transition.
//! - En cas d'échec de démarrage, aucune source n'est déclarée active :
//!   l'état retombe sur « rien ne joue » plutôt qu'un état incohérent.
//!
//! ## États (phase par source)
//!
//! `Stopped → Starting → Playing` ; `Playing → Paused` (Spotify coupé) ;
//! `Playing → Stopping → Stopped` ; `Starting → Error` (démarrage
//! impossible, délai dépassé). Le phaseur du coordinateur est une vue
//! synthétique : l'état détaillé (station, morceau…) reste celui des
//! managers, exposé par `GET /api/sources`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, RwLock};
use tokio::time::error::Elapsed;

use crate::api::ws::Event;
use crate::sources::{
    airplay::AirplayManager, bluetooth::BluetoothManager, cast::CastManager, dab::DabManager,
    fm::FmManager, podcast::PodcastManager, radio::RadioManager, snapcast::MultiroomManager,
    spotify::SpotifyManager, upnp::UpnpManager, SourceKind,
};

use super::dab::DabError;
use super::fm::FmError;
use super::radio::RadioError;
use super::spotify::SpotifyError;

/// Délai maximum d'exécution d'une transition dans l'acteur. Au-delà :
/// la transition échoue (phase `Error`), l'acteur continue à traiter la
/// file — un `welle-cli` bloqué ne fige plus les changements de source.
fn op_timeout(op: &SourceOp) -> Duration {
    match op {
        SourceOp::DabStart { .. } | SourceOp::DabPlay { .. } => Duration::from_secs(30),
        // rtl_fm démarre vite ; le contrôle post-lancement (dongle
        // absent/occupé) est borné à ~400 ms.
        SourceOp::FmStart { .. } => Duration::from_secs(15),
        // Le seek balaie toute la bande avec rtl_power (~10 s d'intégration
        // par saut de 2,8 MHz) avant d'accorder.
        SourceOp::FmSeek { .. } => Duration::from_secs(40),
        SourceOp::RadioPlay { .. } => Duration::from_secs(15),
        SourceOp::SpotifyStart | SourceOp::SpotifyPlay { .. } => Duration::from_secs(20),
        SourceOp::PodcastPlay { .. } => Duration::from_secs(15),
        SourceOp::Stop(_) | SourceOp::SpotifyPause => Duration::from_secs(10),
        SourceOp::Standby => Duration::from_secs(15),
        #[cfg(test)]
        SourceOp::TestHang => Duration::from_millis(200),
    }
}

/// Délai max côté demandeur : file d'attente comprise. Au-delà, le client
/// reçoit une erreur mais la transition reste exécutée par l'acteur
/// (l'état réel finit cohérent ; c'est la réponse HTTP qui est bornée).
const REPLY_TIMEOUT: Duration = Duration::from_secs(90);

/// Opération demandée au coordinateur. Le variant porte assez de données
/// pour exécuter sans rappeler le demandeur.
#[derive(Debug, Clone)]
pub enum SourceOp {
    /// Accordage du récepteur DAB+ (`POST /api/dab`), sans lecture.
    DabStart { channel: Option<String> },
    /// Lecture d'un service DAB+ (`POST /api/dab/play`).
    DabPlay {
        channel: Option<String>,
        sid: String,
    },
    /// Réception FM (`POST /api/fm`) : accorde la fréquence et joue —
    /// l'accord EST la lecture (pas de liste de services intermédiaire
    /// comme en DAB+). `None` = dernière fréquence persistée.
    FmStart { freq_mhz: Option<f64> },
    /// Station suivante/précédente (`POST /api/fm/seek`) : balayage
    /// rtl_power puis accord — exclusif comme un accord.
    FmSeek { up: bool },
    /// Lecture d'une station radio internet (`POST /api/radio/play`).
    RadioPlay { url: String },
    /// Démarrage de Soloist (`POST /api/spotify`).
    SpotifyStart,
    /// Reprise/lecture Spotify Connect (`POST /api/spotify/play`).
    SpotifyPlay { uri: Option<String> },
    /// Arrêt d'une seule source, sans exclusivité (les stops REST actuels).
    Stop(SourceKind),
    /// Pause Spotify (reprenable), sans tuer Soloist — fin de sleep timer.
    SpotifyPause,
    /// Lecture d'un épisode de podcast (`POST /api/podcasts/play`).
    PodcastPlay { episode_id: String },
    /// Mise en veille (UNDOK `sys.power=0`, fin de minuterie) : tout
    /// est coupé — radios et podcasts arrêtés, Spotify en pause,
    /// Bluetooth déconnecté, AirPlay arrêté, multiroom stoppé.
    Standby,
    /// Variant de test : bloque jusqu'au délai de l'opération.
    #[cfg(test)]
    #[allow(dead_code)]
    TestHang,
}

impl SourceOp {
    /// Source concernée par l'opération.
    fn kind(&self) -> SourceKind {
        match self {
            SourceOp::DabStart { .. } | SourceOp::DabPlay { .. } => SourceKind::Dab,
            SourceOp::FmStart { .. } | SourceOp::FmSeek { .. } => SourceKind::Fm,
            SourceOp::RadioPlay { .. } => SourceKind::Radio,
            SourceOp::SpotifyStart | SourceOp::SpotifyPlay { .. } | SourceOp::SpotifyPause => {
                SourceKind::Spotify
            }
            SourceOp::PodcastPlay { .. } => SourceKind::Podcast,
            // La veille coupe toutes les sources : le kind ne sert
            // qu'au comptage de génération (branche dédiée de
            // run_command).
            SourceOp::Standby => SourceKind::Dab,
            SourceOp::Stop(kind) => *kind,
            #[cfg(test)]
            SourceOp::TestHang => SourceKind::Dab,
        }
    }
}

/// Résultat typé d'une transition, tel que renvoyé par le manager.
#[derive(Debug, Clone)]
pub enum SourceResult {
    Dab(super::dab::DabStatus),
    Fm(super::fm::FmStatus),
    Radio(super::radio::RadioStatus),
    Spotify(super::spotify::SpotifyState),
    Ack,
}

/// Erreur d'une transition : soit l'erreur du manager (conservée pour
/// mapper les codes HTTP comme avant), soit un délai dépassé, soit le
/// coordinateur injoignable.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("{0}")]
    Dab(#[from] DabError),
    #[error("{0}")]
    Fm(#[from] FmError),
    #[error("{0}")]
    Radio(#[from] RadioError),
    #[error("{0}")]
    Spotify(#[from] SpotifyError),
    #[error("{0}")]
    Podcast(#[from] super::podcast::PodcastError),
    #[error("délai dépassé : {0}")]
    Timeout(String),
    #[error("{0}")]
    Unavailable(String),
}

/// Phase d'une source vue par le coordinateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Starting,
    Playing,
    Paused,
    Stopping,
    Error(String),
}

impl Phase {
    /// Identifiant stable de la phase (pour l'API/l'i18n du front).
    pub fn label(&self) -> &'static str {
        match self {
            Phase::Stopped => "stopped",
            Phase::Starting => "starting",
            Phase::Playing => "playing",
            Phase::Paused => "paused",
            Phase::Stopping => "stopping",
            Phase::Error(_) => "error",
        }
    }
}

/// Vue synthétique de l'orchestration (génération courante, phase par
/// source). `phases` alimente `GET /api/sources` ; `generation`, `active`
/// et `busy` sont lus par les tests et le diagnostic, l'exposition API
/// complète viendra avec la réconciliation souhaité/réel (sprint 3).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub generation: u64,
    pub active: Option<SourceKind>,
    pub busy: bool,
    pub phases: BTreeMap<SourceKind, Phase>,
}

struct Shared {
    generation: u64,
    active: Option<SourceKind>,
    busy: bool,
    phases: BTreeMap<SourceKind, Phase>,
}

impl Shared {
    fn new() -> Self {
        Self {
            generation: 0,
            active: None,
            busy: false,
            phases: [
                SourceKind::Dab,
                SourceKind::Fm,
                SourceKind::Spotify,
                SourceKind::Bluetooth,
                SourceKind::Multiroom,
                SourceKind::Radio,
                SourceKind::Airplay,
                SourceKind::Podcast,
            ]
            .into_iter()
            .map(|kind| (kind, Phase::Stopped))
            .collect(),
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            generation: self.generation,
            active: self.active,
            busy: self.busy,
            phases: self.phases.clone(),
        }
    }
}

/// Réponse de l'acteur : la génération à laquelle la transition a été
/// traitée (pour diagnostiquer/invalider les résultats obsolètes).
struct Reply {
    generation: u64,
    result: Result<SourceResult, SourceError>,
}

enum Command {
    /// Transition complète : exclusivité + opération + mise à jour d'état.
    Transition {
        op: SourceOp,
        reply: oneshot::Sender<Reply>,
    },
    /// Une source « push » commence à streamer (hook Bluetooth, AirPlay,
    /// Spotify-app, multiroom) : exclusivité, la source devient active.
    /// Sans réponse — les hooks sont synchrones et sans attente.
    NotifyActive(SourceKind),
    /// Réconciliation souhaité/réel : compare les phases du coordinateur
    /// à l'état réel des sources et recoud les écarts (CONF-03).
    Reconcile,
}

/// Managers pilotés par l'acteur. Le multiroom ne se « démarre » pas
/// (il notifie) mais sa réception est un état réel que la
/// réconciliation doit voir.
struct Managers {
    dab: Arc<DabManager>,
    fm: Arc<FmManager>,
    spotify: Arc<SpotifyManager>,
    radio: Arc<RadioManager>,
    bluetooth: Arc<BluetoothManager>,
    airplay: Arc<AirplayManager>,
    multiroom: Arc<MultiroomManager>,
    podcast: Arc<PodcastManager>,
    cast: Arc<CastManager>,
    upnp: Arc<UpnpManager>,
}

/// Orchestrateur : bout d'envoi vers l'acteur + état partagé en lecture.
pub struct SourceCoordinator {
    tx: mpsc::UnboundedSender<Command>,
    shared: Arc<RwLock<Shared>>,
}

impl SourceCoordinator {
    /// Crée le coordinateur et démarre son acteur (tâche Tokio dédiée).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dab: Arc<DabManager>,
        fm: Arc<FmManager>,
        spotify: Arc<SpotifyManager>,
        radio: Arc<RadioManager>,
        bluetooth: Arc<BluetoothManager>,
        airplay: Arc<AirplayManager>,
        multiroom: Arc<MultiroomManager>,
        podcast: Arc<PodcastManager>,
        cast: Arc<CastManager>,
        upnp: Arc<UpnpManager>,
        events: tokio::sync::broadcast::Sender<Event>,
    ) -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let shared = Arc::new(RwLock::new(Shared::new()));
        let managers = Managers {
            dab,
            fm,
            spotify,
            radio,
            bluetooth,
            airplay,
            multiroom,
            podcast,
            cast,
            upnp,
        };
        tokio::spawn({
            let shared = Arc::clone(&shared);
            async move {
                while let Some(command) = rx.recv().await {
                    run_command(command, &managers, &shared, &events).await;
                }
            }
        });
        Arc::new(Self { tx, shared })
    }

    /// Soumet une transition et attend son traitement (file comprise,
    /// bornée par [`REPLY_TIMEOUT`]).
    pub async fn transition(&self, op: SourceOp) -> Result<(u64, SourceResult), SourceError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::Transition {
                op,
                reply: reply_tx,
            })
            .map_err(|_| {
                SourceError::Unavailable("coordonnateur des sources arrêté".to_string())
            })?;
        match tokio::time::timeout(REPLY_TIMEOUT, reply_rx).await {
            Ok(Ok(reply)) => reply.result.map(|result| (reply.generation, result)),
            _ => Err(SourceError::Unavailable(
                "coordonnateur des sources indisponible".to_string(),
            )),
        }
    }

    /// Notifie qu'une source push streame (hook sync, sans attente) :
    /// l'exclusivité est appliquée dans l'ordre des commandes reçues.
    pub fn notify_active(&self, kind: SourceKind) {
        let _ = self.tx.send(Command::NotifyActive(kind));
    }

    /// Demande une réconciliation souhaité/réel (periodique, CONF-03) :
    /// sérialisée avec les transitions, sans réponse.
    pub fn reconcile(&self) {
        let _ = self.tx.send(Command::Reconcile);
    }

    /// Vue synthétique de l'orchestration (tests, diagnostic).
    pub async fn snapshot(&self) -> Snapshot {
        self.shared.read().await.snapshot()
    }
}

/// Exclusivité : coupe toutes les sources sauf `active`. Un seul endroit
/// pour toute la règle (remplace les copies dispersées d'avant le
/// coordinateur : handlers REST, MCP, réveils, hooks Bluetooth/AirPlay/
/// Spotify/multiroom).
async fn stop_others(managers: &Managers, active: SourceKind) {
    if active != SourceKind::Spotify {
        managers.spotify.pause_if_playing().await;
    }
    if active != SourceKind::Dab {
        // La FM partage le dongle RTL-SDR avec le DAB+ : seul `stop()`
        // relâche le dongle (welle-cli tué, scan annulé). `stop_playback()`
        // ne coupe que mpv et laisserait welle-cli propriétaire du dongle —
        // le `rtl_fm` de la FM échouerait alors avec « dongle absent ou
        // occupé ». Pour les autres sources, la réception DAB+ peut rester
        // accordée (reprise rapide) : seul le flux est coupé.
        if active == SourceKind::Fm {
            managers.dab.stop().await;
        } else {
            managers.dab.stop_playback().await;
        }
    }
    if active != SourceKind::Fm {
        managers.fm.stop().await;
    }
    if active != SourceKind::Radio {
        managers.radio.stop_playback().await;
    }
    if active != SourceKind::Bluetooth {
        managers.bluetooth.stop_playback().await;
    }
    if active != SourceKind::Airplay {
        managers.airplay.stop_playback().await;
    }
    if active != SourceKind::Cast {
        managers.cast.stop_playback().await;
    }
    if active != SourceKind::Upnp {
        managers.upnp.stop_playback().await;
    }
    if active != SourceKind::Podcast {
        managers.podcast.stop_playback().await;
    }
    // Multiroom : un flux snapcast reçu coupe les sources locales, mais
    // on ne « coupe » pas le snapclient lui-même.
}

/// Exécute l'opération (sans exclusivité ni gestion d'état).
async fn execute_op(managers: &Managers, op: &SourceOp) -> Result<SourceResult, SourceError> {
    match op {
        SourceOp::DabStart { channel } => managers
            .dab
            .start(channel.clone())
            .await
            .map(SourceResult::Dab)
            .map_err(SourceError::Dab),
        SourceOp::DabPlay { channel, sid } => managers
            .dab
            .play(channel.as_deref(), sid)
            .await
            .map(SourceResult::Dab)
            .map_err(SourceError::Dab),
        SourceOp::FmStart { freq_mhz } => managers
            .fm
            .start(*freq_mhz)
            .await
            .map(SourceResult::Fm)
            .map_err(SourceError::Fm),
        SourceOp::FmSeek { up } => managers
            .fm
            .seek(*up)
            .await
            .map(SourceResult::Fm)
            .map_err(SourceError::Fm),
        SourceOp::RadioPlay { url } => managers
            .radio
            .play(url)
            .await
            .map(SourceResult::Radio)
            .map_err(SourceError::Radio),
        SourceOp::SpotifyStart => managers
            .spotify
            .start()
            .await
            .map(SourceResult::Spotify)
            .map_err(SourceError::Spotify),
        SourceOp::SpotifyPlay { uri } => {
            let fields = uri.clone().map(|uri| serde_json::json!({ "uri": uri }));
            managers
                .spotify
                .command("play", fields)
                .await
                .map(SourceResult::Spotify)
                .map_err(SourceError::Spotify)
        }
        SourceOp::Stop(SourceKind::Dab) => {
            Ok(SourceResult::Dab(managers.dab.stop_playback().await))
        }
        SourceOp::Stop(SourceKind::Fm) => Ok(SourceResult::Fm(managers.fm.stop().await)),
        SourceOp::Stop(SourceKind::Radio) => {
            Ok(SourceResult::Radio(managers.radio.stop_playback().await))
        }
        SourceOp::Stop(SourceKind::Spotify) => {
            Ok(SourceResult::Spotify(managers.spotify.stop().await))
        }
        SourceOp::SpotifyPause => {
            managers.spotify.pause_if_playing().await;
            Ok(SourceResult::Ack)
        }
        SourceOp::PodcastPlay { episode_id } => {
            managers.podcast.play(episode_id).await?;
            Ok(SourceResult::Ack)
        }
        SourceOp::Stop(SourceKind::Bluetooth) => {
            managers.bluetooth.stop_playback().await;
            Ok(SourceResult::Ack)
        }
        SourceOp::Stop(SourceKind::Airplay) => {
            managers.airplay.stop_playback().await;
            Ok(SourceResult::Ack)
        }
        SourceOp::Stop(SourceKind::Podcast) => {
            managers.podcast.stop_playback().await;
            Ok(SourceResult::Ack)
        }
        SourceOp::Stop(SourceKind::Cast) => {
            managers.cast.stop_playback().await;
            Ok(SourceResult::Ack)
        }
        SourceOp::Stop(SourceKind::Upnp) => {
            // Le lecteur meurt mais le renderer RESTE découvrable
            // (serveur HTTP + annonce SSDP — différence assumée avec
            // AirPlay qui redémarre son processus).
            managers.upnp.stop_playback().await;
            Ok(SourceResult::Ack)
        }
        SourceOp::Standby => {
            // Mise en veille : tout est coupé, Spotify en pause
            // (reprenable), multiroom stoppé — sémantique identique à
            // celle de l'arrêt depuis l'UI.
            managers.dab.stop_playback().await;
            managers.fm.stop().await;
            managers.radio.stop_playback().await;
            managers.spotify.pause_if_playing().await;
            managers.bluetooth.stop_playback().await;
            managers.airplay.stop_playback().await;
            managers.podcast.stop_playback().await;
            managers.cast.stop_playback().await;
            managers.upnp.stop_playback().await;
            managers.multiroom.stop().await;
            Ok(SourceResult::Ack)
        }
        // Multiroom : pas d'arrêt générique (flux piloté côté snapclient).
        SourceOp::Stop(_) => Ok(SourceResult::Ack),
        #[cfg(test)]
        SourceOp::TestHang => loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        },
    }
}

/// Traite une commande de l'acteur : génération, phases, exclusivité,
/// opération bornée en temps, événement WebSocket.
async fn run_command(
    command: Command,
    managers: &Managers,
    shared: &Arc<RwLock<Shared>>,
    events: &tokio::sync::broadcast::Sender<Event>,
) {
    match command {
        Command::NotifyActive(kind) => {
            let generation = begin_transition(shared, kind, Phase::Starting).await;
            stop_others(managers, kind).await;
            // Les sources réellement coupées suivent : sans ça, la phase
            // de l'ancienne source restait « playing » jusqu'à la
            // réconciliation (jusqu'à 10 s) et `GET /api/sources`
            // montrait deux sources actives.
            mark_others_stopped(shared, kind).await;
            {
                let mut state = shared.write().await;
                state.phases.insert(kind, Phase::Playing);
                state.active = Some(kind);
                state.busy = false;
            }
            tracing::debug!(kind = ?kind, generation, "source active (push)");
            let _ = events.send(Event::SourceChanged);
        }
        Command::Reconcile => {
            reconcile(managers, shared, events).await;
        }
        Command::Transition { op, reply } => {
            let kind = op.kind();
            let is_standby = matches!(op, SourceOp::Standby);
            let is_stop = is_standby || matches!(op, SourceOp::Stop(_));
            let generation = if is_stop {
                begin_transition(shared, kind, Phase::Stopping).await
            } else {
                begin_transition(shared, kind, Phase::Starting).await
            };

            if !is_stop {
                stop_others(managers, kind).await;
                mark_others_stopped(shared, kind).await;
            }

            let result =
                match tokio::time::timeout(op_timeout(&op), execute_op(managers, &op)).await {
                    Ok(outcome) => outcome,
                    Err(Elapsed { .. }) => Err(SourceError::Timeout(format!(
                        "{kind:?} : démarrage trop lent (délai dépassé)"
                    ))),
                };

            {
                let mut state = shared.write().await;
                match &result {
                    Ok(_) if is_standby => {
                        // Toutes les sources sont coupées : phases à
                        // l'arrêt (Spotify en pause, reprenable), plus
                        // rien d'actif.
                        for (stopped_kind, phase) in state.phases.iter_mut() {
                            match phase {
                                Phase::Playing | Phase::Starting | Phase::Stopping => {
                                    *phase = if *stopped_kind == SourceKind::Spotify {
                                        Phase::Paused
                                    } else {
                                        Phase::Stopped
                                    };
                                }
                                _ => {}
                            }
                        }
                        state.active = None;
                    }
                    Ok(_) if is_stop => {
                        state.phases.insert(kind, Phase::Stopped);
                        if state.active == Some(kind) {
                            state.active = None;
                        }
                    }
                    Ok(_) if matches!(op, SourceOp::SpotifyPause) => {
                        state.phases.insert(kind, Phase::Paused);
                    }
                    Ok(_) => {
                        state.phases.insert(kind, Phase::Playing);
                        state.active = Some(kind);
                    }
                    Err(err) => {
                        state.phases.insert(kind, Phase::Error(err.to_string()));
                        // Le démarrage a échoué : rien ne joue.
                        state.active = None;
                    }
                }
                state.busy = false;
            }
            {
                let state = shared.read().await;
                tracing::debug!(
                    kind = ?kind,
                    generation,
                    active = ?state.active,
                    busy = state.busy,
                    "transition de source terminée"
                );
            }
            if let Err(err) = &result {
                tracing::warn!(kind = ?kind, generation, error = %err, "transition de source échouée");
            }
            let _ = reply.send(Reply { generation, result });
            let _ = events.send(Event::SourceChanged);
        }
    }
}

/// État réel d'une source, vu du manager (pas du coordinateur).
enum Actual {
    /// Un flux sort réellement.
    Playing,
    /// Spotify explicitement en pause (reprenable) : ni stoppé ni lu.
    SpotifyPaused,
    /// Rien ne sort.
    Idle,
}

async fn actual_state(managers: &Managers, kind: SourceKind) -> Actual {
    match kind {
        SourceKind::Dab => {
            if managers.dab.status().await.current.is_some() {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Fm => {
            if managers.fm.status().await.running {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Radio => {
            if managers.radio.status().await.playing.is_some() {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Spotify => match managers.spotify.status().await.status.as_deref() {
            Some("playing") | Some("buffering") => Actual::Playing,
            Some("paused") => Actual::SpotifyPaused,
            _ => Actual::Idle,
        },
        SourceKind::Bluetooth => {
            if managers.bluetooth.status().await.streaming.is_some() {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Airplay => {
            if managers.airplay.status().await.streaming {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Multiroom => {
            if managers.multiroom.status().await.receiving {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Podcast => {
            if managers.podcast.playback_status().await.episode.is_some() {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Cast => {
            if managers.cast.status().await.session.is_some() {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
        SourceKind::Upnp => {
            if matches!(
                managers.upnp.status().await.transport.as_str(),
                "PLAYING" | "PAUSED_PLAYBACK" | "TRANSITIONING"
            ) {
                Actual::Playing
            } else {
                Actual::Idle
            }
        }
    }
}

/// Réconciliation souhaité/réel (CONF-03) : le coordinateur tient la vue
/// **souhaitée** (ce qu'on a demandé), les managers la vue **réelle**
/// (processus, flux). Un kill externe, un crash non détecté ou un flux
/// démarré hors de nos hooks crée un écart ; cette passe recoud les
/// phases — sans redémarrer ce qui joue (jamais d'action, seulement
/// l'état), pour que `GET /api/sources` et le WebSocket restent
/// sincères. Appelée périodiquement (main.rs, 10 s).
async fn reconcile(
    managers: &Managers,
    shared: &Arc<RwLock<Shared>>,
    events: &tokio::sync::broadcast::Sender<Event>,
) {
    let mut corrections: Vec<(SourceKind, String)> = Vec::new();
    {
        let mut state = shared.write().await;
        let kinds: Vec<SourceKind> = state.phases.keys().copied().collect();
        for kind in kinds {
            let actual = actual_state(managers, kind).await;
            let phase = state.phases.get(&kind);
            match (phase, actual) {
                (Some(Phase::Playing), Actual::Idle) => {
                    // Un flux qu'on croyait actif est mort (kill externe,
                    // crash du manager) : l'état orchestré suit le réel.
                    state.phases.insert(kind, Phase::Stopped);
                    if state.active == Some(kind) {
                        state.active = None;
                    }
                    corrections
                        .push((kind, String::from("lecture perdue (crash ou kill externe)")));
                }
                (Some(Phase::Playing), Actual::SpotifyPaused) => {
                    state.phases.insert(kind, Phase::Paused);
                    corrections.push((kind, String::from("Spotify mis en pause depuis l'app")));
                }
                (Some(Phase::Stopped), Actual::Playing) => {
                    // Un flux joue hors de nos transitions (hook manqué,
                    // lancement externe) : on le suit au lieu de
                    // l'arrêter — pas de redémarrage inutile.
                    state.phases.insert(kind, Phase::Playing);
                    state.active = Some(kind);
                    corrections.push((kind, String::from("lecture démarrée hors orchestration")));
                }
                (Some(Phase::Paused), Actual::Playing) => {
                    state.phases.insert(kind, Phase::Playing);
                    state.active = Some(kind);
                    corrections.push((kind, String::from("reprise détectée")));
                }
                _ => {}
            }
        }
    }
    for (kind, why) in &corrections {
        tracing::info!(kind = ?kind, why = %why, "réconciliation souhaité/réel");
    }
    if !corrections.is_empty() {
        let _ = events.send(Event::SourceChanged);
    }
}

/// Incrémente la génération, marque l'opération en cours et la phase
/// `Starting`/`Stopping` de la source.
async fn begin_transition(shared: &Arc<RwLock<Shared>>, kind: SourceKind, phase: Phase) -> u64 {
    let mut state = shared.write().await;
    state.generation += 1;
    state.busy = true;
    state.phases.insert(kind, phase);
    state.generation
}

/// Après l'exclusivité : les sources coupées passent `Stopped`, Spotify
/// (mis en pause, reprenable) passe `Paused`.
async fn mark_others_stopped(shared: &Arc<RwLock<Shared>>, active: SourceKind) {
    let mut state = shared.write().await;
    for (kind, phase) in state.phases.iter_mut() {
        if *kind == active {
            continue;
        }
        match phase {
            Phase::Playing | Phase::Starting | Phase::Stopping => {
                *phase = if *kind == SourceKind::Spotify {
                    Phase::Paused
                } else {
                    Phase::Stopped
                };
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::test_config;
    use crate::config::Config;

    fn coordinator() -> Arc<SourceCoordinator> {
        coordinator_with_events().0
    }

    /// Coordinateur + récepteur d'événements : pour vérifier qu'une
    /// transition émet bien `SourceChanged` (TEST-01).
    fn coordinator_with_events() -> (
        Arc<SourceCoordinator>,
        tokio::sync::broadcast::Receiver<Event>,
    ) {
        let (events, rx) = tokio::sync::broadcast::channel(16);
        let config = Arc::new(RwLock::new(Config::default()));
        let path = |name: &str| {
            std::env::temp_dir().join(format!(
                "piondes-coordinator-{name}-{pid}.toml",
                pid = std::process::id()
            ))
        };
        let dab = Arc::new(DabManager::new(config.clone(), path("dab"), events.clone()));
        let fm = Arc::new(FmManager::new(config.clone(), path("fm"), events.clone()));
        let spotify = Arc::new(SpotifyManager::new(
            config.clone(),
            std::path::PathBuf::from("/tmp/piondes-test-config.toml"),
            events.clone(),
        ));
        let radio = Arc::new(RadioManager::new(
            config.clone(),
            path("radio"),
            events.clone(),
        ));
        let bluetooth = BluetoothManager::new(config.clone(), path("bluetooth"), events.clone());
        let airplay = Arc::new(AirplayManager::new(
            Arc::new(RwLock::new(test_config())),
            path("airplay"),
            events.clone(),
        ));
        let multiroom = MultiroomManager::new(config.clone(), path("multiroom"), events.clone());
        let cast = Arc::new(crate::sources::cast::CastManager::new(
            config.clone(),
            path("cast"),
            events.clone(),
        ));
        let podcast = Arc::new(crate::sources::podcast::PodcastManager::new(
            config.clone(),
            path("podcast"),
            events.clone(),
        ));
        let upnp = Arc::new(crate::sources::upnp::UpnpManager::with_player(
            config,
            path("upnp"),
            events.clone(),
            crate::ssdp::spawn(),
            Box::new(crate::sources::upnp::tests::FakePlayer::default()),
        ));
        let coordinator = SourceCoordinator::new(
            dab, fm, spotify, radio, bluetooth, airplay, multiroom, podcast, cast, upnp, events,
        );
        (coordinator, rx)
    }

    #[tokio::test]
    async fn fm_start_without_rtl_fm_marks_error_and_stop_recovers() {
        let coordinator = coordinator();
        // rtl_fm absent de la machine de test : le démarrage FM échoue,
        // aucune source n'est active, et un arrêt suivant recoud l'état.
        let failed = coordinator
            .transition(SourceOp::FmStart {
                freq_mhz: Some(98.5),
            })
            .await;
        assert!(failed.is_err(), "sans rtl_fm, le démarrage FM échoue");
        let snapshot = coordinator.snapshot().await;
        assert!(matches!(snapshot.phases[&SourceKind::Fm], Phase::Error(_)));
        assert_eq!(snapshot.active, None);

        coordinator
            .transition(SourceOp::Stop(SourceKind::Fm))
            .await
            .expect("stop après échec");
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.phases[&SourceKind::Fm], Phase::Stopped);
        assert_eq!(snapshot.active, None);
    }

    #[tokio::test]
    async fn fm_stop_is_processed_and_marks_phase_stopped() {
        let coordinator = coordinator();
        let (generation, result) = coordinator
            .transition(SourceOp::Stop(SourceKind::Fm))
            .await
            .expect("stop traité");
        assert_eq!(generation, 1);
        assert!(matches!(result, SourceResult::Fm(_)));
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.phases[&SourceKind::Fm], Phase::Stopped);
    }

    #[tokio::test]
    async fn stop_is_processed_and_marks_phase_stopped() {
        let coordinator = coordinator();
        let (generation, result) = coordinator
            .transition(SourceOp::Stop(SourceKind::Dab))
            .await
            .expect("stop traité");
        assert_eq!(generation, 1);
        assert!(matches!(result, SourceResult::Dab(_)));
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.phases[&SourceKind::Dab], Phase::Stopped);
        assert_eq!(snapshot.active, None);
        assert!(!snapshot.busy);
    }

    #[tokio::test]
    async fn failing_start_marks_error_and_no_active_source() {
        let coordinator = coordinator();
        // welle-cli absent de la machine de test : le démarrage échoue.
        let result = coordinator
            .transition(SourceOp::DabPlay {
                channel: Some("5A".to_string()),
                sid: "4711".to_string(),
            })
            .await;
        assert!(result.is_err(), "sans welle-cli, le play DAB échoue");
        let snapshot = coordinator.snapshot().await;
        assert!(matches!(snapshot.phases[&SourceKind::Dab], Phase::Error(_)));
        assert_eq!(snapshot.active, None);
    }

    #[tokio::test]
    async fn concurrent_transitions_are_serialized_in_order() {
        let coordinator = coordinator();
        // 10 demandes simultanées (stops de sources différentes, tous
        // valides même sans binaire) : toutes traitées, générations
        // strictement croissantes = un seul acteur, jamais entrelacé.
        // (Les erreurs de démarrage sont couvertes par le test dédié.)
        let mut joins = Vec::new();
        for i in 0..10 {
            let coordinator = Arc::clone(&coordinator);
            joins.push(tokio::spawn(async move {
                let op = match i % 3 {
                    0 => SourceOp::Stop(SourceKind::Radio),
                    1 => SourceOp::Stop(SourceKind::Dab),
                    _ => SourceOp::Stop(SourceKind::Spotify),
                };
                let (generation, _) = coordinator
                    .transition(op)
                    .await
                    .expect("réponse du coordinateur");
                generation
            }));
        }
        let mut generations = Vec::new();
        for join in joins {
            generations.push(join.await.expect("tâche de transition"));
        }
        generations.sort();
        let expected: Vec<u64> = (1..=10).collect();
        assert_eq!(generations, expected);
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.generation, 10);
        assert!(!snapshot.busy);
    }

    #[tokio::test]
    async fn push_notification_takes_exclusivity_and_activates() {
        let coordinator = coordinator();
        coordinator.notify_active(SourceKind::Bluetooth);
        // L'acteur traite la notification ; on attend la génération 1.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.generation, 1);
        assert_eq!(snapshot.active, Some(SourceKind::Bluetooth));
        assert_eq!(snapshot.phases[&SourceKind::Bluetooth], Phase::Playing);
        // L'exclusivité a marqué les autres sources.
        assert_eq!(snapshot.phases[&SourceKind::Radio], Phase::Stopped);
        assert_eq!(snapshot.phases[&SourceKind::Spotify], Phase::Stopped);
    }

    #[tokio::test]
    async fn transitions_emit_source_changed_to_websocket() {
        let (coordinator, mut rx) = coordinator_with_events();
        coordinator
            .transition(SourceOp::Stop(SourceKind::Radio))
            .await
            .expect("transition");
        // Le WebSocket est averti du résultat (succès ou échec) : le
        // front rafraîchit l'état réel sans attendre son polling.
        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("événement dans les 2 s")
            .expect("canal vivant");
        assert!(matches!(event, Event::SourceChanged));
    }

    #[tokio::test]
    async fn reconcile_corrects_phantom_playing_phase() {
        let coordinator = coordinator();
        // Un hook push (Bluetooth) annonce une lecture... mais aucun
        // flux A2DP n'existe réellement (pas d'adaptateur en test).
        coordinator.notify_active(SourceKind::Bluetooth);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.active, Some(SourceKind::Bluetooth));
        assert_eq!(snapshot.phases[&SourceKind::Bluetooth], Phase::Playing);

        // La réconciliation recoud la phase sur l'état réel : rien ne
        // streame → la vue orchestrée retombe sur Stopped.
        coordinator.reconcile();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.phases[&SourceKind::Bluetooth], Phase::Stopped);
        assert_eq!(snapshot.active, None);
    }

    #[tokio::test]
    async fn push_notifications_are_ordered_last_one_wins() {
        let coordinator = coordinator();
        // Deux hooks push quasi simultanés (Bluetooth puis AirPlay) :
        // traités dans l'ordre d'arrivée, la dernière notification active
        // sa source et l'exclusivité coupe la précédente.
        coordinator.notify_active(SourceKind::Bluetooth);
        coordinator.notify_active(SourceKind::Airplay);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.generation, 2);
        assert_eq!(snapshot.active, Some(SourceKind::Airplay));
        assert_eq!(snapshot.phases[&SourceKind::Airplay], Phase::Playing);
        assert_eq!(snapshot.phases[&SourceKind::Bluetooth], Phase::Stopped);
        assert!(!snapshot.busy);
    }

    #[tokio::test]
    async fn queued_hook_during_hung_transition_is_processed_after() {
        let coordinator = coordinator();
        let hung = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { coordinator.transition(SourceOp::TestHang).await })
        };
        // Pendant que la transition bloquée occupe l'acteur (200 ms), un
        // hook push arrive (Bluetooth) : il ne bloque jamais l'émetteur
        // (canal non borné) et doit être traité juste après, dans l'ordre.
        tokio::time::sleep(Duration::from_millis(50)).await;
        coordinator.notify_active(SourceKind::Bluetooth);
        let hung_result = hung.await.expect("tâche bloquée");
        assert!(hung_result.is_err(), "l'opération bloquée dépasse le délai");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.generation, 2);
        assert_eq!(snapshot.active, Some(SourceKind::Bluetooth));
        assert_eq!(snapshot.phases[&SourceKind::Bluetooth], Phase::Playing);
        assert!(matches!(snapshot.phases[&SourceKind::Dab], Phase::Error(_)));
        assert!(!snapshot.busy);
    }

    #[tokio::test]
    async fn stop_after_failed_start_returns_to_coherent_state() {
        let coordinator = coordinator();
        // Démarrage impossible (welle-cli absent en test) : phase Error,
        // aucune source active.
        let failed = coordinator
            .transition(SourceOp::DabPlay {
                channel: Some("5A".to_string()),
                sid: "4711".to_string(),
            })
            .await;
        assert!(failed.is_err());
        // Un arrêt demandé ensuite doit réussir et ramener un état
        // cohéré : phase Stopped, aucune source active, plus de verrou.
        coordinator
            .transition(SourceOp::Stop(SourceKind::Dab))
            .await
            .expect("stop après échec");
        let snapshot = coordinator.snapshot().await;
        assert_eq!(snapshot.phases[&SourceKind::Dab], Phase::Stopped);
        assert_eq!(snapshot.active, None);
        assert!(!snapshot.busy);
    }

    #[tokio::test]
    async fn hung_operation_times_out_and_does_not_block_the_queue() {
        let coordinator = coordinator();
        let slow = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move {
                coordinator
                    .transition(SourceOp::TestHang)
                    .await
                    .map(|(generation, _)| generation)
            })
        };
        // Pendant que l'opération bloquée tourne (200 ms), une demande
        // suivante doit quand même être traitée après le délai — pas
        // bloquée indéfiniment.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let queued = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move {
                coordinator
                    .transition(SourceOp::Stop(SourceKind::Radio))
                    .await
                    .map(|(generation, _)| generation)
                    .expect("réponse")
            })
        };
        let slow_result = slow.await.expect("réponse du délai");
        assert!(slow_result.is_err(), "l'opération bloquée dépasse le délai");
        let queued_generation = queued.await.expect("réponse de la file");
        assert_eq!(queued_generation, 2);
        let snapshot = coordinator.snapshot().await;
        assert!(matches!(snapshot.phases[&SourceKind::Dab], Phase::Error(_)));
        assert_eq!(snapshot.phases[&SourceKind::Radio], Phase::Stopped);
        assert!(!snapshot.busy);
    }
}
