//! Routes REST de la source Cast (vibecast, récepteur Google Cast).

use axum::{
    extract::{DefaultBodyLimit, State},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use utoipa::ToSchema;

use super::{ApiError, AppState};
use crate::sources::cast::{
    install::{self, VibecastInstallError, VibecastInstallReport},
    CastCertsState, CastStatus, CertsError,
};

pub fn routes() -> Router<AppState> {
    // Le bundle de certificats de device fait ~2,7 Mo (773 fenêtres) :
    // la limite de corps par défaut d'axum (2 Mo) est relevée à 8 Mo
    // pour la route d'import uniquement.
    const MAX_CERTS_BYTES: usize = 8 * 1024 * 1024;
    Router::new()
        .route("/api/cast", get(cast_status).put(cast_settings))
        .route("/api/cast/install", post(cast_install))
        .route("/api/cast/stop", post(cast_stop))
        .route("/api/cast/certs", post(cast_certs_import))
        .route("/api/cast/manifest/{name}", get(cast_manifest))
        .layer(DefaultBodyLimit::max(MAX_CERTS_BYTES))
}

#[utoipa::path(
    get,
    path = "/api/cast",
    tag = "cast",
    responses((status = 200, description = "État de la source Cast", body = CastStatus))
)]
pub(crate) async fn cast_status(State(state): State<AppState>) -> Json<CastStatus> {
    Json(state.cast.status().await)
}

/// Manifest DASH réécrit audio seul (§34/§35) : mpv joue cette URL à
/// la place de celle du pont vibecast. Route interne — pas de
/// documentation OpenAPI (le jeton change à chaque flux) ; 404 dès
/// que le flux courant change ou que la session cesse.
pub(crate) async fn cast_manifest(
    State(state): State<AppState>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    match state.cast.rewritten_manifest(&name).await {
        Some(content) => {
            ([(header::CONTENT_TYPE, "application/dash+xml")], content).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize, ToSchema)]
pub struct CastSettingsRequest {
    /// Active/désactive la source (relance le daemon vibecast).
    pub enabled: Option<bool>,
    /// Nom annoncé sur le réseau Cast (vide = hostname). Le renommage
    /// relance le daemon (le nom est lu à l'enregistrement du joueur).
    pub device_name: Option<String>,
    /// Grâce de reconnexion (s) pour un sender disparu sans CLOSE
    /// (0-3600). Relance le daemon.
    pub sender_grace_secs: Option<f64>,
    /// Grâce étendue (s) pour les apps média — podcasts, radios (0-3600).
    pub media_grace_secs: Option<f64>,
    /// Ids d'apps Cast supplémentaires servis par le Default Media
    /// Receiver (8 caractères hexadécimaux majuscules).
    pub dmr_app_ids: Option<Vec<String>>,
    /// Annoncer aussi l'alias « {nom} speaker » (profil complet).
    pub alias_enabled: Option<bool>,
}

#[utoipa::path(
    put,
    path = "/api/cast",
    tag = "cast",
    request_body = CastSettingsRequest,
    responses(
        (status = 200, description = "Réglages appliqués", body = CastStatus),
        (status = 500, description = "Persistance de la configuration impossible")
    )
)]
pub(crate) async fn cast_settings(
    State(state): State<AppState>,
    Json(request): Json<CastSettingsRequest>,
) -> Result<Json<CastStatus>, ApiError> {
    // Validation unique (R5/F3.1) : les réglages Cast sont validés
    // par `Config::validate_cast_settings` — la même règle que
    // `validate()` (donc que `PUT /api/cast`/`/api/config`), plus de
    // duplication : valeurs bornées, ids strictement formés (8 hex
    // majuscules — refusés aussi par vibecast au démarrage).
    // Le tout est appliqué à une copie candidate : rien n'écrit
    // tant que la copie complète n'est pas saine.
    let mut candidate = {
        let config = state.config.read().await;
        config.clone()
    };
    if let Some(enabled) = request.enabled {
        candidate.cast_enabled = enabled;
    }
    if let Some(name) = request.device_name.as_deref() {
        candidate.cast_device_name = name.trim().to_string();
    }
    if let Some(secs) = request.sender_grace_secs {
        candidate.cast_sender_grace_secs = secs;
    }
    if let Some(secs) = request.media_grace_secs {
        candidate.cast_media_grace_secs = secs;
    }
    if let Some(ids) = &request.dmr_app_ids {
        candidate.cast_dmr_app_ids = ids.clone();
    }
    if let Some(alias_enabled) = request.alias_enabled {
        candidate.cast_alias_enabled = alias_enabled;
    }
    // Réglages normalisés (R13/F3.4 + G6/F6.2.4) : grâces en
    // entiers, ids d'apps DMR trimés (validate contrôle la valeur
    // trimée, la stocker brute cassait le lancement de vibecast).
    candidate.normalize_cast_settings();
    candidate
        .validate_cast_settings()
        .map_err(ApiError::Invalid)?;
    {
        let mut config = state.config.write().await;
        config.cast_enabled = candidate.cast_enabled;
        config.cast_device_name = candidate.cast_device_name.clone();
        config.cast_sender_grace_secs = candidate.cast_sender_grace_secs;
        config.cast_media_grace_secs = candidate.cast_media_grace_secs;
        config.cast_dmr_app_ids = candidate.cast_dmr_app_ids.clone();
        config.cast_alias_enabled = candidate.cast_alias_enabled;
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    // Le nom et l'activation ne sont lisibles qu'au lancement :
    // relance systématique (le watcher ne relancerait pas un daemon
    // vivant en cas de renommage).
    state.cast.apply().await;
    let _ = state.events.send(crate::api::ws::Event::SourceChanged);
    Ok(Json(state.cast.status().await))
}

#[derive(Deserialize, ToSchema)]
pub struct CastCertsRequest {
    /// Contenu complet du bundle `certs.json` (JSON tel quel).
    pub content: String,
}

#[utoipa::path(
    post,
    path = "/api/cast/certs",
    tag = "cast",
    request_body = CastCertsRequest,
    description = "Importe le bundle de certificats de device (certs.json, cf. plans/CAST_CERTS.md : \\\nformat vibecast, fourni par l'utilisateur — jamais embarqué). Écrit en 0600 \\\net relance le daemon pour le charger.",
    responses(
        (status = 200, description = "Certificats importés", body = CastCertsState),
        (status = 400, description = "Bundle invalide (structure inattendue)"),
        (status = 500, description = "Écriture impossible")
    )
)]
pub(crate) async fn cast_certs_import(
    State(state): State<AppState>,
    Json(request): Json<CastCertsRequest>,
) -> Result<Json<CastCertsState>, ApiError> {
    let certs = state
        .cast
        .import_certs(&request.content)
        .await
        .map_err(ApiError::from)?;
    let _ = state.events.send(crate::api::ws::Event::SourceChanged);
    Ok(Json(certs))
}

#[utoipa::path(
    post,
    path = "/api/cast/install",
    tag = "cast",
    description = "Télécharge le binaire vibecast depuis la release vibecast-v* du dépôt piondes \\\n(aarch64, armv7, x86_64 — Rust pur) et l'installe vers ~/.local/bin, sans root. \\\nMet à jour vibecast_path, persiste et relance le daemon sur le nouveau binaire.",
    responses(
        (status = 200, description = "vibecast installé", body = VibecastInstallReport),
        (status = 400, description = "Architecture non supportée"),
        (status = 503, description = "Téléchargement ou installation impossible")
    )
)]
pub(crate) async fn cast_install(
    State(state): State<AppState>,
) -> Result<Json<VibecastInstallReport>, ApiError> {
    let http = crate::sources::podcast::feed::http_client();
    let path = install::install(&http).await?;
    {
        let mut config = state.config.write().await;
        config.vibecast_path = path.display().to_string();
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    // Relance le daemon : le binaire remplacé sur disque ne s'applique pas
    // au processus déjà en cours (l'ancienne image resterait active).
    state.cast.apply().await;
    let _ = state.events.send(crate::api::ws::Event::ConfigChanged);
    Ok(Json(VibecastInstallReport {
        path: path.display().to_string(),
        version: install::VIBECAST_VERSION.to_string(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/cast/stop",
    tag = "cast",
    description = "Coupe la session Cast en cours (exclusivité des sources) — l'appareil \
reste castable, seul le média est arrêté.",
    responses((status = 200, description = "Lecture coupée", body = CastStatus))
)]
pub(crate) async fn cast_stop(State(state): State<AppState>) -> Json<CastStatus> {
    state.cast.stop_playback().await;
    Json(state.cast.status().await)
}

impl From<VibecastInstallError> for ApiError {
    fn from(err: VibecastInstallError) -> Self {
        match err {
            VibecastInstallError::UnsupportedArch(_) => ApiError::Invalid(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

impl From<CertsError> for ApiError {
    fn from(err: CertsError) -> Self {
        match err {
            CertsError::Invalid(_) => ApiError::Invalid(err.to_string()),
            CertsError::Write(_) => ApiError::Persist(err.to_string()),
        }
    }
}
