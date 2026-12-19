//! Source radio internet : playlists importées (XSPF/M3U), favoris persistés
//! et lecture des flux par un lecteur externe (mpv) vers PipeWire.

mod playlist;

use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use serde::Serialize;
use tokio::{
    process::{Child, Command},
    sync::{broadcast, Mutex, RwLock},
};

use crate::{
    api::ws::Event,
    config::Config,
    sources::{SourceKind, SourceStatus},
};

pub use playlist::RadioStation;

#[derive(Debug, thiserror::Error)]
pub enum RadioError {
    #[error("impossible de télécharger la playlist : {0}")]
    Fetch(String),
    #[error("la playlist ne contient aucune station")]
    EmptyPlaylist,
    #[error("station inconnue : {0}")]
    UnknownStation(String),
    #[error("impossible de lancer le lecteur audio : {0}")]
    PlayerSpawn(String),
    #[error("persistance de la configuration impossible : {0}")]
    Persist(String),
}

/// Station en cours de lecture.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RadioCurrent {
    pub name: String,
    pub url: String,
}

/// État de la source radio, exposé à l'UI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RadioStatus {
    pub playing: Option<RadioCurrent>,
    pub stations: usize,
    pub favorites: usize,
}

/// Gestionnaire de la source radio : stations importées (persistées en
/// configuration), favoris et lecteur du flux courant.
pub struct RadioManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
    events: broadcast::Sender<Event>,
    http: reqwest::Client,
    player: Mutex<Option<Child>>,
    current: Mutex<Option<RadioCurrent>>,
}

impl RadioManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("client HTTP always constructible avec ces options");
        Self {
            config,
            config_path,
            events,
            http,
            player: Mutex::new(None),
            current: Mutex::new(None),
        }
    }

    pub async fn status(&self) -> RadioStatus {
        let config = self.config.read().await;
        RadioStatus {
            playing: self.current.lock().await.clone(),
            stations: config.radio_stations.len(),
            favorites: config.radio_stations.iter().filter(|s| s.favorite).count(),
        }
    }

    /// Statut condensé pour la liste générale des sources.
    pub async fn source_status(&self) -> SourceStatus {
        let status = self.status().await;
        if let Some(playing) = &status.playing {
            return SourceStatus::coded(
                SourceKind::Radio,
                true,
                format!("en lecture : {}", playing.name),
                "playing_station",
                &[("label", playing.name.clone())],
            );
        }
        if status.stations > 0 {
            return SourceStatus::coded(
                SourceKind::Radio,
                true,
                format!("{} stations", status.stations),
                "stations_count",
                &[("count", status.stations.to_string())],
            );
        }
        SourceStatus::coded(
            SourceKind::Radio,
            false,
            String::from("aucune station importée"),
            "no_stations",
            &[],
        )
    }

    /// Stations importées, favoris d'abord puis ordre alphabétique.
    pub async fn stations(&self) -> Vec<RadioStation> {
        let mut stations = self.config.read().await.radio_stations.clone();
        stations.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        stations
    }

    /// Importe une playlist depuis une URL (XSPF VLC ou M3U) et fusionne les
    /// stations avec celles déjà enregistrées (dédupliquées par URL).
    pub async fn import_playlist(&self, url: &str) -> Result<Vec<RadioStation>, RadioError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|err| RadioError::Fetch(err.to_string()))?;
        if !response.status().is_success() {
            return Err(RadioError::Fetch(format!(
                "code HTTP {}",
                response.status()
            )));
        }
        let content = response
            .text()
            .await
            .map_err(|err| RadioError::Fetch(err.to_string()))?;
        self.import_content(&content).await
    }

    /// Importe une playlist depuis le contenu d'un fichier téléversé
    /// (XSPF VLC ou M3U). Même fusion et même persistance que l'import URL.
    pub async fn import_content(&self, content: &str) -> Result<Vec<RadioStation>, RadioError> {
        let imported = playlist::parse_playlist(content);
        if imported.is_empty() {
            return Err(RadioError::EmptyPlaylist);
        }
        self.merge_stations(imported).await
    }

    /// Fusionne les stations dans la configuration (dédupliquées par URL,
    /// le nom importé écrase l'ancien) et persiste.
    async fn merge_stations(
        &self,
        imported: Vec<RadioStation>,
    ) -> Result<Vec<RadioStation>, RadioError> {
        {
            let mut config = self.config.write().await;
            for station in imported {
                if let Some(existing) = config
                    .radio_stations
                    .iter_mut()
                    .find(|s| s.url == station.url)
                {
                    existing.name = station.name;
                } else {
                    config.radio_stations.push(station);
                }
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(RadioError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.stations().await)
    }

    /// Retire une station (et arrête sa lecture si elle joue).
    pub async fn remove_station(&self, url: &str) -> Result<Vec<RadioStation>, RadioError> {
        {
            let mut config = self.config.write().await;
            let before = config.radio_stations.len();
            config.radio_stations.retain(|s| s.url != url);
            if config.radio_stations.len() == before {
                return Err(RadioError::UnknownStation(url.to_string()));
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(RadioError::Persist(err.to_string()));
            }
        }
        if self.current.lock().await.as_ref().map(|c| c.url.as_str()) == Some(url) {
            self.stop_playback().await;
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.stations().await)
    }

    /// Bascule le favori d'une station.
    pub async fn toggle_favorite(&self, url: &str) -> Result<Vec<RadioStation>, RadioError> {
        {
            let mut config = self.config.write().await;
            let station = config
                .radio_stations
                .iter_mut()
                .find(|s| s.url == url)
                .ok_or_else(|| RadioError::UnknownStation(url.to_string()))?;
            station.favorite = !station.favorite;
            if let Err(err) = config.save(&self.config_path) {
                return Err(RadioError::Persist(err.to_string()));
            }
        }
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.stations().await)
    }

    /// Lance la lecture d'une station : le lecteur externe (mpv) consomme
    /// le flux et sort vers PipeWire.
    pub async fn play(&self, url: &str) -> Result<RadioStatus, RadioError> {
        let (player_path, name) = {
            let config = self.config.read().await;
            let station = config
                .radio_stations
                .iter()
                .find(|s| s.url == url)
                .ok_or_else(|| RadioError::UnknownStation(url.to_string()))?;
            (config.media_player_path.clone(), station.name.clone())
        };
        if self.current.lock().await.as_ref().map(|c| c.url.as_str()) == Some(url) {
            return Ok(self.status().await);
        }

        {
            let mut player = self.player.lock().await;
            if let Some(child) = player.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            let child = Command::new(&player_path)
                .arg("--no-video")
                .arg("--really-quiet")
                .arg(url)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| match err.kind() {
                    std::io::ErrorKind::NotFound => {
                        RadioError::PlayerSpawn(format!("{player_path} introuvable"))
                    }
                    _ => RadioError::PlayerSpawn(err.to_string()),
                })?;
            *player = Some(child);
        }

        *self.current.lock().await = Some(RadioCurrent {
            name,
            url: url.to_string(),
        });
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.status().await)
    }

    pub async fn stop_playback(&self) -> RadioStatus {
        {
            let mut player = self.player.lock().await;
            if let Some(child) = player.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
        *self.current.lock().await = None;
        let _ = self.events.send(Event::SourceChanged);
        self.status().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> RadioManager {
        // Chemin unique par appel : les tests tournent en parallèle.
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let instance = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (events, _rx) = broadcast::channel(16);
        RadioManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join(format!(
                "piondes-radio-test-{}-{instance}.toml",
                std::process::id()
            )),
            events,
        )
    }

    #[tokio::test]
    async fn status_is_empty_by_default() {
        let status = manager().status().await;
        assert_eq!(status.stations, 0);
        assert_eq!(status.favorites, 0);
        assert!(status.playing.is_none());
    }

    #[tokio::test]
    async fn import_from_unreachable_url_reports_fetch_error() {
        let result = manager()
            .import_playlist("http://127.0.0.1:1/playlist.xspf")
            .await;
        assert!(matches!(result, Err(RadioError::Fetch(_))));
    }

    #[tokio::test]
    async fn play_unknown_station_is_rejected() {
        let result = manager().play("http://unknown.example/stream").await;
        assert!(matches!(result, Err(RadioError::UnknownStation(_))));
    }

    #[tokio::test]
    async fn favorite_toggle_and_persistence() {
        let manager = manager();
        let path = manager.config_path.clone();
        let _ = std::fs::remove_file(&path);
        {
            let mut config = manager.config.write().await;
            config.radio_stations = vec![RadioStation {
                name: String::from("Radio Test"),
                url: String::from("http://example.com/stream"),
                favorite: false,
            }];
            config.save(&path).expect("sauvegarde initiale");
        }

        let stations = manager
            .toggle_favorite("http://example.com/stream")
            .await
            .expect("favori activé");
        assert!(stations[0].favorite);

        // Persistée sur disque, relue depuis le fichier.
        let reloaded = Config::load(&path).expect("rechargement");
        assert!(reloaded.radio_stations[0].favorite);

        let stations = manager
            .toggle_favorite("http://example.com/stream")
            .await
            .expect("favori désactivé");
        assert!(!stations[0].favorite);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn remove_station_stops_its_playback() {
        let manager = manager();
        {
            let mut config = manager.config.write().await;
            config.radio_stations = vec![RadioStation {
                name: String::from("Radio Test"),
                url: String::from("http://example.com/stream"),
                favorite: false,
            }];
        }
        // La lecture échouerait (mpv absent du PATH de test) ; on simule
        // une lecture en cours pour vérifier que la suppression l'arrête.
        *manager.current.lock().await = Some(RadioCurrent {
            name: String::from("Radio Test"),
            url: String::from("http://example.com/stream"),
        });

        let stations = manager
            .remove_station("http://example.com/stream")
            .await
            .expect("suppression");
        assert!(stations.is_empty());
        assert!(manager.status().await.playing.is_none());
    }
}
