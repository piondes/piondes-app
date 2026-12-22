//! Routes REST de la source AirPlay (shairport-sync).

use axum::{extract::State, routing::get, Json, Router};
use serde::Deserialize;
use utoipa::ToSchema;

use super::{ApiError, AppState};
use crate::sources::airplay::AirplayStatus;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/airplay", get(airplay_status).put(airplay_settings))
}

#[utoipa::path(
    get,
    path = "/api/airplay",
    tag = "airplay",
    responses((status = 200, description = "État de la source AirPlay", body = AirplayStatus))
)]
pub(crate) async fn airplay_status(State(state): State<AppState>) -> Json<AirplayStatus> {
    Json(state.airplay.status().await)
}

#[derive(Deserialize, ToSchema)]
pub struct AirplaySettingsRequest {
    /// Active/désactive la source (relance le processus).
    pub enabled: Option<bool>,
    /// Nom annoncé sur le réseau (vide = hostname). Le renommage
    /// relance le processus.
    pub device_name: Option<String>,
}

#[utoipa::path(
    put,
    path = "/api/airplay",
    tag = "airplay",
    request_body = AirplaySettingsRequest,
    responses(
        (status = 200, description = "Réglages appliqués", body = AirplayStatus),
        (status = 500, description = "Persistance de la configuration impossible")
    )
)]
pub(crate) async fn airplay_settings(
    State(state): State<AppState>,
    Json(request): Json<AirplaySettingsRequest>,
) -> Result<Json<AirplayStatus>, ApiError> {
    {
        let mut config = state.config.write().await;
        if let Some(enabled) = request.enabled {
            config.airplay_enabled = enabled;
        }
        if let Some(name) = request.device_name.as_deref() {
            config.airplay_device_name = name.trim().to_string();
        }
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    // Le nom et l'activation ne sont lisibles qu'au lancement :
    // relance systématique (le watcher ne relancerait pas un
    // processus vivant en cas de renommage).
    state.airplay.apply().await;
    let _ = state.events.send(crate::api::ws::Event::SourceChanged);
    Ok(Json(state.airplay.status().await))
}
