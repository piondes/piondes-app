//! Routes REST de l'égaliseur DSP — deux moteurs (champ `engine`) :
//! « internal » (module-filter-chain PipeWire, chaque application
//! redémarre la session) et « camilladsp » (processus camillaDSP,
//! application **à chaud** par son API WebSocket, sans coupure).
//! Dans les deux cas, l'application tourne en tâche de fond : la
//! réponse renvoie l'état immédiat, la fin est poussée par
//! l'événement WebSocket `dsp_changed`.

use axum::{
    extract::{DefaultBodyLimit, Path, State},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::dsp::{DspBand, DspPreset, DspStatus};

/// Taille max du WAV d'impulse accepté en dépôt (16 Mo).
const IR_MAX_BYTES: usize = 16 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/dsp", get(dsp_status).put(dsp_update))
        .route("/api/dsp/presets", get(dsp_presets).post(dsp_preset_save))
        .route("/api/dsp/presets/apply", post(dsp_preset_apply))
        .route(
            "/api/dsp/presets/{name}",
            delete(dsp_preset_delete).get(dsp_preset_get),
        )
        .route("/api/dsp/import", post(dsp_import))
        .route("/api/dsp/ir", post(dsp_ir_upload).delete(dsp_ir_remove))
        .layer(DefaultBodyLimit::max(IR_MAX_BYTES))
}

#[utoipa::path(
    get,
    path = "/api/dsp",
    tag = "dsp",
    responses((status = 200, description = "État du DSP (config, bandes, presets, IR, application)", body = DspStatus))
)]
pub(crate) async fn dsp_status(State(state): State<AppState>) -> Json<DspStatus> {
    Json(state.dsp.status().await)
}

/// Modification partielle de l'égaliseur : activation, préampli, IR
/// et/ou bandes.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DspPatch {
    /// Active (true) ou désactive (false) le DSP.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Moteur de filtrage : « internal » (module-filter-chain,
    /// défaut) ou « camilladsp » (changements à chaud, sans coupure).
    /// Un changement de moteur ré-applique le DSP.
    #[serde(default)]
    pub engine: Option<String>,
    /// Préampli en dB (-24 à +24).
    #[serde(default)]
    pub preamp: Option<f32>,
    /// Remplace la liste des bandes (les bandes `enabled` sont
    /// matérialisées dans le fragment au prochain redémarrage).
    #[serde(default)]
    pub bands: Option<Vec<DspBand>>,
    /// Active/désactive le convolveur IR (exige une impulse déposée).
    #[serde(default)]
    pub ir_enabled: Option<bool>,
}

#[utoipa::path(
    put,
    path = "/api/dsp",
    tag = "dsp",
    request_body = DspPatch,
    description = "Active/désactive l'égaliseur, choisit le moteur (`engine` : internal ou \
        camilladsp), règle le préampli, le convolveur IR ou remplace les bandes. Avec le moteur \
        interne l'application redémarre la session PipeWire (quelques secondes de coupure, en \
        tâche de fond, fin notifiée par `dsp_changed`) ; avec camillaDSP les changements \
        s'appliquent à chaud. L'activation exige au moins une bande active, un préampli non nul \
        ou une impulse.",
    responses(
        (status = 200, description = "Configuration enregistrée, application lancée", body = DspStatus),
        (status = 400, description = "Champs invalides ou rien à appliquer"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_update(
    State(state): State<AppState>,
    Json(patch): Json<DspPatch>,
) -> Result<Json<DspStatus>, ApiError> {
    let mut needs_apply = false;
    // Avant le lock d'écriture : la présence du binaire camillaDSP lit
    // la configuration (chemin `camilladsp_path`) — l'appeler sous le
    // lock écrivain serait un interblocage.
    let camilla_installed = state.dsp.camilla_installed().await;
    {
        let mut config = state.config.write().await;
        if let Some(enabled) = patch.enabled {
            if enabled != config.dsp_enabled {
                needs_apply = true;
            }
            config.dsp_enabled = enabled;
        }
        if let Some(engine) = patch.engine.as_deref() {
            if engine != "internal" && engine != "camilladsp" {
                return Err(ApiError::Invalid(String::from(
                    "engine doit être « internal » ou « camilladsp »",
                )));
            }
            // Sans binaire camillaDSP sur le système, le moteur est
            // inutilisable : refuser le choix AVANT la persistance —
            // la configuration ne doit jamais rester sur un moteur
            // qui ne peut pas s'activer (image armhf, install.sh sans
            // le prébuilt).
            if engine == "camilladsp" && !camilla_installed {
                return Err(ApiError::Invalid(String::from(
                    "camillaDSP n'est pas installé sur ce système (camilladsp_path introuvable) — le moteur interne reste disponible",
                )));
            }
            if engine != config.dsp_engine {
                needs_apply = true;
            }
            config.dsp_engine = engine.to_string();
        }
        if let Some(preamp) = patch.preamp {
            if config.dsp_enabled && preamp != config.dsp_preamp {
                needs_apply = true;
            }
            config.dsp_preamp = preamp;
        }
        if let Some(bands) = patch.bands {
            if config.dsp_enabled && bands != config.dsp_bands {
                needs_apply = true;
            }
            config.dsp_bands = bands;
        }
        if let Some(ir_enabled) = patch.ir_enabled {
            if config.dsp_enabled && ir_enabled != config.dsp_ir_enabled {
                needs_apply = true;
            }
            if ir_enabled && config.dsp_ir_path.is_none() {
                return Err(ApiError::Invalid(String::from(
                    "aucune impulse déposée : chargez un WAV d'abord (POST /api/dsp/ir)",
                )));
            }
            config.dsp_ir_enabled = ir_enabled;
        }
        config.validate().map_err(ApiError::Invalid)?;
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
        drop(config);
    }

    let status = state.dsp.status().await;
    if needs_apply {
        // Tâche de fond : le restart PipeWire prend plusieurs secondes,
        // la requête HTTP ne doit pas bloquer dessus.
        state.dsp.request_apply();
    } else {
        // Rien à orchestrer, mais le front attend un événement pour
        // arrêter son indicateur d'application.
        let _ = state.events.send(crate::api::ws::Event::DspChanged);
    }
    Ok(Json(status))
}

// --- Presets ---

#[utoipa::path(
    get,
    path = "/api/dsp/presets",
    tag = "dsp",
    responses((status = 200, description = "Presets nommés (préampli + bandes)", body = [DspPreset]))
)]
pub(crate) async fn dsp_presets(State(state): State<AppState>) -> Json<Vec<DspPreset>> {
    Json(state.dsp.presets().await)
}

/// Sauvegarde l'état courant (préampli + bandes) sous un nom.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DspPresetSaveRequest {
    /// Nom du preset (remplace un preset homonyme).
    pub name: String,
}

#[utoipa::path(
    post,
    path = "/api/dsp/presets",
    tag = "dsp",
    request_body = DspPresetSaveRequest,
    description = "Sauvegarde la configuration DSP courante (préampli + bandes) sous un nom. Aucun restart. \
        Le nom d'un preset intégré est réservé.",
    responses(
        (status = 200, description = "Preset enregistré", body = [DspPreset]),
        (status = 400, description = "Nom vide"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_preset_save(
    State(state): State<AppState>,
    Json(request): Json<DspPresetSaveRequest>,
) -> Result<Json<Vec<DspPreset>>, ApiError> {
    state
        .dsp
        .save_preset(&request.name, &state.config_path)
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(state.dsp.presets().await))
}

#[utoipa::path(
    get,
    path = "/api/dsp/presets/{name}",
    tag = "dsp",
    params(("name" = String, Path, description = "Nom du preset")),
    responses(
        (status = 200, description = "Contenu du preset", body = DspPreset),
        (status = 404, description = "Preset introuvable")
    )
)]
pub(crate) async fn dsp_preset_get(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<DspPreset>, ApiError> {
    state
        .dsp
        .presets()
        .await
        .into_iter()
        .find(|preset| preset.name == name)
        .map(Json)
        .ok_or_else(|| ApiError::Invalid(format!("preset introuvable : {name}")))
}

/// Nom du preset à appliquer.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DspPresetApplyRequest {
    pub name: String,
}

#[utoipa::path(
    post,
    path = "/api/dsp/presets/apply",
    tag = "dsp",
    request_body = DspPresetApplyRequest,
    description = "Applique un preset (utilisateur ou intégré) : préampli et bandes deviennent la \
        configuration courante. Redémarre PipeWire (tâche de fond) si le DSP est actif ; un preset \
        sans traitement (ex. Neutre) coupe le DSP.",
    responses(
        (status = 200, description = "Preset appliqué", body = DspStatus),
        (status = 404, description = "Preset introuvable"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_preset_apply(
    State(state): State<AppState>,
    Json(request): Json<DspPresetApplyRequest>,
) -> Result<Json<DspStatus>, ApiError> {
    let status = state
        .dsp
        .apply_preset(&request.name, &state.config_path)
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(status))
}

#[utoipa::path(
    delete,
    path = "/api/dsp/presets/{name}",
    tag = "dsp",
    params(("name" = String, Path, description = "Nom du preset")),
    description = "Supprime un preset utilisateur (la configuration courante ne bouge pas). \
        Les presets intégrés ne sont pas supprimables.",
    responses(
        (status = 200, description = "Preset supprimé", body = [DspPreset]),
        (status = 404, description = "Preset introuvable"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_preset_delete(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Vec<DspPreset>>, ApiError> {
    state
        .dsp
        .delete_preset(&name, &state.config_path)
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(state.dsp.presets().await))
}

// --- Import APO / AutoEQ ---

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct DspImportRequest {
    /// Texte du fichier APO (« GraphicEQ »/« Configuration ») ou du
    /// résultat AutoEQ (copier-coller).
    pub text: String,
}

/// Résultat d'un import APO/AutoEQ : non appliqué — le front le montre
/// puis l'applique via PUT /api/dsp.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct DspImportResult {
    /// Préampli lu dans le fichier (dB).
    pub preamp: f32,
    /// Bandes reconnues.
    pub bands: Vec<DspBand>,
    /// Filtres ignorés (types non gérés ou illisibles).
    pub skipped: usize,
}

#[utoipa::path(
    post,
    path = "/api/dsp/import",
    tag = "dsp",
    request_body = DspImportRequest,
    description = "Analyse un texte APO / AutoEQ (Preamp + lignes Filter) et retourne préampli \
        et bandes — sans les appliquer : le front les confirme via PUT /api/dsp.",
    responses(
        (status = 200, description = "Analyse réussie", body = DspImportResult),
        (status = 400, description = "Texte non reconnu")
    )
)]
pub(crate) async fn dsp_import(
    Json(request): Json<DspImportRequest>,
) -> Result<Json<DspImportResult>, ApiError> {
    let (preamp, bands, skipped) =
        crate::dsp::parse_apo(&request.text).map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(DspImportResult {
        preamp,
        bands,
        skipped,
    }))
}

// --- Convolveur IR ---

#[utoipa::path(
    post,
    path = "/api/dsp/ir",
    tag = "dsp",
    request_body(content = Vec<u8>, content_type = "audio/wav"),
    description = "Dépose un WAV d'impulse pour le convolveur (corps = octets du fichier, 16 Mo \
        max). Le DSP doit être ré-appliqué (ou activé) pour le charger : PUT /api/dsp avec \
        `ir_enabled`.",
    responses(
        (status = 200, description = "Impulse déposée", body = DspStatus),
        (status = 400, description = "Contenu non WAV")
    )
)]
pub(crate) async fn dsp_ir_upload(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Result<Json<DspStatus>, ApiError> {
    let status = state
        .dsp
        .store_ir(body.to_vec(), &state.config_path)
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(status))
}

#[utoipa::path(
    delete,
    path = "/api/dsp/ir",
    tag = "dsp",
    description = "Retire l'impulse (fichier + configuration) et ré-applique le DSP s'il est actif.",
    responses((status = 200, description = "Impulse retirée", body = DspStatus))
)]
pub(crate) async fn dsp_ir_remove(
    State(state): State<AppState>,
) -> Result<Json<DspStatus>, ApiError> {
    let status = state
        .dsp
        .remove_ir(&state.config_path)
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(status))
}

#[cfg(test)]
mod tests {
    use crate::api::tests::OneShotExt;

    /// Sans binaire camillaDSP sur le système (chemin par défaut
    /// inexistant), le moteur camillaDSP n'est pas sélectionnable :
    /// la configuration ne doit jamais rester sur un moteur
    /// inutilisable (image armhf, installation sans le prébuilt).
    #[tokio::test]
    async fn engine_camilladsp_rejected_without_binary() {
        let state = crate::api::tests::test_state();
        assert!(
            !state.dsp.camilla_installed().await,
            "le chemin camilladsp par défaut ne doit pas exister dans CI"
        );
        let response = crate::api::router(state)
            .oneshot_put_json("/api/dsp", &serde_json::json!({ "engine": "camilladsp" }))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    /// Le moteur interne reste sélectionnable sans camillaDSP.
    #[tokio::test]
    async fn engine_internal_always_selectable() {
        let state = crate::api::tests::test_state();
        let response = crate::api::router(state)
            .oneshot_put_json("/api/dsp", &serde_json::json!({ "engine": "internal" }))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
    }
}
