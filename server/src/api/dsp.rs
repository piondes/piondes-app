//! Routes REST de l'égaliseur DSP (sink module-filter-chain PipeWire).
//!
//! L'application (activation ou changement de bandes) redémarre la session
//! PipeWire : quelques secondes de coupure audio, orchestrées en tâche de
//! fond — la réponse renvoie l'état immédiat, la fin est poussée par
//! l'événement WebSocket `dsp_changed`.

use axum::{extract::State, routing::get, Json, Router};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::dsp::{DspBand, DspStatus};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/dsp", get(dsp_status).put(dsp_update))
}

#[utoipa::path(
    get,
    path = "/api/dsp",
    tag = "dsp",
    responses((status = 200, description = "État du DSP (config, bandes, application)", body = DspStatus))
)]
pub(crate) async fn dsp_status(State(state): State<AppState>) -> Json<DspStatus> {
    Json(state.dsp.status().await)
}

/// Modification partielle de l'égaliseur : activation et/ou bandes.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DspPatch {
    /// Active (true) ou désactive (false) le DSP — restart PipeWire.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Remplace la liste des bandes (les bandes `enabled` sont
    /// matérialisées dans le fragment au prochain redémarrage).
    #[serde(default)]
    pub bands: Option<Vec<DspBand>>,
}

#[utoipa::path(
    put,
    path = "/api/dsp",
    tag = "dsp",
    request_body = DspPatch,
    description = "Active/désactive l'égaliseur ou remplace les bandes. L'application redémarre \
        la session PipeWire (quelques secondes de coupure audio) : elle est lancée en tâche de \
        fond, la fin est notifiée par l'événement WebSocket `dsp_changed`. L'activation exige \
        au moins une bande active.",
    responses(
        (status = 200, description = "Configuration enregistrée, application lancée", body = DspStatus),
        (status = 400, description = "Bandes invalides ou activation sans bande active"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_update(
    State(state): State<AppState>,
    Json(patch): Json<DspPatch>,
) -> Result<Json<DspStatus>, ApiError> {
    let manager = state.dsp.clone();
    let (needs_apply, status) = {
        let mut config = state.config.write().await;
        let mut needs_apply = false;
        if let Some(enabled) = patch.enabled {
            if enabled != config.dsp_enabled {
                needs_apply = true;
            }
            config.dsp_enabled = enabled;
        }
        if let Some(bands) = patch.bands {
            if config.dsp_enabled && bands != config.dsp_bands {
                needs_apply = true;
            }
            config.dsp_bands = bands;
        }
        config.validate().map_err(ApiError::Invalid)?;
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
        drop(config);
        (needs_apply, state.dsp.status().await)
    };

    if needs_apply {
        // Tâche de fond : le restart PipeWire prend plusieurs secondes,
        // la requête HTTP ne doit pas bloquer dessus.
        let events = state.events.clone();
        tokio::spawn(async move {
            match manager.apply().await {
                Ok(_) => tracing::info!("DSP appliqué"),
                Err(err) => {
                    tracing::error!(error = %err, "application du DSP impossible");
                    let _ = events.send(crate::api::ws::Event::DspChanged);
                }
            }
        });
    } else if patch.enabled.is_some() {
        // Même état (true→true ou false→false) : rien à orchestrer, mais
        // le front attend un événement pour arrêter son indicateur.
        let _ = state.events.send(crate::api::ws::Event::DspChanged);
    }
    Ok(Json(status))
}
