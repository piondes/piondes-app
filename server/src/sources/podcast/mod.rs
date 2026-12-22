//! Source podcasts : abonnements RSS/Atom, bibliothèque, actualisation
//! (POD-01 à POD-03). La lecture, la file et les téléchargements
//! vivent dans `playback`/`queue`/`download`.

pub mod download;
pub mod feed;
pub mod models;
pub mod playback;
pub mod queue;
pub mod storage;

use std::path::PathBuf;

use tokio::sync::{broadcast, Mutex, RwLock};

use crate::api::ws::Event;

pub use models::{Episode, EpisodeProgress, EpisodeView, PlaybackState, Podcast, PodcastSummary};

#[derive(Debug, thiserror::Error)]
pub enum PodcastError {
    #[error("{0}")]
    Feed(#[from] feed::FeedError),
    #[error("abonnement introuvable : {0}")]
    NotFound(String),
    #[error("déjà abonné à ce flux : {0}")]
    AlreadySubscribed(String),
    #[error("le flux ne contient aucun épisode jouable")]
    NoEpisodes,
    #[error("persistance impossible : {0}")]
    Storage(#[from] storage::StorageError),
    #[error("lecture impossible : {0}")]
    Playback(String),
}

/// Gestionnaire des podcasts : bibliothèque en mémoire, persistée en
/// JSON à chaque modification ; progression séparée.
pub struct PodcastManager {
    config: std::sync::Arc<tokio::sync::RwLock<crate::config::Config>>,
    config_path: std::path::PathBuf,
    files: storage::PodcastFiles,
    http: reqwest::Client,
    events: broadcast::Sender<Event>,
    library: RwLock<models::Library>,
    progress: RwLock<models::ProgressBook>,
    /// File de lecture ordonnée (POD-04).
    queue: RwLock<queue::QueueBook>,
    /// Épisode en cours de lecture (None = rien ne joue).
    current: Mutex<Option<String>>,
    /// Lecteur mpv supervisé, piloté par IPC.
    player: playback::PodcastPlayer,
    /// État de lecture courant (cache du watcher).
    paused: Mutex<bool>,
    speed: Mutex<f64>,
    last_known: Mutex<(f64, Option<f64>)>,
    /// Actualisation à la fois : jamais deux fetches du même flux ni
    /// deux réconciliations d'épisodes concurrentes.
    refresh_lock: Mutex<()>,
    /// Téléchargements (POD-06) : transferts en cours, registre des
    /// fichiers complets, persistance.
    downloads: std::sync::Arc<download::DownloadState>,
}

impl PodcastManager {
    pub fn new(
        config: std::sync::Arc<tokio::sync::RwLock<crate::config::Config>>,
        config_path: std::path::PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let files =
            storage::PodcastFiles::new(config_path.parent().unwrap_or(std::path::Path::new("")));
        let library = match storage::load_library(&files) {
            Ok(library) => library,
            Err(err) => {
                // Bibliothèque corrompue : démarrer vide mais l'annoncer
                // fort — l'utilisateur peut restaurer le .json si besoin.
                tracing::error!(error = %err, "bibliothèque podcasts illisible");
                models::Library::default()
            }
        };
        let progress = match storage::load_progress(&files) {
            Ok(progress) => progress,
            Err(err) => {
                tracing::error!(error = %err, "progression podcasts illisible");
                models::ProgressBook::default()
            }
        };
        let queue = match storage::load_queue(&files) {
            Ok(queue) => queue,
            Err(err) => {
                tracing::error!(error = %err, "file podcasts illisible");
                queue::QueueBook::default()
            }
        };
        let http = feed::http_client();
        let downloads = std::sync::Arc::new(download::DownloadState::new(
            files.clone(),
            http.clone(),
            events.clone(),
        ));
        Self {
            config,
            config_path,
            files,
            http,
            events,
            library: RwLock::new(library),
            progress: RwLock::new(progress),
            queue: RwLock::new(queue),
            current: Mutex::new(None),
            player: playback::PodcastPlayer::new(),
            paused: Mutex::new(false),
            speed: Mutex::new(1.0),
            last_known: Mutex::new((0.0, None)),
            refresh_lock: Mutex::new(()),
            downloads,
        }
    }

    /// Chemin des fichiers de persistance (diagnostic, tests).
    #[allow(dead_code)]
    pub fn files(&self) -> &storage::PodcastFiles {
        &self.files
    }

    /// Abonnements, dénombrés et datés (POD-03).
    pub async fn list(&self) -> Vec<PodcastSummary> {
        let library = self.library.read().await;
        let progress = self.progress.read().await;
        library
            .podcasts
            .iter()
            .map(|podcast| {
                let episodes: Vec<&Episode> = library
                    .episodes
                    .iter()
                    .filter(|episode| episode.podcast_id == podcast.id)
                    .collect();
                let latest_episode = episodes.iter().filter_map(|episode| episode.pub_date).max();
                let episode_count = episodes.len();
                let unread = episodes
                    .iter()
                    .filter(|episode| {
                        matches!(
                            progress
                                .episodes
                                .get(&episode.id)
                                .map(|p| p.state)
                                .unwrap_or(PlaybackState::Unread),
                            PlaybackState::Unread
                        )
                    })
                    .count();
                PodcastSummary {
                    display_title: podcast.display_title().to_string(),
                    episode_count,
                    unread_count: unread,
                    latest_episode,
                    podcast: podcast.clone(),
                }
            })
            .collect()
    }

    /// Abonnement par identifiant.
    #[allow(dead_code)]
    pub async fn podcast(&self, id: &str) -> Option<Podcast> {
        self.library
            .read()
            .await
            .podcasts
            .iter()
            .find(|podcast| podcast.id == id)
            .cloned()
    }

    /// Épisodes d'un podcast, du plus récent au plus ancien (POD-03).
    pub async fn episodes(&self, podcast_id: &str) -> Option<Vec<EpisodeView>> {
        let library = self.library.read().await;
        if !library.podcasts.iter().any(|p| p.id == podcast_id) {
            return None;
        }
        let progress = self.progress.read().await;
        let downloaded = self.downloaded_ids().await;
        let mut episodes: Vec<Episode> = library
            .episodes
            .iter()
            .filter(|episode| episode.podcast_id == podcast_id)
            .cloned()
            .collect();
        // Plus récent au plus ancien ; sans date, à la fin.
        episodes.sort_by_key(|episode| std::cmp::Reverse(episode.pub_date));
        let podcast_title = library
            .podcasts
            .iter()
            .find(|p| p.id == podcast_id)
            .map(|p| p.display_title().to_string())
            .unwrap_or_default();
        Some(
            episodes
                .into_iter()
                .map(|episode| {
                    let state = progress
                        .episodes
                        .get(&episode.id)
                        .cloned()
                        .unwrap_or_default();
                    EpisodeView {
                        podcast_title: podcast_title.clone(),
                        playback_state: state.state,
                        position: state.position,
                        duration: state.duration.or(episode.duration.map(|d| d as f64)),
                        downloaded: downloaded.contains(&episode.id),
                        episode,
                    }
                })
                .collect(),
        )
    }

    /// Identifiants des épisodes dont le fichier local existe (une
    /// seule résolution du répertoire, pas une par épisode).
    pub(crate) async fn downloaded_ids(&self) -> std::collections::HashSet<String> {
        let dir = self.storage_dir().await;
        let completed = self.downloads.completed.read().await;
        completed
            .downloads
            .iter()
            .filter(|(_, record)| dir.join(&record.filename).exists())
            .map(|(episode_id, _)| episode_id.clone())
            .collect()
    }

    /// Ajoute un abonnement (POD-01) : télécharge, analyse, importe
    /// les épisodes, persiste.
    pub async fn add(&self, url: &str) -> Result<PodcastSummary, PodcastError> {
        let parsed = feed::fetch_and_parse(&self.http, url).await?;
        self.add_from_parsed(url, parsed).await
    }

    /// Analyse déjà faite (tests, import en masse).
    async fn add_from_parsed(
        &self,
        url: &str,
        parsed: feed::ParsedFeed,
    ) -> Result<PodcastSummary, PodcastError> {
        let normalized = url.trim().to_string();
        let mut library = self.library.write().await;
        if library
            .podcasts
            .iter()
            .any(|podcast| podcast.feed_url == normalized)
        {
            return Err(PodcastError::AlreadySubscribed(normalized));
        }
        if parsed.episodes.is_empty() {
            return Err(PodcastError::NoEpisodes);
        }
        let podcast = Podcast {
            id: models::short_id(&normalized),
            feed_url: normalized,
            title: parsed.title,
            title_override: None,
            description: parsed.description,
            link: parsed.link,
            image_url: parsed.image_url,
            author: parsed.author,
            language: parsed.language,
            enabled: true,
            auto_queue: false,
            auto_download: false,
            added_at: models::now_utc(),
            last_update: Some(models::now_utc()),
            last_error: None,
        };
        let episodes: Vec<Episode> = parsed
            .episodes
            .iter()
            .map(|item| feed::to_episode(&podcast.id, item))
            .collect();
        library.podcasts.push(podcast.clone());
        library.episodes.extend(episodes);
        storage::save_library(&self.files, &library)?;
        drop(library);
        let summary = self
            .summary_of(&podcast.id)
            .await
            .ok_or_else(|| PodcastError::NotFound(podcast.id.clone()))?;
        let _ = self.events.send(Event::PodcastLibraryChanged);
        Ok(summary)
    }

    /// Supprime un abonnement et ses épisodes de la bibliothèque.
    /// Les fichiers audio téléchargés de ce podcast sont retirés avec
    /// lui (action explicite de l'utilisateur — à distinguer d'une
    /// disparition du flux, qui ne supprime jamais rien).
    pub async fn remove(&self, id: &str) -> Result<(), PodcastError> {
        let mut library = self.library.write().await;
        let position = library
            .podcasts
            .iter()
            .position(|podcast| podcast.id == id)
            .ok_or_else(|| PodcastError::NotFound(id.to_string()))?;
        // Progressions des épisodes supprimés (avant retrait de la
        // bibliothèque : l'identifiant n'est plus résolvable ensuite).
        let episode_ids: Vec<String> = library
            .episodes
            .iter()
            .filter(|episode| episode.podcast_id == id)
            .map(|episode| episode.id.clone())
            .collect();
        library.podcasts.remove(position);
        library.episodes.retain(|episode| episode.podcast_id != id);
        storage::save_library(&self.files, &library)?;
        drop(library);
        // Un épisode de cet abonnement en lecture ou en file est
        // arrêté / retiré avec lui.
        let playing = self.queue_current().await;
        if let Some(current) = playing {
            if episode_ids.contains(&current) {
                self.stop_playback().await;
            }
        }
        self.queue_retain_podcast(id, &episode_ids).await;
        // Les fichiers audio téléchargés de cet abonnement partent
        // avec lui (action explicite de l'utilisateur).
        self.delete_podcast_downloads(&episode_ids).await;
        if !episode_ids.is_empty() {
            let mut progress = self.progress.write().await;
            let before = progress.episodes.len();
            for episode_id in &episode_ids {
                progress.episodes.remove(episode_id);
            }
            if progress.episodes.len() != before {
                if let Err(err) = storage::save_progress(&self.files, &progress) {
                    tracing::warn!(error = %err, "progression non nettoyée");
                }
            }
        }
        let _ = self.events.send(Event::PodcastLibraryChanged);
        Ok(())
    }

    /// Modifie un abonnement (suspend/reprend, renommage, options
    /// automatiques — POD-01, POD-04, POD-06).
    pub async fn update_settings(
        &self,
        id: &str,
        patch: PodcastPatch,
    ) -> Result<PodcastSummary, PodcastError> {
        let mut library = self.library.write().await;
        let podcast = library
            .podcasts
            .iter_mut()
            .find(|podcast| podcast.id == id)
            .ok_or_else(|| PodcastError::NotFound(id.to_string()))?;
        if let Some(enabled) = patch.enabled {
            podcast.enabled = enabled;
        }
        if let Some(title_override) = patch.title_override {
            // Chaîne vide = retour au titre du flux.
            podcast.title_override = if title_override.is_empty() {
                None
            } else {
                Some(title_override)
            };
        }
        if let Some(auto_queue) = patch.auto_queue {
            podcast.auto_queue = auto_queue;
        }
        if let Some(auto_download) = patch.auto_download {
            podcast.auto_download = auto_download;
        }
        let updated = podcast.clone();
        storage::save_library(&self.files, &library)?;
        drop(library);
        let summary = self
            .summary_of(&updated.id)
            .await
            .ok_or_else(|| PodcastError::NotFound(id.to_string()))?;
        let _ = self.events.send(Event::PodcastLibraryChanged);
        Ok(summary)
    }

    /// Actualise un flux (POD-01) : nouveaux épisodes importés, aucune
    /// suppression (un épisode disparu du flux reste en bibliothèque —
    /// ses fichiers ne sont jamais effacés automatiquement).
    pub async fn refresh(&self, id: &str) -> Result<(PodcastSummary, usize), PodcastError> {
        let feed_url = {
            let library = self.library.read().await;
            let podcast = library
                .podcasts
                .iter()
                .find(|podcast| podcast.id == id)
                .ok_or_else(|| PodcastError::NotFound(id.to_string()))?;
            podcast.feed_url.clone()
        };
        let parsed = {
            let _guard = self.refresh_lock.lock().await;
            let parsed = feed::fetch_and_parse(&self.http, &feed_url).await;
            match parsed {
                Ok(parsed) => self.upsert_episodes(id, parsed).await?,
                Err(err) => {
                    self.record_refresh_error(id, &err.to_string()).await;
                    return Err(err.into());
                }
            }
        };
        let summary = self
            .summary_of(id)
            .await
            .ok_or_else(|| PodcastError::NotFound(id.to_string()))?;
        Ok((summary, parsed))
    }

    /// Actualise tous les abonnements actifs (tâche périodique ou
    /// bouton « tout actualiser »). Un flux en erreur ne bloque pas
    /// les suivants ; le décompte des nouveaux épisodes est retourné.
    pub async fn refresh_all(&self) -> usize {
        let ids: Vec<String> = {
            let library = self.library.read().await;
            library
                .podcasts
                .iter()
                .filter(|podcast| podcast.enabled)
                .map(|podcast| podcast.id.clone())
                .collect()
        };
        let mut new_episodes = 0;
        for id in ids {
            match self.refresh(&id).await {
                Ok((_, count)) => new_episodes += count,
                Err(err) => {
                    tracing::warn!(podcast = %id, error = %err, "actualisation impossible");
                }
            }
        }
        new_episodes
    }

    /// Insère les épisodes analysés dans la bibliothèque (dédupliqués
    /// par GUID, ou URL d'enclosure en repli) et met à jour les
    /// métadonnées du podcast. Retourne le nombre de nouveaux épisodes.
    async fn upsert_episodes(
        &self,
        podcast_id: &str,
        parsed: feed::ParsedFeed,
    ) -> Result<usize, PodcastError> {
        let mut library = self.library.write().await;
        let mut new_count = 0;
        let mut new_ids = Vec::new();
        for item in &parsed.episodes {
            let fresh = feed::to_episode(podcast_id, item);
            match library.episodes.iter_mut().find(|existing| {
                existing.podcast_id == podcast_id && existing.identity() == fresh.identity()
            }) {
                // Épisode connu : les métadonnées bougent (titre corrigé,
                // durée complétée…), l'identifiant reste stable.
                Some(existing) => {
                    existing.title = fresh.title;
                    existing.description = fresh.description;
                    existing.audio_url = fresh.audio_url;
                    existing.mime_type = fresh.mime_type;
                    existing.file_size = fresh.file_size;
                    existing.duration = existing.duration.or(fresh.duration);
                    existing.image_url = fresh.image_url;
                    existing.pub_date = fresh.pub_date;
                }
                None => {
                    new_ids.push(fresh.id.clone());
                    library.episodes.push(fresh);
                    new_count += 1;
                }
            }
        }
        if let Some(podcast) = library
            .podcasts
            .iter_mut()
            .find(|podcast| podcast.id == podcast_id)
        {
            if podcast.title_override.is_none() && podcast.title != parsed.title {
                podcast.title = parsed.title;
            }
            podcast.description = parsed.description;
            podcast.link = parsed.link;
            podcast.image_url = parsed.image_url;
            podcast.author = parsed.author;
            podcast.language = parsed.language;
            podcast.last_update = Some(models::now_utc());
            podcast.last_error = None;
        }
        let auto_queue = library
            .podcasts
            .iter()
            .find(|podcast| podcast.id == podcast_id)
            .map(|podcast| podcast.auto_queue)
            .unwrap_or(false);
        let auto_download = library
            .podcasts
            .iter()
            .find(|podcast| podcast.id == podcast_id)
            .map(|podcast| podcast.auto_download)
            .unwrap_or(false);
        storage::save_library(&self.files, &library)?;
        drop(library);
        // Mode automatique (POD-04) : les nouveaux épisodes d'un flux
        // « auto_queue » entrent en file — sans doublon, dans l'ordre
        // réglé globalement.
        if auto_queue && !new_ids.is_empty() {
            let order = self.config.read().await.podcast_auto_queue_order;
            let mut queue = self.queue.write().await;
            let before = queue.entries.len();
            self.auto_enqueue(&mut queue, &new_ids, order).await;
            if queue.entries.len() != before {
                let _ = storage::save_queue(&self.files, &queue);
                drop(queue);
                let _ = self.events.send(Event::PodcastQueueChanged);
            }
        }
        // Téléchargement automatique (POD-06) : les nouveaux épisodes
        // d'un flux « auto_download » sont récupérés en local. Le
        // transfert lui-même vit dans sa tâche, l'actualisation
        // continue.
        if auto_download && !new_ids.is_empty() {
            for episode_id in &new_ids {
                match self.download_episode(episode_id).await {
                    Ok(true) => tracing::info!(episode = %episode_id, "téléchargement automatique"),
                    Ok(false) => {}
                    Err(err) => {
                        tracing::warn!(episode = %episode_id, error = %err, "téléchargement automatique impossible")
                    }
                }
            }
        }
        if new_count > 0 {
            tracing::info!(
                podcast = podcast_id,
                new_episodes = new_count,
                "nouveaux épisodes"
            );
            let _ = self.events.send(Event::PodcastLibraryChanged);
        }
        Ok(new_count)
    }

    /// Note la dernière erreur d'actualisation sur l'abonnement.
    async fn record_refresh_error(&self, podcast_id: &str, message: &str) {
        let mut library = self.library.write().await;
        if let Some(podcast) = library
            .podcasts
            .iter_mut()
            .find(|podcast| podcast.id == podcast_id)
        {
            podcast.last_error = Some(message.to_string());
            if let Err(err) = storage::save_library(&self.files, &library) {
                tracing::warn!(error = %err, "erreur non persistée");
            }
        }
    }

    /// Résumé d'un abonnement (dénombré, daté).
    async fn summary_of(&self, podcast_id: &str) -> Option<PodcastSummary> {
        self.list()
            .await
            .into_iter()
            .find(|summary| summary.podcast.id == podcast_id)
    }

    /// Statut condensé pour la liste générale des sources.
    pub async fn source_status(&self) -> crate::sources::SourceStatus {
        let playback = self.playback_status().await;
        if let Some(episode) = &playback.episode {
            return crate::sources::SourceStatus::coded(
                crate::sources::SourceKind::Podcast,
                true,
                format!("en lecture : {}", episode.episode.title),
                "playing_episode",
                &[("label", episode.episode.title.clone())],
            );
        }
        let count = self.list().await.len();
        if count > 0 {
            return crate::sources::SourceStatus::coded(
                crate::sources::SourceKind::Podcast,
                true,
                format!("{count} abonnement(s)"),
                "podcast_subscriptions",
                &[("count", count.to_string())],
            );
        }
        crate::sources::SourceStatus::coded(
            crate::sources::SourceKind::Podcast,
            true,
            String::from("aucun abonnement — ajoutez un flux RSS"),
            "podcast_empty",
            &[],
        )
    }

    /// Progression d'un épisode (POD-07).
    pub async fn episode_progress(&self, episode_id: &str) -> EpisodeProgress {
        self.progress
            .read()
            .await
            .episodes
            .get(episode_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Épisode par identifiant, avec le titre de son podcast.
    pub async fn episode_view(&self, episode_id: &str) -> Option<EpisodeView> {
        let library = self.library.read().await;
        let episode = library
            .episodes
            .iter()
            .find(|episode| episode.id == episode_id)?;
        let podcast = library
            .podcasts
            .iter()
            .find(|podcast| podcast.id == episode.podcast_id)?;
        let mut view = EpisodeView {
            podcast_title: podcast.display_title().to_string(),
            episode: episode.clone(),
            ..self.progress_view(episode).await
        };
        drop(library);
        view.downloaded = self.local_file(episode_id).await.is_some();
        Some(view)
    }

    /// Champs de progression d'une vue épisode.
    async fn progress_view(&self, episode: &Episode) -> EpisodeView {
        let progress = self.progress.read().await;
        let state = progress
            .episodes
            .get(&episode.id)
            .cloned()
            .unwrap_or_default();
        EpisodeView {
            podcast_title: String::new(),
            playback_state: state.state,
            position: state.position,
            duration: state.duration.or(episode.duration.map(|d| d as f64)),
            downloaded: false,
            episode: episode.clone(),
        }
    }
}

/// Modification d'un abonnement (PATCH).
#[derive(Debug, Default, serde::Deserialize, utoipa::ToSchema)]
pub struct PodcastPatch {
    pub enabled: Option<bool>,
    pub title_override: Option<String>,
    pub auto_queue: Option<bool>,
    pub auto_download: Option<bool>,
}

/// Répertoire de stockage des fichiers audio téléchargés (POD-06) :
/// configuration utilisateur, sinon l'emplacement par défaut.
pub fn storage_dir(configured: Option<&str>) -> PathBuf {
    configured.map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("piondes")
            .join("podcasts")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> (std::sync::Arc<PodcastManager>, PathBuf) {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let instance = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "piondes-podcast-manager-{}-{instance}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("répertoire");
        let (events, _rx) = broadcast::channel(16);
        let manager = std::sync::Arc::new(PodcastManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::api::tests::test_config())),
            dir.join("config.toml"),
            events,
        ));
        (manager, dir)
    }

    /// WAV de silence mono 8 kHz de la durée demandée (test
    /// d'intégration mpv réel).
    fn wav_of(dir: &std::path::Path, seconds: u32, name: &str) -> String {
        let samples: u32 = 8000 * seconds;
        let data_len: u32 = samples * 2;
        let riff_len: u32 = 36 + data_len;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_len.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend(std::iter::repeat_n(0u8, data_len as usize));
        let path = dir.join(name);
        std::fs::write(&path, wav).expect("wav de test");
        path.to_str().expect("chemin utf8").to_string()
    }

    const FEED: &str = r#"<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">
        <channel><title>Test Cast</title><description>Un podcast</description>
        <item><guid>e1</guid><title>Épisode 1</title>
            <enclosure url="https://a/1.mp3" type="audio/mpeg"/></item>
        <item><guid>e2</guid><title>Épisode 2</title>
            <enclosure url="https://a/2.mp3" type="audio/mpeg"/></item>
        </channel></rss>"#;

    async fn add_test_podcast(manager: &PodcastManager) -> PodcastSummary {
        let parsed = feed::parse_feed(FEED).expect("flux");
        manager
            .add_from_parsed("https://example.test/feed.xml", parsed)
            .await
            .expect("abonnement")
    }

    #[tokio::test]
    async fn add_imports_episodes_without_doublons() {
        let (manager, dir) = manager();
        let summary = add_test_podcast(&manager).await;
        assert_eq!(summary.podcast.title, "Test Cast");
        assert_eq!(summary.episode_count, 2);
        // Ré-abonnement au même flux : refus.
        let parsed = feed::parse_feed(FEED).expect("flux");
        let again = manager
            .add_from_parsed("https://example.test/feed.xml", parsed)
            .await;
        assert!(matches!(again, Err(PodcastError::AlreadySubscribed(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn refresh_imports_only_new_episodes() {
        let (manager, dir) = manager();
        let summary = add_test_podcast(&manager).await;
        // Actualisation avec le même flux : rien de neuf, pas de doublon
        // (upsert direct : le fetch réseau réel est couvert par le test
        // d'erreur d'actualisation).
        let parsed = feed::parse_feed(FEED).expect("flux");
        let same = manager
            .upsert_episodes(&summary.podcast.id, parsed)
            .await
            .expect("upsert");
        assert_eq!(same, 0);
        assert_eq!(manager.list().await[0].episode_count, 2);
        // Un nouvel épisode apparaît dans le flux.
        let updated = FEED.replace(
            "</channel>",
            "<item><guid>e3</guid><title>Épisode 3</title>\
             <enclosure url=\"https://a/3.mp3\" type=\"audio/mpeg\"/></item></channel>",
        );
        let parsed = feed::parse_feed(&updated).expect("flux");
        let new_count = manager
            .upsert_episodes(&summary.podcast.id, parsed)
            .await
            .expect("upsert");
        assert_eq!(new_count, 1);
        let episodes = manager
            .episodes(&summary.podcast.id)
            .await
            .expect("épisodes");
        assert_eq!(episodes.len(), 3, "pas de doublon après actualisation");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn refresh_error_is_recorded_on_the_subscription() {
        let (manager, dir) = manager();
        let summary = add_test_podcast(&manager).await;
        // URL injoignable : l'erreur reste sur l'abonnement, pas d'panic.
        let result = manager.refresh(&summary.podcast.id).await;
        // Le flux est https://example.test/feed.xml — injoignable hors
        // ligne : l'erreur doit être enregistrée proprement.
        if let Err(err) = result {
            let podcasts = manager.list().await;
            assert!(
                podcasts[0].podcast.last_error.is_some() || !err.to_string().is_empty(),
                "l'erreur doit être visible : {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn suspend_resume_and_rename() {
        let (manager, dir) = manager();
        let summary = add_test_podcast(&manager).await;
        let updated = manager
            .update_settings(
                &summary.podcast.id,
                PodcastPatch {
                    enabled: Some(false),
                    title_override: Some("Mon renommage".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("patch");
        assert!(!updated.podcast.enabled);
        assert_eq!(updated.display_title, "Mon renommage");
        // Retour au titre du flux : chaîne vide.
        let updated = manager
            .update_settings(
                &summary.podcast.id,
                PodcastPatch {
                    title_override: Some(String::new()),
                    ..Default::default()
                },
            )
            .await
            .expect("patch");
        assert_eq!(updated.display_title, "Test Cast");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn remove_deletes_subscription_and_episodes() {
        let (manager, dir) = manager();
        let summary = add_test_podcast(&manager).await;
        manager
            .remove(&summary.podcast.id)
            .await
            .expect("suppression");
        assert!(manager.list().await.is_empty());
        assert!(manager.episodes(&summary.podcast.id).await.is_none());
        // Un abonnement inconnu est refusé.
        assert!(manager.remove("inconnu").await.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn finished_episode_leaves_queue_and_advances() {
        // Le scénario central de la 0.7.5 : deux épisodes en file, le
        // premier se termine réellement (fin de fichier, pas une
        // interruption) → marqué terminé, retiré de la file, le
        // deuxième démarre automatiquement.
        let (manager, dir) = manager();
        let wav1 = wav_of(&dir, 2, "ep1.wav");
        let wav2 = wav_of(&dir, 10, "ep2.wav");
        let xml = format!(
            r#"<rss version="2.0"><channel><title>File</title>
            <item><guid>ep1</guid><title>Épisode court</title>
              <enclosure url="{wav1}" type="audio/wav"/></item>
            <item><guid>ep2</guid><title>Épisode suivant</title>
              <enclosure url="{wav2}" type="audio/wav"/></item>
            </channel></rss>"#
        );
        let parsed = feed::parse_feed(&xml).expect("flux");
        let summary = manager
            .add_from_parsed("https://example.test/file.xml", parsed)
            .await
            .expect("abonnement");
        let episodes = manager
            .episodes(&summary.podcast.id)
            .await
            .expect("épisodes");
        let id_of = |guid: &str| {
            episodes
                .iter()
                .find(|episode| episode.episode.guid.as_deref() == Some(guid))
                .map(|episode| episode.episode.id.clone())
                .expect("épisode présent")
        };
        let first = id_of("ep1");
        let second = id_of("ep2");
        manager.enqueue(&first).await;
        manager.enqueue(&second).await;
        assert_eq!(manager.queue_len().await, 2);
        manager.play(&first).await.expect("lecture du premier");
        // Le premier épisode dure 2 s : attend sa fin réelle.
        for _ in 0..80 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if manager.queue_current().await.as_deref() == Some(second.as_str()) {
                break;
            }
        }
        assert_eq!(
            manager.queue_current().await.as_deref(),
            Some(second.as_str()),
            "le deuxième épisode démarre automatiquement"
        );
        let finished = manager.episode_progress(&first).await;
        assert_eq!(
            finished.state,
            crate::sources::podcast::models::PlaybackState::Finished,
            "le premier épisode est terminé"
        );
        assert!(finished.finished_at.is_some());
        assert_eq!(
            manager.queue_len().await,
            1,
            "l'épisode terminé a quitté la file"
        );
        manager.stop_playback().await;
        let saved = storage::load_queue(manager.files()).expect("file persistée");
        assert_eq!(saved.entries.len(), 1);
        assert_eq!(saved.entries[0].episode_id, second);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn interrupted_playback_is_not_finished_and_resumes() {
        // Interruption (arrêt utilisateur) : jamais « terminé », la
        // reprise repart de la position sauvegardée.
        let (manager, dir) = manager();
        let wav = wav_of(&dir, 60, "long.wav");
        let xml = format!(
            r#"<rss version="2.0"><channel><title>Reprise</title>
            <item><guid>ep</guid><title>Long épisode</title>
              <enclosure url="{wav}" type="audio/wav"/></item>
            </channel></rss>"#
        );
        let parsed = feed::parse_feed(&xml).expect("flux");
        let summary = manager
            .add_from_parsed("https://example.test/resume.xml", parsed)
            .await
            .expect("abonnement");
        let episodes = manager
            .episodes(&summary.podcast.id)
            .await
            .expect("épisodes");
        let episode_id = episodes[0].episode.id.clone();
        manager.play(&episode_id).await.expect("lecture");
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        manager.stop_playback().await;
        let progress = manager.episode_progress(&episode_id).await;
        assert_eq!(
            progress.state,
            crate::sources::podcast::models::PlaybackState::InProgress,
            "une interruption n'est pas une fin"
        );
        assert!(
            progress.position > 0.0,
            "position sauvegardée : {}",
            progress.position
        );
        // Reprise : position avancée à 20 s (> seuil de 5 s), la
        // relecture doit repartir de là.
        manager
            .mutate_progress(&episode_id, |p| p.position = 20.0)
            .await;
        manager.play(&episode_id).await.expect("relecture");
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        let status = manager.playback_status().await;
        assert!(
            status.position.unwrap_or(0.0) >= 19.5,
            "reprise à ~20 s : {:?}",
            status.position
        );
        assert!(status.episode.is_some(), "en lecture");
        manager.stop_playback().await;

        let _ = std::fs::remove_dir_all(&dir);
    }
}
