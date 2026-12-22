//! Téléchargement des épisodes (POD-06) et lecture locale (POD-05 B).
//!
//! Règles de robustesse :
//! - un téléchargement partiel n'est JAMAIS un épisode disponible :
//!   les octets vont dans un fichier temporaire, renommé vers sa
//!   destination finale uniquement après validation complète (fichier
//!   non vide, taille reçue = Content-Length) ;
//! - jamais de nom de fichier issu du flux dans un chemin : le nom
//!   est l'identifiant d'épisode (notre hash) + une extension
//!   nettoyée — l'affichage, lui, utilise le titre ;
//! - seules les URL http(s) ;
//! - au plus [`MAX_CONCURRENT_DOWNLOADS`] transferts simultanés ;
//! - limites de stockage globales (Mo, nombre d'épisodes) : pour
//!   faire de la place, les fichiers des épisodes terminés sont
//!   supprimés en premier, du plus ancien téléchargement au plus
//!   récent — un fichier ne disparaît jamais parce que l'épisode a
//!   quitté le flux RSS ;
//! - la lecture choisit le fichier local selon `podcast_playback_mode`
//!   (auto / streaming d'abord / local uniquement — POD-05).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, Mutex, RwLock};

use super::models::{Episode, EpisodeView, PlaybackState};
use crate::api::ws::Event;

/// Téléchargements simultanés maximum (protection du Pi et du réseau).
pub const MAX_CONCURRENT_DOWNLOADS: usize = 2;
/// Taille maximum d'un épisode téléchargé : au-delà, c'est une erreur
/// de flux, pas un podcast.
pub const MAX_EPISODE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Événement WebSocket de progression au plus tous les 512 Kio.
const EVENT_EVERY_BYTES: u64 = 512 * 1024;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("épisode inconnu : {0}")]
    NotFound(String),
    #[error("seules les URL http(s) sont acceptées : {0}")]
    BadScheme(String),
    #[error("trop de téléchargements simultanés (maximum {MAX_CONCURRENT_DOWNLOADS})")]
    TooManyActive,
    #[error("stockage podcast plein : épisodes terminés déjà nettoyés — supprimez des épisodes ou augmentez la limite")]
    StorageFull,
    #[error("nombre maximum d'épisodes téléchargés atteint (épisodes terminés déjà nettoyés)")]
    TooManyEpisodes,
    #[error("téléchargement interrompu : {0}")]
    Transfer(String),
}

/// Un téléchargement complet, validé et renommé à sa place finale.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletedDownload {
    /// Nom du fichier, relatif au répertoire de stockage courant (le
    /// répertoire se règle en configuration).
    pub filename: String,
    pub bytes: u64,
    pub downloaded_at: DateTime<Utc>,
}

/// Téléchargements complets persistés (podcast_downloads.json).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DownloadBook {
    /// Clé : identifiant d'épisode.
    pub downloads: BTreeMap<String, CompletedDownload>,
}

/// Téléchargement en cours (jamais persisté).
#[derive(Debug)]
struct ActiveDownload {
    bytes: u64,
    total: Option<u64>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// État partagé des téléchargements : suivi des transferts en cours,
/// registre des fichiers complets, persistance et événements. Séparé
/// du gestionnaire pour que la tâche de transfert vive seule.
pub struct DownloadState {
    files: super::storage::PodcastFiles,
    http: reqwest::Client,
    events: broadcast::Sender<Event>,
    /// Registre des fichiers complets (accessible au module parent :
    /// vues de la bibliothèque, suppressions).
    pub(crate) completed: RwLock<DownloadBook>,
    active: Mutex<BTreeMap<String, ActiveDownload>>,
}

impl DownloadState {
    pub fn new(
        files: super::storage::PodcastFiles,
        http: reqwest::Client,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let completed = match super::storage::load_download_book(&files) {
            Ok(book) => book,
            Err(err) => {
                tracing::error!(error = %err, "téléchargements podcasts illisibles");
                DownloadBook::default()
            }
        };
        Self {
            files,
            http,
            events,
            completed: RwLock::new(completed),
            active: Mutex::new(BTreeMap::new()),
        }
    }

    /// Octets consommés par les fichiers complets existant encore.
    pub async fn used_bytes(&self, dir: &Path) -> u64 {
        let completed = self.completed.read().await;
        completed
            .downloads
            .values()
            .filter(|record| dir.join(&record.filename).exists())
            .map(|record| record.bytes)
            .sum()
    }

    /// Retire la entrée active d'un épisode (fin, échec, annulation).
    async fn remove_active(&self, episode_id: &str) {
        self.active.lock().await.remove(episode_id);
    }

    /// Annule un transfert en cours. Retourne false s'il n'y en a pas.
    pub async fn cancel(&self, episode_id: &str) -> bool {
        let active = self.active.lock().await;
        match active.get(episode_id) {
            Some(download) => {
                download
                    .cancelled
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Transfère un épisode vers son fichier final : tmp → validation
    /// → rename → registre. Toute erreur nettoie le tmp et ne laisse
    /// aucune trace (jamais d'épisode « à moitié disponible »).
    async fn transfer(
        self: std::sync::Arc<Self>,
        episode_id: String,
        url: String,
        dir: PathBuf,
        filename: String,
        usage_at_start: u64,
        limit_mb: u64,
    ) {
        let result = self
            .transfer_inner(&episode_id, &url, &dir, &filename, usage_at_start, limit_mb)
            .await;
        match &result {
            Ok(()) => tracing::info!(episode = %episode_id, "épisode téléchargé"),
            Err(err) => {
                tracing::warn!(episode = %episode_id, error = %err, "téléchargement échoué")
            }
        }
        // Le chemin nominal retire déjà l'entrée ; en cas d'erreur ou
        // d'annulation c'est ici qu'elle part.
        self.remove_active(&episode_id).await;
        let _ = self.events.send(Event::PodcastDownloadChanged);
    }

    async fn transfer_inner(
        &self,
        episode_id: &str,
        url: &str,
        dir: &Path,
        filename: &str,
        usage_at_start: u64,
        limit_mb: u64,
    ) -> Result<(), DownloadError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|err| DownloadError::Transfer(err.to_string()))?;
        if !response.status().is_success() {
            return Err(DownloadError::Transfer(format!(
                "le serveur a répondu {}",
                response.status()
            )));
        }
        let total = response.content_length();
        if limit_mb > 0 {
            if let Some(total) = total.filter(|total| usage_at_start + total > limit_mb * MIB) {
                tracing::warn!(
                    episode = %episode_id,
                    total,
                    usage = usage_at_start,
                    limit_mb,
                    "épisode plus grand que la place restante"
                );
                return Err(DownloadError::StorageFull);
            }
        }
        let tmp = dir.join(format!("{filename}.part-{}", std::process::id()));
        let received = match self
            .stream_to_file(episode_id, response, &tmp, total, usage_at_start, limit_mb)
            .await
        {
            Ok(received) => received,
            Err(err) => {
                // Aucune erreur ne laisse de fichier partiel : un
                // téléchargement interrompu n'est jamais un épisode
                // disponible (POD-06).
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(err);
            }
        };
        // Validation passée : mise en place définitive.
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let final_path = dir.join(filename);
        std::fs::rename(&tmp, &final_path)
            .map_err(|err| DownloadError::Transfer(err.to_string()))?;
        let mut completed = self.completed.write().await;
        completed.downloads.insert(
            episode_id.to_string(),
            CompletedDownload {
                filename: filename.to_string(),
                bytes: received,
                downloaded_at: super::models::now_utc(),
            },
        );
        if let Err(err) = super::storage::save_download_book(&self.files, &completed) {
            tracing::warn!(error = %err, "registre des téléchargements non persisté");
        }
        Ok(())
    }

    /// Écrit le corps de la réponse dans le fichier temporaire et le
    /// valide (non vide, taille = Content-Length). Retourne les octets
    /// reçus. L'appelant nettoie le temporaire en cas d'erreur.
    async fn stream_to_file(
        &self,
        episode_id: &str,
        response: reqwest::Response,
        tmp: &Path,
        total: Option<u64>,
        usage_at_start: u64,
        limit_mb: u64,
    ) -> Result<u64, DownloadError> {
        let mut file = tokio::fs::File::create(tmp)
            .await
            .map_err(|err| DownloadError::Transfer(err.to_string()))?;
        let mut received: u64 = 0;
        let mut last_event: u64 = 0;
        let mut stream = response.bytes_stream();
        loop {
            let Some(chunk) = stream.next().await else {
                break;
            };
            // Annulation demandée (ou entrée retirée) : arrêt immédiat.
            {
                let active = self.active.lock().await;
                match active.get(episode_id) {
                    Some(download)
                        if !download
                            .cancelled
                            .load(std::sync::atomic::Ordering::Relaxed) => {}
                    _ => return Err(DownloadError::Transfer("annulé".into())),
                }
            }
            let chunk = chunk.map_err(|err| DownloadError::Transfer(err.to_string()))?;
            received += chunk.len() as u64;
            if received > MAX_EPISODE_BYTES {
                return Err(DownloadError::Transfer(
                    "épisode plus grand que la taille maximum".into(),
                ));
            }
            file.write_all(&chunk)
                .await
                .map_err(|err| DownloadError::Transfer(err.to_string()))?;
            {
                let mut active = self.active.lock().await;
                if let Some(download) = active.get_mut(episode_id) {
                    download.bytes = received;
                    download.total = total;
                }
            }
            if received - last_event >= EVENT_EVERY_BYTES {
                last_event = received;
                let _ = self.events.send(Event::PodcastDownloadChanged);
            }
            if limit_mb > 0 && usage_at_start + received > limit_mb * MIB {
                return Err(DownloadError::StorageFull);
            }
        }
        file.flush()
            .await
            .map_err(|err| DownloadError::Transfer(err.to_string()))?;
        file.sync_all()
            .await
            .map_err(|err| DownloadError::Transfer(err.to_string()))?;
        if received == 0 {
            return Err(DownloadError::Transfer("fichier vide".into()));
        }
        if let Some(total) = total {
            if received != total {
                // Connexion interrompue en cours de transfert : rien ne
                // doit ressembler à un épisode disponible.
                return Err(DownloadError::Transfer(format!(
                    "connexion interrompue ({received}/{total} octets)"
                )));
            }
        }
        Ok(received)
    }
}

/// Nom de fichier local d'un épisode : son identifiant (notre hash,
/// jamais un nom fourni par le flux) + une extension nettoyée.
pub fn filename_for(episode: &Episode) -> String {
    format!("{}.{}", episode.id, extension_for(episode))
}

/// Extension nettoyée depuis l'URL, sinon le type MIME, sinon « audio »
/// (mpv détecte le format par contenu, l'extension est cosmétique).
fn extension_for(episode: &Episode) -> String {
    let from_url = episode
        .audio_url
        .split(['?', '#'])
        .next()
        .and_then(|path| path.rsplit('/').next())
        .and_then(|name| name.rsplit_once('.').map(|(_, ext)| ext))
        .map(|ext| {
            ext.chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(5)
                .collect::<String>()
        })
        .filter(|ext| !ext.is_empty());
    if let Some(ext) = from_url {
        return ext.to_lowercase();
    }
    let from_mime = match episode.mime_type.as_deref() {
        Some("audio/mpeg") | Some("audio/mp3") => Some("mp3"),
        Some("audio/mp4") | Some("audio/x-m4a") | Some("audio/aac") => Some("m4a"),
        Some("audio/ogg") => Some("ogg"),
        Some("audio/opus") => Some("opus"),
        Some("audio/wav") | Some("audio/x-wav") => Some("wav"),
        Some("audio/flac") => Some("flac"),
        _ => None,
    };
    from_mime.unwrap_or("audio").to_string()
}

/// Vues de l'état des téléchargements (API, POD-06).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ActiveDownloadView {
    pub episode_id: String,
    /// Octets reçus.
    pub bytes: u64,
    /// Taille annoncée par le serveur (inconnue possible).
    pub total: Option<u64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CompletedDownloadView {
    pub episode_id: String,
    pub filename: String,
    pub bytes: u64,
    #[schema(value_type = String)]
    pub downloaded_at: DateTime<Utc>,
    /// Épisode tel que vu par la bibliothèque (peut manquer si le flux
    /// a été supprimé — le fichier, lui, reste).
    #[schema(value_type = Object)]
    pub episode: Option<EpisodeView>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct StorageInfo {
    /// Répertoire de stockage courant.
    pub dir: String,
    pub limit_mb: u64,
    pub max_episodes: u32,
    /// Octets occupés par les fichiers complets existants.
    pub used_bytes: u64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct DownloadsStatus {
    pub active: Vec<ActiveDownloadView>,
    pub completed: Vec<CompletedDownloadView>,
    pub storage: StorageInfo,
}

/// Téléchargements sur le gestionnaire (POD-06) et lecture locale
/// (POD-05).
impl super::PodcastManager {
    /// Répertoire de stockage courant (configuration).
    pub async fn storage_dir(&self) -> PathBuf {
        let configured = self.config.read().await.podcast_storage_dir.clone();
        super::storage_dir(configured.as_deref())
    }

    /// Fichier local d'un épisode s'il est téléchargé et présent.
    pub async fn local_file(&self, episode_id: &str) -> Option<PathBuf> {
        let dir = self.storage_dir().await;
        let completed = self.downloads.completed.read().await;
        let record = completed.downloads.get(episode_id)?;
        let path = dir.join(&record.filename);
        path.exists().then_some(path)
    }

    /// Télécharge un épisode. Idempotent : déjà complet ou déjà en
    /// cours → `Ok(false)`, rien à faire.
    pub async fn download_episode(&self, episode_id: &str) -> Result<bool, DownloadError> {
        let episode = {
            let library = self.library.read().await;
            library
                .episodes
                .iter()
                .find(|episode| episode.id == episode_id)
                .cloned()
                .ok_or_else(|| DownloadError::NotFound(episode_id.to_string()))?
        };
        let scheme = episode.audio_url.split(':').next().unwrap_or_default();
        if scheme != "http" && scheme != "https" {
            return Err(DownloadError::BadScheme(episode.audio_url.clone()));
        }
        if self.local_file(episode_id).await.is_some() {
            return Ok(false);
        }
        let (limit_mb, max_episodes) = {
            let config = self.config.read().await;
            (
                config.podcast_storage_limit_mb,
                config.podcast_storage_max_episodes,
            )
        };
        self.enforce_limits(limit_mb, max_episodes).await?;
        let dir = self.storage_dir().await;
        std::fs::create_dir_all(&dir).map_err(|err| DownloadError::Transfer(err.to_string()))?;
        let filename = filename_for(&episode);
        {
            let mut active = self.downloads.active.lock().await;
            if active.contains_key(episode_id) {
                return Ok(false);
            }
            if active.len() >= MAX_CONCURRENT_DOWNLOADS {
                return Err(DownloadError::TooManyActive);
            }
            active.insert(
                episode_id.to_string(),
                ActiveDownload {
                    bytes: 0,
                    total: None,
                    cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                },
            );
        }
        let usage_at_start = self.downloads.used_bytes(&dir).await;
        let state = std::sync::Arc::clone(&self.downloads);
        let episode_id = episode_id.to_string();
        let url = episode.audio_url.clone();
        tokio::spawn(async move {
            state
                .transfer(episode_id, url, dir, filename, usage_at_start, limit_mb)
                .await;
        });
        let _ = self.events.send(Event::PodcastDownloadChanged);
        Ok(true)
    }

    /// Annule un téléchargement en cours (le fichier partiel est
    /// nettoyé par la tâche). Retourne false s'il n'y en a pas.
    pub async fn cancel_download(&self, episode_id: &str) -> bool {
        let cancelled = self.downloads.cancel(episode_id).await;
        if cancelled {
            let _ = self.events.send(Event::PodcastDownloadChanged);
        }
        cancelled
    }

    /// Supprime le fichier téléchargé d'un épisode (annule le transfert
    /// s'il est en cours). `Ok(false)` : rien à supprimer.
    pub async fn delete_download(&self, episode_id: &str) -> Result<bool, DownloadError> {
        let was_active = self.cancel_download(episode_id).await;
        let dir = self.storage_dir().await;
        let mut completed = self.downloads.completed.write().await;
        if let Some(record) = completed.downloads.remove(episode_id) {
            let _ = std::fs::remove_file(dir.join(&record.filename));
            if let Err(err) = super::storage::save_download_book(&self.files, &completed) {
                tracing::warn!(error = %err, "suppression non persistée");
            }
            drop(completed);
            let _ = self.events.send(Event::PodcastDownloadChanged);
            return Ok(true);
        }
        Ok(was_active)
    }

    /// Supprime tous les fichiers téléchargés d'abonnements retirés.
    pub(crate) async fn delete_podcast_downloads(&self, episode_ids: &[String]) {
        for episode_id in episode_ids {
            let _ = self.delete_download(episode_id).await;
        }
    }

    /// État des téléchargements : en cours, complets, stockage.
    pub async fn downloads_status(&self) -> DownloadsStatus {
        let dir = self.storage_dir().await;
        let (limit_mb, max_episodes) = {
            let config = self.config.read().await;
            (
                config.podcast_storage_limit_mb,
                config.podcast_storage_max_episodes,
            )
        };
        let active = {
            let active = self.downloads.active.lock().await;
            active
                .iter()
                .map(|(episode_id, download)| ActiveDownloadView {
                    episode_id: episode_id.clone(),
                    bytes: download.bytes,
                    total: download.total,
                })
                .collect::<Vec<_>>()
        };
        let mut completed = Vec::new();
        {
            let completed_book = self.downloads.completed.read().await;
            for (episode_id, record) in &completed_book.downloads {
                completed.push(CompletedDownloadView {
                    episode_id: episode_id.clone(),
                    filename: record.filename.clone(),
                    bytes: record.bytes,
                    downloaded_at: record.downloaded_at,
                    episode: self.episode_view(episode_id).await,
                });
            }
        }
        DownloadsStatus {
            active,
            completed,
            storage: StorageInfo {
                dir: dir.to_string_lossy().into_owned(),
                limit_mb,
                max_episodes,
                used_bytes: self.downloads.used_bytes(&dir).await,
            },
        }
    }

    /// Limite de stockage atteinte : supprime les fichiers des épisodes
    /// **terminés**, du téléchargement le plus ancien au plus récent,
    /// ainsi que les enregistrements orphelins (répertoire déplacé).
    /// Les fichiers d'épisodes non terminés ne sont jamais touchés.
    /// Retourne le nombre de fichiers supprimés.
    pub(crate) async fn cleanup_finished(&self, dir: &Path) -> usize {
        let progress = self.progress.read().await;
        let mut completed = self.downloads.completed.write().await;
        let mut victims: Vec<(String, super::download::CompletedDownload)> = completed
            .downloads
            .iter()
            .filter(|(episode_id, record)| {
                let path = dir.join(&record.filename);
                !path.exists()
                    || matches!(
                        progress.episodes.get(*episode_id).map(|p| p.state),
                        Some(PlaybackState::Finished)
                    )
            })
            .map(|(episode_id, record)| (episode_id.clone(), record.clone()))
            .collect();
        victims.sort_by_key(|(_, record)| record.downloaded_at);
        let mut removed = 0;
        for (episode_id, record) in victims {
            let _ = std::fs::remove_file(dir.join(&record.filename));
            completed.downloads.remove(&episode_id);
            removed += 1;
        }
        if removed > 0 {
            if let Err(err) = super::storage::save_download_book(&self.files, &completed) {
                tracing::warn!(error = %err, "nettoyage non persisté");
            }
            tracing::info!(removed, "téléchargements nettoyés (terminés / orphelins)");
            let _ = self.events.send(Event::PodcastDownloadChanged);
        }
        removed
    }

    /// Applique les limites avant un nouveau téléchargement : nettoyage
    /// des épisodes terminés si besoin, refus explicite sinon.
    async fn enforce_limits(&self, limit_mb: u64, max_episodes: u32) -> Result<(), DownloadError> {
        if limit_mb == 0 && max_episodes == 0 {
            return Ok(());
        }
        let dir = self.storage_dir().await;
        let over = |usage: u64, count: usize| {
            (limit_mb > 0 && usage >= limit_mb * MIB)
                || (max_episodes > 0 && count >= max_episodes as usize)
        };
        let mut usage = self.downloads.used_bytes(&dir).await;
        let mut count = {
            let completed = self.downloads.completed.read().await;
            completed
                .downloads
                .values()
                .filter(|record| dir.join(&record.filename).exists())
                .count()
        };
        if over(usage, count) {
            self.cleanup_finished(&dir).await;
            usage = self.downloads.used_bytes(&dir).await;
            count = {
                let completed = self.downloads.completed.read().await;
                completed
                    .downloads
                    .values()
                    .filter(|record| dir.join(&record.filename).exists())
                    .count()
            };
        }
        if limit_mb > 0 && usage >= limit_mb * MIB {
            return Err(DownloadError::StorageFull);
        }
        if max_episodes > 0 && count >= max_episodes as usize {
            return Err(DownloadError::TooManyEpisodes);
        }
        Ok(())
    }

    /// Source à lire pour un épisode selon la préférence (POD-05) :
    /// fichier local s'il existe et que le mode l'autorise, sinon
    /// l'URL distante. `LocalOnly` sans fichier : erreur claire.
    pub(crate) async fn resolve_source(
        &self,
        episode: &Episode,
        preference: super::models::PlaybackPreference,
    ) -> Result<String, super::PodcastError> {
        let local = self.local_file(&episode.id).await;
        match preference {
            super::models::PlaybackPreference::Auto => Ok(local
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| episode.audio_url.clone())),
            super::models::PlaybackPreference::StreamingFirst => Ok(episode.audio_url.clone()),
            super::models::PlaybackPreference::LocalOnly => local
                .map(|path| path.to_string_lossy().into_owned())
                .ok_or_else(|| {
                    super::PodcastError::Playback(format!(
                        "épisode non téléchargé ({}) — téléchargez-le ou repassez en mode streaming",
                        episode.title
                    ))
                }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Comportement d'un serveur HTTP de test.
    enum Served {
        /// Corps complet (200, Content-Length exact).
        Full(Vec<u8>),
        /// Content-Length complet mais connexion coupée à mi-corps
        /// (test d'interruption réseau).
        Truncated(Vec<u8>),
        /// Corps servi par petits morceaux lents (test d'annulation).
        Slow(Vec<u8>),
    }

    /// Serveur HTTP minimal sur un port libre : une réponse par
    /// connexion, comportement `Served`. Le Content-Length annoncé
    /// est toujours la taille complète du corps.
    async fn serve(served: Served) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("adresse");
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (body, truncated, slow) = match &served {
                    Served::Full(body) => (body.clone(), false, false),
                    Served::Truncated(body) => (body.clone(), true, false),
                    Served::Slow(body) => (body.clone(), false, true),
                };
                tokio::spawn(async move {
                    // En-têtes de la requête (GET sans corps).
                    let mut request = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !request.ends_with(b"\r\n\r\n") {
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        request.extend_from_slice(&buf[..n]);
                    }
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    if socket.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    if truncated {
                        // La moitié du corps, puis la connexion se ferme :
                        // le Content-Length annoncé ne sera jamais atteint.
                        let _ = socket.write_all(&body[..body.len() / 2]).await;
                        return;
                    }
                    if slow {
                        for chunk in body.chunks(16 * 1024) {
                            if socket.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                        return;
                    }
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        format!("http://{addr}/episode.mp3")
    }

    /// Gestionnaire de test avec répertoire de stockage isolé (jamais
    /// le HOME réel).
    fn manager_in(
        tag: &str,
    ) -> (
        std::sync::Arc<super::super::PodcastManager>,
        PathBuf,
        PathBuf,
    ) {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let instance = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "piondes-podcast-download-{}-{tag}-{instance}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = dir.join("config");
        let storage = dir.join("audio");
        std::fs::create_dir_all(&config_dir).expect("répertoire config");
        let mut config = crate::api::tests::test_config();
        config.podcast_storage_dir = Some(storage.to_string_lossy().into_owned());
        let (events, _rx) = tokio::sync::broadcast::channel(16);
        let manager = std::sync::Arc::new(super::super::PodcastManager::new(
            std::sync::Arc::new(RwLock::new(config)),
            config_dir.join("config.toml"),
            events,
        ));
        (manager, config_dir, storage)
    }

    /// Abonne un podcast dont les épisodes pointent vers `urls`.
    async fn podcast_with_urls(
        manager: &super::super::PodcastManager,
        urls: &[&str],
    ) -> (String, Vec<String>) {
        let items: String = urls
            .iter()
            .enumerate()
            .map(|(index, url)| {
                format!(
                    "<item><guid>e{index}</guid><title>Épisode {index}</title>\
                     <enclosure url=\"{url}\" type=\"audio/mpeg\"/></item>"
                )
            })
            .collect();
        let xml =
            format!(r#"<rss version="2.0"><channel><title>Dl</title>{items}</channel></rss>"#);
        let parsed = super::super::feed::parse_feed(&xml).expect("flux");
        let summary = manager
            .add_from_parsed("https://example.test/dl.xml", parsed)
            .await
            .expect("abonnement");
        let episodes = manager
            .episodes(&summary.podcast.id)
            .await
            .expect("épisodes");
        let ids = episodes.into_iter().map(|view| view.episode.id).collect();
        (summary.podcast.id, ids)
    }

    /// Attend que la condition (asynchrone) devienne vraie (échoue
    /// après le délai).
    async fn until<F, Fut>(deadline_ms: u64, mut check: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(deadline_ms);
        loop {
            if check().await {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "condition non atteinte en {deadline_ms} ms"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    fn kib(n: u64) -> Vec<u8> {
        vec![0x11u8; (n * 1024) as usize]
    }

    #[tokio::test]
    async fn download_completes_and_episode_is_available() {
        let (manager, _config_dir, storage) = manager_in("complete");
        let body = kib(64);
        let url = serve(Served::Full(body.clone())).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url]).await;
        let episode_id = &ids[0];
        assert!(
            !manager
                .episode_view(episode_id)
                .await
                .expect("épisode")
                .downloaded
        );
        assert!(manager
            .download_episode(episode_id)
            .await
            .expect("démarrage"));
        until(10_000, || async {
            manager.local_file(episode_id).await.is_some()
        })
        .await;
        // Idempotent : déjà complet → rien à faire.
        assert!(!manager
            .download_episode(episode_id)
            .await
            .expect("déjà téléchargé"));
        let file = manager.local_file(episode_id).await.expect("fichier local");
        assert_eq!(std::fs::read(&file).expect("contenu").len(), body.len());
        // Le nom vient de notre identifiant, pas du flux.
        assert!(
            file.file_name()
                .expect("nom")
                .to_string_lossy()
                .starts_with(episode_id),
            "nom de fichier : {:?}",
            file
        );
        assert!(
            file.to_string_lossy().contains(".mp3"),
            "extension URL : {file:?}"
        );
        assert!(
            manager
                .episode_view(episode_id)
                .await
                .expect("épisode")
                .downloaded
        );
        let status = manager.downloads_status().await;
        assert_eq!(status.completed.len(), 1);
        assert_eq!(status.completed[0].bytes, body.len() as u64);
        assert_eq!(status.storage.used_bytes, body.len() as u64);
        assert!(status.storage.dir.contains("audio"));

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn interrupted_download_is_never_available() {
        // Connexion coupée à mi-corps : aucun fichier, aucun registre,
        // l'épisode n'est PAS téléchargé.
        let (manager, _config_dir, storage) = manager_in("interrupted");
        let url = serve(Served::Truncated(kib(64))).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url]).await;
        let episode_id = &ids[0];
        assert!(manager
            .download_episode(episode_id)
            .await
            .expect("démarrage"));
        until(10_000, || async {
            manager.downloads_status().await.active.is_empty()
        })
        .await;
        assert!(manager.local_file(episode_id).await.is_none());
        let status = manager.downloads_status().await;
        assert!(status.completed.is_empty(), "aucun registre après échec");
        // Aucun fichier partiel ne traîne.
        let leftovers: Vec<String> = std::fs::read_dir(&storage)
            .expect("répertoire de stockage")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.is_empty(),
            "le répertoire doit être vide : {leftovers:?}"
        );

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn cancel_stops_download_and_cleans_up() {
        let (manager, _config_dir, storage) = manager_in("cancel");
        let url = serve(Served::Slow(kib(512))).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url]).await;
        let episode_id = &ids[0];
        assert!(manager
            .download_episode(episode_id)
            .await
            .expect("démarrage"));
        // Attend que des octets soient reçus, puis annule.
        until(10_000, || async {
            manager
                .downloads_status()
                .await
                .active
                .iter()
                .any(|download| download.bytes > 0)
        })
        .await;
        assert!(manager.cancel_download(episode_id).await);
        until(10_000, || async {
            manager.downloads_status().await.active.is_empty()
        })
        .await;
        // La tâche a rendu la main : plus rien à annuler.
        assert!(!manager.cancel_download(episode_id).await);
        assert!(manager.local_file(episode_id).await.is_none());
        let entries: Vec<_> = std::fs::read_dir(&storage)
            .expect("répertoire de stockage")
            .filter_map(|entry| entry.ok())
            .collect();
        assert!(entries.is_empty(), "aucun fichier après annulation");

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn too_many_concurrent_downloads() {
        let (manager, _config_dir, storage) = manager_in("concurrent");
        let url1 = serve(Served::Slow(kib(512))).await;
        let url2 = serve(Served::Slow(kib(512))).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url1, &url2, &url1]).await;
        assert!(manager.download_episode(&ids[0]).await.expect("premier"));
        assert!(manager.download_episode(&ids[1]).await.expect("deuxième"));
        // Le troisième est refusé : maximum deux transferts simultanés.
        let err = manager.download_episode(&ids[2]).await.expect_err("refus");
        assert!(matches!(err, DownloadError::TooManyActive), "{err}");
        // Nettoyage.
        assert!(manager.cancel_download(&ids[0]).await);
        assert!(manager.cancel_download(&ids[1]).await);
        until(10_000, || async {
            manager.downloads_status().await.active.is_empty()
        })
        .await;

        let _ = std::fs::remove_dir_all(&storage);
    }

    /// Insère un téléchargement complet « à la main » : fichier + registre
    /// (simulation d'un épisode déjà téléchargé).
    async fn seed_download(
        manager: &super::super::PodcastManager,
        storage: &Path,
        episode_id: &str,
        bytes: u64,
    ) {
        std::fs::create_dir_all(storage).expect("répertoire");
        let filename = format!("{episode_id}.mp3");
        std::fs::write(storage.join(&filename), vec![0u8; bytes as usize]).expect("fichier");
        let mut completed = manager.downloads.completed.write().await;
        completed.downloads.insert(
            episode_id.to_string(),
            CompletedDownload {
                filename,
                bytes,
                downloaded_at: super::super::models::now_utc(),
            },
        );
    }

    #[tokio::test]
    async fn storage_limit_cleans_finished_episodes_first() {
        // Usage > limite : le fichier de l'épisode terminé part, celui
        // en cours reste, le nouveau téléchargement passe.
        let (manager, _config_dir, storage) = manager_in("limit");
        let body = kib(100);
        let url = serve(Served::Full(body.clone())).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url, &url, &url]).await;
        seed_download(&manager, &storage, &ids[0], 700 * 1024).await;
        seed_download(&manager, &storage, &ids[1], 700 * 1024).await;
        manager
            .mutate_progress(&ids[0], |progress| {
                progress.state = PlaybackState::Finished;
            })
            .await;
        manager
            .mutate_progress(&ids[1], |progress| {
                progress.state = PlaybackState::InProgress;
            })
            .await;
        manager.config.write().await.podcast_storage_limit_mb = 1; // 1 Mio
        assert!(manager
            .download_episode(&ids[2])
            .await
            .expect("après nettoyage"));
        until(10_000, || async {
            manager.local_file(&ids[2]).await.is_some()
        })
        .await;
        assert!(
            manager.local_file(&ids[0]).await.is_none(),
            "l'épisode terminé est nettoyé"
        );
        assert!(
            manager.local_file(&ids[1]).await.is_some(),
            "l'épisode en cours est conservé"
        );
        assert_eq!(
            manager.downloads_status().await.storage.used_bytes,
            700 * 1024 + body.len() as u64
        );

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn max_episodes_refuses_when_nothing_cleanable() {
        // Limite d'épisodes atteinte, mais l'épisode existant n'est pas
        // terminé : refus explicite, rien n'est supprimé.
        let (manager, _config_dir, storage) = manager_in("max");
        let url = serve(Served::Full(kib(32))).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url, &url]).await;
        seed_download(&manager, &storage, &ids[0], 32 * 1024).await;
        manager.config.write().await.podcast_storage_max_episodes = 1;
        let err = manager.download_episode(&ids[1]).await.expect_err("refus");
        assert!(matches!(err, DownloadError::TooManyEpisodes), "{err}");
        assert!(manager.local_file(&ids[0]).await.is_some(), "rien supprimé");
        assert!(manager.local_file(&ids[1]).await.is_none());

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn auto_download_fetches_new_episodes() {
        // Flux `auto_download` : l'actualisation qui apporte un nouvel
        // épisode le télécharge automatiquement.
        let (manager, _config_dir, storage) = manager_in("auto");
        let body = kib(32);
        let url = serve(Served::Full(body)).await;
        let (podcast_id, ids) = podcast_with_urls(&manager, &["https://a/1.mp3"]).await;
        manager
            .update_settings(
                &podcast_id,
                super::super::PodcastPatch {
                    auto_download: Some(true),
                    ..Default::default()
                },
            )
            .await
            .expect("auto_download");
        // Actualisation : le nouvel épisode pointe vers le serveur local.
        let xml = format!(
            r#"<rss version="2.0"><channel><title>Dl</title>
            <item><guid>e0</guid><title>Épisode 0</title>
              <enclosure url="https://a/1.mp3" type="audio/mpeg"/></item>
            <item><guid>e1</guid><title>Épisode 1</title>
              <enclosure url="{url}" type="audio/mpeg"/></item>
            </channel></rss>"#
        );
        let parsed = super::super::feed::parse_feed(&xml).expect("flux");
        let new_count = manager
            .upsert_episodes(&podcast_id, parsed)
            .await
            .expect("upsert");
        assert_eq!(new_count, 1);
        assert_eq!(ids.len(), 1);
        let new_id = {
            let episodes = manager.episodes(&podcast_id).await.expect("épisodes");
            episodes
                .iter()
                .map(|view| view.episode.id.clone())
                .find(|id| id != &ids[0])
                .expect("nouvel épisode")
        };
        until(10_000, || async {
            manager.local_file(&new_id).await.is_some()
        })
        .await;

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn resolve_source_follows_playback_mode() {
        let (manager, _config_dir, storage) = manager_in("resolve");
        let url = serve(Served::Full(kib(32))).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url]).await;
        let episode = {
            let library = manager.library.read().await;
            library
                .episodes
                .iter()
                .find(|episode| episode.id == ids[0])
                .cloned()
                .expect("épisode")
        };
        use super::super::models::PlaybackPreference;
        // Sans fichier local : auto et streaming → URL, local seul → erreur.
        let source = manager
            .resolve_source(&episode, PlaybackPreference::Auto)
            .await
            .expect("auto");
        assert_eq!(source, episode.audio_url);
        let source = manager
            .resolve_source(&episode, PlaybackPreference::StreamingFirst)
            .await
            .expect("streaming");
        assert_eq!(source, episode.audio_url);
        assert!(manager
            .resolve_source(&episode, PlaybackPreference::LocalOnly)
            .await
            .is_err());
        // Avec fichier local : auto et local seul → fichier, streaming → URL.
        seed_download(&manager, &storage, &episode.id, 32 * 1024).await;
        let source = manager
            .resolve_source(&episode, PlaybackPreference::Auto)
            .await
            .expect("auto local");
        assert!(source.starts_with(storage.to_str().expect("utf8")));
        let source = manager
            .resolve_source(&episode, PlaybackPreference::LocalOnly)
            .await
            .expect("local");
        assert!(source.starts_with(storage.to_str().expect("utf8")));
        let source = manager
            .resolve_source(&episode, PlaybackPreference::StreamingFirst)
            .await
            .expect("streaming prioritaire");
        assert_eq!(source, episode.audio_url);

        let _ = std::fs::remove_dir_all(&storage);
    }

    #[tokio::test]
    async fn delete_removes_file_and_record() {
        let (manager, _config_dir, storage) = manager_in("delete");
        let url = serve(Served::Full(kib(16))).await;
        let (_, ids) = podcast_with_urls(&manager, &[&url]).await;
        assert!(manager.download_episode(&ids[0]).await.expect("démarrage"));
        until(10_000, || async {
            manager.local_file(&ids[0]).await.is_some()
        })
        .await;
        assert!(manager.delete_download(&ids[0]).await.expect("suppression"));
        assert!(manager.local_file(&ids[0]).await.is_none());
        assert!(!manager
            .delete_download(&ids[0])
            .await
            .expect("rien à supprimer"));
        assert!(!manager
            .delete_download("inconnu")
            .await
            .expect("épisode inconnu : rien à supprimer"));
        assert!(manager.downloads_status().await.completed.is_empty());

        let _ = std::fs::remove_dir_all(&storage);
    }
}
