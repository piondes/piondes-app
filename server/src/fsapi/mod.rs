//! Serveur FSAPI : rend piondes contrôlable par l'app Android UNDOK
//! (Frontier Silicon, `com.frontier_silicon.fdock2`) comme une SmartRadio.
//!
//! Protocole validé par le spike `spike/undok-stub` (branche
//! `spike/undok-fsapi`, cf. son README) : HTTP GET sur le port 80,
//! réponses XML au root `<fsapiResponse>`, items de liste à champs
//! nommés terminés par `<listend/>`, GET_NOTIFIES à réponse immédiate.
//! Découverte SSDP (urn:...undok:fsapi:1) dans le service partagé
//! `crate::ssdp`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

use crate::api::AppState;
use crate::sources::coordinator::SourceOp;
use crate::sources::SourceKind;

/// Valeur typée d'un nœud FSAPI (l'élément XML porte le type, ex. u8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeValue {
    U8(u8),
    U16(u16),
    U32(u32),
    I32(i32),
    C8(String),
}

impl NodeValue {
    fn xml(&self) -> String {
        match self {
            Self::U8(v) => format!("<u8>{v}</u8>"),
            Self::U16(v) => format!("<u16>{v}</u16>"),
            Self::U32(v) => format!("<u32>{v}</u32>"),
            Self::I32(v) => format!("<s32>{v}</s32>"),
            Self::C8(v) => format!("<c8_array>{}</c8_array>", xml_escape(v)),
        }
    }
}

/// Échappe les caractères significatifs pour du texte XML.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

const XML_DECL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

fn xml_response(body: String) -> axum::response::Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/xml")],
        format!("{XML_DECL}\n{body}"),
    )
        .into_response()
}

/// Réponse FS_OK portant une valeur (GET).
fn ok_value(value: &NodeValue) -> String {
    format!(
        "<fsapiResponse><status>FS_OK</status><value>{}</value></fsapiResponse>",
        value.xml()
    )
}

/// Réponse FS_OK sans valeur (SET, sessions).
fn ok_empty() -> String {
    "<fsapiResponse><status>FS_OK</status></fsapiResponse>".to_string()
}

/// Notification livrée par GET_NOTIFIES : le nœud a changé, avec sa
/// valeur (format tiwilliam/fsapi : `<notify node=...>` + valeur).
/// C'est ce signal qui dit à UNDOK qu'une navigation est prête ou
/// qu'un état a bougé : sans lui, l'active puis s'annule en boucle.
fn notify(node: &str, value: &NodeValue) -> String {
    format!(
        r#"<fsapiResponse><status>FS_OK</status><notify node="{node}"><value>{}</value></notify></fsapiResponse>"#,
        value.xml()
    )
}

/// Réponse d'erreur de nœud inconnu : tolérée par UNDOK (validée par le
/// spike) — mieux vaut l'annoncer que d'inventer une valeur fausse.
fn node_missing(node: &str) -> String {
    format!("<fsapiResponse><status>FS_NODE_DOES_NOT_EXIST</status></fsapiResponse><!-- {node} -->")
}

/// Session valide pour le polling : FSAPI.md indique 404 pour un
/// sid invalide.
fn session_missing() -> axum::response::Response {
    (
        StatusCode::NOT_FOUND,
        format!("{XML_DECL}\n{}", node_missing("sessionId")),
    )
        .into_response()
}

/// Expiration des sessions inactives (les vraies radios expirent aussi ;
/// UNDOK recrée la sienne en cas de besoin).
const SESSION_TTL: Duration = Duration::from_secs(24 * 3600);

/// État de navigation UNDOK (« Parcourir ») : activé par SET nav.state,
/// positionné dans l'arbre par SET nav.action.navigate. Réinitialisé à
/// chaque changement de mode (cf. FSAPI.md).
#[derive(Default)]
struct NavShared {
    active: bool,
    /// Dossier courant : None = racine, Some(0) = favoris,
    /// Some(1) = tous les éléments de la source.
    folder: Option<usize>,
}

/// Racine du menu Parcourir selon la source active : deux dossiers pour
/// les sources navigables (radio internet, DAB+), aucune sinon.
fn root_folders(kind: SourceKind) -> &'static [&'static str] {
    match kind {
        SourceKind::Dab => &["Favoris", "Tous les services"],
        SourceKind::Radio => &["Favoris", "Toutes les stations"],
        SourceKind::Fm => &["Favoris"],
        _ => &[],
    }
}

/// Entrée jouable du menu Parcourir : station radio internet (URL) ou
/// service DAB+ (canal + sid).
#[derive(Clone)]
enum NavPlayable {
    Station {
        name: String,
        url: String,
    },
    Service {
        name: String,
        channel: String,
        sid: String,
    },
    /// Preset FM : l'accord EST la lecture.
    Frequency {
        name: String,
        freq_mhz: f64,
    },
}

/// Entrée du niveau courant du menu Parcourir.
enum NavEntry {
    Folder(String),
    Playable(NavPlayable),
}

/// Niveau courant du menu Parcourir selon la source active : racine =
/// dossiers, sinon favoris (dossier 0) ou tous les éléments (dossier 1).
/// Les sources non navigables (Spotify, Bluetooth, multiroom) servent
/// une liste vide.
async fn nav_items(state: &FsapiState) -> Vec<NavEntry> {
    let folder = state.shared.nav.lock().unwrap().folder;
    let Some(level) = folder else {
        let kind = state.app.config.read().await.active_source;
        return root_folders(kind)
            .iter()
            .map(|name| NavEntry::Folder((*name).to_string()))
            .collect();
    };
    let kind = state.app.config.read().await.active_source;
    match kind {
        SourceKind::Dab => {
            let config = state.app.config.read().await;
            match level {
                0 => config
                    .dab_favorites
                    .iter()
                    .map(|favorite| {
                        NavEntry::Playable(NavPlayable::Service {
                            name: favorite.label.clone(),
                            channel: favorite.channel.clone(),
                            sid: favorite.sid.clone(),
                        })
                    })
                    .collect(),
                // Tous les services du dernier scan : le canal est
                // rappelé dans le libellé (plusieurs canaux possibles).
                _ => config
                    .dab_last_scan
                    .iter()
                    .flat_map(|scan| &scan.hits)
                    .map(|hit| {
                        NavEntry::Playable(NavPlayable::Service {
                            name: format!("{} ({})", hit.label, hit.channel),
                            channel: hit.channel.clone(),
                            sid: hit.sid.clone(),
                        })
                    })
                    .collect(),
            }
        }
        SourceKind::Radio => {
            let stations = state.app.radio.stations().await;
            match level {
                0 => stations
                    .into_iter()
                    .filter(|station| station.favorite)
                    .map(|station| {
                        NavEntry::Playable(NavPlayable::Station {
                            name: station.name,
                            url: station.url,
                        })
                    })
                    .collect(),
                _ => stations
                    .into_iter()
                    .map(|station| {
                        NavEntry::Playable(NavPlayable::Station {
                            name: station.name,
                            url: station.url,
                        })
                    })
                    .collect(),
            }
        }
        // FM : un seul niveau, les presets (l'accord EST la lecture,
        // pas de liste de services intermédiaire comme en DAB+).
        SourceKind::Fm => state
            .app
            .fm
            .presets()
            .await
            .into_iter()
            .map(|preset| {
                NavEntry::Playable(NavPlayable::Frequency {
                    name: preset.name,
                    freq_mhz: preset.freq_mhz,
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl NavPlayable {
    fn name(&self) -> &str {
        match self {
            Self::Station { name, .. } => name,
            Self::Service { name, .. } => name,
            Self::Frequency { name, .. } => name,
        }
    }
}

/// Nœuds poussés en notification à chaque changement d'état global de
/// piondes : le set qu'UNDOK relit en GET_MULTIPLE après un notify.
const NOTIFY_NODES: &[&str] = &[
    "netRemote.sys.mode",
    "netRemote.sys.power",
    "netRemote.sys.audio.volume",
    "netRemote.sys.audio.mute",
    "netRemote.play.status",
    "netRemote.play.info.name",
    "netRemote.play.info.text",
    "netRemote.play.info.artist",
    "netRemote.play.info.album",
    "netRemote.play.info.graphicUri",
    "netRemote.nav.state",
];

/// État partagé du serveur FSAPI : sessions, mute (le mute PipeWire
/// n'est pas persisté dans la configuration), navigation et file de
/// notifications livrées aux polls GET_NOTIFIES.
#[derive(Default)]
pub struct FsapiShared {
    sessions: Mutex<HashMap<String, Instant>>,
    muted: Mutex<bool>,
    nav: Mutex<NavShared>,
    notify_queue: Mutex<VecDeque<String>>,
}

impl FsapiShared {
    fn create_session(&self) -> String {
        // Identifiant de session unique pour ce processus : horloge +
        // compteur — la robustesse cryptographique n'est pas en jeu
        // (le PIN protège l'accès, la session ne sert qu'au polling).
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let sid = format!("{nanos:x}{:x}", COUNTER.fetch_add(1, Ordering::SeqCst));
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, last_used| last_used.elapsed() < SESSION_TTL);
        sessions.insert(sid.clone(), Instant::now());
        sid
    }

    fn session_valid(&self, sid: &str) -> bool {
        let mut sessions = self.sessions.lock().unwrap();
        match sessions.get_mut(sid) {
            Some(last_used) => {
                *last_used = Instant::now();
                true
            }
            None => false,
        }
    }

    /// Enfile un nœud à notifier (dédupliqué) : livré au prochain poll.
    fn push_node(&self, node: &str) {
        let mut queue = self.notify_queue.lock().unwrap();
        if !queue.contains(&node.to_string()) {
            queue.push_back(node.to_string());
        }
    }

    /// Enfile le set complet de nœuds d'état (changement global).
    fn push_notifications(&self) {
        for node in NOTIFY_NODES {
            self.push_node(node);
        }
    }

    /// Défile un nœud à notifier, s'il y en a.
    fn pop_notification(&self) -> Option<String> {
        self.notify_queue.lock().unwrap().pop_front()
    }

    fn muted(&self) -> bool {
        *self.muted.lock().unwrap()
    }

    fn set_muted(&self, muted: bool) {
        *self.muted.lock().unwrap() = muted;
    }
}

/// État des handlers FSAPI : l'état applicatif de piondes plus l'état
/// propre au serveur FSAPI (et son port d'écoute, pour le descripteur
/// de device).
#[derive(Clone)]
pub struct FsapiState {
    pub app: AppState,
    pub shared: Arc<FsapiShared>,
    pub port: u16,
}

/// Pompe événements → notifications : tout changement d'état de piondes
/// (volume, source, lecture...) est poussé aux clients UNDOK en attente.
pub fn spawn_event_pump(state: &FsapiState) {
    let mut events = state.app.events.subscribe();
    let shared = Arc::clone(&state.shared);
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    shared.push_notifications();
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}

pub fn router(state: FsapiState) -> Router {
    Router::new()
        .route("/fsapi/GET/{*node}", get(fsapi_get))
        .route("/fsapi/SET/{*node}", get(fsapi_set))
        .route("/fsapi/LIST_GET_NEXT/{*rest}", get(fsapi_list))
        .route("/fsapi/CREATE_SESSION", get(create_session))
        .route("/fsapi/DELETE_SESSION", get(delete_session))
        .route("/fsapi/GET_MULTIPLE", get(get_multiple))
        .route("/fsapi/GET_NOTIFIES", get(get_notifies))
        .route("/device", get(device))
        .route("/dd.xml", get(dd_xml))
        .fallback(not_found)
        .layer(axum::middleware::from_fn(log_requests))
        .with_state(state)
}

/// Journalise chaque requête FSAPI (méthode + chemin + query) : c'est ce
/// qui a permis le protocole du spike — la séquence des requêtes d'UNDOK
/// montre exactement où l'app s'arrête quand quelque chose la gêne.
async fn log_requests(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // GET_NOTIFIES est journalisé en debug seulement : l'app le poll en
    // boucle, il polluerait le journal en info.
    let is_notifies = req.uri().path() == "/fsapi/GET_NOTIFIES";
    if is_notifies {
        tracing::debug!(
            method = %req.method(),
            query = req.uri().query().unwrap_or(""),
            "FSAPI : {}",
            req.uri().path()
        );
    } else {
        tracing::info!(
            method = %req.method(),
            query = req.uri().query().unwrap_or(""),
            "FSAPI : {}",
            req.uri().path()
        );
    }
    next.run(req).await
}

/// Descripteur du device : comment les clients génériques (Home
/// Assistant, afsapi) découvrent l'URL du FSAPI. UNDOK l'ignore (il
/// interroge directement /fsapi), mais les vraies radios le servent.
async fn device(State(state): State<FsapiState>) -> axum::response::Response {
    let ip = crate::ssdp::detect_lan_ip();
    xml_response(format!(
        "<device><webfsapi>http://{ip}:{}/fsapi</webfsapi></device>",
        state.port
    ))
}

// --- Requêtes ---------------------------------------------------------------

type Params = Query<HashMap<String, String>>;

/// Nom de la SmartRadio : le nom d'hôte de la machine (l'identité du
/// Pi sur le réseau, ce que l'utilisateur connaît). Repli « piondes ».
pub fn hostname() -> String {
    for path in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(name) = std::fs::read_to_string(path) {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    String::from("piondes")
}

/// Génère un UUID (via /proc, sans dépendance ; vocation identitaire,
/// pas cryptographique). Repli : horloge + compteur au format UUID.
pub fn generate_dmr_uuid() -> String {
    if let Ok(uuid) = std::fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let uuid = uuid.trim();
        if uuid.len() == 36 {
            return uuid.to_string();
        }
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::SeqCst);
    let hex = format!("{nanos:024x}{count:08x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Garantit un dmruuid unique par installation : la valeur par défaut
/// est partagée par toutes les machines — deux piondes sur un même
/// réseau seraient alors confondus en une seule SmartRadio par UNDOK
/// (déduplication par USN/dmruuid). Remplace la valeur par défaut par
/// un UUID généré et persiste la configuration.
pub async fn ensure_unique_dmruuid(app: &AppState) -> String {
    let needs_new = {
        let config = app.config.read().await;
        config.fsapi_dmruuid.trim().is_empty()
            || config.fsapi_dmruuid == crate::config::DEFAULT_DMR_UUID
    };
    if !needs_new {
        return app.config.read().await.fsapi_dmruuid.clone();
    }
    let uuid = generate_dmr_uuid();
    {
        let mut config = app.config.write().await;
        config.fsapi_dmruuid = uuid.clone();
        if let Err(err) = config.save(&app.config_path) {
            tracing::warn!(error = %err, "FSAPI : dmruuid unique non persisté");
        }
    }
    tracing::info!(%uuid, "FSAPI : dmruuid unique généré pour cette installation");
    uuid
}

/// Daemon mDNS de l'annonce `_undok._tcp` : gardé vivant pour la vie
/// du processus (le service doit rester annoncé jusqu'à l'arrêt).
static UNDOK_MDNS: std::sync::OnceLock<mdns_sd::ServiceDaemon> = std::sync::OnceLock::new();

/// Découverte UNDOK ≥ 3.3.36 : l'app scanne le service mDNS
/// `_undok._tcp.local` au lieu du SSDP (qui ne sert plus qu'aux
/// appareils déjà en cache, rafraîchis par `RadioListKeeper`).
/// Best-effort : sans daemon mDNS disponible (port 5353 monopolisé
/// sans `SO_REUSEPORT`), le SSDP historique continue de fonctionner
/// pour les appareils déjà appairés.
///
/// Contrat (observé sur une radio Frontier réelle, Majority Robinson
/// 2IR, capture du 1er janv. 2027) :
/// - instance : nom d'appareil (même nom que le header `SPEAKER-NAME`) ;
/// - SRV : port du serveur FSAPI ;
/// - TXT : `VendorID=undok`, `FsAPILocation=/fsapi`,
///   `DeviceInfoLocation=/dd.xml`.
pub fn spawn_undok_mdns(name: String, port: u16) {
    let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
        tracing::warn!("mDNS : daemon indisponible, service _undok._tcp non annoncé");
        return;
    };
    if UNDOK_MDNS.set(daemon.clone()).is_err() {
        tracing::warn!("mDNS _undok : service déjà annoncé, nouvelle annonce ignorée");
        return;
    }
    tokio::spawn(async move {
        // Attendre une IP utilisable (WiFi en cours d'association au
        // boot) : une annonce en loopback empoisonnerait les caches.
        loop {
            let ip = crate::ssdp::detect_lan_ip();
            if !ip.is_loopback() {
                let host = format!("{name}.local.");
                let properties = HashMap::from([
                    (String::from("VendorID"), String::from("undok")),
                    (String::from("FsAPILocation"), String::from("/fsapi")),
                    (String::from("DeviceInfoLocation"), String::from("/dd.xml")),
                ]);
                match mdns_sd::ServiceInfo::new(
                    "_undok._tcp.local.",
                    &name,
                    &host,
                    std::net::IpAddr::V4(ip),
                    port,
                    Some(properties),
                ) {
                    Ok(info) => {
                        if let Err(err) = daemon.register(info) {
                            tracing::warn!(error = %err, "mDNS _undok : enregistrement impossible");
                        } else {
                            tracing::info!(
                                ip = %ip, port,
                                "mDNS _undok._tcp : service de découverte UNDOK annoncé"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "mDNS _undok : ServiceInfo invalide")
                    }
                }
                return;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

/// Vérifie le PIN : 403 en cas d'échec (FSAPI.md — HTTP 403 = mauvais
/// PIN, l'app affiche une erreur d'appairage).
async fn auth_ok(state: &FsapiState, pin: Option<&String>) -> bool {
    let expected = state.app.config.read().await.fsapi_pin.clone();
    pin.is_some_and(|p| p == &expected)
}

async fn fsapi_get(
    State(state): State<FsapiState>,
    Path(node): Path<String>,
    Query(params): Params,
) -> axum::response::Response {
    if !auth_ok(&state, params.get("pin")).await {
        return (StatusCode::FORBIDDEN, "mauvais PIN").into_response();
    }
    let value = node_value(&state, &node).await;
    let body = match value {
        Some(value) => ok_value(&value),
        None => node_missing(&node),
    };
    xml_response(body)
}

/// UNDOK envoie ses SET par HTTP GET (cf. le spike) : la route SET est
/// donc déclarée en GET — le paramètre `value` porte la modification.
async fn fsapi_set(
    State(state): State<FsapiState>,
    Path(node): Path<String>,
    Query(params): Params,
) -> axum::response::Response {
    if !auth_ok(&state, params.get("pin")).await {
        return (StatusCode::FORBIDDEN, "mauvais PIN").into_response();
    }
    let value = params.get("value").cloned();
    match set_node(&state, &node, value.as_deref()).await {
        // Un SET inconnu reste FS_OK : c'est le comportement du stub
        // validé par l'app (l'identification écrit plusieurs nœuds de
        // configuration que piondes n'expose pas).
        SetResult::Ok => xml_response(ok_empty()),
        SetResult::Missing => xml_response(node_missing(&node)),
    }
}

async fn fsapi_list(
    State(state): State<FsapiState>,
    Path(rest): Path<String>,
    Query(params): Params,
) -> axum::response::Response {
    if !auth_ok(&state, params.get("pin")).await {
        return (StatusCode::FORBIDDEN, "mauvais PIN").into_response();
    }
    // LIST_GET_NEXT/<node>/<index> : l'index de départ est appliqué
    // (les items renvoyés portent des clés > index), pour que le
    // client qui pagine ne reçoive pas la liste entière à chaque fois.
    let Some(node) = rest.split('/').next() else {
        return (StatusCode::NOT_FOUND, "chemin de liste invalide").into_response();
    };
    let start = rest
        .split('/')
        .nth(1)
        .and_then(|index| index.parse::<i64>().ok())
        .unwrap_or(-1);
    let skip = usize::try_from(start + 1).unwrap_or(0);
    let items = list_items(&state, node).await;
    let body = match items {
        Some(items) => format!(
            "<fsapiResponse><status>FS_OK</status>{}<listend/></fsapiResponse>",
            items.into_iter().skip(skip).collect::<Vec<_>>().join("")
        ),
        None => node_missing(node),
    };
    xml_response(body)
}

async fn create_session(
    State(state): State<FsapiState>,
    Query(params): Params,
) -> axum::response::Response {
    if !auth_ok(&state, params.get("pin")).await {
        return (StatusCode::FORBIDDEN, "mauvais PIN").into_response();
    }
    let sid = state.shared.create_session();
    tracing::info!("FSAPI : session créée pour UNDOK");
    xml_response(format!(
        "<fsapiResponse><status>FS_OK</status><sessionId>{sid}</sessionId></fsapiResponse>"
    ))
}

async fn delete_session(
    State(state): State<FsapiState>,
    Query(params): Params,
) -> axum::response::Response {
    if let Some(sid) = params.get("sid") {
        state.shared.sessions.lock().unwrap().remove(sid);
    }
    xml_response(ok_empty())
}

async fn get_multiple(
    State(state): State<FsapiState>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> axum::response::Response {
    // La query est lue manuellement : l'app envoie plusieurs paramètres
    // `node` (node=...&node=...&), qu'un HashMap de Query écraserait en
    // n'en gardant qu'un — UNDOK recevait un nœud sur N, cherchait les
    // autres dans son registre et fermait l'app sur NullPointerException.
    let pairs = query_pairs(raw.as_deref());
    let pin = pairs
        .iter()
        .find(|(key, _)| key == "pin")
        .map(|(_, value)| value);
    if !auth_ok(&state, pin).await {
        return (StatusCode::FORBIDDEN, "mauvais PIN").into_response();
    }
    // Format de la doc leakée : un fsapiGetMultipleResponse contenant
    // un fsapiResponse par nœud demandé (node + status + value).
    let mut body = String::from("<fsapiGetMultipleResponse>");
    for node in pairs.iter().filter(|(key, _)| key == "node") {
        let node = &node.1;
        let inner = match node_value(&state, node).await {
            Some(value) => format!(
                "<fsapiResponse><node>{node}</node><status>FS_OK</status><value>{}</value></fsapiResponse>",
                value.xml()
            ),
            None => format!(
                "<fsapiResponse><node>{node}</node><status>FS_NODE_DOES_NOT_EXIST</status></fsapiResponse>"
            ),
        };
        body.push_str(&inner);
    }
    body.push_str("</fsapiGetMultipleResponse>");
    xml_response(body)
}

/// Décompose une query string en paires clé/valeur décodées, en
/// conservant les clés répétées (contrairement à un HashMap).
fn query_pairs(raw: Option<&str>) -> Vec<(String, String)> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (percent_decode(key), percent_decode(value)))
        .collect()
}

/// Décodage minimal des composants de query (%xx).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 3 <= bytes.len() => {
                let hex = &value[i + 1..i + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    decoded.push(byte);
                    i += 3;
                } else {
                    decoded.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                decoded.push(b' ');
                i += 1;
            }
            byte => {
                decoded.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Polling d'événements : répond immédiatement — une notification en
/// attente s'il y en a une, sinon FS_OK vide, et l'app re-poll.
/// Le long-poll 25 s (FS_TIMEOUT) cassait UNDOK (abandon ~4 s après
/// l'initialisation) : réponse immédiate validée par le spike.
async fn get_notifies(
    State(state): State<FsapiState>,
    Query(params): Params,
) -> axum::response::Response {
    if !auth_ok(&state, params.get("pin")).await {
        return (StatusCode::FORBIDDEN, "mauvais PIN").into_response();
    }
    let Some(sid) = params.get("sid") else {
        return (StatusCode::NOT_FOUND, "sid manquant").into_response();
    };
    if !state.shared.session_valid(sid) {
        return session_missing();
    }
    while let Some(node) = state.shared.pop_notification() {
        if let Some(value) = node_value(&state, &node).await {
            return xml_response(notify(&node, &value));
        }
    }
    xml_response(ok_empty())
}

/// Corps du descripteur servi sur `/dd.xml`. UNDOK ≥ 3.3.36 (mise à
/// jour de déc. 2026) découvre les radios par mDNS `_undok._tcp`
/// (TXT `DeviceInfoLocation=/dd.xml`) puis lit ce fichier pour l'UDN
/// et le nom affiché. Contenu calqué sur une radio Frontier réelle
/// (Majority Robinson 2IR, Intel MicroStack, capturée sur le LAN) :
/// `deviceType` MediaRenderer, `friendlyName`, `UDN`. Le retour 404
/// historique (spike de déc. 2025, « une réponse UPnP valide détourne
/// l'app ») est **inversé** : la 404 rend l'appareil invisible à la
/// découverte neuve de l'app 3.3.36, seuls les appareils déjà en cache
/// restaient visibles (et disparaissaient au rescan).
fn dd_xml_body(name: &str, dmruuid: &str) -> String {
    format!(
        "<root xmlns=\"urn:schemas-upnp-org:device-1-0\">\n   <specVersion>\n      <major>1</major>\n      <minor>0</minor>\n   </specVersion>\n   <device>\n      <deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>\n      <friendlyName>{name}</friendlyName>\n      <manufacturer>PiOndes</manufacturer>\n      <manufacturerURL>https://github.com/piondes</manufacturerURL>\n      <modelDescription>piondes/{version}</modelDescription>\n      <modelName>PiOndes</modelName>\n      <modelNumber>1</modelNumber>\n      <UDN>uuid:{dmruuid}</UDN>\n   </device>\n</root>",
        name = xml_escape(name),
        version = env!("CARGO_PKG_VERSION"),
    )
}

async fn dd_xml(State(state): State<FsapiState>) -> axum::response::Response {
    let dmruuid = ensure_unique_dmruuid(&state.app).await;
    tracing::debug!("FSAPI : /dd.xml servi (descripteur de découverte UNDOK)");
    xml_response(dd_xml_body(&hostname(), &dmruuid))
}

async fn not_found(uri: axum::http::Uri) -> axum::response::Response {
    tracing::debug!(path = %uri, "FSAPI : requête inconnue");
    (StatusCode::NOT_FOUND, "inconnu").into_response()
}

// --- Mapping netRemote ↔ piondes --------------------------------------------

/// Clé FS de chaque mode (index dans validModes).
///
/// `MP` (music player) porte ici le Bluetooth : UNDOK affiche le libellé
/// « Bluetooth » et le mode reste sélectionnable/streamable. Le multiroom
/// n'est pas un mode UNDOK (c'est du groupage) : il est ignoré. Le mode
/// maison « Streaming » regroupe AirPlay, podcasts, Cast et UPnP (aucun
/// n'existe dans les modes Frontier) : le statut de lecture et les infos
/// piste restent corrects.
fn mode_key(kind: SourceKind) -> u32 {
    match kind {
        SourceKind::Radio => 0,
        SourceKind::Spotify => 1,
        SourceKind::Dab => 2,
        SourceKind::Bluetooth | SourceKind::Multiroom => 3,
        // Mode maison « FM » (comme « Streaming » : UNDOK affiche les
        // modes que nous annonçons) : la FM a ses favoris dans le menu
        // Parcourir et son preset — le dongle RTL-SDR partagé avec le
        // DAB+ reste géré par le coordinateur (exclusivité).
        SourceKind::Fm => 5,
        // Mode maison « Streaming » : regroupe AirPlay, podcasts, Cast
        // et UPnP (aucun n'existe dans les modes Frontier). Sélectionner
        // le mode active AirPlay ; le statut de lecture et le titre de
        // la piste Cast/UPnP restent corrects sur ce mode.
        SourceKind::Airplay | SourceKind::Podcast | SourceKind::Cast | SourceKind::Upnp => 4,
    }
}

fn mode_kind(key: u32) -> Option<SourceKind> {
    match key {
        0 => Some(SourceKind::Radio),
        1 => Some(SourceKind::Spotify),
        2 => Some(SourceKind::Dab),
        3 => Some(SourceKind::Bluetooth),
        4 => Some(SourceKind::Airplay),
        5 => Some(SourceKind::Fm),
        _ => None,
    }
}

/// Statut de lecture : 0 arrêté, 1 buffering, 2 en lecture, 3 en pause
/// (cf. FSAPI.md), selon la source active. Une seule source logique ne
/// joue à la fois (exclusivité appliquée par le backend).
async fn play_status(state: &FsapiState) -> u8 {
    let kind = state.app.config.read().await.active_source;
    match kind {
        SourceKind::Dab => {
            let status = state.app.dab.status().await;
            u8::from(status.current.is_some() && status.synced) * 2
        }
        SourceKind::Spotify => {
            let status = state.app.spotify.status().await;
            match status.status.as_deref() {
                Some("playing") => 2,
                Some("paused") => 3,
                Some("buffering") => 1,
                _ => 0,
            }
        }
        SourceKind::Radio => u8::from(state.app.radio.status().await.playing.is_some()) * 2,
        SourceKind::Fm => u8::from(state.app.fm.status().await.running) * 2,
        SourceKind::Bluetooth => {
            u8::from(state.app.bluetooth.status().await.streaming.is_some()) * 2
        }
        SourceKind::Multiroom => u8::from(state.app.multiroom.status().await.receiving) * 2,
        SourceKind::Airplay => u8::from(state.app.airplay.status().await.streaming) * 2,
        SourceKind::Upnp => {
            let status = state.app.upnp.status().await;
            match status.transport.as_str() {
                "PLAYING" => 2,
                "PAUSED_PLAYBACK" => 3,
                "TRANSITIONING" => 1,
                _ => 0,
            }
        }
        SourceKind::Cast => {
            let status = state.app.cast.status().await;
            match status
                .session
                .as_ref()
                .map(|session| session.state.as_str())
            {
                Some("playing") => 2,
                Some("paused") => 3,
                _ => 0,
            }
        }
        SourceKind::Podcast => {
            u8::from(state.app.podcasts.playback_status().await.episode.is_some()) * 2
        }
    }
}

/// Valeur d'un nœud GET : mappé sur l'état réel de piondes.
async fn node_value(state: &FsapiState, node: &str) -> Option<NodeValue> {
    // Les nœuds qui lisent la configuration d'abord : une seule capture.
    let config = state.app.config.read().await;
    match node {
        "netRemote.sys.info.friendlyName" | "netRemote.sys.info.modelName" => {
            return Some(NodeValue::C8(hostname()));
        }
        "netRemote.sys.info.netRemoteVendorId" => return Some(NodeValue::U32(1)),
        "netRemote.sys.info.dmruuid" => return Some(NodeValue::C8(config.fsapi_dmruuid.clone())),
        "netRemote.sys.info.serialNumber" => {
            // Unique par installation (dérivé du dmruuid) : UNDOK
            // déduplique ses appareils sur le numéro de série — codé en
            // dur, plusieurs Pi sur le réseau n'apparaissaient qu'en
            // un seul appareil dans l'app.
            let digits: String = config
                .fsapi_dmruuid
                .chars()
                .filter(|c| c.is_ascii_hexdigit())
                .take(12)
                .collect::<String>()
                .to_ascii_uppercase();
            return Some(NodeValue::C8(format!("PIONDES-{digits}")));
        }
        "netRemote.sys.info.radioId" => {
            return Some(NodeValue::C8(hostname()));
        }
        "netRemote.sys.info.version" => {
            // Format des firmwares Frontier Silicon : UNDOK peut parser ce
            // format pour ses capacités (validé par le spike).
            return Some(NodeValue::C8(String::from(
                "ir-mmi-FS2026-0500-0036_V2.5.15.EX51267-4RC2",
            )));
        }
        "netRemote.sys.audio.volume" => return Some(NodeValue::U8(config.volume)),
        "netRemote.sys.caps.volumeSteps" => return Some(NodeValue::U8(100)),
        "netRemote.sys.mode" => return Some(NodeValue::U32(mode_key(config.active_source))),
        "netRemote.multiroom.caps.protocolVersion" => return Some(NodeValue::U32(2)),
        "netRemote.multiroom.caps.maxClients" => return Some(NodeValue::U8(0)),
        "netRemote.sys.caps.fsdca" => return Some(NodeValue::U32(0)),
        // Tuner FM (mode maison) : bornes de bande et pas d'accord en
        // kHz (87500 = 87,5 MHz, pas de 50 kHz, cf. FSAPI.md).
        "netRemote.sys.caps.fmFreqRange.lower" => {
            return Some(NodeValue::U32((config.fm_min_freq_mhz * 1000.0) as u32));
        }
        "netRemote.sys.caps.fmFreqRange.upper" => {
            return Some(NodeValue::U32((config.fm_max_freq_mhz * 1000.0) as u32));
        }
        "netRemote.sys.caps.fmFreqRange.stepSize" => return Some(NodeValue::U32(50)),
        "netRemote.avs.hastoken" => return Some(NodeValue::U8(0)),
        "netRemote.cast.appName" => return Some(NodeValue::C8(String::new())),
        "netRemote.cast.tos" => return Some(NodeValue::U8(0)),
        "netRemote.sys.ipod.dockStatus" => return Some(NodeValue::U8(0)),
        "netRemote.sys.caps.eqPresets" => return Some(NodeValue::U8(0)),
        "netRemote.sys.audio.eqPreset" => return Some(NodeValue::U8(1)),
        "netRemote.sys.audio.eqLoudness" => return Some(NodeValue::U8(0)),
        "netRemote.sys.audio.eqCustom.param0" | "netRemote.sys.audio.eqCustom.param1" => {
            return Some(NodeValue::U32(0));
        }
        "netRemote.sys.sleep" => return Some(NodeValue::U32(0)),
        "netRemote.play.errorStr" => return Some(NodeValue::C8(String::new())),
        "netRemote.play.repeat" | "netRemote.play.shuffle" | "netRemote.play.shuffleStatus" => {
            return Some(NodeValue::U8(0));
        }
        "netRemote.play.rate" => return Some(NodeValue::U8(1)),
        "netRemote.nav.state" => {
            return Some(NodeValue::U8(u8::from(
                state.shared.nav.lock().unwrap().active,
            )));
        }
        // 0 = menu en préparation, 1 = menu prêt (cf. FSAPI.md) : c'est
        // ce statut qui débloque le Parcourir d'UNDOK, nos listes sont
        // calculées à la volée donc toujours prêtes dès l'activation.
        "netRemote.nav.status" => {
            return Some(NodeValue::U8(u8::from(
                state.shared.nav.lock().unwrap().active,
            )));
        }
        // Profondeur courante du menu : 0 à la racine, 1 dans un dossier.
        "netRemote.nav.depth" => {
            return Some(NodeValue::U8(u8::from(
                state.shared.nav.lock().unwrap().folder.is_some(),
            )));
        }
        // Capacités de navigation : échantillon de la doc (u32 3).
        "netRemote.nav.caps" => return Some(NodeValue::U32(3)),
        "netRemote.sys.net.keepConnected" => return Some(NodeValue::U8(1)),
        "netRemote.sys.audio.mute" => {
            return Some(NodeValue::U8(u8::from(state.shared.muted())));
        }
        // Le mode « en lecture » : toujours actif pour une enceinte
        // connectée (le SET 0 coupe tout, cf. set_node).
        "netRemote.sys.power" => return Some(NodeValue::U8(1)),
        _ => {}
    }
    drop(config);

    match node {
        // Nombre d'entrées du niveau courant du Parcourir (s32, cf.
        // FSAPI.md) : dossiers à la racine, éléments jouables ensuite.
        "netRemote.nav.numItems" => Some(NodeValue::I32(nav_items(state).await.len() as i32)),
        // Tuner FM : fréquence accordée en kHz (96700 = 96,70 MHz,
        // cf. FSAPI.md) et identifiants de service — PI RDS en u16
        // (hexadécimal « 0xD3C2 » côté redsea), ECC non applicable.
        "netRemote.play.frequency" => {
            let status = state.app.fm.status().await;
            Some(NodeValue::U32((status.freq_mhz * 1000.0).round() as u32))
        }
        "netRemote.play.serviceIds.fmRdsPi" => {
            let status = state.app.fm.status().await;
            let pi = status
                .rds
                .pi
                .as_deref()
                .and_then(|pi| u16::from_str_radix(pi.trim_start_matches("0x"), 16).ok())
                .unwrap_or(0);
            Some(NodeValue::U16(pi))
        }
        "netRemote.play.serviceIds.ecc" => Some(NodeValue::U8(0)),
        // Lecture courante : statut et métadonnées de la source active.
        "netRemote.play.status" => Some(NodeValue::U8(play_status(state).await)),
        "netRemote.play.info.name" | "netRemote.play.info.text" => {
            let kind = state.app.config.read().await.active_source;
            let value = match kind {
                SourceKind::Dab => state
                    .app
                    .dab
                    .status()
                    .await
                    .current
                    .map(|current| match node {
                        "netRemote.play.info.name" => current.label,
                        _ => current.dls.unwrap_or_else(|| current.label.clone()),
                    }),
                SourceKind::Spotify => {
                    let status = state.app.spotify.status().await;
                    status.track.map(|track| {
                        let name = track.name.unwrap_or_default();
                        track
                            .artists
                            .first()
                            .map(|artist| format!("{name} — {artist}"))
                            .unwrap_or(name)
                    })
                }
                SourceKind::Radio => state
                    .app
                    .radio
                    .status()
                    .await
                    .playing
                    .map(|current| current.name),
                // FM : nom du programme RDS (PS) ou fréquence ; le
                // RadioText en info complémentaire.
                SourceKind::Fm => {
                    let status = state.app.fm.status().await;
                    Some(match node {
                        "netRemote.play.info.name" => status
                            .rds
                            .ps
                            .unwrap_or_else(|| format!("{:.1} MHz", status.freq_mhz)),
                        _ => status
                            .rds
                            .radiotext
                            .or(status.rds.ps)
                            .unwrap_or_else(|| format!("{:.1} MHz", status.freq_mhz)),
                    })
                }
                SourceKind::Bluetooth => state
                    .app
                    .bluetooth
                    .status()
                    .await
                    .streaming
                    .map(|stream| stream.name),
                SourceKind::Multiroom => Some(String::from("Multiroom")),
                SourceKind::Airplay => state
                    .app
                    .airplay
                    .status()
                    .await
                    .streaming
                    .then(|| String::from("AirPlay")),
                SourceKind::Podcast => state
                    .app
                    .podcasts
                    .playback_status()
                    .await
                    .episode
                    .map(|episode| episode.episode.title),
                SourceKind::Upnp => state.app.upnp.status().await.title,
                SourceKind::Cast => state
                    .app
                    .cast
                    .status()
                    .await
                    .session
                    .and_then(|session| session.title),
            };
            Some(NodeValue::C8(value.unwrap_or_default()))
        }
        "netRemote.play.info.artist" => {
            let kind = state.app.config.read().await.active_source;
            let value = match kind {
                SourceKind::Spotify => state
                    .app
                    .spotify
                    .status()
                    .await
                    .track
                    .and_then(|track| track.artists.first().cloned()),
                _ => None,
            };
            Some(NodeValue::C8(value.unwrap_or_default()))
        }
        "netRemote.play.info.album" => {
            let kind = state.app.config.read().await.active_source;
            let value = match kind {
                SourceKind::Spotify => state
                    .app
                    .spotify
                    .status()
                    .await
                    .track
                    .and_then(|track| track.album),
                _ => None,
            };
            Some(NodeValue::C8(value.unwrap_or_default()))
        }
        "netRemote.play.info.graphicUri" => {
            let kind = state.app.config.read().await.active_source;
            let value = match kind {
                SourceKind::Spotify => state
                    .app
                    .spotify
                    .status()
                    .await
                    .track
                    .and_then(|track| track.cover_url),
                _ => None,
            };
            Some(NodeValue::C8(value.unwrap_or_default()))
        }
        "netRemote.play.info.duration" | "netRemote.play.position" => {
            let kind = state.app.config.read().await.active_source;
            let value = match kind {
                SourceKind::Spotify => {
                    let status = state.app.spotify.status().await;
                    if node == "netRemote.play.info.duration" {
                        status
                            .track
                            .and_then(|track| track.duration_ms)
                            .unwrap_or(0)
                    } else {
                        status.position_ms.unwrap_or(0)
                    }
                }
                _ => 0,
            };
            Some(NodeValue::U32(value.clamp(0, u32::MAX as u64) as u32))
        }
        _ => None,
    }
}

/// Résultat d'un SET.
enum SetResult {
    Ok,
    Missing,
}

/// Applique un SET : route vers les sources et la configuration de
/// piondes, en réutilisant les mêmes mécanismes que l'UI (exclusivité
/// des sources comprise).
async fn set_node(state: &FsapiState, node: &str, value: Option<&str>) -> SetResult {
    let Some(value) = value else {
        return SetResult::Missing;
    };
    match node {
        "netRemote.sys.audio.volume" => {
            let Ok(volume) = value.parse::<u8>() else {
                return SetResult::Missing;
            };
            let volume = volume.min(100);
            let saved = {
                let mut config = state.app.config.write().await;
                config.volume = volume;
                config.save(&state.app.config_path).is_ok()
            };
            if saved {
                // Cible = DAC : en mode partage le sink par défaut est le
                // virtuel, insensible au volume (monitor pré-volume).
                let sink = state.app.multiroom.output_sink().await;
                if let Err(err) = crate::audio::set_global_volume(volume, sink.as_deref()).await {
                    tracing::warn!(error = %err, "FSAPI : volume non appliqué (pactl ?)");
                }
                let _ = state.app.events.send(crate::api::ws::Event::VolumeChanged);
            }
        }
        "netRemote.sys.audio.mute" => {
            let muted = value != "0";
            let sink = state.app.multiroom.output_sink().await;
            if let Err(err) = crate::audio::set_mute(muted, sink.as_deref()).await {
                tracing::warn!(error = %err, "FSAPI : mute non appliqué (pactl ?)");
            }
            state.shared.set_muted(muted);
            let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
        }
        "netRemote.sys.mode" => {
            let Ok(key) = value.parse::<u32>() else {
                return SetResult::Missing;
            };
            let Some(kind) = mode_kind(key) else {
                return SetResult::Missing;
            };
            // Chaque changement de mode réinitialise la navigation
            // (cf. FSAPI.md : le menu Parcourir repart de la racine).
            {
                let mut nav = state.shared.nav.lock().unwrap();
                nav.active = false;
                nav.folder = None;
            }
            let saved = {
                let mut config = state.app.config.write().await;
                if config.active_source == kind {
                    false
                } else {
                    config.active_source = kind;
                    config.save(&state.app.config_path).is_ok()
                }
            };
            if saved {
                tracing::info!(?kind, "FSAPI : changement de mode");
                let _ = state.app.events.send(crate::api::ws::Event::ConfigChanged);
                let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
            }
        }
        "netRemote.sys.power" => {
            // Standby : tout est coupé (radios et podcasts arrêtés,
            // Spotify en pause, Bluetooth déconnecté, AirPlay arrêté,
            // multiroom stoppé), comme le ferait l'UI. Passé par le
            // coordinateur : la veille est sérialisée avec les
            // changements de sources en cours (l'appel direct aux
            // managers contournait la file d'attente).
            if value == "0" {
                tracing::info!("FSAPI : veille demandée, sources coupées");
                if let Err(err) = state.app.coordinator.transition(SourceOp::Standby).await {
                    tracing::warn!(error = %err, "FSAPI : échec de la mise en veille");
                }
                let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
            }
        }
        "netRemote.play.control" => {
            // 1=Play, 2=Pause, 3=Next, 4=Previous (cf. FSAPI.md).
            let kind = state.app.config.read().await.active_source;
            match (value, kind) {
                ("1", SourceKind::Spotify) => {
                    let _ = state.app.spotify.command("play", None).await;
                }
                ("2", SourceKind::Spotify) => {
                    let _ = state.app.spotify.command("pause", None).await;
                }
                ("3", SourceKind::Spotify) => {
                    let _ = state.app.spotify.command("next", None).await;
                }
                ("4", SourceKind::Spotify) => {
                    let _ = state.app.spotify.command("prev", None).await;
                }
                ("2", SourceKind::Dab) => {
                    state.app.dab.stop_playback().await;
                }
                ("2", SourceKind::Radio) => {
                    state.app.radio.stop_playback().await;
                }
                ("2", SourceKind::Bluetooth) => {
                    state.app.bluetooth.stop_playback().await;
                }
                ("2", SourceKind::Podcast) => {
                    // Pause (position conservée) plutôt qu'arrêt :
                    // reprise depuis l'UI ou UNDOK.
                    let _ = state.app.podcasts.pause().await;
                }
                _ => {}
            }
            let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
        }
        "netRemote.nav.action.selectPreset" => {
            select_preset(state, value).await;
        }
        // Menu Parcourir : activation, descente/remontée, sélection.
        // Chaque mouvement pousse une notification nav.state : c'est ce
        // signal qui dit à l'app que la navigation est prête — sans lui,
        // elle active puis s'annule en boucle (~500 ms d'attente).
        "netRemote.nav.state" => {
            let active = value == "1";
            {
                let mut nav = state.shared.nav.lock().unwrap();
                nav.active = active;
                nav.folder = None;
            }
            state.shared.push_node("netRemote.nav.state");
            state.shared.push_node("netRemote.nav.status");
            tracing::info!(active, "FSAPI : navigation UNDOK");
        }
        "netRemote.nav.action.navigate" => {
            let index = value.parse::<i64>().unwrap_or(0);
            // Le verrou nav est relâché avant tout await (garde non-Send).
            let at_root = {
                let nav = state.shared.nav.lock().unwrap();
                nav.active && nav.folder.is_none()
            };
            let target = match index {
                // -1 : retour au niveau supérieur (cf. FSAPI.md).
                -1 => Some(None),
                // Descente uniquement depuis la racine, dans un dossier
                // de la source active.
                _ if at_root => {
                    let kind = state.app.config.read().await.active_source;
                    let count = root_folders(kind).len() as i64;
                    if (0..count).contains(&index) {
                        Some(Some(index as usize))
                    } else {
                        None
                    }
                }
                // Pas de sous-dossiers : toute autre valeur reste en place.
                _ => None,
            };
            let moved = if let Some(folder) = target {
                let mut nav = state.shared.nav.lock().unwrap();
                nav.active && {
                    nav.folder = folder;
                    true
                }
            } else {
                false
            };
            if moved {
                state.shared.push_node("netRemote.nav.state");
                state.shared.push_node("netRemote.nav.status");
                state.shared.push_node("netRemote.nav.depth");
                tracing::info!(?index, "FSAPI : navigation");
            }
        }
        "netRemote.nav.action.selectItem" => {
            select_nav_item(state, value).await;
        }
        // Tuner FM : l'app envoie la fréquence cible en kHz
        // (106400 = 106,4 MHz, cf. FSAPI.md) ; l'accord EST la
        // lecture, comme pour un preset.
        "netRemote.play.frequency" => {
            if let Ok(khz) = value.parse::<u32>() {
                let freq_mhz = f64::from(khz) / 1000.0;
                let op = SourceOp::FmStart {
                    freq_mhz: Some(freq_mhz),
                };
                match state.app.coordinator.transition(op).await {
                    Ok(_) => {
                        tracing::info!(freq_mhz, "FSAPI : accord FM (tuner)");
                        state.shared.push_notifications();
                        let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
                    }
                    // Hors bande (ex. 0 envoyé avec un cadran vide) :
                    // sans effet, l'app relit la fréquence au prochain
                    // GET.
                    Err(err) => {
                        tracing::warn!(error = %err, freq_mhz, "FSAPI : accord FM refusé");
                    }
                }
            }
        }
        // Nœuds de configuration que l'app écrit à la connexion : acceptés
        // sans effet (le nom du contrôleur est journalisé).
        "netRemote.sys.info.controllerName" => {
            tracing::info!(controller = value, "FSAPI : contrôleur UNDOK enregistré");
        }
        "netRemote.sys.net.keepConnected"
        | "netRemote.sys.cfg.irAutoPlayFlag"
        | "netRemote.nav.preset.delete"
        | "netRemote.sys.audio.eqPreset"
        | "netRemote.sys.info.friendlyName" => {}
        // Tout autre SET est accepté silencieusement : comportement du
        // stub validé par l'app réelle.
        _ => {}
    }
    SetResult::Ok
}

/// Sélection d'un preset : les favoris de la source active (DAB+ ou
/// radio internet), en ordre de liste. Comme l'UI : la lecture d'un
/// preset coupe les autres sources.
async fn select_preset(state: &FsapiState, key: &str) {
    let Ok(key) = key.parse::<usize>() else {
        return;
    };
    let kind = state.app.config.read().await.active_source;
    match kind {
        SourceKind::Dab => {
            let favorite = {
                let config = state.app.config.read().await;
                config.dab_favorites.get(key).cloned()
            };
            if let Some(favorite) = favorite {
                let op = SourceOp::DabPlay {
                    channel: Some(favorite.channel.clone()),
                    sid: favorite.sid.clone(),
                };
                if let Err(err) = state.app.coordinator.transition(op).await {
                    tracing::warn!(error = %err, "FSAPI : preset DAB non joué");
                } else {
                    tracing::info!(label = %favorite.label, "FSAPI : preset DAB joué");
                }
            }
        }
        SourceKind::Fm => {
            let preset = state.app.fm.presets().await.get(key).cloned();
            if let Some(preset) = preset {
                let op = SourceOp::FmStart {
                    freq_mhz: Some(preset.freq_mhz),
                };
                if let Err(err) = state.app.coordinator.transition(op).await {
                    tracing::warn!(error = %err, "FSAPI : preset FM non joué");
                } else {
                    tracing::info!(name = %preset.name, "FSAPI : preset FM joué");
                }
            }
        }
        SourceKind::Radio => {
            let station = {
                let config = state.app.config.read().await;
                config
                    .radio_stations
                    .iter()
                    .filter(|station| station.favorite)
                    .nth(key)
                    .cloned()
            };
            if let Some(station) = station {
                let op = SourceOp::RadioPlay {
                    url: station.url.clone(),
                };
                if let Err(err) = state.app.coordinator.transition(op).await {
                    tracing::warn!(error = %err, "FSAPI : preset radio non joué");
                } else {
                    tracing::info!(name = %station.name, "FSAPI : preset radio joué");
                }
            }
        }
        _ => {}
    }
    let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
}

/// Sélection d'une entrée du menu Parcourir : lance la station radio
/// correspondante. On y entre dans les dossiers par nav.action.navigate ;
/// selectItem ne joue que les stations (type > 0, cf. FSAPI.md). Comme
/// l'UI, la lecture coupe les autres sources.
async fn select_nav_item(state: &FsapiState, value: &str) {
    let Ok(index) = value.parse::<usize>() else {
        return;
    };
    let active = {
        let nav = state.shared.nav.lock().unwrap();
        nav.active
    };
    if !active {
        return;
    }
    // À la racine, les entrées sont des dossiers : rien à jouer (on y
    // entre par nav.action.navigate, cf. FSAPI.md).
    let entries = nav_items(state).await;
    let Some(NavEntry::Playable(playable)) = entries.get(index) else {
        return;
    };
    let playable = playable.clone();
    match &playable {
        NavPlayable::Station { name, url } => {
            let op = SourceOp::RadioPlay { url: url.clone() };
            if let Err(err) = state.app.coordinator.transition(op).await {
                tracing::warn!(error = %err, "FSAPI : station radio non jouée");
            } else {
                tracing::info!(name = %name, "FSAPI : station jouée (navigation)");
            }
        }
        NavPlayable::Service { name, channel, sid } => {
            // Comme pour les presets : la lecture (re)lance la réception
            // sur le canal du service si nécessaire.
            let op = SourceOp::DabPlay {
                channel: Some(channel.clone()),
                sid: sid.clone(),
            };
            if let Err(err) = state.app.coordinator.transition(op).await {
                tracing::warn!(error = %err, "FSAPI : service DAB non joué");
            } else {
                tracing::info!(name = %name, "FSAPI : service DAB joué (navigation)");
            }
        }
        NavPlayable::Frequency { name, freq_mhz } => {
            let op = SourceOp::FmStart {
                freq_mhz: Some(*freq_mhz),
            };
            if let Err(err) = state.app.coordinator.transition(op).await {
                tracing::warn!(error = %err, "FSAPI : preset FM non joué");
            } else {
                tracing::info!(name = %name, "FSAPI : preset FM joué (navigation)");
            }
        }
    }
    state.shared.push_notifications();
    let _ = state.app.events.send(crate::api::ws::Event::SourceChanged);
}

/// Item de liste FSAPI.
fn item(key: u32, fields: &[(&str, NodeValue)]) -> String {
    let fields: String = fields
        .iter()
        .map(|(name, value)| format!(r#"<field name="{name}">{}</field>"#, value.xml()))
        .collect();
    format!(r#"<item key="{key}">{fields}</item>"#)
}

/// Listes exposées : modes valides, presets d'égaliseur et favoris de
/// la source active (le champ des presets/nav est « name », cf. FSAPI.md).
async fn list_items(state: &FsapiState, node: &str) -> Option<Vec<String>> {
    match node {
        "netRemote.sys.caps.validModes" => Some(vec![
            item(
                0,
                &[
                    ("id", NodeValue::C8(String::from("IR"))),
                    ("selectable", NodeValue::U8(1)),
                    ("label", NodeValue::C8(String::from("Internet Radio"))),
                    ("streamable", NodeValue::U8(1)),
                    ("modetype", NodeValue::U8(0)),
                ],
            ),
            item(
                1,
                &[
                    ("id", NodeValue::C8(String::from("Spotify"))),
                    ("selectable", NodeValue::U8(1)),
                    ("label", NodeValue::C8(String::from("Spotify Connect"))),
                    ("streamable", NodeValue::U8(1)),
                    ("modetype", NodeValue::U8(0)),
                ],
            ),
            item(
                2,
                &[
                    ("id", NodeValue::C8(String::from("DAB"))),
                    ("selectable", NodeValue::U8(1)),
                    ("label", NodeValue::C8(String::from("DAB+"))),
                    ("streamable", NodeValue::U8(1)),
                    ("modetype", NodeValue::U8(0)),
                ],
            ),
            item(
                3,
                &[
                    // « MP » est le mode lecteur multimédia chez Frontier
                    // (modetype=1) : il porte le Bluetooth côté piondes.
                    // Libellé et champs strictement conformes au stub
                    // validé par l'app.
                    ("id", NodeValue::C8(String::from("MP"))),
                    ("selectable", NodeValue::U8(1)),
                    ("label", NodeValue::C8(String::from("Musique"))),
                    ("streamable", NodeValue::U8(1)),
                    ("modetype", NodeValue::U8(1)),
                ],
            ),
            item(
                4,
                &[
                    // Mode maison « Streaming » : piondes annonce son
                    // propre mode (les radios Frontier n'en ont pas)
                    // — il regroupe AirPlay, podcasts, Cast et UPnP ;
                    // le libellé vient de nous, UNDOK l'affiche tel
                    // quel.
                    ("id", NodeValue::C8(String::from("Streaming"))),
                    ("selectable", NodeValue::U8(1)),
                    ("label", NodeValue::C8(String::from("Streaming"))),
                    ("streamable", NodeValue::U8(1)),
                    ("modetype", NodeValue::U8(1)),
                ],
            ),
            item(
                5,
                &[
                    // FM : mode maison (même mécanique que
                    // « Streaming ») — la FM a ses favoris dans
                    // Parcourir et ses presets ; le mode DAB+ reste
                    // distinct.
                    ("id", NodeValue::C8(String::from("FM"))),
                    ("selectable", NodeValue::U8(1)),
                    ("label", NodeValue::C8(String::from("FM"))),
                    ("streamable", NodeValue::U8(1)),
                    ("modetype", NodeValue::U8(1)),
                ],
            ),
        ]),
        "netRemote.sys.caps.eqPresets" => Some(
            ["Normal", "Flat", "Jazz", "Rock", "Classique"]
                .iter()
                .enumerate()
                .map(|(key, label)| {
                    item(
                        key as u32,
                        &[
                            ("id", NodeValue::U32(key as u32)),
                            ("label", NodeValue::C8((*label).to_string())),
                        ],
                    )
                })
                .collect(),
        ),
        "netRemote.nav.presets" => {
            let kind = state.app.config.read().await.active_source;
            let names: Vec<String> = match kind {
                SourceKind::Dab => {
                    let config = state.app.config.read().await;
                    config
                        .dab_favorites
                        .iter()
                        .map(|favorite| favorite.label.clone())
                        .collect()
                }
                SourceKind::Radio => {
                    let config = state.app.config.read().await;
                    config
                        .radio_stations
                        .iter()
                        .filter(|station| station.favorite)
                        .map(|station| station.name.clone())
                        .collect()
                }
                // Vue tuner du mode FM d'UNDOK : l'app liste les presets
                // via `nav.presets` (pas le menu Parcourir) et les joue
                // via `nav.action.selectPreset`.
                SourceKind::Fm => state
                    .app
                    .fm
                    .presets()
                    .await
                    .iter()
                    .map(|preset| preset.name.clone())
                    .collect(),
                _ => Vec::new(),
            };
            Some(
                names
                    .iter()
                    .enumerate()
                    .map(|(key, name)| item(key as u32, &[("name", NodeValue::C8(name.clone()))]))
                    .collect(),
            )
        }
        // Menu Parcourir : racine = dossiers, niveaux suivants = éléments
        // jouables de la source active (type > 0, cf. FSAPI.md).
        "netRemote.nav.list" => {
            let entries = nav_items(state).await;
            Some(
                entries
                    .iter()
                    .enumerate()
                    .map(|(key, entry)| {
                        let (name, is_folder) = match entry {
                            NavEntry::Folder(name) => (name.clone(), true),
                            NavEntry::Playable(playable) => (playable.name().to_string(), false),
                        };
                        item(
                            key as u32,
                            &[
                                ("name", NodeValue::C8(name)),
                                ("type", NodeValue::U8(u8::from(!is_folder))),
                                ("subtype", NodeValue::U8(0)),
                            ],
                        )
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valeurs_typedes_xml() {
        assert_eq!(NodeValue::U8(20).xml(), "<u8>20</u8>");
        assert_eq!(NodeValue::U32(2).xml(), "<u32>2</u32>");
        assert_eq!(
            NodeValue::C8(String::from("a<b")).xml(),
            "<c8_array>a&lt;b</c8_array>"
        );
    }

    #[test]
    fn reponses_au_format_valide() {
        let body = ok_value(&NodeValue::U8(1));
        assert!(body.starts_with("<fsapiResponse><status>FS_OK</status><value>"));
        let empty = ok_empty();
        assert_eq!(
            empty,
            "<fsapiResponse><status>FS_OK</status></fsapiResponse>"
        );
    }

    #[test]
    fn mode_round_trip() {
        for kind in [
            SourceKind::Radio,
            SourceKind::Spotify,
            SourceKind::Dab,
            SourceKind::Bluetooth,
            SourceKind::Airplay,
            SourceKind::Fm,
        ] {
            let key = mode_key(kind);
            assert_eq!(mode_kind(key), Some(kind));
        }
        assert_eq!(mode_kind(9), None);
    }

    #[test]
    fn items_de_liste() {
        let xml = item(
            0,
            &[
                ("id", NodeValue::C8(String::from("IR"))),
                ("selectable", NodeValue::U8(1)),
            ],
        );
        assert_eq!(
            xml,
            r#"<item key="0"><field name="id"><c8_array>IR</c8_array></field><field name="selectable"><u8>1</u8></field></item>"#
        );
    }

    #[test]
    fn hostname_non_vide() {
        let name = hostname();
        assert!(!name.is_empty());
    }

    /// UNDOK ≥ 3.3.36 lit `/dd.xml` pour l'UDN et le nom : le
    /// descripteur doit porter l'identité de l'installation.
    #[test]
    fn dd_xml_contient_identite_et_udn() {
        let xml = dd_xml_body("piondes8", "71af75c8-f10a-4356-95ad-2cace19c3870");
        assert!(xml.contains("urn:schemas-upnp-org:device:MediaRenderer:1"));
        assert!(xml.contains("<friendlyName>piondes8</friendlyName>"));
        assert!(xml.contains("<UDN>uuid:71af75c8-f10a-4356-95ad-2cace19c3870</UDN>"));
    }

    #[test]
    fn dd_xml_echappe_le_nom() {
        let xml = dd_xml_body("a&b<c", "u");
        assert!(xml.contains("<friendlyName>a&amp;b&lt;c</friendlyName>"));
    }

    #[test]
    fn sessions() {
        let shared = FsapiShared::default();
        let sid = shared.create_session();
        assert!(shared.session_valid(&sid));
        assert!(!shared.session_valid("inconnu"));
    }

    #[test]
    fn query_pairs_conserve_les_cles_repetees() {
        // Régression UNDOK : un HashMap ne gardait qu'un seul `node`,
        // l'app fermait sur NullPointerException (nœud manquant).
        let pairs = query_pairs(Some(
            "pin=1234&node=netRemote.sys.power&node=netRemote.sys.mode&",
        ));
        let nodes: Vec<&str> = pairs
            .iter()
            .filter(|(key, _)| key == "node")
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(nodes, vec!["netRemote.sys.power", "netRemote.sys.mode"]);
        assert_eq!(
            pairs.iter().find(|(key, _)| key == "pin").map(|(_, v)| v),
            Some(&"1234".to_string())
        );
    }

    #[test]
    fn query_pairs_decode_percent() {
        let pairs = query_pairs(Some("node=netRemote.play.info.name&v=a%20b+c"));
        assert_eq!(pairs[0].1, "netRemote.play.info.name");
        assert_eq!(pairs[1].1, "a b c");
        assert!(query_pairs(None).is_empty());
    }

    #[tokio::test]
    async fn navigation_undok() {
        let app = crate::api::tests::test_state();
        {
            let mut config = app.config.write().await;
            config.radio_stations = vec![
                crate::sources::radio::RadioStation {
                    name: String::from("France Inter"),
                    url: String::from("http://example.com/inter"),
                    favorite: true,
                },
                crate::sources::radio::RadioStation {
                    name: String::from("Fip"),
                    url: String::from("http://example.com/fip"),
                    favorite: false,
                },
            ];
            config.active_source = SourceKind::Radio;
        }
        let state = FsapiState {
            app: app.clone(),
            shared: Arc::new(FsapiShared::default()),
            port: 80,
        };
        // Inactive par défaut : le Parcourir d'UNDOK l'active d'abord.
        assert_eq!(
            node_value(&state, "netRemote.nav.state").await,
            Some(NodeValue::U8(0))
        );
        set_node(&state, "netRemote.nav.state", Some("1")).await;
        assert_eq!(
            node_value(&state, "netRemote.nav.state").await,
            Some(NodeValue::U8(1))
        );
        // L'activation pousse les notifications qui disent à l'app que
        // le menu est prêt (sans elles : activation/désactivation en boucle).
        assert_eq!(
            state.shared.pop_notification().as_deref(),
            Some("netRemote.nav.state")
        );
        assert_eq!(
            state.shared.pop_notification().as_deref(),
            Some("netRemote.nav.status")
        );
        assert!(state.shared.pop_notification().is_none());
        assert_eq!(
            node_value(&state, "netRemote.nav.status").await,
            Some(NodeValue::U8(1))
        );
        assert_eq!(
            node_value(&state, "netRemote.nav.depth").await,
            Some(NodeValue::U8(0))
        );
        // Racine : les deux dossiers.
        assert_eq!(
            node_value(&state, "netRemote.nav.numItems").await,
            Some(NodeValue::I32(2))
        );
        let root = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(root.len(), 2);
        assert!(root[0].contains("Favoris"));
        assert!(root[0].contains("<u8>0</u8>"));
        // Descente dans les favoris : une station (type > 0).
        set_node(&state, "netRemote.nav.action.navigate", Some("0")).await;
        assert_eq!(
            node_value(&state, "netRemote.nav.numItems").await,
            Some(NodeValue::I32(1))
        );
        let favorites = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(favorites.len(), 1);
        assert!(favorites[0].contains("France Inter"));
        assert!(favorites[0].contains("<u8>1</u8>"));
        // Retour à la racine, puis « toutes les stations » : deux entrées.
        set_node(&state, "netRemote.nav.action.navigate", Some("-1")).await;
        set_node(&state, "netRemote.nav.action.navigate", Some("1")).await;
        assert_eq!(
            node_value(&state, "netRemote.nav.numItems").await,
            Some(NodeValue::I32(2))
        );
        // Un changement de mode réinitialise la navigation.
        set_node(&state, "netRemote.sys.mode", Some("2")).await;
        assert_eq!(
            node_value(&state, "netRemote.nav.state").await,
            Some(NodeValue::U8(0))
        );
    }

    #[tokio::test]
    async fn navigation_dab() {
        let app = crate::api::tests::test_state();
        {
            let mut config = app.config.write().await;
            config.active_source = SourceKind::Dab;
            config.dab_favorites = vec![crate::sources::dab::DabFavorite {
                channel: String::from("12A"),
                sid: String::from("0x1002"),
                label: String::from("France Inter"),
            }];
            config.dab_last_scan = Some(crate::sources::dab::DabScanResult {
                channels_done: 1,
                channels_total: 1,
                hits: vec![
                    crate::sources::dab::ScanHit {
                        channel: String::from("12A"),
                        sid: String::from("0x1002"),
                        label: String::from("France Inter"),
                        pty: None,
                    },
                    crate::sources::dab::ScanHit {
                        channel: String::from("11D"),
                        sid: String::from("0xd401"),
                        label: String::from("FIP"),
                        pty: None,
                    },
                ],
            });
        }
        let state = FsapiState {
            app: app.clone(),
            shared: Arc::new(FsapiShared::default()),
            port: 80,
        };
        set_node(&state, "netRemote.nav.state", Some("1")).await;
        // Racine : les deux dossiers DAB.
        let root = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(root.len(), 2);
        assert!(root[0].contains("Favoris"));
        assert!(root[1].contains("Tous les services"));
        // Favoris : le service persisté.
        set_node(&state, "netRemote.nav.action.navigate", Some("0")).await;
        let favorites = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(favorites.len(), 1);
        assert!(favorites[0].contains("France Inter"));
        // Tous les services : les hits du dernier scan, canal inclus.
        set_node(&state, "netRemote.nav.action.navigate", Some("-1")).await;
        set_node(&state, "netRemote.nav.action.navigate", Some("1")).await;
        let all = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(all.len(), 2);
        assert!(all[1].contains("FIP (11D)"));
        assert_eq!(
            node_value(&state, "netRemote.nav.numItems").await,
            Some(NodeValue::I32(2))
        );
    }

    /// Mode FM dédié (mode maison, clé 5) : racine « Favoris »,
    /// presets exposés, sélection = accord-lecture (`FmStart`).
    #[tokio::test]
    async fn navigation_fm() {
        let app = crate::api::tests::test_state();
        {
            let mut config = app.config.write().await;
            config.active_source = SourceKind::Fm;
            config.fm_presets = vec![
                crate::sources::fm::FmPreset {
                    name: String::from("FIP"),
                    freq_mhz: 105.7,
                },
                crate::sources::fm::FmPreset {
                    name: String::from("France Musique"),
                    freq_mhz: 91.7,
                },
            ];
        }
        let state = FsapiState {
            app: app.clone(),
            shared: Arc::new(FsapiShared::default()),
            port: 80,
        };
        // Le mode de la FM est dédié (plus porté par DAB+).
        assert_eq!(mode_key(SourceKind::Fm), 5);
        assert_eq!(mode_kind(5), Some(SourceKind::Fm));
        // La liste des modes exposée contient l'entrée FM.
        let modes = list_items(&state, "netRemote.sys.caps.validModes")
            .await
            .unwrap();
        assert_eq!(modes.len(), 6, "cinq modes + FM : {modes:?}");
        assert!(
            modes.iter().any(|m| m.contains(">FM<")),
            "l'entrée FM est annoncée : {modes:?}"
        );
        set_node(&state, "netRemote.nav.state", Some("1")).await;
        // Racine : un seul dossier, les favoris FM.
        let root = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(root.len(), 1);
        assert!(root[0].contains("Favoris"));
        // Favoris : les deux presets persistés.
        set_node(&state, "netRemote.nav.action.navigate", Some("0")).await;
        let favorites = list_items(&state, "netRemote.nav.list").await.unwrap();
        assert_eq!(favorites.len(), 2);
        assert!(favorites[0].contains("FIP"));
        assert!(favorites[1].contains("France Musique"));
        // Vue tuner d'UNDOK : le mode FM liste les presets via
        // `nav.presets` (liste vide = rien à jouer dans l'app).
        let presets = list_items(&state, "netRemote.nav.presets").await.unwrap();
        assert_eq!(presets.len(), 2, "presets FM exposés : {presets:?}");
        assert!(presets[0].contains("FIP"));
        assert!(presets[1].contains("France Musique"));
        // Tuner du mode FM : bornes de bande, pas d'accord et fréquence
        // courante en kHz, puis accord via SET play.frequency.
        assert_eq!(
            node_value(&state, "netRemote.sys.caps.fmFreqRange.lower").await,
            Some(NodeValue::U32(87500))
        );
        assert_eq!(
            node_value(&state, "netRemote.sys.caps.fmFreqRange.upper").await,
            Some(NodeValue::U32(108000))
        );
        assert_eq!(
            node_value(&state, "netRemote.sys.caps.fmFreqRange.stepSize").await,
            Some(NodeValue::U32(50))
        );
        // Fréquence courante (config par défaut du state de test).
        let current = node_value(&state, "netRemote.play.frequency").await;
        assert!(matches!(current, Some(NodeValue::U32(_))));
        // Accord : valeur en kHz acceptée sans erreur.
        set_node(&state, "netRemote.play.frequency", Some("105700")).await;
    }

    #[tokio::test]
    async fn dmruuid_unique_par_installation() {
        let app = crate::api::tests::test_state();
        // Valeur par défaut partagée par toutes les installations :
        // elle doit être remplacée et persistée.
        assert_eq!(
            app.config.read().await.fsapi_dmruuid,
            crate::config::DEFAULT_DMR_UUID
        );
        let first = ensure_unique_dmruuid(&app).await;
        assert_ne!(first, crate::config::DEFAULT_DMR_UUID);
        // Déjà unique : pas de régénération au démarrage suivant.
        assert_eq!(ensure_unique_dmruuid(&app).await, first);
    }
}
