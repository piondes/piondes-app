//! Routes REST de la source FM (RTL-SDR via rtl_fm).

use axum::{
    extract::{Path, State},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use super::{ApiError, AppState};
use crate::sources::fm::{FmError, FmPreset, FmScanStatus, FmStatus};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/fm", get(fm_status).post(fm_start).delete(fm_stop))
        .route(
            "/api/fm/scan",
            get(fm_scan_status)
                .post(fm_scan_start)
                .delete(fm_scan_cancel),
        )
        .route("/api/fm/seek", post(fm_seek))
        .route("/api/fm/redsea/install", post(fm_redsea_install))
        .route("/api/fm/presets", get(fm_presets_list).post(fm_preset_add))
        .route("/api/fm/presets/{name}", delete(fm_preset_remove))
}

#[utoipa::path(
    get,
    path = "/api/fm",
    tag = "fm",
    responses((status = 200, description = "État FM (running, freq_mhz, rds…)", body = Object))
)]
pub(crate) async fn fm_status(State(state): State<AppState>) -> Json<FmStatus> {
    Json(state.fm.status().await)
}

#[derive(Deserialize, Serialize, Default, utoipa::ToSchema)]
pub struct FmStartRequest {
    /// Fréquence en MHz ; absente = dernière fréquence persistée.
    pub freq_mhz: Option<f64>,
}

#[utoipa::path(
    post,
    path = "/api/fm",
    tag = "fm",
    request_body = FmStartRequest,
    description = "Accorde la fréquence et joue ; les autres sources sont coupées (exclusivité).",
    responses(
        (status = 200, description = "Réception démarrée", body = Object),
        (status = 400, description = "Fréquence hors bande"),
        (status = 503, description = "rtl_fm introuvable, dongle absent ou lecteur indisponible")
    )
)]
pub(crate) async fn fm_start(
    State(state): State<AppState>,
    Json(request): Json<FmStartRequest>,
) -> Result<Json<FmStatus>, ApiError> {
    let result = super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::FmStart {
            freq_mhz: request.freq_mhz,
        },
    )
    .await?;
    match result {
        crate::sources::coordinator::SourceResult::Fm(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

#[utoipa::path(
    delete,
    path = "/api/fm",
    tag = "fm",
    responses((status = 200, description = "Réception arrêtée (le dongle est libéré)", body = Object))
)]
pub(crate) async fn fm_stop(State(state): State<AppState>) -> Json<FmStatus> {
    // Arrêt local (pas d'exclusivité), sérialisé par le coordinateur.
    match state
        .coordinator
        .transition(crate::sources::coordinator::SourceOp::Stop(
            crate::sources::SourceKind::Fm,
        ))
        .await
    {
        Ok((_, crate::sources::coordinator::SourceResult::Fm(status))) => Json(status),
        _ => Json(state.fm.stop().await),
    }
}

// --- Scan de bande et seek ---

#[utoipa::path(
    get,
    path = "/api/fm/scan",
    tag = "fm",
    responses((status = 200, description = "État du scan (phase, stations détectées…)", body = Object))
)]
pub(crate) async fn fm_scan_status(State(state): State<AppState>) -> Json<FmScanStatus> {
    Json(state.fm.scan_status().await)
}

#[utoipa::path(
    post,
    path = "/api/fm/scan",
    tag = "fm",
    description = "Démarre un scan de la bande FM en tâche de fond (rtl_power, ~10 s) ; la réception en cours s'arrête.",
    responses(
        (status = 200, description = "Scan démarré", body = Object),
        (status = 409, description = "Un scan est déjà en cours"),
        (status = 503, description = "rtl_power introuvable")
    )
)]
pub(crate) async fn fm_scan_start(
    State(state): State<AppState>,
) -> Result<Json<FmScanStatus>, ApiError> {
    Ok(Json(state.fm.start_scan().await?))
}

#[utoipa::path(
    delete,
    path = "/api/fm/scan",
    tag = "fm",
    responses((status = 200, description = "Scan annulé", body = Object))
)]
pub(crate) async fn fm_scan_cancel(State(state): State<AppState>) -> Json<FmScanStatus> {
    Json(state.fm.cancel_scan().await)
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
pub struct FmSeekRequest {
    /// true = station suivante (vers le haut de la bande), false = précédente.
    pub up: bool,
}

#[utoipa::path(
    post,
    path = "/api/fm/seek",
    tag = "fm",
    request_body = FmSeekRequest,
    description = "Accorde la station suivante/précédente : balayage rtl_power (~10 s) puis accord. Boucle en fin de bande.",
    responses(
        (status = 200, description = "Station accordée et jouée", body = Object),
        (status = 503, description = "rtl_power introuvable ou balayage échoué")
    )
)]
pub(crate) async fn fm_seek(
    State(state): State<AppState>,
    Json(request): Json<FmSeekRequest>,
) -> Result<Json<FmStatus>, ApiError> {
    let result = super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::FmSeek { up: request.up },
    )
    .await?;
    match result {
        crate::sources::coordinator::SourceResult::Fm(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

// --- Installation de redsea (RDS, sans root) ---

#[utoipa::path(
    post,
    path = "/api/fm/redsea/install",
    tag = "fm",
    description = "Télécharge redsea depuis la release `redsea-v<version>` du dépôt piondes \
        (binaires liquid-dsp/fec/fftw liés statiquement, aarch64/armv7/x86_64) et l'installe \
        vers ~/.local/bin/redsea — aucun droit root requis. Met à jour fm_redsea_path \
        dans la configuration : le RDS devient disponible.",
    responses(
        (status = 200, description = "redsea installé", body = crate::sources::fm::install::RedseaInstallReport),
        (status = 400, description = "Architecture non supportée"),
        (status = 503, description = "Téléchargement échoué")
    )
)]
pub(crate) async fn fm_redsea_install(
    State(state): State<AppState>,
) -> Result<Json<crate::sources::fm::install::RedseaInstallReport>, ApiError> {
    let http = crate::sources::podcast::feed::http_client();
    let path = crate::sources::fm::install::install(&http).await?;

    // Le chemin d'installation (sans root) remplace l'ancien : la
    // configuration doit suivre et persister.
    {
        let mut config = state.config.write().await;
        config.fm_redsea_path = path.display().to_string();
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    let _ = state.events.send(crate::api::ws::Event::ConfigChanged);

    let report = crate::sources::fm::install::RedseaInstallReport {
        path: path.display().to_string(),
        version: crate::sources::fm::install::version_of(&path).await,
    };
    Ok(Json(report))
}

impl From<crate::sources::fm::install::RedseaInstallError> for ApiError {
    fn from(err: crate::sources::fm::install::RedseaInstallError) -> Self {
        match &err {
            crate::sources::fm::install::RedseaInstallError::UnsupportedArch(_) => {
                ApiError::Invalid(err.to_string())
            }
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

// --- Presets ---

#[utoipa::path(
    get,
    path = "/api/fm/presets",
    tag = "fm",
    responses((status = 200, description = "Presets persistés (name, freq_mhz)", body = [Object]))
)]
pub(crate) async fn fm_presets_list(State(state): State<AppState>) -> Json<Vec<FmPreset>> {
    Json(state.fm.presets().await)
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
pub struct FmPresetRequest {
    pub name: String,
    /// Fréquence en MHz (dans la bande configurée).
    pub freq_mhz: f64,
}

#[utoipa::path(
    post,
    path = "/api/fm/presets",
    tag = "fm",
    request_body = FmPresetRequest,
    description = "Ajoute un preset ou met à jour sa fréquence (le nom est la clé).",
    responses(
        (status = 200, description = "Preset enregistré, liste complète renvoyée", body = [Object]),
        (status = 400, description = "Nom vide ou fréquence hors bande")
    )
)]
pub(crate) async fn fm_preset_add(
    State(state): State<AppState>,
    Json(request): Json<FmPresetRequest>,
) -> Result<Json<Vec<FmPreset>>, ApiError> {
    Ok(Json(
        state
            .fm
            .upsert_preset(&request.name, request.freq_mhz)
            .await?,
    ))
}

#[utoipa::path(
    delete,
    path = "/api/fm/presets/{name}",
    tag = "fm",
    params(("name" = String, Path)),
    responses((status = 200, description = "Preset retiré, liste complète renvoyée", body = [Object]))
)]
pub(crate) async fn fm_preset_remove(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Vec<FmPreset>>, ApiError> {
    Ok(Json(state.fm.remove_preset(&name).await?))
}

impl From<FmError> for ApiError {
    fn from(err: FmError) -> Self {
        match &err {
            FmError::InvalidFrequency { .. } => ApiError::Invalid(err.to_string()),
            FmError::Persist(_) => ApiError::Persist(err.to_string()),
            FmError::ScanAlreadyRunning | FmError::ScanInProgress => {
                ApiError::Conflict(err.to_string())
            }
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::OneShotExt;

    #[tokio::test]
    async fn fm_status_reports_stopped_by_default() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state).oneshot_get("/api/fm").await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(app.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["running"], false);
        assert_eq!(status["freq_mhz"], 98.5);
        assert_eq!(status["stereo"], false);
    }

    #[tokio::test]
    async fn fm_start_without_rtl_fm_returns_503() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_post_json(
                "/api/fm",
                &FmStartRequest {
                    freq_mhz: Some(98.5),
                },
            )
            .await;
        // rtl_fm absent de la configuration de test : honnête 503.
        assert_eq!(app.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn fm_start_out_of_band_returns_400() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_post_json(
                "/api/fm",
                &FmStartRequest {
                    freq_mhz: Some(200.0),
                },
            )
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn fm_stop_is_safe_on_idle_state() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_delete_json("/api/fm", &())
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn fm_presets_add_and_remove() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state.clone())
            .oneshot_post_json(
                "/api/fm/presets",
                &FmPresetRequest {
                    name: String::from("FIP"),
                    freq_mhz: 105.7,
                },
            )
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(app.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let presets: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(presets.as_array().map(Vec::len), Some(1));
        assert_eq!(presets[0]["name"], "FIP");

        // Fréquence hors bande : refusée honnêtement.
        let app = crate::api::router(state.clone())
            .oneshot_post_json(
                "/api/fm/presets",
                &FmPresetRequest {
                    name: String::from("Hors bande"),
                    freq_mhz: 200.0,
                },
            )
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::BAD_REQUEST);

        // Suppression par nom.
        let app = crate::api::router(state)
            .oneshot_delete_json("/api/fm/presets/FIP", &())
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(app.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let presets: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(presets.as_array().map(Vec::len), Some(0));
    }

    #[tokio::test]
    async fn fm_scan_without_rtl_power_returns_503() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_post_json("/api/fm/scan", &())
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn fm_scan_status_is_idle_by_default() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state).oneshot_get("/api/fm/scan").await;
        assert_eq!(app.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(app.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let scan: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(scan["phase"], "idle");
    }

    #[tokio::test]
    async fn fm_seek_without_rtl_power_returns_503() {
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state)
            .oneshot_post_json("/api/fm/seek", &FmSeekRequest { up: true })
            .await;
        assert_eq!(app.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }
}
