pub mod dab;
pub mod spotify;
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

use crate::{
    config::Config,
    sources::{self, dab::DabManager, spotify::SpotifyManager},
};

#[derive(Clone)]
pub struct AppState {
    pub config_path: PathBuf,
    pub config: Arc<RwLock<Config>>,
    pub events: broadcast::Sender<ws::Event>,
    pub dab: Arc<DabManager>,
    pub spotify: Arc<SpotifyManager>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/sources", get(list_sources))
        .route("/api/ws", get(ws::handler))
        .merge(dab::routes())
        .merge(spotify::routes())
        .fallback(static_handler)
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

/// Valeur renvoyée par l'API à la place de la clé d'API Soloist.
pub const SOLOIST_API_KEY_MASK: &str = "***masqué***";

async fn get_config(State(state): State<AppState>) -> Json<Config> {
    let mut config = state.config.read().await.clone();
    if config
        .soloist_api_key
        .as_deref()
        .is_some_and(|key| !key.is_empty())
    {
        config.soloist_api_key = Some(SOLOIST_API_KEY_MASK.to_string());
    }
    Json(config)
}

async fn put_config(
    State(state): State<AppState>,
    Json(mut new_config): Json<Config>,
) -> Result<Json<Config>, ApiError> {
    new_config.validate()?;

    let applied = {
        let mut config = state.config.write().await;
        // La clé d'API Soloist n'est pas renvoyée en clair par GET : le masque
        // soumis signifie « inchangée ». Une chaîne vide efface la clé.
        if new_config.soloist_api_key.as_deref() == Some(SOLOIST_API_KEY_MASK) {
            new_config.soloist_api_key = config.soloist_api_key.clone();
        }
        // Les champs pilotés par le serveur ne peuvent pas être écrasés par
        // une copie périmée du front : favoris et dernier scan DAB+ (routes
        // dédiées), canal DAB+ (modifié par la lecture d'un favori).
        let favorites = config.dab_favorites.clone();
        let last_scan = config.dab_last_scan.clone();
        let dab_channel = config.dab_channel.clone();
        *config = new_config;
        config.dab_favorites = favorites;
        config.dab_last_scan = last_scan;
        config.dab_channel = dab_channel;
        if let Err(err) = config.save(&state.config_path) {
            return Err(ApiError::Persist(err.to_string()));
        }
        config.clone()
    };

    // Le volume global est appliqué au sink PipeWire par défaut. En cas d'échec
    // (pactl absent, session PipeWire indisponible), la configuration reste
    // sauvegardée et le volume sera appliqué au démarrage : on ne fait pas
    // échouer la sauvegarde des réglages pour autant.
    if let Err(err) = crate::audio::set_global_volume(applied.volume).await {
        tracing::warn!(
            error = %err,
            volume = applied.volume,
            "volume global non appliqué (pactl/PipeWire indisponible ?)"
        );
    }

    let _ = state.events.send(ws::Event::ConfigChanged);
    let _ = state.events.send(ws::Event::VolumeChanged);
    Ok(Json(applied))
}

async fn list_sources(State(state): State<AppState>) -> Json<Vec<sources::SourceStatus>> {
    Json(sources::all_statuses(&state.dab, &state.spotify).await)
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
    let asset = if path.is_empty() {
        Assets::get("index.html")
    } else {
        Assets::get(path)
    };

    match asset {
        Some(asset) => asset_response(asset, path),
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
        let spotify = Arc::new(SpotifyManager::new(config.clone(), events.clone()));
        AppState {
            config_path,
            config,
            events,
            dab,
            spotify,
        }
    }

    #[tokio::test]
    async fn health_returns_ok() {
        let app = router(test_state());
        let response = app.oneshot_get("/api/health").await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn sources_lists_four_kinds() {
        let app = router(test_state());
        let response = app.oneshot_get("/api/sources").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let statuses: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(statuses.as_array().map(Vec::len), Some(4));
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
    }
}
