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
                            if let Err(err) = axum::serve(listener, router.into_make_service())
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
        let mut inner = self.inner.lock().await;
        inner.transport = TransportState::Stopped;
        inner.status = TransportStatus::Ok;
        inner.error = None;
        inner.media = None;
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
    }

    /// Boucle de surveillance : fin de fichier ⇒ STOPPED (position =
    /// durée), lecteur mort en pleine lecture ⇒ STOPPED + erreur.
    /// Jamais PLAYING sans lecteur vivant.
    pub async fn watch(self: &Arc<Self>) {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let transport = self.inner.lock().await.transport;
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
/// eventing 501 propre en U2 (U3 l'implémente). Corps SOAP borné à
/// 64 Kio.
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

/// Eventing GENA : non implémenté en U2 — 501 propre (U3 l'ajoute).
async fn event_handler(
    axum::extract::Path(_service): axum::extract::Path<String>,
    method: axum::http::Method,
) -> axum::response::Response {
    match method.as_str() {
        "SUBSCRIBE" | "UNSUBSCRIBE" => (
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "eventing non implémenté",
        )
            .into_response(),
        _ => (
            axum::http::StatusCode::METHOD_NOT_ALLOWED,
            "méthode non autorisée",
        )
            .into_response(),
    }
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
