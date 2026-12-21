//! Routes REST de la source Bluetooth (enceinte A2DP).

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::sources::bluetooth::{BluetoothError, BluetoothStatus};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/bluetooth", get(bluetooth_status))
        .route(
            "/api/bluetooth/settings",
            post(bluetooth_settings).delete(bluetooth_forget),
        )
        .route("/api/bluetooth/disconnect", post(bluetooth_disconnect))
        .route("/api/bluetooth/trust", post(bluetooth_trust))
}

#[utoipa::path(
    get,
    path = "/api/bluetooth",
    tag = "bluetooth",
    responses((status = 200, description = "État de l'adaptateur et des appareils connectés", body = Object))
)]
pub(crate) async fn bluetooth_status(State(state): State<AppState>) -> Json<BluetoothStatus> {
    Json(state.bluetooth.status().await)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct BluetoothSettingsRequest {
    /// Nom de l'enceinte vue par les téléphones.
    pub name: Option<String>,
    pub discoverable: Option<bool>,
    pub pairable: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/api/bluetooth/settings",
    tag = "bluetooth",
    request_body = BluetoothSettingsRequest,
    description = "Applique des réglages (champs optionnels : seuls les présents changent) et les persiste.",
    responses(
        (status = 200, description = "Réglages appliqués", body = Object),
        (status = 503, description = "Erreur D-Bus (adaptateur éteint, indisponible…)")
    )
)]
pub(crate) async fn bluetooth_settings(
    State(state): State<AppState>,
    Json(request): Json<BluetoothSettingsRequest>,
) -> Result<Json<BluetoothStatus>, ApiError> {
    if request.name.is_none() && request.discoverable.is_none() && request.pairable.is_none() {
        return Err(ApiError::Invalid(String::from(
            "fournir au moins un réglage (name, discoverable, pairable)",
        )));
    }
    Ok(Json(
        state
            .bluetooth
            .set_settings(request.name, request.discoverable, request.pairable)
            .await?,
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct BtAddressRequest {
    pub address: String,
}

#[utoipa::path(
    post,
    path = "/api/bluetooth/disconnect",
    tag = "bluetooth",
    request_body = BtAddressRequest,
    responses((status = 200, description = "Appareil déconnecté", body = Object))
)]
pub(crate) async fn bluetooth_disconnect(
    State(state): State<AppState>,
    Json(request): Json<BtAddressRequest>,
) -> Result<Json<BluetoothStatus>, ApiError> {
    Ok(Json(state.bluetooth.disconnect(&request.address).await?))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct BtTrustRequest {
    pub address: String,
    pub trusted: bool,
}

#[utoipa::path(
    post,
    path = "/api/bluetooth/trust",
    tag = "bluetooth",
    request_body = BtTrustRequest,
    responses((status = 200, description = "Confiance accordée/retirée", body = Object))
)]
pub(crate) async fn bluetooth_trust(
    State(state): State<AppState>,
    Json(request): Json<BtTrustRequest>,
) -> Result<Json<BluetoothStatus>, ApiError> {
    Ok(Json(
        state
            .bluetooth
            .set_trusted(&request.address, request.trusted)
            .await?,
    ))
}

/// Oublie un appareil (appairage inclus) : body { address }.
#[utoipa::path(
    delete,
    path = "/api/bluetooth/settings",
    tag = "bluetooth",
    request_body = BtAddressRequest,
    responses((status = 200, description = "Appareil oublié (appairage inclus)", body = Object))
)]
pub(crate) async fn bluetooth_forget(
    State(state): State<AppState>,
    Json(request): Json<BtAddressRequest>,
) -> Result<Json<BluetoothStatus>, ApiError> {
    Ok(Json(state.bluetooth.remove_device(&request.address).await?))
}

impl From<BluetoothError> for ApiError {
    fn from(err: BluetoothError) -> Self {
        match &err {
            BluetoothError::UnknownDevice(_) | BluetoothError::Invalid(_) => {
                ApiError::Invalid(err.to_string())
            }
            BluetoothError::Persist(_) => ApiError::Persist(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::api::tests::{test_state, OneShotExt};

    #[tokio::test]
    async fn bluetooth_settings_require_at_least_one_field() {
        let response = crate::api::router(test_state())
            .oneshot_post_json("/api/bluetooth/settings", &serde_json::json!({}))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn bluetooth_empty_name_is_rejected() {
        let response = crate::api::router(test_state())
            .oneshot_post_json(
                "/api/bluetooth/settings",
                &serde_json::json!({ "name": "  " }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }
}
