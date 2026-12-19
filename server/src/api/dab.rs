//! Routes REST de la source DAB+.

use axum::{
    extract::{Path, State},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use super::{ApiError, AppState};
use crate::sources::dab::{DabError, DabFavorite, DabStatus};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/dab", get(dab_status).post(dab_start).delete(dab_stop))
        .route("/api/dab/services", get(dab_services))
        .route("/api/dab/play", post(dab_play).delete(dab_stop_playback))
        .route(
            "/api/dab/scan",
            get(dab_scan_status)
                .post(dab_scan_start)
                .delete(dab_scan_cancel),
        )
        .route(
            "/api/dab/favorites",
            get(dab_favorites_list).post(dab_favorite_add),
        )
        .route(
            "/api/dab/favorites/{channel}/{sid}",
            delete(dab_favorite_remove),
        )
}

async fn dab_status(State(state): State<AppState>) -> Json<DabStatus> {
    Json(state.dab.status().await)
}

#[derive(Deserialize, Serialize, Default)]
pub struct DabStartRequest {
    pub channel: Option<String>,
}

async fn dab_start(
    State(state): State<AppState>,
    Json(request): Json<DabStartRequest>,
) -> Result<Json<DabStatus>, ApiError> {
    Ok(Json(state.dab.start(request.channel).await?))
}

async fn dab_stop(State(state): State<AppState>) -> Json<DabStatus> {
    Json(state.dab.stop().await)
}

async fn dab_services(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::sources::dab::DabService>>, ApiError> {
    Ok(Json(state.dab.services().await?))
}

#[derive(Deserialize)]
pub struct DabPlayRequest {
    pub sid: String,
    /// Canal du service (favoris, résultats de scan) : la réception y est
    /// accordée automatiquement si nécessaire.
    pub channel: Option<String>,
}

async fn dab_play(
    State(state): State<AppState>,
    Json(request): Json<DabPlayRequest>,
) -> Result<Json<DabStatus>, ApiError> {
    super::stop_other_sources(&state, crate::sources::SourceKind::Dab).await;
    Ok(Json(
        state
            .dab
            .play(request.channel.as_deref(), &request.sid)
            .await?,
    ))
}

async fn dab_stop_playback(State(state): State<AppState>) -> Json<DabStatus> {
    Json(state.dab.stop_playback().await)
}

// --- Scan des canaux ---

#[derive(Deserialize, Default)]
pub struct DabScanStartRequest {
    /// Liste explicite de canaux ; sinon toute la bande III (5A–13F).
    pub channels: Option<Vec<String>>,
}

async fn dab_scan_status(State(state): State<AppState>) -> Json<crate::sources::dab::ScanStatus> {
    Json(state.dab.scan_status().await)
}

async fn dab_scan_start(
    State(state): State<AppState>,
    Json(request): Json<DabScanStartRequest>,
) -> Result<Json<crate::sources::dab::ScanStatus>, ApiError> {
    Ok(Json(state.dab.start_scan(request.channels).await?))
}

async fn dab_scan_cancel(State(state): State<AppState>) -> Json<crate::sources::dab::ScanStatus> {
    Json(state.dab.cancel_scan().await)
}

// --- Favoris ---

async fn dab_favorites_list(State(state): State<AppState>) -> Json<Vec<DabFavorite>> {
    Json(state.dab.favorites().await)
}

#[derive(Deserialize)]
pub struct DabFavoriteRequest {
    pub channel: String,
    pub sid: String,
    pub label: String,
}

async fn dab_favorite_add(
    State(state): State<AppState>,
    Json(request): Json<DabFavoriteRequest>,
) -> Result<Json<Vec<DabFavorite>>, ApiError> {
    Ok(Json(
        state
            .dab
            .add_favorite(&request.channel, &request.sid, &request.label)
            .await?,
    ))
}

async fn dab_favorite_remove(
    State(state): State<AppState>,
    Path((channel, sid)): Path<(String, String)>,
) -> Result<Json<Vec<DabFavorite>>, ApiError> {
    Ok(Json(state.dab.remove_favorite(&channel, &sid).await?))
}

impl From<DabError> for ApiError {
    fn from(err: DabError) -> Self {
        match &err {
            DabError::UnknownService(_) => ApiError::Invalid(err.to_string()),
            DabError::WelleAlreadyRunning(_)
            | DabError::ScanAlreadyRunning
            | DabError::ScanInProgress => ApiError::Conflict(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::OneShotExt;

    #[tokio::test]
    async fn dab_status_reports_stopped_without_welle() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state).oneshot_get("/api/dab").await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(app.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["running"], false);
        assert_eq!(status["channel"], "12A");
    }

    #[tokio::test]
    async fn dab_start_without_welle_returns_503() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_post_json("/api/dab", &DabStartRequest::default())
            .await;
        // welle-cli absent de la machine de test : indisponibilité honnête.
        assert_eq!(app.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn dab_services_without_welle_returns_503() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_get("/api/dab/services")
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }
}
