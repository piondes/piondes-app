pub mod airplay;
pub mod alarms;
pub mod bluetooth;
pub mod boot;
pub mod cast;
pub mod dab;
pub mod docs;
pub mod dsp;
pub mod fm;
pub mod mcp;
pub mod multiroom;
pub mod podcasts;
pub mod radio;
pub mod spotify;
pub mod system;
pub mod update;
pub mod upnp;
pub mod ws;

use std::{path::PathBuf, sync::Arc};

use axum::{
    extract::State,
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use tokio::sync::{broadcast, RwLock};
use utoipa::OpenApi as _;

use crate::{
    config::Config,
    dsp::DspManager,
    sources::{
        self, bluetooth::BluetoothManager, dab::DabManager, fm::FmManager, radio::RadioManager,
        snapcast::MultiroomManager, spotify::SpotifyManager,
    },
};

#[derive(Clone)]
pub struct AppState {
    pub config_path: PathBuf,
    pub config: Arc<RwLock<Config>>,
    pub events: broadcast::Sender<ws::Event>,
    pub dab: Arc<DabManager>,
    /// Radio FM (RTL-SDR via rtl_fm).
    pub fm: Arc<FmManager>,
    pub spotify: Arc<SpotifyManager>,
    pub radio: Arc<RadioManager>,
    pub bluetooth: Arc<BluetoothManager>,
    pub multiroom: Arc<MultiroomManager>,
    pub dsp: Arc<DspManager>,
    /// Découverte des autres piondes du réseau local (switcher du front).
    pub discovery: Arc<crate::discovery::DiscoveryCache>,
    /// Source AirPlay (shairport-sync en sous-processus).
    pub airplay: Arc<sources::airplay::AirplayManager>,
    /// Source Cast (vibecast : récepteur Google Cast audio).
    pub cast: Arc<sources::cast::CastManager>,
    /// Source UPnP/DLNA (renderer MediaRenderer:1).
    pub upnp: Arc<sources::upnp::UpnpManager>,
    /// Réveils programmés et minuterie d'endormissement.
    pub alarm: Arc<crate::alarm::AlarmManager>,
    /// Orchestration sérialisée des changements de source.
    pub coordinator: Arc<sources::coordinator::SourceCoordinator>,
    /// Bibliothèque de podcasts (abonnements, épisodes, progression).
    pub podcasts: Arc<sources::podcast::PodcastManager>,
    /// Analyseur de spectre (FFT maison, activable).
    pub spectrum: Arc<crate::dsp::spectrum::SpectrumManager>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/tools", get(get_tools))
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/devices", get(list_devices))
        .route("/api/sources", get(list_sources))
        .route("/api/ws", get(ws::handler))
        .merge(alarms::routes())
        .merge(podcasts::routes())
        .merge(airplay::routes())
        .merge(cast::routes())
        .merge(upnp::routes())
        .merge(bluetooth::routes())
        .merge(boot::routes())
        .merge(system::routes())
        .merge(update::routes())
        .merge(dab::routes())
        .merge(fm::routes())
        .merge(dsp::routes())
        .merge(mcp::routes())
        .merge(multiroom::routes())
        .merge(spotify::routes())
        .merge(radio::routes())
        .merge(
            utoipa_swagger_ui::SwaggerUi::new("/swagger-ui")
                .url("/api-docs/openapi.json", docs::ApiDoc::openapi()),
        )
        .fallback(static_handler)
        .with_state(state)
}

#[utoipa::path(
    get,
    path = "/api/health",
    tag = "système",
    responses((status = 200, description = "Serveur en vie", body = Object))
)]
pub(crate) async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

/// Autres piondes du réseau local (découverte SSDP, cf. `discovery`).
/// Ce Pi est exclu (par dmruuid) ; le résultat est mis en cache 30 s.
#[utoipa::path(
    get,
    path = "/api/devices",
    tag = "système",
    responses((status = 200, description = "Piondes découverts sur le réseau local", body = [crate::discovery::DiscoveredDevice]))
)]
pub(crate) async fn list_devices(
    State(state): State<AppState>,
) -> Json<Vec<crate::discovery::DiscoveredDevice>> {
    let self_uuid = state.config.read().await.fsapi_dmruuid.clone();
    Json(state.discovery.devices(&self_uuid).await)
}

/// Outil externe piloté par piondes, tel qu'affiché par les réglages.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ToolStatus {
    /// Identifiant stable (clé de configuration associée).
    pub id: &'static str,
    /// Nom affiché dans l'UI.
    pub name: &'static str,
    /// Chemin configuré.
    pub path: String,
    /// Binaire trouvé et exécutable.
    pub available: bool,
}

/// Disponibilité des outils externes : guide le réglage des chemins et
/// l'installation (un outil introuvable grise sa source dans l'UI).
#[utoipa::path(
    get,
    path = "/api/tools",
    tag = "système",
    responses((status = 200, description = "Un ToolStatus par outil externe", body = [ToolStatus]))
)]
pub(crate) async fn get_tools(State(state): State<AppState>) -> Json<Vec<ToolStatus>> {
    let config = state.config.read().await;
    let tools = [
        (
            "welle_cli",
            "welle-cli (radio DAB+)",
            config.welle_cli_path.clone(),
        ),
        (
            "rtl_fm",
            "rtl_fm (radio FM, paquet rtl-sdr)",
            config.fm_rtl_fm_path.clone(),
        ),
        (
            "redsea",
            "redsea (RDS FM, optionnel)",
            config.fm_redsea_path.clone(),
        ),
        ("soloist", "soloist (Spotify)", config.soloist_path.clone()),
        (
            "snapclient",
            "snapclient (multiroom, client)",
            config.snapclient_path.clone(),
        ),
        (
            "snapserver",
            "snapserver (multiroom, serveur local)",
            config.snapserver_path.clone(),
        ),
        (
            "mpv",
            "mpv (lecteur, radios internet et DAB+)",
            config.media_player_path.clone(),
        ),
        (
            "shairport_sync",
            "shairport-sync (AirPlay)",
            config.airplay_binary.clone(),
        ),
        (
            "vibecast",
            "vibecast (récepteur Google Cast)",
            config.vibecast_path.clone(),
        ),
    ];
    Json(
        tools
            .into_iter()
            .map(|(id, name, path)| {
                let available = crate::sources::binary_available(&path);
                ToolStatus {
                    id,
                    name,
                    path,
                    available,
                }
            })
            .collect(),
    )
}

/// Valeur renvoyée par l'API à la place d'un secret stocké localement.
pub const SOLOIST_API_KEY_MASK: &str = "***masqué***";
pub const FSAPI_PIN_MASK: &str = "***masqué***";

#[utoipa::path(
    get,
    path = "/api/config",
    tag = "configuration",
    responses((status = 200, description = "Configuration persistée (secrets masqués)", body = Object))
)]
pub(crate) async fn get_config(State(state): State<AppState>) -> Json<Config> {
    Json(masked_config(state.config.read().await.clone()))
}

/// Copie de configuration exposée par l'API : la clé d'API Soloist et le
/// PIN FSAPI, secrets stockés localement, ne sont jamais renvoyés en clair.
fn masked_config(mut config: Config) -> Config {
    if config
        .soloist_api_key
        .as_deref()
        .is_some_and(|key| !key.is_empty())
    {
        config.soloist_api_key = Some(SOLOIST_API_KEY_MASK.to_string());
    }
    if !config.fsapi_pin.trim().is_empty() {
        config.fsapi_pin = FSAPI_PIN_MASK.to_string();
    }
    config
}

/// Applique une modification partielle de configuration : le corps est un
/// objet JSON dont seuls les champs à changer sont présents. Le serveur
/// fusionne avec l'état courant — le front n'envoie jamais une copie
/// complète qui risquerait d'écraser des valeurs modifiées entre-temps.
#[utoipa::path(
    put,
    path = "/api/config",
    tag = "configuration",
    request_body = Object,
    description = "Objet JSON ne contenant que les champs à changer (fusion avec l'état courant). \
        Les champs `soloist_api_key`/`fsapi_pin` valant `***masqué***` sont ignorés (secret inchangé) ; \
        `dab_favorites`, `dab_last_scan` et `dab_channel` se règlent par les routes DAB+.",
    responses(
        (status = 200, description = "Configuration appliquée et persistée", body = Object),
        (status = 400, description = "Champs invalides")
    )
)]
pub(crate) async fn put_config(
    State(state): State<AppState>,
    Json(patch): Json<serde_json::Value>,
) -> Result<Json<Config>, ApiError> {
    let applied = {
        let mut config = state.config.write().await;
        let patch = match patch.as_object() {
            Some(patch) => patch,
            None => {
                return Err(ApiError::Invalid(String::from(
                    "le corps de la requête doit être un objet JSON",
                )))
            }
        };

        let mut merged = serde_json::to_value(config.clone())
            .expect("la configuration est toujours sérialisable en JSON");
        let merged = merged
            .as_object_mut()
            .expect("la configuration sérialise en objet JSON");

        // Prise de main manuelle sur le volume : abandonne un éventuel
        // fade-in de réveil en cours.
        let touches_volume = patch.keys().any(|key| key == "volume");

        for (key, value) in patch {
            match key.as_str() {
                // La clé masquée signifie « inchangée » (elle n'est jamais
                // renvoyée en clair) : on ignore le champ.
                "soloist_api_key" if value.as_str() == Some(SOLOIST_API_KEY_MASK) => {}
                "fsapi_pin" if value.as_str() == Some(FSAPI_PIN_MASK) => {}
                // Champs pilotés par le serveur (routes dédiées) : ignorés.
                // Le DSP passe par /api/dsp : son application redémarre
                // PipeWire, ce ne doit pas survenir d'une fusion générique.
                "dab_favorites" | "dab_last_scan" | "dab_channel" => {}
                // Presets FM : route dédiée /api/fm/presets (validation
                // de la bande et persistance).
                "fm_presets" => {}
                // Réveils : routes dédiées /api/alarms (validation des
                // stations favorites, ordonnanceur à réveiller).
                "alarms" => {}
                "dsp_enabled" | "dsp_preamp" | "dsp_bands" | "dsp_presets" | "dsp_ir_enabled"
                | "dsp_ir_path" => {}
                _ => {
                    merged.insert(key.clone(), value.clone());
                }
            }
        }

        let mut new_config: Config =
            serde_json::from_value(serde_json::Value::Object(merged.clone()))
                .map_err(|err| ApiError::Invalid(err.to_string()))?;
        // Réglages Cast normalisés (R13/F3.4 + G6/F6.2.4) : grâces
        // en entiers, ids d'apps DMR trimés — vibecast attend les
        // deux, un id avec espaces faisait échouer son lancement.
        new_config.normalize_cast_settings();
        new_config.validate().map_err(ApiError::Invalid)?;

        *config = new_config;
        if let Err(err) = config.save(&state.config_path) {
            return Err(ApiError::Persist(err.to_string()));
        }
        let applied = config.clone();
        (applied, touches_volume)
    };
    let (applied, touches_volume) = applied;

    // Le volume global vise le DAC (en mode partage, le sink par défaut
    // est le virtuel — le volume ne doit jamais y aller, cf. audio).
    // Quand le DSP est actif, le DAC mémorisé à l'activation est visé :
    // le volume s'applique après filtrage, comme sans DSP.
    // En cas d'échec (pactl absent, session PipeWire indisponible), la
    // configuration reste sauvegardée et le volume sera appliqué au
    // démarrage : on ne fait pas échouer la sauvegarde pour autant.
    let sink = match state.dsp.volume_sink().await {
        Some(sink) => Some(sink),
        None => state.multiroom.output_sink().await,
    };
    if let Err(err) = crate::audio::set_global_volume(applied.volume, sink.as_deref()).await {
        tracing::warn!(
            error = %err,
            volume = applied.volume,
            "volume global non appliqué (pactl/PipeWire indisponible ?)"
        );
    }

    let _ = state.events.send(ws::Event::ConfigChanged);
    let _ = state.events.send(ws::Event::VolumeChanged);
    if touches_volume {
        state.alarm.cancel_fade().await;
    }
    Ok(Json(masked_config(applied)))
}

#[utoipa::path(
    get,
    path = "/api/sources",
    tag = "sources",
    responses((status = 200, description = "Un SourceStatus par source (dab, spotify, radio, bluetooth, multiroom)", body = [Object]))
)]
pub(crate) async fn list_sources(
    State(state): State<AppState>,
) -> Json<Vec<sources::SourceStatus>> {
    let snapshot = state.coordinator.snapshot().await;
    let mut statuses = sources::all_statuses(
        &state.dab,
        &state.fm,
        &state.spotify,
        &state.bluetooth,
        &state.multiroom,
        &state.radio,
        &state.airplay,
        &state.podcasts,
        &state.cast,
        &state.upnp,
    )
    .await;
    // Phase orchestrée par le coordinateur : ce que le système fait
    // réellement pendant une transition (starting/error), en plus du
    // détail propre à chaque source.
    for status in &mut statuses {
        status.phase = snapshot.phases.get(&status.kind).map(|phase| phase.label());
    }
    Json(statuses)
}

/// Transition de source via le coordinateur : sérialisée avec toutes les
/// autres demandes (REST, MCP, réveils, hooks push), exclusivité incluse.
/// Les erreurs des managers conservent leurs codes HTTP d'origine.
pub(crate) async fn play_source(
    state: &AppState,
    op: sources::coordinator::SourceOp,
) -> Result<sources::coordinator::SourceResult, ApiError> {
    let (_, result) = state
        .coordinator
        .transition(op)
        .await
        .map_err(ApiError::from)?;
    Ok(result)
}

impl From<sources::coordinator::SourceError> for ApiError {
    fn from(err: sources::coordinator::SourceError) -> Self {
        match err {
            sources::coordinator::SourceError::Dab(inner) => inner.into(),
            sources::coordinator::SourceError::Fm(inner) => inner.into(),
            sources::coordinator::SourceError::Radio(inner) => inner.into(),
            sources::coordinator::SourceError::Spotify(inner) => inner.into(),
            sources::coordinator::SourceError::Podcast(inner) => inner.into(),
            sources::coordinator::SourceError::Timeout(_)
            | sources::coordinator::SourceError::Unavailable(_) => {
                ApiError::Unavailable(err.to_string())
            }
        }
    }
}

/// Erreurs API mappées sur des codes HTTP.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("requête invalide : {0}")]
    Invalid(String),
    #[error("persistance de la configuration impossible : {0}")]
    Persist(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Conflict(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            ApiError::Invalid(_) => StatusCode::BAD_REQUEST,
            ApiError::Persist(_) => StatusCode::INTERNAL_SERVER_ERROR,
            ApiError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::Conflict(_) => StatusCode::CONFLICT,
        };
        (status, self.to_string()).into_response()
    }
}

impl From<String> for ApiError {
    fn from(msg: String) -> Self {
        ApiError::Invalid(msg)
    }
}

// --- Assets statiques du front (build Vite embarqué dans le binaire) ---

#[derive(rust_embed::RustEmbed)]
#[folder = "../web/dist/"]
struct Assets;

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    // Le MIME vient toujours du chemin de l'asset servi, jamais de l'URI :
    // pour « / » le chemin est vide et sans extension le navigateur
    // téléchargerait le HTML au lieu de l'afficher.
    let (asset, file) = if path.is_empty() {
        (Assets::get("index.html"), "index.html")
    } else {
        (Assets::get(path), path)
    };

    match asset {
        Some(asset) => asset_response(asset, file),
        None => match Assets::get("index.html") {
            // Route inconnue : index.html pour le routage côté SPA.
            Some(index) => asset_response(index, "index.html"),
            None => (StatusCode::NOT_FOUND, "front non buildé").into_response(),
        },
    }
}

fn asset_response(asset: rust_embed::EmbeddedFile, path: &str) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    ([(header::CONTENT_TYPE, mime.as_ref())], asset.data).into_response()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Configuration isolée de l'environnement : ni welle-cli dans le PATH
    /// (impossible à lancer), ni serveur sur le port (connexion refusée).
    /// Ainsi les tests ne dépendent pas d'un welle-cli réellement installé.
    pub fn test_config() -> Config {
        Config {
            welle_cli_path: String::from("/nonexistent/piondes-test-welle-cli"),
            welle_http_port: 1,
            fm_rtl_fm_path: String::from("/nonexistent/piondes-test-rtl_fm"),
            fm_player_path: String::from("/nonexistent/piondes-test-pw-play"),
            vibecast_path: String::from("/nonexistent/piondes-test-vibecast"),
            ..Config::default()
        }
    }

    pub fn test_state() -> AppState {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let instance = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (events, _rx) = broadcast::channel(16);
        let config_path = std::env::temp_dir().join(format!(
            "piondes-api-test-{pid}-{instance}.toml",
            pid = std::process::id()
        ));
        let config = Arc::new(RwLock::new(test_config()));
        let dab = Arc::new(DabManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let fm = Arc::new(FmManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let spotify = Arc::new(SpotifyManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let radio = Arc::new(RadioManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let bluetooth = BluetoothManager::new(config.clone(), config_path.clone(), events.clone());
        let multiroom = MultiroomManager::new(config.clone(), config_path.clone(), events.clone());
        let camilla = Arc::new(crate::dsp::camilla::CamillaManager::new(
            config.clone(),
            config_path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf(),
            events.clone(),
        ));
        let dsp = Arc::new(crate::dsp::DspManager::new(
            config.clone(),
            events.clone(),
            spotify.clone(),
            multiroom.clone(),
            camilla,
        ));
        let airplay = Arc::new(sources::airplay::AirplayManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let cast = Arc::new(sources::cast::CastManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let podcasts = Arc::new(sources::podcast::PodcastManager::new(
            config.clone(),
            config_path.clone(),
            events.clone(),
        ));
        let upnp = std::sync::Arc::new(sources::upnp::UpnpManager::with_player(
            config.clone(),
            config_path.clone(),
            events.clone(),
            crate::ssdp::spawn(),
            Box::new(sources::upnp::tests::FakePlayer::default()),
        ));
        let coordinator = sources::coordinator::SourceCoordinator::new(
            dab.clone(),
            fm.clone(),
            spotify.clone(),
            radio.clone(),
            bluetooth.clone(),
            airplay.clone(),
            multiroom.clone(),
            podcasts.clone(),
            cast.clone(),
            upnp.clone(),
            events.clone(),
        );
        let alarm = Arc::new(crate::alarm::AlarmManager::new(
            config_path.clone(),
            config.clone(),
            events.clone(),
            coordinator.clone(),
            multiroom.clone(),
        ));
        let spectrum = Arc::new(crate::dsp::spectrum::SpectrumManager::new(
            config.clone(),
            events.clone(),
        ));
        AppState {
            config_path,
            config,
            events,
            dab,
            fm,
            spotify,
            radio,
            bluetooth,
            multiroom,
            dsp,
            discovery: Arc::new(crate::discovery::DiscoveryCache::new()),
            airplay,
            cast,
            upnp,
            alarm,
            coordinator,
            podcasts,
            spectrum,
        }
    }

    #[tokio::test]
    async fn health_returns_ok() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state).oneshot_get("/api/health").await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn swagger_ui_serves_spec() {
        // Spec OpenAPI : tous les chemins documentés sont présents.
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app.clone().oneshot_get("/api-docs/openapi.json").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let spec: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(spec["openapi"], "3.1.0");
        let paths = spec["paths"].as_object().expect("chemins");
        for expected in [
            "/api/health",
            "/api/sources",
            "/api/dab",
            "/api/dab/play",
            "/api/fm",
            "/api/radio/stations",
            "/api/spotify",
            "/api/bluetooth",
            "/api/multiroom",
            "/api/multiroom/sharing",
            "/api/boot-config",
            "/api/system/poweroff",
        ] {
            assert!(paths.contains_key(expected), "chemin manquant : {expected}");
        }
        // Swagger UI : la page (ou sa redirection) est servie.
        let response = app.oneshot_get("/swagger-ui").await;
        let swagger_status = response.status().as_u16();
        assert!(
            swagger_status == 200 || [301, 302, 303, 307, 308].contains(&swagger_status),
            "statut inattendu : {swagger_status}"
        );
    }

    #[tokio::test]
    async fn root_serves_html_not_a_download() {
        // Régression : le MIME de « / » était deviné depuis un chemin vide
        // (application/octet-stream) — le navigateur téléchargeait le HTML.
        let app = router(test_state());
        let response = app.clone().oneshot_get("/").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/html")
        );
        // Une route SPA inconnue sert aussi index.html en text/html.
        let response = app.oneshot_get("/page-inconnue").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .starts_with("text/html"));
    }

    #[tokio::test]
    async fn tools_report_all_nine_with_availability() {
        let app = router(test_state());
        let response = app.oneshot_get("/api/tools").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let tools: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        let tools = tools.as_array().expect("liste d'outils");
        assert_eq!(tools.len(), 9);
        // vibecast est signalé introuvable dans l'environnement de test.
        let vibecast = tools
            .iter()
            .find(|tool| tool["id"] == "vibecast")
            .expect("vibecast dans la liste");
        assert_eq!(vibecast["available"], false);
        // Le welle-cli de la configuration de test n'existe pas :
        // l'outil est correctement signalé introuvable.
        let welle = tools
            .iter()
            .find(|tool| tool["id"] == "welle_cli")
            .expect("welle-cli dans la liste");
        assert_eq!(welle["available"], false);
        assert!(welle["path"].as_str().unwrap().contains("nonexistent"));
    }

    #[tokio::test]
    async fn standby_stops_every_source_and_is_serialized() {
        // La veille (UNDOK sys.power=0) passe par le coordinateur :
        // toutes les sources passent Stopped (Spotify Paused) et plus
        // rien n'est actif. Répéter la transition ne casse rien.
        let state = test_state();
        for _ in 0..2 {
            state
                .coordinator
                .transition(sources::coordinator::SourceOp::Standby)
                .await
                .expect("transition de veille");
        }
        let snapshot = state.coordinator.snapshot().await;
        // Invariant : après la veille, aucune source n'est en cours de
        // lecture ou de démarrage (au repos : tout Stopped ; depuis un
        // état actif : Stopped, sauf Spotify qui peut être Paused).
        for (kind, phase) in snapshot.phases.iter() {
            assert!(
                !matches!(
                    phase,
                    sources::coordinator::Phase::Playing
                        | sources::coordinator::Phase::Starting
                        | sources::coordinator::Phase::Stopping
                ),
                "phase de {kind:?} invalide après veille : {phase:?}"
            );
        }
        assert!(
            snapshot.active.is_none(),
            "aucune source active après veille"
        );
        assert!(!state.radio.status().await.playing.is_some());
        assert!(!state.spotify.status().await.running);
    }

    #[tokio::test]
    async fn coordinator_stops_are_safe_on_idle_state() {
        // Rien ne joue : une transition d'arrêt via le coordinateur ne
        // doit rien casser et marquer la phase Stopped.
        for kind in [
            sources::SourceKind::Dab,
            sources::SourceKind::Spotify,
            sources::SourceKind::Radio,
        ] {
            let state = test_state();
            state
                .coordinator
                .transition(sources::coordinator::SourceOp::Stop(kind))
                .await
                .expect("transition d'arrêt");
            assert!(!state.spotify.status().await.running);
            assert!(!state.radio.status().await.playing.is_some());
            let snapshot = state.coordinator.snapshot().await;
            assert_eq!(snapshot.phases[&kind], sources::coordinator::Phase::Stopped);
        }
    }

    #[tokio::test]
    async fn sources_lists_every_kind() {
        let app = router(test_state());
        let response = app.oneshot_get("/api/sources").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let statuses: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(statuses.as_array().map(Vec::len), Some(10));
        // Chaque source expose un code d'état stable pour l'i18n du front
        // (la page d'accueil traduit le détail via ce code).
        for status in statuses.as_array().expect("liste de statuts") {
            assert!(
                status["code"].is_string(),
                "code d'état i18n manquant pour {:?}",
                status
            );
        }
    }

    #[tokio::test]
    async fn put_config_rejects_invalid_values() {
        let app = router(test_state());
        let config = Config {
            volume: 101,
            ..Config::default()
        };
        let response = app.oneshot_put_json("/api/config", &config).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn put_config_patch_only_changes_requested_fields() {
        let state = test_state();
        // Réglage préexistant (simule une valeur sauvegardée auparavant).
        {
            let mut config = state.config.write().await;
            config.soloist_device_name = String::from("Salon");
            config.volume = 70;
            config.soloist_api_key = Some(String::from("cle-reelle"));
        }
        // Patch minimal : seul le volume change.
        let response = router(state.clone())
            .oneshot_put_json("/api/config", &serde_json::json!({ "volume": 42 }))
            .await;
        assert_eq!(response.status(), StatusCode::OK);

        // Les autres champs sont conservés, pas réinitialisés.
        let config = state.config.read().await;
        assert_eq!(config.soloist_device_name, "Salon");
        assert_eq!(config.volume, 42);
        assert_eq!(config.soloist_api_key.as_deref(), Some("cle-reelle"));
        drop(config);

        // La réponse ne renvoie jamais la clé en clair.
        let response = router(state.clone())
            .oneshot_put_json("/api/config", &serde_json::json!({ "volume": 10 }))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let config: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(config["soloist_api_key"], SOLOIST_API_KEY_MASK);
        let _ = std::fs::remove_file(&state.config_path);
    }

    #[tokio::test]
    async fn put_config_rejects_non_object_patch() {
        let state = test_state();
        let response = router(state)
            .oneshot_put_json("/api/config", &serde_json::json!([1, 2]))
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    /// R5/F3.2 : la validation des réglages Cast est centrale — la
    /// route dédiée ET la fusion générique refusent les mêmes
    /// valeurs invalides.
    #[tokio::test]
    async fn cast_settings_refuse_les_valeurs_invalides() {
        let state = test_state();
        let app = router(state.clone());
        // Id en minuscules, id trop court, grâce négative, grâce au
        // delà de la borne : chaque requête est refusée sans rien
        // écrire.
        for payload in [
            serde_json::json!({"dmr_app_ids": ["0a236dd3"]}),
            serde_json::json!({"dmr_app_ids": ["0A236DD"]}),
            serde_json::json!({"sender_grace_secs": -1.0}),
            serde_json::json!({"media_grace_secs": 3601.0}),
            serde_json::json!({"dmr_app_ids": ["0A236DD3", "0A236DD3"]}),
        ] {
            let response = app.clone().oneshot_put_json("/api/cast", &payload).await;
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "attendu 400 pour {payload}"
            );
        }
        // Rien n'a été écrit : la config garde ses valeurs.
        let config = state.config.read().await;
        assert!(config.cast_dmr_app_ids.is_empty());
        assert_eq!(config.cast_sender_grace_secs, 10.0);
        drop(config);
        let _ = std::fs::remove_file(&state.config_path);
    }

    /// §34/§35 (option A) : la route du manifest réécrit répond 404
    /// quand aucun flux courant n'existe (pas de session Cast) ou
    /// quand le jeton ne correspond pas.
    #[tokio::test]
    async fn cast_manifest_route_repond_404_sans_manifest_courant() {
        let state = test_state();
        let app = router(state.clone());
        for uri in [
            "/api/cast/manifest/abc123.mpd",
            "/api/cast/manifest/nimporte.mpd",
        ] {
            let response = app.clone().oneshot_get(uri).await;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "404 attendu pour {uri}"
            );
        }
        let _ = std::fs::remove_file(&state.config_path);
    }

    #[tokio::test]
    async fn cast_settings_persiste_les_valeurs_valides() {
        let state = test_state();
        let app = router(state.clone());
        let response = app
            .oneshot_put_json(
                "/api/cast",
                &serde_json::json!({
                    "dmr_app_ids": ["0A236DD3", "7A6D1924"],
                    "sender_grace_secs": 12.5,
                    "media_grace_secs": 130.0,
                }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let config = state.config.read().await;
        assert_eq!(
            config.cast_dmr_app_ids,
            vec!["0A236DD3".to_string(), "7A6D1924".to_string()]
        );
        // R13 : arrondi à l'entier (12.5 → 13), sans perte côté UI.
        assert_eq!(config.cast_sender_grace_secs, 13.0);
        assert_eq!(config.cast_media_grace_secs, 130.0);
        drop(config);
        // Persisté sur disque.
        let reloaded = Config::load(&state.config_path).expect("rechargement du fichier");
        assert_eq!(reloaded.cast_sender_grace_secs, 13.0);
        let _ = std::fs::remove_file(&state.config_path);
    }

    /// G6/F6.2.4 : les ids d'apps DMR sont trimés **à l'écriture** —
    /// `validate` contrôlait la valeur trimée mais `PUT /api/config`
    /// persistait la valeur brute, que vibecast refusait ensuite au
    /// lancement (`--dmr-app-ids`).
    #[tokio::test]
    async fn put_config_trimme_les_ids_dmr() {
        let state = test_state();
        let app = router(state.clone());
        let response = app
            .oneshot_put_json(
                "/api/config",
                &serde_json::json!({
                    "cast_dmr_app_ids": ["  ABCDEF12  "],
                }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            state.config.read().await.cast_dmr_app_ids,
            vec![String::from("ABCDEF12")],
            "la valeur trimée est stockée, pas la brute"
        );
        let reloaded = Config::load(&state.config_path).expect("rechargement du fichier");
        assert_eq!(reloaded.cast_dmr_app_ids, vec![String::from("ABCDEF12")]);
        let _ = std::fs::remove_file(&state.config_path);
    }

    /// G6/F6.2.4 : même normalisation côté `PUT /api/cast`.
    #[tokio::test]
    async fn cast_settings_trimme_les_ids_dmr() {
        let state = test_state();
        let app = router(state.clone());
        let response = app
            .oneshot_put_json(
                "/api/cast",
                &serde_json::json!({
                    "dmr_app_ids": [" ABCDEF12 "],
                }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            state.config.read().await.cast_dmr_app_ids,
            vec![String::from("ABCDEF12")]
        );
        let _ = std::fs::remove_file(&state.config_path);
    }

    /// R5/F3.2 : `PUT /api/config` (fusion générique) refuse aussi un
    /// réglage Cast invalide — l'ancienne garantie ne portait que sur
    /// la route dédiée.
    #[tokio::test]
    async fn put_config_refuse_les_reglages_cast_invalides() {
        let state = test_state();
        let app = router(state.clone());
        let response = app
            .clone()
            .oneshot_put_json(
                "/api/config",
                &serde_json::json!({
                    "cast_dmr_app_ids": ["0a236dd3"]
                }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = app
            .clone()
            .oneshot_put_json(
                "/api/config",
                &serde_json::json!({
                    "cast_sender_grace_secs": 9999.0
                }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Valide : accepté et persisté.
        let response = app
            .oneshot_put_json(
                "/api/config",
                &serde_json::json!({
                    "cast_dmr_app_ids": ["0A236DD3"]
                }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = std::fs::remove_file(&state.config_path);
    }

    #[tokio::test]
    async fn put_config_persists_soloist_settings() {
        let state = test_state();
        let config = Config {
            soloist_device_name: String::from("Salon"),
            soloist_api_key: Some(String::from("cle-test")),
            soloist_initial_volume: 55,
            ..Config::default()
        };
        let response = router(state.clone())
            .oneshot_put_json("/api/config", &config)
            .await;
        assert_eq!(response.status(), StatusCode::OK);

        // Les réglages Soloist doivent survivre à un redémarrage du serveur :
        // ils sont relus depuis le fichier de configuration.
        let reloaded = Config::load(&state.config_path).expect("rechargement du fichier");
        assert_eq!(reloaded.soloist_device_name, "Salon");
        assert_eq!(reloaded.soloist_api_key.as_deref(), Some("cle-test"));
        assert_eq!(reloaded.soloist_initial_volume, 55);
        let _ = std::fs::remove_file(&state.config_path);
    }

    #[tokio::test]
    async fn put_config_persists_and_applies() {
        let state = test_state();
        let app = router(state.clone());
        let config = Config {
            volume: 42,
            ..Config::default()
        };
        let response = app.oneshot_put_json("/api/config", &config).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(state.config.read().await.volume, 42);
        assert!(state.config_path.exists());
        let _ = std::fs::remove_file(&state.config_path);
    }

    /// Petits utilitaires de test pour éviter le boilerplate tower.
    pub trait OneShotExt {
        async fn oneshot_get(self, uri: &str) -> axum::response::Response;
        async fn oneshot_json<S: serde::Serialize + Sync>(
            self,
            method: axum::http::Method,
            uri: &str,
            body: &S,
        ) -> axum::response::Response;
        async fn oneshot_put_json<S: serde::Serialize + Sync>(
            self,
            uri: &str,
            body: &S,
        ) -> axum::response::Response;
        async fn oneshot_post_json<S: serde::Serialize + Sync>(
            self,
            uri: &str,
            body: &S,
        ) -> axum::response::Response;
        async fn oneshot_delete_json<S: serde::Serialize + Sync>(
            self,
            uri: &str,
            body: &S,
        ) -> axum::response::Response;
    }

    impl OneShotExt for Router {
        async fn oneshot_get(self, uri: &str) -> axum::response::Response {
            use tower::util::ServiceExt;
            let request = axum::http::Request::builder()
                .method(axum::http::Method::GET)
                .uri(uri)
                .body(axum::body::Body::empty())
                .expect("requête bien formée");
            self.oneshot(request).await.expect("appel du routeur")
        }

        async fn oneshot_json<S: serde::Serialize + Sync>(
            self,
            method: axum::http::Method,
            uri: &str,
            body: &S,
        ) -> axum::response::Response {
            use tower::util::ServiceExt;
            let request = axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(
                    serde_json::to_vec(body).expect("sérialisation du corps"),
                ))
                .expect("requête bien formée");
            self.oneshot(request).await.expect("appel du routeur")
        }

        async fn oneshot_put_json<S: serde::Serialize + Sync>(
            self,
            uri: &str,
            body: &S,
        ) -> axum::response::Response {
            self.oneshot_json(axum::http::Method::PUT, uri, body).await
        }

        async fn oneshot_post_json<S: serde::Serialize + Sync>(
            self,
            uri: &str,
            body: &S,
        ) -> axum::response::Response {
            self.oneshot_json(axum::http::Method::POST, uri, body).await
        }

        async fn oneshot_delete_json<S: serde::Serialize + Sync>(
            self,
            uri: &str,
            body: &S,
        ) -> axum::response::Response {
            self.oneshot_json(axum::http::Method::DELETE, uri, body)
                .await
        }
    }
}
