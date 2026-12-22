//! Persistance de la bibliothèque podcasts (fichiers JSON atomiques).

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use super::models::{Library, ProgressBook};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("lecture impossible : {0}")]
    Read(String),
    #[error("écriture impossible : {0}")]
    Write(String),
}

/// Écrit un JSON de façon durable : temporaire unique, fsync, rename,
/// permissions 0600 — même discipline que la configuration générale.
pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), StorageError> {
    let data =
        serde_json::to_string_pretty(value).map_err(|err| StorageError::Write(err.to_string()))?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| StorageError::Write(err.to_string()))?;
        }
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    };
    if let Err(err) = write() {
        let _ = std::fs::remove_file(&tmp);
        return Err(StorageError::Write(err.to_string()));
    }
    std::fs::rename(&tmp, path).map_err(|err| StorageError::Write(err.to_string()))?;
    // Durabilité du rename (best effort selon le système de fichiers).
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
    Ok(())
}

/// Lit un JSON ; absent = valeur par défaut (premier démarrage),
/// illisible = erreur explicite (jamais de bibliothèque silencieusement
/// vidée).
fn read_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T, StorageError> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|err| StorageError::Read(err.to_string())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(err) => Err(StorageError::Read(err.to_string())),
    }
}

/// Emplacements des quatre fichiers, dans le répertoire de
/// configuration (comme config.toml, jamais dans le stockage audio).
#[derive(Debug, Clone)]
pub struct PodcastFiles {
    pub library: PathBuf,
    pub progress: PathBuf,
    /// File de lecture (POD-04).
    pub queue: PathBuf,
    /// Téléchargements complets (POD-06) : nom de fichier relatif et
    /// taille par épisode — les téléchargements partiels n'y figurent
    /// jamais.
    pub downloads: PathBuf,
}

impl PodcastFiles {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            library: config_dir.join("podcasts.json"),
            progress: config_dir.join("podcast_progress.json"),
            queue: config_dir.join("podcast_queue.json"),
            downloads: config_dir.join("podcast_downloads.json"),
        }
    }
}

/// Charge le catalogue.
pub fn load_library(files: &PodcastFiles) -> Result<Library, StorageError> {
    read_json(&files.library)
}

/// Sauvegarde le catalogue (ajouts, actualisations, suppressions —
/// jamais pendant la lecture).
pub fn save_library(files: &PodcastFiles, library: &Library) -> Result<(), StorageError> {
    write_json(&files.library, library)
}

/// Charge la file de lecture (POD-04).
pub fn load_queue(
    files: &PodcastFiles,
) -> Result<crate::sources::podcast::queue::QueueBook, StorageError> {
    read_json(&files.queue)
}

/// Sauvegarde la file (ordre compris).
pub fn save_queue(
    files: &PodcastFiles,
    book: &crate::sources::podcast::queue::QueueBook,
) -> Result<(), StorageError> {
    write_json(&files.queue, book)
}

/// Charge la progression de lecture.
pub fn load_progress(files: &PodcastFiles) -> Result<ProgressBook, StorageError> {
    read_json(&files.progress)
}

/// Sauvegarde la progression (fichier petit, écrit throttlé pendant la
/// lecture et à l'arrêt de mpv).
pub fn save_progress(files: &PodcastFiles, book: &ProgressBook) -> Result<(), StorageError> {
    write_json(&files.progress, book)
}

/// Charge les téléchargements complets (POD-06).
pub fn load_download_book(
    files: &PodcastFiles,
) -> Result<crate::sources::podcast::download::DownloadBook, StorageError> {
    read_json(&files.downloads)
}

/// Sauvegarde les téléchargements (une entrée n'y entre qu'après
/// validation complète du fichier).
pub fn save_download_book(
    files: &PodcastFiles,
    book: &crate::sources::podcast::download::DownloadBook,
) -> Result<(), StorageError> {
    write_json(&files.downloads, book)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::podcast::models::{Episode, EpisodeProgress, PlaybackState, Podcast};

    fn files(tag: &str) -> (PodcastFiles, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "piondes-podcast-storage-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("répertoire de test");
        (PodcastFiles::new(&dir), dir)
    }

    #[test]
    fn library_round_trip_and_defaults() {
        let (files, dir) = files("library");
        // Premier démarrage : fichiers absents, bibliothèque vide.
        let empty = load_library(&files).expect("défaut");
        assert!(empty.podcasts.is_empty());
        assert!(empty.episodes.is_empty());

        let library = Library {
            podcasts: vec![Podcast {
                id: "p1".into(),
                feed_url: "https://example.com/rss.xml".into(),
                title: "Test".into(),
                title_override: None,
                description: Some("D".into()),
                link: None,
                image_url: None,
                author: None,
                language: Some("fr".into()),
                enabled: true,
                auto_queue: false,
                auto_download: false,
                added_at: crate::sources::podcast::models::now_utc(),
                last_update: None,
                last_error: None,
            }],
            episodes: vec![Episode {
                id: "e1".into(),
                podcast_id: "p1".into(),
                guid: Some("g".into()),
                title: "Ep".into(),
                description: None,
                audio_url: "https://a/1.mp3".into(),
                mime_type: None,
                file_size: None,
                duration: None,
                image_url: None,
                pub_date: None,
            }],
        };
        save_library(&files, &library).expect("sauvegarde");
        let reloaded = load_library(&files).expect("relecture");
        assert_eq!(reloaded.podcasts.len(), 1);
        assert_eq!(reloaded.episodes[0].id, "e1");
        assert_eq!(reloaded.podcasts[0].feed_url, library.podcasts[0].feed_url);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_round_trip() {
        let (files, dir) = files("progress");
        let mut book = ProgressBook::default();
        book.episodes.insert(
            "e1".into(),
            EpisodeProgress {
                position: 123.5,
                duration: Some(300.0),
                state: PlaybackState::InProgress,
                last_played_at: Some(crate::sources::podcast::models::now_utc()),
                finished_at: None,
            },
        );
        save_progress(&files, &book).expect("sauvegarde");
        let reloaded = load_progress(&files).expect("relecture");
        let progress = reloaded.episodes.get("e1").expect("progression");
        assert_eq!(progress.position, 123.5);
        assert_eq!(progress.state, PlaybackState::InProgress);
        assert_eq!(progress.duration, Some(300.0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_file_is_an_error_not_a_reset() {
        let (files, dir) = files("corrupt");
        std::fs::write(&files.library, "pas du json").expect("corruption");
        let err = load_library(&files).expect_err("doit échouer explicitement");
        assert!(matches!(err, StorageError::Read(_)), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
