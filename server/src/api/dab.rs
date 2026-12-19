//! Routes REST de la source DAB+.

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use super::{ApiError, AppState};
use crate::sources::dab::{DabError, DabStatus};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/dab", get(dab_status).post(dab_start).delete(dab_stop))
        .route("/api/dab/services", get(dab_services))
        .route("/api/dab/play", post(dab_play).delete(dab_stop_playback))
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
}

async fn dab_play(
    State(state): State<AppState>,
    Json(request): Json<DabPlayRequest>,
) -> Result<Json<DabStatus>, ApiError> {
    Ok(Json(state.dab.play(&request.sid).await?))
}

async fn dab_stop_playback(State(state): State<AppState>) -> Json<DabStatus> {
    Json(state.dab.stop_playback().await)
}

impl From<DabError> for ApiError {
    fn from(err: DabError) -> Self {
        match &err {
            DabError::UnknownService(_) => ApiError::Invalid(err.to_string()),
            DabError::WelleAlreadyRunning(_) => ApiError::Conflict(err.to_string()),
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
