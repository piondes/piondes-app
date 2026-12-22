//! Routes REST des podcasts (POD-01 à POD-03 : abonnements,
//! actualisation, épisodes). Lecture et file dans les sprints
//! suivants.

use axum::{
    extract::{Path, State},
    routing::{delete, get, post},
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
        // File de lecture (POD-04)
        .route(
            "/api/podcasts/queue",
            get(queue_list).delete(queue_clear).patch(queue_reorder),
        )
        .route("/api/podcasts/queue/enqueue", post(queue_enqueue))
        .route("/api/podcasts/queue/enqueue-next", post(queue_enqueue_next))
        .route(
            "/api/podcasts/queue/enqueue-podcast",
            post(queue_enqueue_podcast),
        )
        .route("/api/podcasts/queue/{episode_id}", delete(queue_remove))
        // Lecture (POD-05/07/08)
        .route(
            "/api/podcasts/play",
            post(podcast_play).delete(podcast_stop),
        )
        .route("/api/podcasts/playback", get(playback_status))
        .route("/api/podcasts/playback/pause", post(playback_pause))
        .route("/api/podcasts/playback/resume", post(playback_resume))
        .route("/api/podcasts/playback/seek", post(playback_seek))
        .route("/api/podcasts/playback/speed", post(playback_speed))
        .route(
            "/api/podcasts/playback/skip-forward",
            post(playback_skip_forward),
        )
        .route("/api/podcasts/playback/skip-back", post(playback_skip_back))
        .route("/api/podcasts/episodes/{id}/mark", post(episode_mark))
        // Téléchargements (POD-06)
        .route("/api/podcasts/downloads", get(downloads_status))
        .route(
            "/api/podcasts/episodes/{id}/download",
            post(download_start).delete(download_delete),
        )
        .route(
            "/api/podcasts/episodes/{id}/download/cancel",
            post(download_cancel),
        )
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

impl From<crate::sources::podcast::download::DownloadError> for ApiError {
    fn from(err: crate::sources::podcast::download::DownloadError) -> Self {
        use crate::sources::podcast::download::DownloadError;
        match err {
            DownloadError::NotFound(id) => {
                ApiError::Invalid(format!("épisode podcast inconnu : {id}"))
            }
            DownloadError::TooManyActive => ApiError::Conflict(format!(
                "{err} — attendez la fin d'un téléchargement en cours"
            )),
            DownloadError::StorageFull | DownloadError::TooManyEpisodes => ApiError::Conflict(
                format!("{err} — supprimez des épisodes téléchargés ou ajustez les limites"),
            ),
            other => ApiError::Invalid(other.to_string()),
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

// --- File de lecture (POD-04) ---

#[utoipa::path(
    get,
    path = "/api/podcasts/queue",
    tag = "podcasts",
    description = "La file de lecture ordonnée : chaque entrée avec sa position, son épisode et la marque « en cours ».",
    responses((status = 200, description = "File ordonnée", body = [Object]))
)]
pub(crate) async fn queue_list(
    State(state): State<AppState>,
) -> Json<Vec<crate::sources::podcast::queue::QueueView>> {
    Json(state.podcasts.queue_list().await)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct QueueEpisodeRequest {
    pub episode_id: String,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct QueuePodcastRequest {
    pub podcast_id: String,
    /// Sauter les épisodes déjà lus ou terminés.
    #[serde(default)]
    pub only_unread: bool,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct QueueMoveRequest {
    pub from: usize,
    pub to: usize,
}

#[utoipa::path(
    post,
    path = "/api/podcasts/queue/enqueue",
    tag = "podcasts",
    request_body = QueueEpisodeRequest,
    description = "Ajoute un épisode en fin de file (aucun doublon).",
    responses((status = 200, description = "File mise à jour", body = [Object]))
)]
pub(crate) async fn queue_enqueue(
    State(state): State<AppState>,
    Json(request): Json<QueueEpisodeRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state
        .podcasts
        .episode_view(&request.episode_id)
        .await
        .is_none()
    {
        return Err(ApiError::Invalid(format!(
            "épisode inconnu : {}",
            request.episode_id
        )));
    }
    state.podcasts.enqueue(&request.episode_id).await;
    Ok(Json(
        serde_json::json!({ "queue": state.podcasts.queue_list().await }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/queue/enqueue-next",
    tag = "podcasts",
    request_body = QueueEpisodeRequest,
    description = "« Lire ensuite » : insère l'épisode juste après celui en cours.",
    responses((status = 200, description = "File mise à jour", body = [Object]))
)]
pub(crate) async fn queue_enqueue_next(
    State(state): State<AppState>,
    Json(request): Json<QueueEpisodeRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state
        .podcasts
        .episode_view(&request.episode_id)
        .await
        .is_none()
    {
        return Err(ApiError::Invalid(format!(
            "épisode inconnu : {}",
            request.episode_id
        )));
    }
    state.podcasts.enqueue_next(&request.episode_id).await;
    Ok(Json(
        serde_json::json!({ "queue": state.podcasts.queue_list().await }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/queue/enqueue-podcast",
    tag = "podcasts",
    request_body = QueuePodcastRequest,
    description = "Ajoute tous les épisodes d'un podcast (optionnellement seulement les non lus).",
    responses((status = 200, description = "Nombre d'épisodes ajoutés", body = Object))
)]
pub(crate) async fn queue_enqueue_podcast(
    State(state): State<AppState>,
    Json(request): Json<QueuePodcastRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let added = state
        .podcasts
        .enqueue_podcast(&request.podcast_id, request.only_unread)
        .await;
    Ok(Json(serde_json::json!({ "added": added })))
}

#[utoipa::path(
    delete,
    path = "/api/podcasts/queue/{episode_id}",
    tag = "podcasts",
    params(("episode_id" = String, Path)),
    responses((status = 200, description = "Épisode retiré de la file"))
)]
pub(crate) async fn queue_remove(
    State(state): State<AppState>,
    Path(episode_id): Path<String>,
) -> Json<serde_json::Value> {
    state.podcasts.queue_remove(&episode_id).await;
    Json(serde_json::json!({ "queue": state.podcasts.queue_list().await }))
}

#[utoipa::path(
    patch,
    path = "/api/podcasts/queue",
    tag = "podcasts",
    request_body = QueueMoveRequest,
    description = "Réorganise la file (glisser-déposer) : déplace l'entrée « from » vers la position « to ».",
    responses((status = 200, description = "File réorganisée", body = [Object]))
)]
pub(crate) async fn queue_reorder(
    State(state): State<AppState>,
    Json(request): Json<QueueMoveRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !state.podcasts.queue_move(request.from, request.to).await {
        return Err(ApiError::Invalid(String::from(
            "positions hors file (from/to)",
        )));
    }
    Ok(Json(
        serde_json::json!({ "queue": state.podcasts.queue_list().await }),
    ))
}

#[utoipa::path(
    delete,
    path = "/api/podcasts/queue",
    tag = "podcasts",
    description = "Vide la file (l'épisode en cours continue).",
    responses((status = 200, description = "File vidée"))
)]
pub(crate) async fn queue_clear(State(state): State<AppState>) -> Json<serde_json::Value> {
    state.podcasts.queue_clear().await;
    Json(serde_json::json!({ "queue": [] }))
}

// --- Lecture (POD-05/07/08) ---

#[derive(Deserialize, utoipa::ToSchema)]
pub struct EpisodeIdRequest {
    pub episode_id: String,
}

#[utoipa::path(
    post,
    path = "/api/podcasts/play",
    tag = "podcasts",
    request_body = EpisodeIdRequest,
    description = "Lit un épisode — les autres sources sont coupées. Reprise automatique à la dernière position.",
    responses(
        (status = 200, description = "Lecture démarrée"),
        (status = 400, description = "Épisode inconnu"),
        (status = 503, description = "mpv indisponible")
    )
)]
pub(crate) async fn podcast_play(
    State(state): State<AppState>,
    Json(request): Json<EpisodeIdRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::PodcastPlay {
            episode_id: request.episode_id,
        },
    )
    .await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[utoipa::path(
    delete,
    path = "/api/podcasts/play",
    tag = "podcasts",
    description = "Arrête la lecture — la position est conservée (reprise possible).",
    responses((status = 200, description = "Lecture arrêtée"))
)]
pub(crate) async fn podcast_stop(State(state): State<AppState>) -> Json<serde_json::Value> {
    state.podcasts.stop_playback().await;
    Json(serde_json::json!({ "playback": state.podcasts.playback_status().await }))
}

#[utoipa::path(
    get,
    path = "/api/podcasts/playback",
    tag = "podcasts",
    description = "État de lecture : épisode, position, durée, pause, vitesse, longueur de file.",
    responses((status = 200, description = "État de lecture", body = Object))
)]
pub(crate) async fn playback_status(
    State(state): State<AppState>,
) -> Json<crate::sources::podcast::playback::PlaybackStatus> {
    Json(state.podcasts.playback_status().await)
}

#[utoipa::path(
    post,
    path = "/api/podcasts/playback/pause",
    tag = "podcasts",
    description = "Met la lecture en pause (position conservée).",
    responses((status = 200, description = "En pause"))
)]
pub(crate) async fn playback_pause(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.pause().await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/playback/resume",
    tag = "podcasts",
    description = "Reprend la lecture après pause.",
    responses((status = 200, description = "Reprise"))
)]
pub(crate) async fn playback_resume(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.resume().await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SeekRequest {
    /// Position cible, en secondes.
    pub position: f64,
}

#[utoipa::path(
    post,
    path = "/api/podcasts/playback/seek",
    tag = "podcasts",
    request_body = SeekRequest,
    description = "Déplacement absolu dans l'épisode (secondes).",
    responses((status = 200, description = "Position changée"))
)]
pub(crate) async fn playback_seek(
    State(state): State<AppState>,
    Json(request): Json<SeekRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.seek(request.position).await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SpeedRequest {
    /// Vitesse : 1.0, 1.25, 1.5, 1.75, 2.0 (bornée 0.5–4.0).
    pub speed: f64,
}

#[utoipa::path(
    post,
    path = "/api/podcasts/playback/speed",
    tag = "podcasts",
    request_body = SpeedRequest,
    description = "Vitesse de lecture (persistée).",
    responses((status = 200, description = "Vitesse appliquée"))
)]
pub(crate) async fn playback_speed(
    State(state): State<AppState>,
    Json(request): Json<SpeedRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.set_speed(request.speed).await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/playback/skip-forward",
    tag = "podcasts",
    description = "Saute en avant de `podcast_skip_seconds`.",
    responses((status = 200, description = "Saut effectué"))
)]
pub(crate) async fn playback_skip_forward(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.skip(true).await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/playback/skip-back",
    tag = "podcasts",
    description = "Saute en arrière de `podcast_skip_seconds`.",
    responses((status = 200, description = "Saut effectué"))
)]
pub(crate) async fn playback_skip_back(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.podcasts.skip(false).await?;
    Ok(Json(
        serde_json::json!({ "playback": state.podcasts.playback_status().await }),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct MarkRequest {
    /// read / unread / reset.
    pub mark: String,
}

#[utoipa::path(
    post,
    path = "/api/podcasts/episodes/{id}/mark",
    tag = "podcasts",
    params(("id" = String, Path)),
    request_body = MarkRequest,
    description = "Marque un épisode lu (quitte la file), non lu (position réinitialisée) ou réinitialise sa progression.",
    responses(
        (status = 200, description = "Épisode marqué"),
        (status = 400, description = "Marque inconnue ou épisode inconnu")
    )
)]
pub(crate) async fn episode_mark(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<MarkRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mark = match request.mark.as_str() {
        "read" => crate::sources::podcast::playback::EpisodeMark::Read,
        "unread" => crate::sources::podcast::playback::EpisodeMark::Unread,
        "reset" => crate::sources::podcast::playback::EpisodeMark::Reset,
        other => {
            return Err(ApiError::Invalid(format!(
                "marque inconnue : {other} (read / unread / reset)"
            )))
        }
    };
    state.podcasts.mark_state(&id, mark).await?;
    Ok(Json(
        serde_json::json!({ "marked": id, "mark": request.mark }),
    ))
}

// --- Téléchargements (POD-06) ---

#[utoipa::path(
    get,
    path = "/api/podcasts/downloads",
    tag = "podcasts",
    description = "État des téléchargements : transferts en cours (progression), épisodes complets (fichier local valide) et stockage (répertoire, limites, place occupée).",
    responses((status = 200, description = "État des téléchargements", body = Object))
)]
pub(crate) async fn downloads_status(
    State(state): State<AppState>,
) -> Json<crate::sources::podcast::download::DownloadsStatus> {
    Json(state.podcasts.downloads_status().await)
}

#[utoipa::path(
    post,
    path = "/api/podcasts/episodes/{id}/download",
    tag = "podcasts",
    params(("id" = String, Path, description = "Identifiant de l'épisode")),
    description = "Télécharge un épisode (fichier temporaire validé puis renommé : un téléchargement interrompu n'est jamais un épisode disponible). Idempotent : déjà téléchargé ou en cours → started=false.",
    responses(
        (status = 200, description = "Téléchargement lancé (ou déjà fait)"),
        (status = 409, description = "Trop de téléchargements simultanés ou stockage plein")
    )
)]
pub(crate) async fn download_start(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let started = state.podcasts.download_episode(&id).await?;
    Ok(Json(serde_json::json!({
        "started": started,
        "downloads": state.podcasts.downloads_status().await,
    })))
}

#[utoipa::path(
    post,
    path = "/api/podcasts/episodes/{id}/download/cancel",
    tag = "podcasts",
    params(("id" = String, Path)),
    description = "Annule un téléchargement en cours (le fichier partiel est supprimé).",
    responses((status = 200, description = "Annulé (cancelled=false s'il n'y en avait pas)"))
)]
pub(crate) async fn download_cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Json<serde_json::Value> {
    let cancelled = state.podcasts.cancel_download(&id).await;
    Json(serde_json::json!({ "cancelled": cancelled }))
}

#[utoipa::path(
    delete,
    path = "/api/podcasts/episodes/{id}/download",
    tag = "podcasts",
    params(("id" = String, Path)),
    description = "Supprime le fichier téléchargé d'un épisode (annule le transfert s'il est en cours).",
    responses((status = 200, description = "Fichier supprimé (deleted=false s'il n'y en avait pas)"))
)]
pub(crate) async fn download_delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let deleted = state.podcasts.delete_download(&id).await?;
    Ok(Json(serde_json::json!({
        "deleted": deleted,
        "downloads": state.podcasts.downloads_status().await,
    })))
}
