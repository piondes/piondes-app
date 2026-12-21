//! Routes REST du réglage de `/boot/firmware/config.txt` (DAC I2S, audio
//! intégré) : lecture de l'état, application via un bloc géré.

use axum::{extract::State, routing::get, Json, Router};

use super::{ApiError, AppState};
use crate::boot_config::{self, BootConfigStatus};

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/boot-config",
        get(boot_config_status).put(boot_config_apply),
    )
}

/// État actuel du boot : contenu du bloc géré, lignes externes,
/// capacité d'écriture (directe ou sudo).
#[utoipa::path(
    get,
    path = "/api/boot-config",
    tag = "boot",
    responses((status = 200, description = "État config.txt : overlays DAC, audio, HDMI, BT, WiFi, LEDs, lignes externes", body = BootConfigStatus))
)]
pub(crate) async fn boot_config_status() -> Json<BootConfigStatus> {
    Json(boot_config::status().await)
}

/// Applique les réglages DAC/audio : réécrit le bloc géré de config.txt
/// (le reste du fichier est préservé), effective après redémarrage.
#[utoipa::path(
    put,
    path = "/api/boot-config",
    tag = "boot",
    request_body = crate::boot_config::BootConfigPatch,
    description = "Applique les réglages de la carte : clés existantes éditées en place, absentes ajoutées au bloc PiOndes. Effectif après redémarrage.",
    responses(
        (status = 200, description = "Nouvel état", body = BootConfigStatus),
        (status = 400, description = "Overlay invalide"),
        (status = 503, description = "Écriture impossible (helper sudo absent)")
    )
)]
pub(crate) async fn boot_config_apply(
    State(state): State<AppState>,
    Json(patch): Json<boot_config::BootConfigPatch>,
) -> Result<Json<BootConfigStatus>, ApiError> {
    let status = boot_config::apply(patch).await?;
    let _ = state.events.send(crate::api::ws::Event::ConfigChanged);
    Ok(Json(status))
}

impl From<boot_config::BootConfigError> for ApiError {
    fn from(err: boot_config::BootConfigError) -> Self {
        match &err {
            boot_config::BootConfigError::Invalid(_) => ApiError::Invalid(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::api::tests::OneShotExt;

    fn boot_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("piondes-boot-api-{}.txt", std::process::id()))
    }

    #[tokio::test]
    async fn boot_config_roundtrip_through_api() {
        let path = boot_path();
        std::fs::write(&path, "# header\ndtoverlay=vc4-kms-v3d\n").expect("écriture initiale");
        std::env::set_var("PIONDES_BOOT_CONFIG", &path);
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);

        // État initial : lisible, bloc vide.
        let response = app.clone().oneshot_get("/api/boot-config").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["readable"], true);
        assert_eq!(status["overlays"], serde_json::json!([]));
        assert_eq!(status["audio"], true);

        // Application d'un overlay.
        let response = app
            .oneshot_put_json(
                "/api/boot-config",
                &serde_json::json!({ "audio": false, "overlays": ["hifiberry-dacplus"] }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let content = std::fs::read_to_string(&path).expect("relecture");
        assert!(content.contains("# header"));
        assert!(content.contains("dtoverlay=hifiberry-dacplus"));
        assert!(content.contains("dtparam=audio=off"));
        assert_eq!(content.matches("PiOndes").count(), 2); // début + fin du bloc

        // Overlay invalide refusé, fichier intact.
        let before = std::fs::read_to_string(&path).expect("relecture");
        let state = crate::api::tests::test_state();
        let response = crate::api::router(state)
            .oneshot_put_json(
                "/api/boot-config",
                &serde_json::json!({ "audio": true, "overlays": ["dac; rm -rf /"] }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
        let after = std::fs::read_to_string(&path).expect("relecture");
        assert_eq!(before, after);

        std::env::remove_var("PIONDES_BOOT_CONFIG");
        let _ = std::fs::remove_file(&path);
    }
}
