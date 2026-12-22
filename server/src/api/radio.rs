//! Routes REST de la source radio internet.

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::sources::radio::{RadioError, RadioStation, RadioStatus};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/radio", get(radio_status))
        .route(
            "/api/radio/stations",
            get(radio_stations_list)
                .post(radio_import)
                .delete(radio_remove_station),
        )
        .route("/api/radio/favorite", post(radio_toggle_favorite))
        .route(
            "/api/radio/play",
            post(radio_play).delete(radio_stop_playback),
        )
}

#[utoipa::path(
    get,
    path = "/api/radio",
    tag = "radio",
    responses((status = 200, description = "État du lecteur radio internet (running, station en cours…)", body = Object))
)]
pub(crate) async fn radio_status(State(state): State<AppState>) -> Json<RadioStatus> {
    Json(state.radio.status().await)
}

#[utoipa::path(
    get,
    path = "/api/radio/stations",
    tag = "radio",
    responses((status = 200, description = "Stations importées (name, url, favorite)", body = [Object]))
)]
pub(crate) async fn radio_stations_list(State(state): State<AppState>) -> Json<Vec<RadioStation>> {
    Json(state.radio.stations().await)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct RadioImportRequest {
    /// URL de la playlist (XSPF export VLC, ou M3U).
    #[serde(default)]
    pub url: Option<String>,
    /// Contenu d'une playlist téléversée depuis l'ordinateur.
    #[serde(default)]
    pub content: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/radio/stations",
    tag = "radio",
    request_body = RadioImportRequest,
    description = "Importe une playlist XSPF (export VLC) ou M3U — par URL ou contenu téléversé. Les stations sont persistées.",
    responses(
        (status = 200, description = "Stations après import", body = [Object]),
        (status = 400, description = "Ni URL ni contenu fournis"),
        (status = 503, description = "Téléchargement ou analyse impossible")
    )
)]
pub(crate) async fn radio_import(
    State(state): State<AppState>,
    Json(request): Json<RadioImportRequest>,
) -> Result<Json<Vec<RadioStation>>, ApiError> {
    if let Some(content) = request.content {
        if !content.trim().is_empty() {
            return Ok(Json(state.radio.import_content(&content).await?));
        }
    }
    match request
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        Some(url) => Ok(Json(state.radio.import_playlist(url).await?)),
        None => Err(ApiError::Invalid(String::from(
            "fournir l'URL de la playlist ou le contenu du fichier téléversé",
        ))),
    }
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct RadioUrlRequest {
    pub url: String,
}

#[utoipa::path(
    post,
    path = "/api/radio/favorite",
    tag = "radio",
    request_body = RadioUrlRequest,
    responses((status = 200, description = "Favori basculé, liste complète renvoyée", body = [Object]))
)]
pub(crate) async fn radio_toggle_favorite(
    State(state): State<AppState>,
    Json(request): Json<RadioUrlRequest>,
) -> Result<Json<Vec<RadioStation>>, ApiError> {
    Ok(Json(state.radio.toggle_favorite(&request.url).await?))
}

#[utoipa::path(
    delete,
    path = "/api/radio/stations",
    tag = "radio",
    request_body = RadioUrlRequest,
    responses((status = 200, description = "Station retirée", body = [Object]))
)]
pub(crate) async fn radio_remove_station(
    State(state): State<AppState>,
    Json(request): Json<RadioUrlRequest>,
) -> Result<Json<Vec<RadioStation>>, ApiError> {
    Ok(Json(state.radio.remove_station(&request.url).await?))
}

#[utoipa::path(
    post,
    path = "/api/radio/play",
    tag = "radio",
    request_body = RadioUrlRequest,
    description = "Joue une station ; les autres sources sont coupées (exclusivité).",
    responses(
        (status = 200, description = "Lecture démarrée", body = Object),
        (status = 400, description = "Station inconnue"),
        (status = 503, description = "Lecteur indisponible")
    )
)]
pub(crate) async fn radio_play(
    State(state): State<AppState>,
    Json(request): Json<RadioUrlRequest>,
) -> Result<Json<RadioStatus>, ApiError> {
    let result = super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::RadioPlay { url: request.url },
    )
    .await?;
    match result {
        crate::sources::coordinator::SourceResult::Radio(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

#[utoipa::path(
    delete,
    path = "/api/radio/play",
    tag = "radio",
    responses((status = 200, description = "Lecture arrêtée", body = Object))
)]
pub(crate) async fn radio_stop_playback(State(state): State<AppState>) -> Json<RadioStatus> {
    // Arrêt local (pas d'exclusivité), mais sérialisé par le coordinateur.
    match state
        .coordinator
        .transition(crate::sources::coordinator::SourceOp::Stop(
            crate::sources::SourceKind::Radio,
        ))
        .await
    {
        Ok((_, crate::sources::coordinator::SourceResult::Radio(status))) => Json(status),
        _ => Json(state.radio.stop_playback().await),
    }
}

impl From<RadioError> for ApiError {
    fn from(err: RadioError) -> Self {
        match &err {
            RadioError::UnknownStation(_) | RadioError::EmptyPlaylist => {
                ApiError::Invalid(err.to_string())
            }
            RadioError::Persist(_) => ApiError::Persist(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::api::tests::{test_state, OneShotExt};

    #[tokio::test]
    async fn radio_status_reports_empty_by_default() {
        let response = crate::api::router(test_state())
            .oneshot_get("/api/radio")
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["stations"], 0);
        assert_eq!(status["playing"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn radio_import_rejects_empty_url() {
        let response = crate::api::router(test_state())
            .oneshot_post_json("/api/radio/stations", &serde_json::json!({ "url": " " }))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn radio_import_from_content_persists_stations() {
        let state = test_state();
        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/api/radio/stations",
                &serde_json::json!({
                    "content": "#EXTM3U\n#EXTINF:-1,Test FM\nhttp://test.example/stream.mp3\n"
                }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let stations: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(stations[0]["name"], "Test FM");
        // Persistance : la station est dans la configuration.
        let saved = state.config.read().await.radio_stations.clone();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].url, "http://test.example/stream.mp3");
        let _ = std::fs::remove_file(&state.config_path);
    }

    #[tokio::test]
    async fn radio_play_unknown_station_returns_400() {
        let response = crate::api::router(test_state())
            .oneshot_post_json(
                "/api/radio/play",
                &serde_json::json!({ "url": "http://unknown.example/stream" }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn radio_remove_unknown_station_returns_400() {
        let response = crate::api::router(test_state())
            .oneshot_delete_json(
                "/api/radio/stations",
                &serde_json::json!({ "url": "http://unknown.example/stream" }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }
}
