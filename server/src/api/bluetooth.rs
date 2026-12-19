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

async fn bluetooth_status(State(state): State<AppState>) -> Json<BluetoothStatus> {
    Json(state.bluetooth.status().await)
}

#[derive(Deserialize)]
pub struct BluetoothSettingsRequest {
    /// Nom de l'enceinte vue par les téléphones.
    pub name: Option<String>,
    pub discoverable: Option<bool>,
    pub pairable: Option<bool>,
}

async fn bluetooth_settings(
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

#[derive(Deserialize)]
pub struct BtAddressRequest {
    pub address: String,
}

async fn bluetooth_disconnect(
    State(state): State<AppState>,
    Json(request): Json<BtAddressRequest>,
) -> Result<Json<BluetoothStatus>, ApiError> {
    Ok(Json(state.bluetooth.disconnect(&request.address).await?))
}

#[derive(Deserialize)]
pub struct BtTrustRequest {
    pub address: String,
    pub trusted: bool,
}

async fn bluetooth_trust(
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
async fn bluetooth_forget(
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
