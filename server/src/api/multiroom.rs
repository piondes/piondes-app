//! Routes REST de la source multiroom Snapcast (modes « client » et
//! « partage »).

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::sources::snapcast::{MultiroomError, MultiroomStatus};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/multiroom",
            get(multiroom_status)
                .post(multiroom_start)
                .delete(multiroom_stop),
        )
        .route("/api/multiroom/sharing", post(multiroom_sharing))
        .route(
            "/api/multiroom/server",
            post(multiroom_server_start).delete(multiroom_server_stop),
        )
}

#[utoipa::path(
    get,
    path = "/api/multiroom",
    tag = "multiroom",
    responses((status = 200, description = "État du snapclient (mode, connecté, latence…)", body = Object))
)]
pub(crate) async fn multiroom_status(State(state): State<AppState>) -> Json<MultiroomStatus> {
    Json(state.multiroom.status().await)
}

/// Rejoint le snapserver configuré (redémarre le client s'il tournait :
/// applique les réglages courants).
#[utoipa::path(
    post,
    path = "/api/multiroom",
    tag = "multiroom",
    description = "Rejoint le snapserver configuré ; un flux reçu coupe les autres sources.",
    responses(
        (status = 200, description = "Client démarré", body = Object),
        (status = 503, description = "Aucun snapserver configuré ou snapclient introuvable")
    )
)]
pub(crate) async fn multiroom_start(
    State(state): State<AppState>,
) -> Result<Json<MultiroomStatus>, ApiError> {
    Ok(Json(state.multiroom.start().await?))
}

/// Quitte le multiroom.
#[utoipa::path(
    delete,
    path = "/api/multiroom",
    tag = "multiroom",
    responses((status = 200, description = "Client arrêté", body = Object))
)]
pub(crate) async fn multiroom_stop(State(state): State<AppState>) -> Json<MultiroomStatus> {
    Json(state.multiroom.stop().await)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct MultiroomSharingRequest {
    pub enabled: bool,
}

/// Active ou désactive le mode « partage » (sources locales -> snapserver).
#[utoipa::path(
    post,
    path = "/api/multiroom/sharing",
    tag = "multiroom",
    request_body = MultiroomSharingRequest,
    description = "Mode partage : pousse l'audio du Pi (sink virtuel + monitor) vers la source TCP du snapserver.",
    responses((status = 200, description = "Partage activé/coupé", body = Object))
)]
pub(crate) async fn multiroom_sharing(
    State(state): State<AppState>,
    Json(request): Json<MultiroomSharingRequest>,
) -> Result<Json<MultiroomStatus>, ApiError> {
    let status = state.multiroom.set_sharing(request.enabled).await?;
    // Le DSP cible le sink de sortie selon le mode : DAC seul, sink
    // multiroom en partage. Le basculement du partage re-cible donc le
    // fragment (restart PipeWire en tâche de fond, ~3 s de coupure).
    let dsp = state.dsp.clone();
    let dsp_active = state.dsp.status().await.active;
    if dsp_active {
        tokio::spawn(async move {
            if let Err(err) = dsp.apply().await {
                tracing::warn!(error = %err, "re-ciblage du DSP après bascule du partage impossible");
            }
        });
    }
    Ok(Json(status))
}

/// Lance le snapserver local (redémarre s'il tournait : applique les
/// réglages courants).
#[utoipa::path(
    post,
    path = "/api/multiroom/server",
    tag = "multiroom",
    description = "Lance le snapserver local : les autres pièces s'y raccordent.",
    responses(
        (status = 200, description = "Serveur démarré", body = Object),
        (status = 503, description = "snapserver introuvable")
    )
)]
pub(crate) async fn multiroom_server_start(
    State(state): State<AppState>,
) -> Result<Json<MultiroomStatus>, ApiError> {
    Ok(Json(state.multiroom.start_server().await?))
}

/// Arrête le snapserver local.
#[utoipa::path(
    delete,
    path = "/api/multiroom/server",
    tag = "multiroom",
    responses((status = 200, description = "Serveur arrêté", body = Object))
)]
pub(crate) async fn multiroom_server_stop(State(state): State<AppState>) -> Json<MultiroomStatus> {
    Json(state.multiroom.stop_server().await)
}

impl From<MultiroomError> for ApiError {
    fn from(err: MultiroomError) -> Self {
        match &err {
            MultiroomError::NoHost => ApiError::Invalid(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::api::tests::{test_state, OneShotExt};

    #[tokio::test]
    async fn multiroom_status_stopped_by_default() {
        let response = crate::api::router(test_state())
            .oneshot_get("/api/multiroom")
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["running"], false);
        assert_eq!(status["connected"], false);
        assert_eq!(status["host"], serde_json::Value::Null);
        assert_eq!(status["sharing"]["enabled"], false);
        assert_eq!(status["server"]["running"], false);
    }

    #[tokio::test]
    async fn multiroom_start_without_host_returns_400() {
        let response = crate::api::router(test_state())
            .oneshot_post_json("/api/multiroom", &serde_json::json!({}))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn multiroom_sharing_without_host_returns_400() {
        let response = crate::api::router(test_state())
            .oneshot_post_json(
                "/api/multiroom/sharing",
                &serde_json::json!({ "enabled": true }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }
}
