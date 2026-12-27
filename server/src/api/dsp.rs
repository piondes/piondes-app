//! Routes REST de l'égaliseur DSP — deux moteurs (champ `engine`) :
//! « internal » (module-filter-chain PipeWire, chaque application
//! redémarre la session) et « camilladsp » (processus camillaDSP,
//! application **à chaud** par son API WebSocket, sans coupure).
//! Dans les deux cas, l'application tourne en tâche de fond : la
//! réponse renvoie l'état immédiat, la fin est poussée par
//! l'événement WebSocket `dsp_changed`.

use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};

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
        .route(
            "/api/dsp/camilla/reset-clipping",
            post(dsp_camilla_reset_clipping),
        )
        .route(
            "/api/dsp/camilla/config",
            get(dsp_camilla_config_get).put(dsp_camilla_config_put),
        )
        .route("/api/dsp/camilla/release", post(dsp_camilla_release))
        .route("/api/dsp/camilla/install", post(dsp_camilla_install))
        .route("/api/dsp/autoeq/search", get(dsp_autoeq_search))
        .route("/api/dsp/autoeq/profile", get(dsp_autoeq_profile))
        .route(
            "/api/dsp/spectrum",
            get(dsp_spectrum_status).put(dsp_spectrum_update),
        )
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
        // Mode avancé camillaDSP : le YAML de l'utilisateur est en
        // place, les bandes ne sont plus la source de vérité —
        // refuser les éditions (l'onglet YAML a la main).
        if config.dsp_advanced_mode
            && (patch.bands.is_some() || patch.preamp.is_some() || patch.ir_enabled.is_some())
        {
            return Err(ApiError::Invalid(String::from(
                "mode avancé camillaDSP actif : reprenez le contrôle (POST /api/dsp/camilla/release) avant d'éditer les bandes",
            )));
        }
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
    // Un preset remplace préampli et bandes : refusé en mode avancé
    // camillaDSP (le YAML de l'utilisateur a la main).
    if state.config.read().await.dsp_advanced_mode {
        return Err(ApiError::Invalid(String::from(
            "mode avancé camillaDSP actif : reprenez le contrôle (POST /api/dsp/camilla/release) avant d'appliquer un preset",
        )));
    }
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

// --- Installation de camillaDSP (sans root) ---

/// Installation de camillaDSP depuis la release du dépôt piondes
/// (workflow camilladsp.yml), vers `~/.local/bin` — sans root.
#[utoipa::path(
    post,
    path = "/api/dsp/camilla/install",
    tag = "dsp",
    description = "Télécharge camillaDSP (backend PipeWire, release camilladsp du dépôt piondes) pour l'architecture \
        courante et l'installe vers ~/.local/bin/camilladsp — aucun droit root requis. Met à jour camilladsp_path \
        dans la configuration : le moteur camilladsp devient sélectionnable.",
    responses(
        (status = 200, description = "camillaDSP installé", body = crate::dsp::install::CamillaInstallReport),
        (status = 400, description = "Architecture non supportée"),
        (status = 503, description = "Téléchargement échoué")
    )
)]
pub(crate) async fn dsp_camilla_install(
    State(state): State<AppState>,
) -> Result<Json<crate::dsp::install::CamillaInstallReport>, ApiError> {
    let http = crate::sources::podcast::feed::http_client();
    let path = crate::dsp::install::install(&http).await?;

    // Le chemin d'installation (sans root) remplace l'ancien : la
    // configuration doit suivre et persister.
    {
        let mut config = state.config.write().await;
        config.camilladsp_path = path.display().to_string();
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }

    let _ = state.events.send(crate::api::ws::Event::DspChanged);

    let report = crate::dsp::install::CamillaInstallReport {
        path: path.display().to_string(),
        version: crate::dsp::install::version_of(&path).await,
    };
    Ok(Json(report))
}

impl From<crate::dsp::install::CamillaInstallError> for ApiError {
    fn from(err: crate::dsp::install::CamillaInstallError) -> Self {
        match &err {
            crate::dsp::install::CamillaInstallError::UnsupportedArch(_) => {
                ApiError::Invalid(err.to_string())
            }
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

// --- Mesures camillaDSP (moteur camilladsp uniquement) ---

#[utoipa::path(
    post,
    path = "/api/dsp/camilla/reset-clipping",
    tag = "dsp",
    description = "Remet à zéro le compteur d'échantillons écrêtés du moteur camillaDSP (mesures de la barre d'indicateurs).",
    responses(
        (status = 200, description = "Compteur remis à zéro", body = DspStatus),
        (status = 400, description = "camillaDSP n'est pas lancé")
    )
)]
pub(crate) async fn dsp_camilla_reset_clipping(
    State(state): State<AppState>,
) -> Result<Json<DspStatus>, ApiError> {
    if !state.dsp.camilla_running().await {
        return Err(ApiError::Invalid(String::from(
            "camillaDSP n'est pas lancé (moteur camilladsp non actif)",
        )));
    }
    state
        .dsp
        .camilla_reset_clipping()
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    Ok(Json(state.dsp.status().await))
}

// --- Onglet « Configuration avancée » (YAML camillaDSP) ---

/// État du YAML camillaDSP : mode avancé, processus et contenu.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CamillaConfigStatus {
    /// Mode avancé actif : le YAML déposé a la main.
    pub advanced: bool,
    /// Le binaire camillaDSP est présent.
    pub installed: bool,
    /// Le processus camillaDSP tourne.
    pub running: bool,
    /// Contenu du fichier camilladsp.yml (None s'il n'existe pas).
    pub yaml: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CamillaConfigPut {
    /// Configuration camillaDSP complète (YAML).
    pub yaml: String,
    /// Appliquer à chaud (SetConfig) en plus de l'écrire — défaut vrai.
    #[serde(default = "default_true")]
    pub apply: bool,
}

fn default_true() -> bool {
    true
}

#[utoipa::path(
    get,
    path = "/api/dsp/camilla/config",
    tag = "dsp",
    responses((status = 200, description = "Mode avancé et YAML camillaDSP courant", body = CamillaConfigStatus))
)]
pub(crate) async fn dsp_camilla_config_get(
    State(state): State<AppState>,
) -> Json<CamillaConfigStatus> {
    Json(CamillaConfigStatus {
        advanced: state.config.read().await.dsp_advanced_mode,
        installed: state.dsp.camilla_installed().await,
        running: state.dsp.camilla_running().await,
        yaml: state.dsp.camilla_read_config(),
    })
}

#[utoipa::path(
    put,
    path = "/api/dsp/camilla/config",
    tag = "dsp",
    request_body = CamillaConfigPut,
    description = "Dépose une configuration camillaDSP avancée (YAML complet : convolveurs, crossovers, mixeurs…). \
        Validée par camillaDSP (ValidateConfigJson) puis, si `apply`, appliquée à chaud sans coupure. \
        Active le mode avancé : l'éditeur de bandes passe en lecture seule tant que la main n'est pas reprise.",
    responses(
        (status = 200, description = "YAML validé, écrit (et appliqué)", body = DspStatus),
        (status = 400, description = "camillaDSP absent/arrêté, ou YAML invalide"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_camilla_config_put(
    State(state): State<AppState>,
    Json(body): Json<CamillaConfigPut>,
) -> Result<Json<DspStatus>, ApiError> {
    if !state.dsp.camilla_installed().await {
        return Err(ApiError::Invalid(String::from(
            "camillaDSP n'est pas installé sur ce système (camilladsp_path introuvable)",
        )));
    }
    if !state.dsp.camilla_running().await {
        return Err(ApiError::Invalid(String::from(
            "camillaDSP doit tourner pour valider le YAML : choisissez le moteur camillaDSP et activez le DSP d'abord",
        )));
    }
    state
        .dsp
        .camilla_validate(&body.yaml)
        .await
        .map_err(ApiError::Invalid)?;
    state
        .dsp
        .camilla_put_config(&body.yaml, body.apply)
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    // Mode avancé : le YAML déposé a la main jusqu'à reprise de
    // contrôle explicite.
    {
        let mut config = state.config.write().await;
        config.dsp_advanced_mode = true;
        config.validate().map_err(ApiError::Invalid)?;
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    Ok(Json(state.dsp.status().await))
}

#[utoipa::path(
    post,
    path = "/api/dsp/camilla/release",
    tag = "dsp",
    description = "Quitte le mode avancé : le YAML camillaDSP est régénéré depuis les bandes de l'éditeur \
        (appliqué à chaud si le moteur tourne) et l'éditeur de bandes redevient modifiable.",
    responses(
        (status = 200, description = "Main reprise, YAML régénéré", body = DspStatus),
        (status = 400, description = "Pas en mode avancé"),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_camilla_release(
    State(state): State<AppState>,
) -> Result<Json<DspStatus>, ApiError> {
    if !state.config.read().await.dsp_advanced_mode {
        return Err(ApiError::Invalid(String::from(
            "le DSP n'est pas en mode avancé",
        )));
    }
    state
        .dsp
        .camilla_release()
        .await
        .map_err(|err| ApiError::Invalid(err.to_string()))?;
    {
        let mut config = state.config.write().await;
        config.dsp_advanced_mode = false;
        config.validate().map_err(ApiError::Invalid)?;
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    let _ = state.events.send(crate::api::ws::Event::DspChanged);
    Ok(Json(state.dsp.status().await))
}

// --- AutoEq : recherche et récupération de profils ---

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct AutoEqSearchQuery {
    /// Chaîne recherchée dans les noms de profils (2 caractères min.).
    pub q: String,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct AutoEqProfileQuery {
    /// SHA du blob GitHub (identifiant renvoyé par la recherche).
    pub sha: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct AutoEqProfileContent {
    /// Contenu du profil au format AutoEq/APO (préampli + filtres).
    pub content: String,
}

#[utoipa::path(
    get,
    path = "/api/dsp/autoeq/search",
    tag = "dsp",
    params(("q" = String, Query, description = "Chaîne recherchée (nom de casque ou d'écouteur)")),
    description = "Recherche un profil de correction AutoEq (dépôt jaakkopasanen/AutoEq) par nom de casque ou d'écouteur. \
        Les résultats sont au format AutoEq/APO, directement réutilisables par l'import APO.",
    responses(
        (status = 200, description = "Profils correspondants", body = [crate::dsp::autoeq::AutoEqProfile]),
        (status = 400, description = "Requête trop courte")
    )
)]
pub(crate) async fn dsp_autoeq_search(
    State(_state): State<AppState>,
    Query(query): Query<AutoEqSearchQuery>,
) -> Result<Json<Vec<crate::dsp::autoeq::AutoEqProfile>>, ApiError> {
    let profiles = crate::dsp::autoeq::search(&query.q)
        .await
        .map_err(ApiError::Invalid)?;
    Ok(Json(profiles))
}

#[utoipa::path(
    get,
    path = "/api/dsp/autoeq/profile",
    tag = "dsp",
    params(("sha" = String, Query, description = "SHA du blob renvoyé par la recherche")),
    description = "Récupère le contenu d'un profil AutoEq (format AutoEq/APO) par son SHA. \
        Servi par le cache local (un blob est immuable).",
    responses(
        (status = 200, description = "Contenu du profil", body = AutoEqProfileContent),
        (status = 400, description = "SHA invalide ou profil introuvable")
    )
)]
pub(crate) async fn dsp_autoeq_profile(
    State(_state): State<AppState>,
    Query(query): Query<AutoEqProfileQuery>,
) -> Result<Json<AutoEqProfileContent>, ApiError> {
    let content = crate::dsp::autoeq::profile(&query.sha)
        .await
        .map_err(ApiError::Invalid)?;
    Ok(Json(AutoEqProfileContent { content }))
}

// --- Analyseur de spectre (FFT maison, activable) ---

/// Requête de bascule de l'analyseur.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SpectrumPatch {
    /// Active (true) ou arrête (false) l'analyseur.
    pub enabled: bool,
}

#[utoipa::path(
    get,
    path = "/api/dsp/spectrum",
    tag = "dsp",
    description = "État de l'analyseur de spectre et dernier frame calculé (64 bandes log, 20 Hz à 20 kHz, dBFS). \
        Le front poll cette route (~10 Hz) quand l'analyseur est actif : les frames ne passent pas par le bus WebSocket (coalesceur).",
    responses((status = 200, description = "État + dernier frame", body = crate::dsp::spectrum::SpectrumStatus))
)]
pub(crate) async fn dsp_spectrum_status(
    State(state): State<AppState>,
) -> Json<crate::dsp::spectrum::SpectrumStatus> {
    Json(state.spectrum.status().await)
}

#[utoipa::path(
    put,
    path = "/api/dsp/spectrum",
    tag = "dsp",
    request_body = SpectrumPatch,
    description = "Active ou arrête l'analyseur de spectre (persisté, démarré/arrêté immédiatement). \
        Le tap (`parec` sur le monitor du sink par défaut) est en lecture seule : aucune coupure audio.",
    responses(
        (status = 200, description = "Nouvel état", body = crate::dsp::spectrum::SpectrumStatus),
        (status = 500, description = "Persistance impossible")
    )
)]
pub(crate) async fn dsp_spectrum_update(
    State(state): State<AppState>,
    Json(patch): Json<SpectrumPatch>,
) -> Result<Json<crate::dsp::spectrum::SpectrumStatus>, ApiError> {
    {
        let mut config = state.config.write().await;
        if config.dsp_spectrum_enabled == patch.enabled {
            return Ok(Json(state.spectrum.status().await));
        }
        config.dsp_spectrum_enabled = patch.enabled;
        config.validate().map_err(ApiError::Invalid)?;
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    if patch.enabled {
        state.spectrum.enable().await;
    } else {
        state.spectrum.disable().await;
    }
    Ok(Json(state.spectrum.status().await))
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
