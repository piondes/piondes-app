//! Routes REST des podcasts (POD-01 à POD-03 : abonnements,
//! actualisation, épisodes). Lecture et file dans les sprints
//! suivants.

use axum::{
    extract::{Path, State},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::sources::podcast::{EpisodeView, PodcastError, PodcastPatch, PodcastSummary};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/podcasts", get(podcasts_list).post(podcasts_add))
        .route("/api/podcasts/refresh-all", post(podcasts_refresh_all))
        .route(
            "/api/podcasts/{id}",
            get(podcast_detail)
                .delete(podcasts_remove)
                .patch(podcasts_update),
        )
        .route("/api/podcasts/{id}/refresh", post(podcasts_refresh))
        .route("/api/podcasts/{id}/episodes", get(podcast_episodes))
}

impl From<PodcastError> for ApiError {
    fn from(err: PodcastError) -> Self {
        match err {
            PodcastError::NotFound(id) => {
                ApiError::Invalid(format!("abonnement podcast inconnu : {id}"))
            }
            PodcastError::AlreadySubscribed(url) => {
                ApiError::Conflict(format!("déjà abonné à ce flux : {url}"))
            }
            PodcastError::NoEpisodes => {
                ApiError::Invalid("le flux ne contient aucun épisode jouable".to_string())
            }
            other => ApiError::Unavailable(other.to_string()),
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/podcasts",
    tag = "podcasts",
    description = "Abonnements podcasts avec compte d'épisodes, non lus et dernière actualisation.",
    responses((status = 200, description = "Abonnements", body = [Object]))
)]
pub(crate) async fn podcasts_list(State(state): State<AppState>) -> Json<Vec<PodcastSummary>> {
    Json(state.podcasts.list().await)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct PodcastAddRequest {
    /// URL http(s) du flux RSS ou Atom.
    pub url: String,
}

#[utoipa::path(
    post,
    path = "/api/podcasts",
    tag = "podcasts",
    request_body = PodcastAddRequest,
    description = "Abonne un podcast : télécharge le flux, vérifie RSS/Atom, importe les épisodes. Flux invalide, inaccessible ou sans épisode jouable → erreur explicite.",
    responses(
        (status = 200, description = "Abonnement créé", body = Object),
        (status = 400, description = "URL invalide ou déjà abonné"),
        (status = 503, description = "Flux inaccessible ou incompatible")
    )
)]
pub(crate) async fn podcasts_add(
    State(state): State<AppState>,
    Json(request): Json<PodcastAddRequest>,
) -> Result<Json<PodcastSummary>, ApiError> {
    let url = request.url.trim().to_string();
    if url.is_empty() {
        return Err(ApiError::Invalid(String::from(
            "fournir l'URL du flux RSS du podcast",
        )));
    }
    let summary = state.podcasts.add(&url).await?;
    Ok(Json(summary))
}

#[utoipa::path(
    get,
    path = "/api/podcasts/{id}",
    tag = "podcasts",
    params(("id" = String, Path, description = "Identifiant de l'abonnement")),
    responses(
        (status = 200, description = "Abonnement", body = Object),
        (status = 404, description = "Abonnement inconnu")
    )
)]
pub(crate) async fn podcast_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PodcastSummary>, ApiError> {
    state
        .podcasts
        .list()
        .await
        .into_iter()
        .find(|summary| summary.podcast.id == id)
        .map(Json)
        .ok_or_else(|| ApiError::Invalid(format!("abonnement podcast inconnu : {id}")))
}

#[utoipa::path(
    delete,
    path = "/api/podcasts/{id}",
    tag = "podcasts",
    params(("id" = String, Path)),
    description = "Supprime l'abonnement et ses épisodes de la bibliothèque.",
    responses((status = 200, description = "Abonnement supprimé"))
)]
pub(crate) async fn podcasts_remove(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.remove(&id).await?;
    Ok(Json(serde_json::json!({ "removed": id })))
}

#[utoipa::path(
    patch,
    path = "/api/podcasts/{id}",
    tag = "podcasts",
    params(("id" = String, Path)),
    request_body = PodcastPatch,
    description = "Modifie un abonnement : suspendre/reprendre (enabled), renommer (title_override, vide = titre du flux), file automatique (auto_queue), téléchargement automatique (auto_download).",
    responses(
        (status = 200, description = "Abonnement mis à jour", body = Object),
        (status = 404, description = "Abonnement inconnu")
    )
)]
pub(crate) async fn podcasts_update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(patch): Json<PodcastPatch>,
) -> Result<Json<PodcastSummary>, ApiError> {
    let summary = state.podcasts.update_settings(&id, patch).await?;
    Ok(Json(summary))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/{id}/refresh",
    tag = "podcasts",
    params(("id" = String, Path)),
    description = "Actualise le flux : importe les nouveaux épisodes (dédupliqués par GUID), met à jour les métadonnées. Aucune suppression d'épisode.",
    responses(
        (status = 200, description = "Abonnement actualisé + nombre de nouveaux épisodes", body = Object),
        (status = 404, description = "Abonnement inconnu"),
        (status = 503, description = "Flux inaccessible")
    )
)]
pub(crate) async fn podcasts_refresh(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (summary, new_episodes) = state.podcasts.refresh(&id).await?;
    Ok(Json(serde_json::json!({
        "podcast": summary,
        "new_episodes": new_episodes,
    })))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/refresh-all",
    tag = "podcasts",
    description = "Actualise tous les abonnements actifs ; un flux en erreur ne bloque pas les suivants.",
    responses((status = 200, description = "Nombre de nouveaux épisodes", body = Object))
)]
pub(crate) async fn podcasts_refresh_all(State(state): State<AppState>) -> Json<serde_json::Value> {
    let new_episodes = state.podcasts.refresh_all().await;
    Json(serde_json::json!({ "new_episodes": new_episodes }))
}

#[utoipa::path(
    get,
    path = "/api/podcasts/{id}/episodes",
    tag = "podcasts",
    params(("id" = String, Path)),
    description = "Épisodes d'un podcast, du plus récent au plus ancien, avec état de lecture et position.",
    responses(
        (status = 200, description = "Épisodes", body = [Object]),
        (status = 404, description = "Abonnement inconnu")
    )
)]
pub(crate) async fn podcast_episodes(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<EpisodeView>>, ApiError> {
    state
        .podcasts
        .episodes(&id)
        .await
        .map(Json)
        .ok_or_else(|| ApiError::Invalid(format!("abonnement podcast inconnu : {id}")))
}
