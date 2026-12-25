//! Routes REST de la source Spotify (Soloist).

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

use super::{ws::Event, ApiError, AppState};
use crate::sources::spotify::{InstallError, InstallReport, SpotifyError, SpotifyState};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/spotify",
            get(spotify_status).post(spotify_start).delete(spotify_stop),
        )
        .route("/api/spotify/play", post(spotify_play))
        .route("/api/spotify/pause", post(spotify_pause))
        .route("/api/spotify/next", post(spotify_next))
        .route("/api/spotify/prev", post(spotify_prev))
        .route("/api/spotify/seek", post(spotify_seek))
        .route("/api/spotify/volume", post(spotify_volume))
        .route("/api/spotify/shuffle", post(spotify_shuffle))
        .route("/api/spotify/repeat", post(spotify_repeat))
        .route("/api/spotify/activate", post(spotify_activate))
        .route("/api/spotify/soloist/install", post(soloist_install))
}

#[utoipa::path(
    get,
    path = "/api/spotify",
    tag = "spotify",
    responses((status = 200, description = "État de Soloist (running, morceau en cours, volume…)", body = Object))
)]
pub(crate) async fn spotify_status(State(state): State<AppState>) -> Json<SpotifyState> {
    Json(state.spotify.status().await)
}

#[utoipa::path(
    post,
    path = "/api/spotify",
    tag = "spotify",
    description = "Démarre Soloist s'il est configuré (nom d'appareil, chemins…).",
    responses(
        (status = 200, description = "Soloist démarré", body = Object),
        (status = 503, description = "Soloist introuvable ou non configuré")
    )
)]
pub(crate) async fn spotify_start(
    State(state): State<AppState>,
) -> Result<Json<SpotifyState>, ApiError> {
    let result =
        super::play_source(&state, crate::sources::coordinator::SourceOp::SpotifyStart).await?;
    match result {
        crate::sources::coordinator::SourceResult::Spotify(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

#[utoipa::path(
    delete,
    path = "/api/spotify",
    tag = "spotify",
    responses((status = 200, description = "Soloist arrêté", body = Object))
)]
pub(crate) async fn spotify_stop(State(state): State<AppState>) -> Json<SpotifyState> {
    // Arrêt local (pas d'exclusivité), mais sérialisé par le coordinateur.
    match state
        .coordinator
        .transition(crate::sources::coordinator::SourceOp::Stop(
            crate::sources::SourceKind::Spotify,
        ))
        .await
    {
        Ok((_, crate::sources::coordinator::SourceResult::Spotify(status))) => Json(status),
        _ => Json(state.spotify.stop().await),
    }
}

/// Reprise de lecture ou démarrage d'un URI Spotify (morceau, album, playlist).
#[utoipa::path(
    post,
    path = "/api/spotify/play",
    tag = "spotify",
    request_body = SpotifyPlayRequest,
    description = "Reprise/lecture (Spotify Connect). Les autres sources sont coupées.",
    responses(
        (status = 200, description = "État Soloist", body = Object),
        (status = 503, description = "Soloist non démarré")
    )
)]
pub(crate) async fn spotify_play(
    State(state): State<AppState>,
    Json(request): Json<SpotifyPlayRequest>,
) -> Result<Json<SpotifyState>, ApiError> {
    let result = super::play_source(
        &state,
        crate::sources::coordinator::SourceOp::SpotifyPlay { uri: request.uri },
    )
    .await?;
    match result {
        crate::sources::coordinator::SourceResult::Spotify(status) => Ok(Json(status)),
        _ => Err(ApiError::Unavailable(
            "réponse inattendue du coordinateur de sources".to_string(),
        )),
    }
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SpotifyPlayRequest {
    pub uri: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/spotify/pause",
    tag = "spotify",
    responses((status = 200, description = "Lecture en pause", body = Object))
)]
pub(crate) async fn spotify_pause(
    State(state): State<AppState>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(state.spotify.command("pause", None).await?))
}

#[utoipa::path(
    post,
    path = "/api/spotify/next",
    tag = "spotify",
    responses((status = 200, description = "Piste suivante", body = Object))
)]
pub(crate) async fn spotify_next(
    State(state): State<AppState>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(state.spotify.command("skip_next", None).await?))
}

#[utoipa::path(
    post,
    path = "/api/spotify/prev",
    tag = "spotify",
    responses((status = 200, description = "Piste précédente", body = Object))
)]
pub(crate) async fn spotify_prev(
    State(state): State<AppState>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(state.spotify.command("skip_prev", None).await?))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SpotifySeekRequest {
    pub position_ms: u64,
}

#[utoipa::path(
    post,
    path = "/api/spotify/seek",
    tag = "spotify",
    request_body = SpotifySeekRequest,
    responses((status = 200, description = "Position demandée", body = Object))
)]
pub(crate) async fn spotify_seek(
    State(state): State<AppState>,
    Json(request): Json<SpotifySeekRequest>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(
        state
            .spotify
            .command(
                "seek",
                Some(serde_json::json!({ "position_ms": request.position_ms })),
            )
            .await?,
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SpotifyVolumeRequest {
    pub volume: u8,
}

#[utoipa::path(
    post,
    path = "/api/spotify/volume",
    tag = "spotify",
    request_body = SpotifyVolumeRequest,
    responses((status = 200, description = "Volume Soloist appliqué", body = Object))
)]
pub(crate) async fn spotify_volume(
    State(state): State<AppState>,
    Json(request): Json<SpotifyVolumeRequest>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(
        state
            .spotify
            .command(
                "set_volume",
                Some(serde_json::json!({ "volume": request.volume })),
            )
            .await?,
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SpotifyShuffleRequest {
    pub enabled: bool,
}

#[utoipa::path(
    post,
    path = "/api/spotify/shuffle",
    tag = "spotify",
    request_body = SpotifyShuffleRequest,
    responses((status = 200, description = "Lecture aléatoire activée/désactivée", body = Object))
)]
pub(crate) async fn spotify_shuffle(
    State(state): State<AppState>,
    Json(request): Json<SpotifyShuffleRequest>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(
        state
            .spotify
            .command(
                "set_shuffle",
                Some(serde_json::json!({ "enabled": request.enabled })),
            )
            .await?,
    ))
}

/// Mode de répétition : off, context ou track (mappe sur les deux commandes
/// Soloist set_repeat_context / set_repeat_track, cf. sa documentation).
#[derive(Deserialize, utoipa::ToSchema)]
pub struct SpotifyRepeatRequest {
    pub mode: String,
}

#[utoipa::path(
    post,
    path = "/api/spotify/repeat",
    tag = "spotify",
    request_body = SpotifyRepeatRequest,
    responses((status = 200, description = "Mode de répétition appliqué", body = Object))
)]
pub(crate) async fn spotify_repeat(
    State(state): State<AppState>,
    Json(request): Json<SpotifyRepeatRequest>,
) -> Result<Json<SpotifyState>, ApiError> {
    if !matches!(request.mode.as_str(), "off" | "context" | "track") {
        return Err(ApiError::Invalid(String::from(
            "mode de répétition invalide : off, context ou track",
        )));
    }
    let (context, track) = match request.mode.as_str() {
        "off" => (false, false),
        "context" => (true, false),
        _ => (false, true),
    };
    state
        .spotify
        .command(
            "set_repeat_track",
            Some(serde_json::json!({ "enabled": track })),
        )
        .await?;
    Ok(Json(
        state
            .spotify
            .command(
                "set_repeat_context",
                Some(serde_json::json!({ "enabled": context })),
            )
            .await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/spotify/activate",
    tag = "spotify",
    description = "Transfère la lecture Spotify Connect vers cet appareil.",
    responses((status = 200, description = "Appareil activé", body = Object))
)]
pub(crate) async fn spotify_activate(
    State(state): State<AppState>,
) -> Result<Json<SpotifyState>, ApiError> {
    Ok(Json(state.spotify.command("activate", None).await?))
}

/// Télécharge Soloist depuis le CDN officiel de Spotify (sans root,
/// vers `~/.local/bin/soloist`), met à jour `soloist_path` dans la
/// configuration, puis démarre Soloist si la clé d'API est configurée.
/// Les builds Soloist expirent 90 jours après leur construction : ce
/// point d'entrée sert aussi au re-téléchargement depuis l'UI.
#[utoipa::path(
    post,
    path = "/api/spotify/soloist/install",
    tag = "spotify",
    description = "Télécharge Soloist depuis le CDN officiel de Spotify (sans root, vers ~/.local/bin/soloist), met à jour soloist_path dans la configuration, puis démarre Soloist si la clé d'API est configurée.",
    responses(
        (status = 200, description = "Soloist installé", body = InstallReport),
        (status = 400, description = "Architecture non supportée"),
        (status = 503, description = "Téléchargement échoué")
    )
)]
pub(crate) async fn soloist_install(
    State(state): State<AppState>,
) -> Result<Json<InstallReport>, ApiError> {
    let http = crate::sources::podcast::feed::http_client();
    let path = crate::sources::spotify::install::install(&http).await?;

    // Le chemin d'installation (sans root) remplace l'ancien : la
    // configuration doit suivre et persister.
    {
        let mut config = state.config.write().await;
        config.soloist_path = path.display().to_string();
        if let Err(err) = config.save(&state.config_path) {
            return Err(ApiError::Persist(err.to_string()));
        }
    }

    // Démarrage automatique seulement si Soloist est configuré : sans
    // clé d'API il resterait « non connecté », l'utilisateur lance
    // quand il veut depuis la page.
    if state.config.read().await.soloist_api_key.is_some() {
        let _ = state.spotify.start().await;
    }

    let _ = state.events.send(Event::ConfigChanged);
    let _ = state.events.send(Event::SourceChanged);

    let report = InstallReport {
        path: path.display().to_string(),
        version: crate::sources::spotify::install::version_of(&path).await,
    };
    Ok(Json(report))
}

impl From<InstallError> for ApiError {
    fn from(err: InstallError) -> Self {
        match &err {
            InstallError::UnsupportedArch(_) => ApiError::Invalid(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

impl From<SpotifyError> for ApiError {
    fn from(err: SpotifyError) -> Self {
        match &err {
            SpotifyError::NotRunning => ApiError::Conflict(err.to_string()),
            SpotifyError::CommandRejected(_) => ApiError::Invalid(err.to_string()),
            _ => ApiError::Unavailable(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::api::tests::OneShotExt;

    #[tokio::test]
    async fn spotify_status_reports_stopped() {
        let state = crate::api::tests::test_state();
        let response = crate::api::router(state).oneshot_get("/api/spotify").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["running"], false);
        assert_eq!(status["logged_in"], false);
    }

    #[tokio::test]
    async fn spotify_start_without_binary_returns_503() {
        let state = crate::api::tests::test_state();
        let response = crate::api::router(state)
            .oneshot_post_json("/api/spotify", &serde_json::json!({}))
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn spotify_command_without_process_returns_409() {
        let state = crate::api::tests::test_state();
        let response = crate::api::router(state)
            .oneshot_post_json("/api/spotify/pause", &serde_json::json!({}))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn spotify_repeat_rejects_unknown_mode() {
        let state = crate::api::tests::test_state();
        let response = crate::api::router(state)
            .oneshot_post_json(
                "/api/spotify/repeat",
                &serde_json::json!({ "mode": "nonsense" }),
            )
            .await;
        // Le mode est validé avant même de contacter Soloist.
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn config_masks_soloist_api_key() {
        let state = crate::api::tests::test_state();
        {
            let mut config = state.config.write().await;
            config.soloist_api_key = Some(String::from("cle-secrete"));
        }
        let response = crate::api::router(state.clone())
            .oneshot_get("/api/config")
            .await;
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let config: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(config["soloist_api_key"], "***masqué***");

        // Renvoyer le masque préserve la clé ; GET la masque toujours.
        let masked: crate::config::Config = serde_json::from_value(config).expect("config valide");
        let response = crate::api::router(state.clone())
            .oneshot_put_json("/api/config", &masked)
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            state.config.read().await.soloist_api_key.as_deref(),
            Some("cle-secrete")
        );
    }
}
