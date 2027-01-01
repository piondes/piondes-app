//! Source UPnP/DLNA — rôle « Media Renderer » (U2 de
//! `plans/UPNP_PLAN.md`) : le Pi apparaît comme un renderer
//! `MediaRenderer:1` que les control points du LAN (BubbleUPnP,
//! Windows « Caster sur un appareil », `gupnp-av-cp`…) découvrent et
//! pilotent : ils envoient une URL audio, PiOndes la joue (mpv, même
//! chemin que le lecteur Cast : sink PipeWire par défaut, donc DSP et
//! multiroom).
//!
//! Leçons du chantier Cast appliquées dès la conception
//! (CAST_F6_PLAN, G1/G2/G3) :
//! - **génération** : compteur incrémenté par `SetAVTransportURI`,
//!   `Stop` et `stop_playback()` ; toute tâche de lancement en vol
//!   re-teste sa génération après la prise du verrou **et** avant le
//!   hook `streaming_started` ;
//! - **lancements sérialisés** par un verrou (deux `Set`+`Play`
//!   rapprochés ne se battent jamais à l'intérieur du lecteur) ;
//! - l'échec de lancement est **rapporté** au control point (erreur
//!   SOAP 501, `TransportStatus = ERROR_OCCURRED`), jamais avalé ;
//! - l'état se lit sur le **lecteur vivant**, jamais « PLAYING » sans
//!   mpv vivant.

mod avtransport;
mod connmgr;
mod device;
mod didl;
mod eventing;
mod player;
mod rendering;
mod soap;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::sync::{broadcast, Mutex, RwLock};

pub(crate) use didl::TrackMeta;
pub(crate) use soap::SoapError;

use crate::config::Config;
use crate::ssdp::{Advertiser, SsdpHandle};

use player::{MpvPlayer, UpnpPlayer};

/// État de transport AVTransport (libellés UPnP officiels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransportState {
    #[default]
    NoMediaPresent,
    Stopped,
    Transitioning,
    Playing,
    PausedPlayback,
}

impl TransportState {
    pub fn upnp_label(self) -> &'static str {
        match self {
            TransportState::NoMediaPresent => "NO_MEDIA_PRESENT",
            TransportState::Stopped => "STOPPED",
            TransportState::Transitioning => "TRANSITIONING",
            TransportState::Playing => "PLAYING",
            TransportState::PausedPlayback => "PAUSED_PLAYBACK",
        }
    }
}

/// Santé du transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransportStatus {
    #[default]
    Ok,
    ErrorOccurred,
}

impl TransportStatus {
    pub fn upnp_label(self) -> &'static str {
        match self {
            TransportStatus::Ok => "OK",
            TransportStatus::ErrorOccurred => "ERROR_OCCURRED",
        }
    }
}

/// Média courant (URI validée + métadonnées DIDL).
#[derive(Debug, Clone, Default)]
struct Media {
    uri: String,
    meta: TrackMeta,
}

/// État interne du renderer.
#[derive(Debug, Default)]
struct UpnpInternal {
    transport: TransportState,
    status: TransportStatus,
    media: Option<Media>,
    /// Dernière erreur de lancement (TransportStatus::ErrorOccurred).
    error: Option<String>,
    /// Muet global (suivi local du dernier SetMute ; le hook main.rs
    /// applique volume ET muet ensemble).
    muted: bool,
    /// Dernier titre ICY vu du flux (anti-republication à chaque
    /// tour de surveillance).
    last_icy: Option<String>,
    /// Le port HTTP du renderer est occupé par autre chose.
    port_busy: bool,
    /// Le serveur HTTP tourne sur ce port.
    listening_port: Option<u16>,
}

/// Statut public (API REST + source_status).
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct UpnpStatus {
    pub enabled: bool,
    pub device_name: String,
    pub port: u16,
    pub transport: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Abonnés GENA vivants (AVT + RC + CM) — information de statut.
    pub subscribers: usize,
    /// Le port HTTP du renderer est occupé par un autre service :
    /// le renderer n'est pas joignable (message explicite de l'IHM).
    pub port_busy: bool,
    /// Le service SSDP partagé a-t-il la main sur le port 1900 ?
    /// (faux = découverte dégradée, reprise en cours — le renderer
    /// reste pilotable en direct.)
    pub ssdp_healthy: bool,
}

/// Volume du renderer : volume global PiOndes (décision D9), même
/// chemin que le volume Cast — hook câblé par main.rs.
type VolumeHook = Arc<dyn Fn(u8, bool) + Send + Sync>;

/// Renderer UPnP : serveur HTTP (description + contrôle SOAP) + mpv.
pub struct UpnpManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
    events: broadcast::Sender<crate::api::ws::Event>,
    inner: Mutex<UpnpInternal>,
    /// Génération de lancement (G1 transposé) : incrémentée par tout
    /// chemin qui vide ou remplace la cible de lecture.
    generation: AtomicU64,
    /// Sérialisation des lancements (G2 transposé) : deux `Play`
    /// rapprochés ne se croisent jamais à l'intérieur du lecteur.
    launch_lock: tokio::sync::Mutex<()>,
    /// Lecteur injectable : mpv en production, faux lecteur en tests.
    player: RwLock<Box<dyn UpnpPlayer>>,
    /// Service SSDP partagé (annonce du renderer).
    ssdp: SsdpHandle,
    /// Id de l'annonceur SSDP enregistré (None = pas annoncé).
    advertiser_id: Mutex<Option<u64>>,
    /// Signal d'arrêt du serveur HTTP en cours (None = pas lancé).
    listener_shutdown: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    /// Déclenché au passage à PLAYING : coupe les autres sources.
    /// Câblé par main.rs.
    streaming_started_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Volume global PiOndes (SetVolume/SetMute RenderingControl).
    volume_hook: Mutex<Option<VolumeHook>>,
    /// Eventing GENA (U3) : abonnés, fenêtre de regroupement,
    /// livraison NOTIFY.
    eventing: eventing::Eventing,
}

/// Ids des annonceurs UPnP (un par manager).
static ADVERTISER_IDS: AtomicU64 = AtomicU64::new(100);

impl UpnpManager {
    /// Manager de production : lecteur mpv réel.
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<crate::api::ws::Event>,
        ssdp: SsdpHandle,
    ) -> Arc<Self> {
        Arc::new(Self::with_player(
            config,
            config_path,
            events,
            ssdp,
            Box::new(MpvPlayer::new()),
        ))
    }

    /// Constructeur complet (lecteur injectable — tests).
    pub fn with_player(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<crate::api::ws::Event>,
        ssdp: SsdpHandle,
        player: Box<dyn UpnpPlayer>,
    ) -> Self {
        Self {
            config,
            config_path,
            events,
            inner: Mutex::new(UpnpInternal::default()),
            generation: AtomicU64::new(0),
            launch_lock: tokio::sync::Mutex::new(()),
            player: RwLock::new(player),
            ssdp,
            advertiser_id: Mutex::new(None),
            listener_shutdown: Mutex::new(None),
            streaming_started_hook: Mutex::new(None),
            volume_hook: Mutex::new(None),
            eventing: eventing::Eventing::new(),
        }
    }

    /// Nom annoncé : réglage dédié, hostname par défaut (comme
    /// AirPlay/Cast).
    async fn device_name(&self) -> String {
        let config = self.config.read().await;
        if config.upnp_device_name.trim().is_empty() {
            crate::fsapi::hostname()
        } else {
            config.upnp_device_name.trim().to_string()
        }
    }

    /// UUID de l'appareil : généré au premier lancement, persisté —
    /// distinct du dmruuid FSAPI (même principe, pas la même valeur :
    /// les deux identités coexistent).
    pub async fn ensure_unique_uuid(&self) -> String {
        let needs_new = self.config.read().await.upnp_uuid.trim().is_empty();
        if !needs_new {
            return self.config.read().await.upnp_uuid.clone();
        }
        let uuid = crate::fsapi::generate_dmr_uuid();
        {
            let mut config = self.config.write().await;
            config.upnp_uuid = uuid.clone();
            if let Err(err) = config.save(&self.config_path) {
                tracing::warn!(error = %err, "UPnP : uuid non persisté");
            }
        }
        tracing::info!(%uuid, "UPnP : uuid généré pour cette installation");
        uuid
    }

    /// Applique les réglages à chaud : serveur HTTP sur `upnp_port`,
    /// annonceur SSDP, lecteur stoppé si désactivé. Idempotent.
    pub async fn apply(self: &Arc<Self>) {
        let (enabled, port) = {
            let config = self.config.read().await;
            (config.upnp_enabled, config.upnp_port)
        };
        let name = self.device_name().await;
        if !enabled {
            self.stop_listener().await;
            self.unregister_advertiser().await;
            self.stop_playback().await;
            let mut inner = self.inner.lock().await;
            inner.listening_port = None;
            inner.port_busy = false;
            return;
        }
        let uuid = self.ensure_unique_uuid().await;

        // Serveur HTTP : relancé seulement si le port change (ou premier
        // lancement) — bind non fatal (E9) : le reste du serveur vit.
        {
            let listening = self.inner.lock().await.listening_port;
            if listening != Some(port) {
                self.stop_listener().await;
                match tokio::net::TcpListener::bind(std::net::SocketAddr::from((
                    [0, 0, 0, 0],
                    port,
                )))
                .await
                {
                    Ok(listener) => {
                        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
                        let manager = Arc::clone(self);
                        tokio::spawn(async move {
                            let router = router(manager.clone());
                            // ConnectInfo : l'adresse du pair est
                            // requise par la sécurité de l'eventing
                            // GENA (callback = hôte du pair).
                            if let Err(err) = axum::serve(
                                listener,
                                router
                                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
                            )
                            .with_graceful_shutdown(shutdown_signal(shutdown_rx))
                            .await
                            {
                                tracing::warn!(error = %err, "UPnP : serveur arrêté sur erreur");
                            }
                        });
                        *self.listener_shutdown.lock().await = Some(shutdown_tx);
                        let mut inner = self.inner.lock().await;
                        inner.listening_port = Some(port);
                        inner.port_busy = false;
                        tracing::info!(port, "UPnP : renderer en écoute");
                    }
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            port,
                            "UPnP : port indisponible — renderer non joignable"
                        );
                        let mut inner = self.inner.lock().await;
                        inner.listening_port = None;
                        inner.port_busy = true;
                    }
                }
            }
        }

        // Annonceur SSDP : remplacé si l'identité change (nom, port).
        self.update_advertiser(&name, port, &uuid).await;
    }

    /// Arrêt du serveur HTTP (signal gracieux).
    async fn stop_listener(&self) {
        if let Some(shutdown) = self.listener_shutdown.lock().await.take() {
            let _ = shutdown.send(true);
        }
    }

    async fn unregister_advertiser(&self) {
        if let Some(id) = self.advertiser_id.lock().await.take() {
            self.ssdp.remove(id).await;
        }
    }

    async fn update_advertiser(&self, name: &str, port: u16, uuid: &str) {
        let mut current = self.advertiser_id.lock().await;
        // Le seul cas de mise à jour en U2 : identité inchangée.
        if current.is_some() {
            return;
        }
        let advertiser = Arc::new(UpnpAdvertiser::new(port, uuid));
        let id = advertiser.id;
        self.ssdp.register(advertiser).await;
        *current = Some(id);
        tracing::info!(%name, port, "UPnP : renderer annoncé sur le SSDP");
    }

    /// Branché par main.rs : déclenché au passage à PLAYING.
    pub async fn set_streaming_started_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.streaming_started_hook.lock().await = Some(hook);
    }

    /// Branché par main.rs : volume global PiOndes (SetVolume/SetMute).
    pub async fn set_volume_hook(&self, hook: VolumeHook) {
        *self.volume_hook.lock().await = Some(hook);
    }

    /// Hook de streaming démarré (fire-and-forget).
    async fn notify_streaming_started(&self) {
        if let Some(hook) = self.streaming_started_hook.lock().await.as_ref() {
            hook();
        }
    }

    /// Invalide tout lancement en vol (G1) : stop demandé ailleurs
    /// (exclusivité des sources, veille UNDOK) — la tâche en vol ne
    /// doit rien lancer ni toucher à l'état une fois réveillée.
    fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Arrêt demandé par une autre source (exclusivité) ou l'API : le
    /// lecteur meurt, l'état passe à STOPPED — **le renderer reste
    /// découvrable** (le serveur HTTP et l'annonce SSDP vivent).
    pub async fn stop_playback(&self) {
        self.invalidate();
        self.player.read().await.stop().await;
        {
            let mut inner = self.inner.lock().await;
            inner.transport = TransportState::Stopped;
            inner.status = TransportStatus::Ok;
            inner.error = None;
            inner.media = None;
            inner.last_icy = None;
        }
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        self.publish_avt().await;
    }

    /// Boucle de surveillance : fin de fichier ⇒ STOPPED (position =
    /// durée), lecteur mort en pleine lecture ⇒ STOPPED + erreur,
    /// titre ICY du flux radio ⇒ métadonnées, volume global (IHM,
    /// FSAPI, MCP, Cast) ⇒ `LastChange` RenderingControl. Jamais
    /// PLAYING sans lecteur vivant.
    pub async fn watch(self: &Arc<Self>) {
        // Bus d'événements interne (pas de nouveau canal, cf. plan
        // U3) : volume et config touchent le renderer aussi.
        let mut bus = self.events.subscribe();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            loop {
                match bus.try_recv() {
                    Ok(event) => self.on_bus_event(&event).await,
                    Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                }
            }
            let transport = self.inner.lock().await.transport;
            if transport == TransportState::Playing {
                self.refresh_icy().await;
            }
            if transport != TransportState::Playing && transport != TransportState::PausedPlayback {
                continue;
            }
            let player = self.player.read().await;
            let running = player.running().await;
            let eof = player.eof().await;
            drop(player);
            if eof && transport == TransportState::Playing {
                let duration = self.player.read().await.position().await.1;
                self.invalidate();
                self.player.read().await.stop().await;
                let mut inner = self.inner.lock().await;
                inner.transport = TransportState::Stopped;
                inner.status = TransportStatus::Ok;
                inner.error = None;
                if let Some(media) = inner.media.as_mut() {
                    media.meta.duration_secs = media.meta.duration_secs.or(duration);
                }
                drop(inner);
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                self.publish_avt().await;
                tracing::info!("UPnP : fin du média");
            } else if !running {
                // PLAYING sans lecteur vivant : un mensonge d'état —
                // corrigé immédiatement (l'état se lit sur le lecteur).
                self.invalidate();
                self.player.read().await.stop().await;
                let mut inner = self.inner.lock().await;
                inner.transport = TransportState::Stopped;
                inner.status = TransportStatus::ErrorOccurred;
                inner.error = Some(String::from("lecteur arrêté inopinément"));
                drop(inner);
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                self.publish_avt().await;
            }
        }
    }

    /// Événement du bus interne : un volume réglé ailleurs (IHM,
    /// FSAPI, MCP, slider Cast) intéresse les abonnés GENA du
    /// RenderingControl (le volume du renderer est global, D9).
    async fn on_bus_event(&self, event: &crate::api::ws::Event) {
        use crate::api::ws::Event;
        if matches!(event, Event::VolumeChanged | Event::ConfigChanged) {
            self.publish_rc().await;
        }
    }

    /// Titre ICY du flux (`StreamTitle`, propriété mpv `metadata`) :
    /// met à jour les métadonnées du média courant — le control
    /// point le voit au prochain `GetPositionInfo` **et** par
    /// événement GENA. Convention « Artiste - Titre » décodée quand
    /// elle est lisible.
    async fn refresh_icy(&self) {
        let Some(icy) = self.player.read().await.icy_title().await else {
            return;
        };
        let mut inner = self.inner.lock().await;
        if inner.last_icy.as_deref() == Some(icy.as_str()) {
            return;
        }
        inner.last_icy = Some(icy.clone());
        let Some(media) = inner.media.as_mut() else {
            return;
        };
        match icy.split_once(" - ") {
            Some((artist, title)) if !title.trim().is_empty() => {
                media.meta.artist = Some(artist.trim().to_string());
                media.meta.title = Some(title.trim().to_string());
            }
            _ => media.meta.title = Some(icy.clone()),
        }
        drop(inner);
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        self.publish_avt().await;
    }

    /// Instantané `LastChange` AVTransport (état complet du
    /// transport : le dernier instantané gagne au regroupement).
    async fn avt_lastchange(&self) -> String {
        let inner = self.inner.lock().await;
        let (uri, didl, duration) = inner
            .media
            .as_ref()
            .map(|media| {
                (
                    media.uri.as_str(),
                    avtransport::didl_response(&media.meta),
                    media
                        .meta
                        .duration_secs
                        .map(didl::format_duration)
                        .unwrap_or_else(|| String::from("00:00:00")),
                )
            })
            .unwrap_or(("", String::new(), String::from("00:00:00")));
        eventing::lastchange_avt(
            inner.transport.upnp_label(),
            inner.status.upnp_label(),
            uri,
            &didl,
            &duration,
        )
    }

    /// Publie l'état AVTransport aux abonnés GENA (fenêtre 200 ms).
    async fn publish_avt(&self) {
        let xml = self.avt_lastchange().await;
        self.eventing
            .publish(eventing::Service::AvTransport, xml)
            .await;
    }

    /// Publie volume et muet **réglés par le control point** (D9) :
    /// les valeurs de la commande viennent d'être appliquées par le
    /// hook — c'est elles que l'abonné doit voir.
    async fn publish_rc_with(&self, volume: u8, muted: bool) {
        let xml = eventing::lastchange_rc(volume, muted);
        self.eventing
            .publish(eventing::Service::RenderingControl, xml)
            .await;
    }

    /// Publie le volume global lu de la config (chemin du bus : le
    /// volume a pu être réglé par l'IHM, FSAPI, MCP ou le slider
    /// Cast).
    async fn publish_rc(&self) {
        let volume = self.config.read().await.volume;
        let muted = self.inner.lock().await.muted;
        self.publish_rc_with(volume, muted).await;
    }

    /// Corps de l'événement initial GENA du service (instantané
    /// complet — l'abonné part de l'état réel, pas de zéro).
    async fn initial_event_body(&self, service: eventing::Service) -> String {
        match service {
            eventing::Service::AvTransport => eventing::propertyset(&self.avt_lastchange().await),
            eventing::Service::RenderingControl => {
                let volume = self.config.read().await.volume;
                let muted = self.inner.lock().await.muted;
                eventing::propertyset(&eventing::lastchange_rc(volume, muted))
            }
            eventing::Service::ConnectionManager => {
                eventing::propertyset_cm(connmgr::SINK_PROTOCOL_INFO)
            }
        }
    }

    /// Statut de source (E4) : codes d'état i18n du front
    /// (`source.upnp_*`, section `source.` des catalogues fr/en).
    pub async fn source_status(&self) -> crate::sources::SourceStatus {
        let status = self.status().await;
        let inner = self.inner.lock().await;
        let code = if !status.enabled {
            "upnp_disabled"
        } else if inner.port_busy {
            "upnp_port_busy"
        } else if matches!(
            inner.transport,
            TransportState::Playing | TransportState::PausedPlayback
        ) {
            "upnp_playing"
        } else if inner.transport == TransportState::Transitioning {
            "upnp_starting"
        } else if inner.status == TransportStatus::ErrorOccurred {
            "upnp_error"
        } else {
            "upnp_waiting"
        };
        let mut params = vec![("name", status.device_name.clone())];
        if let Some(title) = status.title.clone() {
            params.push(("title", title));
        }
        if let Some(error) = status.error.clone() {
            params.push(("detail", error));
        }
        crate::sources::SourceStatus::coded(
            crate::sources::SourceKind::Upnp,
            status.enabled,
            status.transport.clone(),
            code,
            &params,
        )
    }

    /// Statut public (GET /api/upnp, source_status).
    pub async fn status(&self) -> UpnpStatus {
        let (enabled, port) = {
            let config = self.config.read().await;
            (config.upnp_enabled, config.upnp_port)
        };
        let inner = self.inner.lock().await;
        let (title, artist, album, uri) = inner
            .media
            .as_ref()
            .map(|media| {
                (
                    media.meta.title.clone(),
                    media.meta.artist.clone(),
                    media.meta.album.clone(),
                    Some(media.uri.clone()),
                )
            })
            .unwrap_or((None, None, None, None));
        UpnpStatus {
            enabled,
            device_name: self.device_name().await,
            port,
            transport: inner.transport.upnp_label().to_string(),
            status: inner.status.upnp_label().to_string(),
            title,
            artist,
            album,
            uri,
            error: inner.error.clone(),
            subscribers: self.eventing.subscriber_count().await,
            port_busy: inner.port_busy,
            ssdp_healthy: self.ssdp.healthy(),
        }
    }
}

/// Signal d'arrêt gracieux du serveur HTTP (watch → bool).
async fn shutdown_signal(mut shutdown_rx: tokio::sync::watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow_and_update() {
            return;
        }
        if shutdown_rx.changed().await.is_err() {
            return;
        }
    }
}

/// Routeur HTTP du renderer : description, SCPD, contrôle SOAP,
/// eventing GENA (U3). Corps SOAP borné à 64 Kio.
pub fn router(manager: Arc<UpnpManager>) -> axum::Router {
    use axum::http::StatusCode;
    use axum::routing::get;
    let scpd_router = axum::Router::new()
        .route(
            "/upnp/{service}/scpd.xml",
            get({
                move |axum::extract::Path(service): axum::extract::Path<String>| async move {
                    match device::service_urn(&service) {
                        Some(_) => (
                            StatusCode::OK,
                            [("content-type", "text/xml; charset=\"utf-8\"")],
                            device::scpd(&service).to_string(),
                        )
                            .into_response(),
                        None => {
                            (StatusCode::NOT_FOUND, "service inconnu".to_string()).into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/upnp/{service}/control",
            axum::routing::post(control_handler),
        )
        .route("/upnp/{service}/event", axum::routing::any(event_handler))
        .fallback(not_found);
    axum::Router::new()
        .route(
            "/upnp/desc.xml",
            get({
                let manager = Arc::clone(&manager);
                move || {
                    let manager = Arc::clone(&manager);
                    async move {
                        let name = manager.device_name().await;
                        let uuid = manager.ensure_unique_uuid().await;
                        (
                            StatusCode::OK,
                            [("content-type", "text/xml; charset=\"utf-8\"")],
                            device::device_description(&name, &uuid),
                        )
                    }
                }
            }),
        )
        .merge(scpd_router)
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .with_state(manager)
}

use axum::extract::State;
use axum::response::IntoResponse;

async fn not_found(uri: axum::http::Uri) -> axum::response::Response {
    tracing::debug!(path = %uri, "UPnP : requête inconnue");
    (axum::http::StatusCode::NOT_FOUND, "inconnu").into_response()
}

/// Eventing GENA (U3) : `SUBSCRIBE` (nouvel abonnement : NT + CALLBACK,
/// réponse SID + TIMEOUT, événement initial complet **après** la
/// réponse), renouvellement (SID seul), `UNSUBSCRIBE`. Sécurité : le
/// callback est http et son hôte est l'adresse du pair (le renderer
/// n'est pas un relais de requêtes), 16 abonnés par service.
async fn event_handler(
    State(manager): State<Arc<UpnpManager>>,
    axum::extract::Path(service): axum::extract::Path<String>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let Some(service) = eventing::service_from_path(&service) else {
        return (axum::http::StatusCode::NOT_FOUND, "service inconnu").into_response();
    };
    match method.as_str() {
        "SUBSCRIBE" => subscribe_handler(manager, service, peer.ip(), headers).await,
        "UNSUBSCRIBE" => {
            let sid = headers
                .get("sid")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match sid {
                Some(sid) => {
                    manager.eventing.unsubscribe(service, sid).await;
                    axum::http::StatusCode::OK.into_response()
                }
                None => (
                    axum::http::StatusCode::BAD_REQUEST,
                    "SID manquant au désabonnement",
                )
                    .into_response(),
            }
        }
        _ => (
            axum::http::StatusCode::METHOD_NOT_ALLOWED,
            "méthode non autorisée",
        )
            .into_response(),
    }
}

/// `SUBSCRIBE` : renouvellement (SID seul, NT/CALLBACK en plus =
/// en-têtes incompatibles) ou nouvel abonnement (NT: upnp:event +
/// CALLBACK validé). L'événement initial part après la réponse.
async fn subscribe_handler(
    manager: Arc<UpnpManager>,
    service: eventing::Service,
    peer: std::net::IpAddr,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::http::StatusCode;
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    let timeout_secs = eventing::parse_timeout(header("timeout"));
    // Renouvellement : SID seul.
    if let Some(sid) = header("sid").filter(|s| !s.is_empty()) {
        if header("nt").is_some() || header("callback").is_some() {
            return (
                StatusCode::BAD_REQUEST,
                "en-têtes incompatibles (SID avec NT/CALLBACK)",
            )
                .into_response();
        }
        return match manager.eventing.renew(service, sid, timeout_secs).await {
            Ok(()) => gena_response(None, timeout_secs),
            Err(err) => (
                StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_REQUEST),
                err.message,
            )
                .into_response(),
        };
    }
    // Nouvel abonnement : NT + CALLBACK.
    if header("nt") != Some("upnp:event") {
        return (StatusCode::BAD_REQUEST, "NT doit valoir upnp:event").into_response();
    }
    let Some(callback) = header("callback").and_then(eventing::parse_callback) else {
        return (StatusCode::BAD_REQUEST, "CALLBACK manquant").into_response();
    };
    if !eventing::callback_allowed(&callback, peer) {
        return (
            StatusCode::BAD_REQUEST,
            "callback refusé : http uniquement, hôte du pair",
        )
            .into_response();
    }
    match manager
        .eventing
        .subscribe(service, callback, timeout_secs)
        .await
    {
        Ok(sid) => {
            // L'événement initial (état complet, SEQ 0) part après la
            // réponse — l'abonné synchronise sur l'état réel.
            let body = manager.initial_event_body(service).await;
            manager.eventing.deliver_initial(service, sid.clone(), body);
            gena_response(Some(&sid), timeout_secs)
        }
        Err(err) => (
            StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_REQUEST),
            err.message,
        )
            .into_response(),
    }
}

/// Réponse GENA : en-têtes `SID` (nouvel abonnement) et `TIMEOUT`.
fn gena_response(sid: Option<&str>, timeout_secs: u64) -> axum::response::Response {
    let mut headers = axum::http::HeaderMap::new();
    if let Some(sid) = sid {
        if let Ok(value) = axum::http::HeaderValue::from_str(sid) {
            headers.insert("SID", value);
        }
    }
    if let Ok(value) = axum::http::HeaderValue::from_str(&format!("Second-{timeout_secs}")) {
        headers.insert("TIMEOUT", value);
    }
    (axum::http::StatusCode::OK, headers, String::new()).into_response()
}

/// Contrôle SOAP : l'en-tête `SOAPACTION` désigne l'action, le corps
/// porte les arguments. Réponse enveloppée, ou faute UPnP.
async fn control_handler(
    State(manager): State<Arc<UpnpManager>>,
    axum::extract::Path(service): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
    body: String,
) -> axum::response::Response {
    let Some(urn) = device::service_urn(&service) else {
        return (axum::http::StatusCode::NOT_FOUND, "service inconnu").into_response();
    };
    let action_header = headers
        .get("soapaction")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let parsed = match soap::parse_action(&body) {
        Ok(parsed) => parsed,
        Err(err) => return soap_fault_response(&err),
    };
    // L'action de l'en-tête fait foi (certains clients brouillent
    // l'espace de noms du corps).
    let action = action_header
        .and_then(|h| soap::action_from_header(&h))
        .unwrap_or_else(|| parsed.action.clone());
    let request = soap::ActionRequest { action, ..parsed };
    let action = request.action.clone();
    match manager.dispatch(urn, request).await {
        Ok(response_body) => (
            axum::http::StatusCode::OK,
            [("content-type", "text/xml; charset=\"utf-8\"")],
            soap::success_response(urn, &action, &response_body),
        )
            .into_response(),
        Err(err) => soap_fault_response(&err),
    }
}

fn soap_fault_response(err: &SoapError) -> axum::response::Response {
    (
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        [("content-type", "text/xml; charset=\"utf-8\"")],
        soap::fault(err),
    )
        .into_response()
}

impl UpnpManager {
    /// Dispatch SOAP par service. L'erreur porte le nom d'action pour
    /// la réponse (certaines radios attendent `<u:XResponse>` même en
    /// échec ; ici faute standard UPnP, cf. spike).
    async fn dispatch(&self, urn: &str, request: soap::ActionRequest) -> Result<String, SoapError> {
        match urn {
            device::AVT_URN => avtransport::dispatch(self, request).await,
            device::RC_URN => rendering::dispatch(self, request).await,
            _ => connmgr::dispatch(self, request).await,
        }
    }
}

/// Annonceur SSDP du renderer : LOCATION vers la description, MX
/// respecté (délai aléatoire ≤ 3 s — les réseaux chargés de bruit
/// DIAL, cf. UPNP_SPIKE.md).
struct UpnpAdvertiser {
    id: u64,
    port: u16,
    uuid: String,
}

impl UpnpAdvertiser {
    fn new(port: u16, uuid: &str) -> Self {
        Self {
            id: ADVERTISER_IDS.fetch_add(1, Ordering::Relaxed),
            port,
            uuid: uuid.to_string(),
        }
    }

    fn targets(&self) -> Vec<String> {
        vec![
            String::from("upnp:rootdevice"),
            format!("uuid:{}", self.uuid),
            String::from("urn:schemas-upnp-org:device:MediaRenderer:1"),
            String::from("urn:schemas-upnp-org:service:AVTransport:1"),
            String::from("urn:schemas-upnp-org:service:RenderingControl:1"),
            String::from("urn:schemas-upnp-org:service:ConnectionManager:1"),
        ]
    }

    fn usn(&self, target: &str) -> String {
        if target.starts_with("uuid:") {
            target.to_string()
        } else {
            format!("uuid:{}::{target}", self.uuid)
        }
    }
}

impl Advertiser for UpnpAdvertiser {
    fn id(&self) -> u64 {
        self.id
    }
    fn label(&self) -> &str {
        "upnp"
    }
    fn location(&self, ip: std::net::Ipv4Addr) -> String {
        format!("http://{ip}:{}/upnp/desc.xml", self.port)
    }
    fn alive_targets(&self) -> Vec<String> {
        self.targets()
    }
    fn search_targets(&self) -> Vec<String> {
        let mut targets = self.targets();
        targets.push(String::from("ssdp:all"));
        targets
    }
    fn alive_message(&self, target: &str, location: &str) -> String {
        format!(
            "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\nNT: {target}\r\nNTS: ssdp:alive\r\nSERVER: piondes/{} UPnP/1.0\r\nUSN: {}\r\n\r\n",
            env!("CARGO_PKG_VERSION"),
            self.usn(target),
        )
    }
    fn msearch_response(&self, st: &str, location: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nSERVER: piondes/{} UPnP/1.0\r\nST: {st}\r\nUSN: {}\r\n\r\n",
            env!("CARGO_PKG_VERSION"),
            self.usn(st),
        )
    }
    fn byebye_message(&self, target: &str) -> String {
        format!(
            "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nNT: {target}\r\nNTS: ssdp:byebye\r\nUSN: {}\r\n\r\n",
            self.usn(target),
        )
    }
    /// Respect de MX : réponse différée d'un délai pseudo-aléatoire.
    fn response_delay(&self) -> std::time::Duration {
        std::time::Duration::from_secs(3)
    }
    fn alive_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(30)
    }
}

/// Validation d'une URI de média (D6, sans exception configurable) :
/// schéma **http/https uniquement** et hôte hors loopback/link-local
/// — le renderer ne doit pas servir de relais vers l'API locale de
/// PiOndes (Soloist, vibecast, FSAPI), ni lire le système de fichiers.
/// Fonction pure (testée).
pub(crate) fn validate_uri(uri: &str) -> Result<(), SoapError> {
    let uri = uri.trim();
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err(SoapError::new(714, "URI sans schéma http/https"));
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(SoapError::new(
            714,
            format!("schéma « {scheme} » interdit (http/https uniquement)"),
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    // IPv6 littéral entre crochets, sinon host[:port].
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return Err(SoapError::new(716, "URI sans hôte"));
    }
    // Nom : localhost et ses sous-domaines.
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(SoapError::new(
            714,
            "hôte local interdit (le renderer n'est pas un relais vers l'API locale)",
        ));
    }
    // Adresse IP : loopback v4/v6 et link-local v4/v6.
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let refused = match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unicast_link_local()
                    || v6.to_ipv4_mapped().is_some_and(|m| m.is_loopback())
            }
        };
        if refused {
            return Err(SoapError::new(
                714,
                "adresse locale interdite (le renderer n'est pas un relais vers l'API locale)",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
