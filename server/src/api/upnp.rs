//! Routes REST de la source UPnP/DLNA (renderer MediaRenderer:1).

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use utoipa::ToSchema;

use super::{ApiError, AppState};
use crate::sources::upnp::UpnpStatus;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/upnp", get(upnp_status).put(upnp_settings))
        .route("/api/upnp/settings", post(upnp_settings))
        .route("/api/upnp/stop", post(upnp_stop))
}

#[utoipa::path(
    get,
    path = "/api/upnp",
    tag = "upnp",
    responses((status = 200, description = "État du renderer UPnP/DLNA", body = UpnpStatus))
)]
pub(crate) async fn upnp_status(State(state): State<AppState>) -> Json<UpnpStatus> {
    Json(state.upnp.status().await)
}

#[derive(Deserialize, ToSchema)]
pub struct UpnpSettingsRequest {
    /// Active/désactive le renderer (arrête le serveur HTTP et
    /// l'annonce SSDP, ou les relance).
    pub enabled: Option<bool>,
    /// Nom annoncé (vide = hostname du Pi). Appliqué à chaud.
    pub device_name: Option<String>,
}

/// Réglages du renderer : appliqués à chaud (serveur HTTP + annonce
/// SSDP relancés par `apply`). `PUT /api/upnp` et
/// `POST /api/upnp/settings` font la même chose — le front utilise le
/// POST, le PUT est offert pour la cohérence avec les autres sources.
#[utoipa::path(
    post,
    path = "/api/upnp/settings",
    tag = "upnp",
    request_body = UpnpSettingsRequest,
    responses((status = 200, description = "Nouvel état du renderer", body = UpnpStatus))
)]
pub(crate) async fn upnp_settings(
    State(state): State<AppState>,
    Json(request): Json<UpnpSettingsRequest>,
) -> Result<Json<UpnpStatus>, ApiError> {
    {
        let mut config = state.config.write().await;
        if let Some(enabled) = request.enabled {
            config.upnp_enabled = enabled;
        }
        if let Some(name) = request.device_name {
            config.upnp_device_name = name.trim().to_string();
        }
        config.validate().map_err(ApiError::Invalid)?;
        if let Err(err) = config.save(&state.config_path) {
            return Err(ApiError::Persist(err.to_string()));
        }
    }
    let _ = state.events.send(crate::api::ws::Event::ConfigChanged);
    state.upnp.apply().await;
    Ok(Json(state.upnp.status().await))
}

#[utoipa::path(
    post,
    path = "/api/upnp/stop",
    tag = "upnp",
    responses((status = 200, description = "Lecture UPnP arrêtée", body = UpnpStatus))
)]
pub(crate) async fn upnp_stop(State(state): State<AppState>) -> Json<UpnpStatus> {
    state.upnp.stop_playback().await;
    Json(state.upnp.status().await)
}
