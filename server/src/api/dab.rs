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

#[utoipa::path(
    get,
    path = "/api/dab",
    tag = "dab",
    responses((status = 200, description = "État DAB+ (running, synced, channel, snr, service en cours…)", body = Object))
)]
pub(crate) async fn dab_status(State(state): State<AppState>) -> Json<DabStatus> {
    Json(state.dab.status().await)
}

#[derive(Deserialize, Serialize, Default, utoipa::ToSchema)]
pub struct DabStartRequest {
    pub channel: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/dab",
    tag = "dab",
    request_body = DabStartRequest,
    responses(
        (status = 200, description = "Réception démarrée sur le canal", body = Object),
        (status = 503, description = "welle-cli introuvable ou erreur de communication"),
        (status = 409, description = "welle-cli déjà en cours ou scan en cours")
    )
)]
pub(crate) async fn dab_start(
    State(state): State<AppState>,
    Json(request): Json<DabStartRequest>,
) -> Result<Json<DabStatus>, ApiError> {
    let result = super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::DabStart {
            channel: request.channel,
        },
    )
    .await?;
    match result {
        crate::sources::coordinator::SourceResult::Dab(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

#[utoipa::path(
    delete,
    path = "/api/dab",
    tag = "dab",
    responses((status = 200, description = "Réception arrêtée", body = Object))
)]
pub(crate) async fn dab_stop(State(state): State<AppState>) -> Json<DabStatus> {
    Json(state.dab.stop().await)
}

#[utoipa::path(
    get,
    path = "/api/dab/services",
    tag = "dab",
    responses(
        (status = 200, description = "Services du canal accordé (sid, label, pty…)", body = [Object]),
        (status = 503, description = "welle-cli introuvable ou pas encore accordé")
    )
)]
pub(crate) async fn dab_services(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::sources::dab::DabService>>, ApiError> {
    Ok(Json(state.dab.services().await?))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct DabPlayRequest {
    pub sid: String,
    /// Canal du service (favoris, résultats de scan) : la réception y est
    /// accordée automatiquement si nécessaire.
    pub channel: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/dab/play",
    tag = "dab",
    request_body = DabPlayRequest,
    description = "Joue un service ; les autres sources sont coupées (exclusivité).",
    responses(
        (status = 200, description = "Service joué", body = Object),
        (status = 400, description = "Service inconnu"),
        (status = 503, description = "welle-cli indisponible")
    )
)]
pub(crate) async fn dab_play(
    State(state): State<AppState>,
    Json(request): Json<DabPlayRequest>,
) -> Result<Json<DabStatus>, ApiError> {
    let result = super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::DabPlay {
            channel: request.channel,
            sid: request.sid,
        },
    )
    .await?;
    match result {
        crate::sources::coordinator::SourceResult::Dab(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

#[utoipa::path(
    delete,
    path = "/api/dab/play",
    tag = "dab",
    responses((status = 200, description = "Lecture arrêtée (la réception reste accordée)", body = Object))
)]
pub(crate) async fn dab_stop_playback(State(state): State<AppState>) -> Json<DabStatus> {
    // Arrêt local (pas d'exclusivité), mais sérialisé par le coordinateur.
    match state
        .coordinator
        .transition(crate::sources::coordinator::SourceOp::Stop(
            crate::sources::SourceKind::Dab,
        ))
        .await
    {
        Ok((_, crate::sources::coordinator::SourceResult::Dab(status))) => Json(status),
        _ => Json(state.dab.stop_playback().await),
    }
}

// --- Scan des canaux ---

#[derive(Deserialize, Default, utoipa::ToSchema)]
pub struct DabScanStartRequest {
    /// Liste explicite de canaux ; sinon toute la bande III (5A–13F).
    pub channels: Option<Vec<String>>,
}

#[utoipa::path(
    get,
    path = "/api/dab/scan",
    tag = "dab",
    responses((status = 200, description = "État du scan (scanning, canaux trouvés…)", body = Object))
)]
pub(crate) async fn dab_scan_status(
    State(state): State<AppState>,
) -> Json<crate::sources::dab::ScanStatus> {
    Json(state.dab.scan_status().await)
}

#[utoipa::path(
    post,
    path = "/api/dab/scan",
    tag = "dab",
    request_body = DabScanStartRequest,
    responses(
        (status = 200, description = "Scan démarré", body = Object),
        (status = 409, description = "Un scan est déjà en cours"),
        (status = 503, description = "welle-cli indisponible")
    )
)]
pub(crate) async fn dab_scan_start(
    State(state): State<AppState>,
    Json(request): Json<DabScanStartRequest>,
) -> Result<Json<crate::sources::dab::ScanStatus>, ApiError> {
    Ok(Json(state.dab.start_scan(request.channels).await?))
}

#[utoipa::path(
    delete,
    path = "/api/dab/scan",
    tag = "dab",
    responses((status = 200, description = "Scan annulé", body = Object))
)]
pub(crate) async fn dab_scan_cancel(
    State(state): State<AppState>,
) -> Json<crate::sources::dab::ScanStatus> {
    Json(state.dab.cancel_scan().await)
}

// --- Favoris ---

#[utoipa::path(
    get,
    path = "/api/dab/favorites",
    tag = "dab",
    responses((status = 200, description = "Favoris persistés (channel, sid, label)", body = [Object]))
)]
pub(crate) async fn dab_favorites_list(State(state): State<AppState>) -> Json<Vec<DabFavorite>> {
    Json(state.dab.favorites().await)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct DabFavoriteRequest {
    pub channel: String,
    pub sid: String,
    pub label: String,
}

#[utoipa::path(
    post,
    path = "/api/dab/favorites",
    tag = "dab",
    request_body = DabFavoriteRequest,
    responses((status = 200, description = "Favori ajouté, liste complète renvoyée", body = [Object]))
)]
pub(crate) async fn dab_favorite_add(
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

#[utoipa::path(
    delete,
    path = "/api/dab/favorites/{channel}/{sid}",
    tag = "dab",
    params(("channel" = String, Path), ("sid" = String, Path)),
    responses((status = 200, description = "Favori retiré, liste complète renvoyée", body = [Object]))
)]
pub(crate) async fn dab_favorite_remove(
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
