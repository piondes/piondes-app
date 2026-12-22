//! Lecteur MPV des podcasts (POD-05) : superviseur commun + IPC JSON.
//!
//! mpv est piloté par son socket IPC (`--input-ipc-server`) : position,
//! durée, pause, seek et vitesse sans analyser sa sortie standard.
//! Le processus reste supervisé par le `ProcessSupervisor` commun
//! (groupe dédié, arrêt gracieux, crash détecté) — pas de second
//! gestionnaire de processus.
//!
//! Reprends les marqueurs d'arguments du nettoyage au démarrage
//! (`--no-video --really-quiet`) : un mpv podcast orphelin d'un arrêt
//! brutal est tué au boot comme celui de la radio.

use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::process::ProcessSupervisor;

/// Délai d'attente de la socket IPC de mpv après le lancement.
const IPC_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error("impossible de lancer mpv : {0}")]
    Spawn(String),
    #[error("mpv ne répond pas (IPC) : {0}")]
    Ipc(String),
    #[error("aucun épisode en lecture")]
    NotPlaying,
}

/// Lecteur podcast : un superviseur mpv + une socket IPC renouvelée à
/// chaque lecture (jamais de réponse d'un mpv précédent).
pub struct PodcastPlayer {
    supervisor: ProcessSupervisor,
    /// Chemin de la socket IPC de l'instance courante.
    socket: Mutex<Option<PathBuf>>,
}

use tokio::sync::Mutex;

impl PodcastPlayer {
    pub fn new() -> Self {
        Self {
            supervisor: ProcessSupervisor::new("podcast-mpv"),
            socket: Mutex::new(None),
        }
    }

    /// Le lecteur vit-il ? (position et état exposés par l'IPC).
    pub async fn running(&self) -> bool {
        self.supervisor.running().await
    }

    /// Lance la lecture d'une source (URL distante ou fichier local) à
    /// partir d'une position donnée (reprise, POD-07).
    pub async fn play(
        &self,
        mpv_path: &str,
        source: &str,
        start_at: Option<f64>,
        speed: f64,
    ) -> Result<(), PlayerError> {
        self.supervisor.stop().await;
        // Socket neuve à chaque lecture : le compteur du superviseur
        // et le pid rendent le nom unique entre lectures.
        let socket_path = std::env::temp_dir().join(format!(
            "piondes-podcast-{}.{}.sock",
            std::process::id(),
            PLAY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        *self.socket.lock().await = Some(socket_path.clone());
        let mpv_path = mpv_path.to_string();
        let mut args: Vec<String> = vec![
            String::from("--no-video"),
            String::from("--really-quiet"),
            String::from("--no-terminal"),
            String::from("--force-media-title=piondes"),
            // mpv exige le format « --speed=valeur ».
            format!("--speed={speed}"),
        ];
        if let Some(start) = start_at.filter(|start| *start > 5.0) {
            args.push(format!("--start={start}"));
        }
        args.push(format!("--input-ipc-server={}", socket_path.display()));
        args.push(source.to_string());
        self.supervisor
            .spawn(move || {
                let mut command = tokio::process::Command::new(mpv_path.clone());
                for arg in args.clone() {
                    command.arg(arg);
                }
                command
            })
            .await
            .map_err(|err| PlayerError::Spawn(err.to_string()))?;
        // Attend que mpv crée la socket (sinon la première commande
        // tomberait sur une socket absente).
        let deadline = tokio::time::Instant::now() + IPC_CONNECT_TIMEOUT;
        loop {
            if !self.supervisor.running().await {
                return Err(PlayerError::Spawn("mpv s'est arrêté immédiatement".into()));
            }
            if socket_path.exists() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(PlayerError::Ipc("socket IPC non créée".into()));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    /// Arrêt gracieux (SIGTERM au groupe) — le superviseur récolte.
    pub async fn stop(&self) {
        self.supervisor.stop().await;
        *self.socket.lock().await = None;
    }

    /// Envoie une commande à mpv et attend sa réponse. Les arguments
    /// sont des valeurs JSON : `set_property` exige de vrais booléens.
    async fn command(
        &self,
        command: Vec<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, PlayerError> {
        let socket = self.socket.lock().await.clone();
        let Some(socket) = socket else {
            return Err(PlayerError::NotPlaying);
        };
        let mut stream = UnixStream::connect(&socket)
            .await
            .map_err(|err| PlayerError::Ipc(err.to_string()))?;
        let request_id = IPC_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = serde_json::json!({
            "command": command,
            "request_id": request_id,
        });
        stream
            .write_all(format!("{request}\n").as_bytes())
            .await
            .map_err(|err| PlayerError::Ipc(err.to_string()))?;
        // mpv écrit ses événements et les réponses sur le même flux :
        // on lit jusqu'à trouver la nôtre (par request_id).
        let mut lines = BufReader::new(stream).lines();
        loop {
            let Ok(Some(line)) = lines.next_line().await else {
                break;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if value.get("request_id").and_then(|id| id.as_u64()) == Some(request_id) {
                return match value.get("error").and_then(|e| e.as_str()) {
                    Some("success") => Ok(value.get("data").cloned()),
                    Some(error) => Err(PlayerError::Ipc(error.to_string())),
                    None => Err(PlayerError::Ipc("réponse inattendue".into())),
                };
            }
        }
        Err(PlayerError::Ipc("réponse perdue".into()))
    }

    /// Position instantanée et durée, en secondes (None si pas encore
    /// chargé).
    pub async fn position(&self) -> Result<(Option<f64>, Option<f64>), PlayerError> {
        let position = self
            .command(vec!["get_property".into(), "time-pos".into()])
            .await?;
        let duration = self
            .command(vec!["get_property".into(), "duration".into()])
            .await?;
        Ok((
            position.and_then(|v| v.as_f64()),
            duration.and_then(|v| v.as_f64()),
        ))
    }

    /// Fin de fichier atteinte (lecture terminée réellement, pas une
    /// simple interruption — POD-07).
    pub async fn eof_reached(&self) -> bool {
        matches!(
            self.command(vec!["get_property".into(), "eof-reached".into()])
                .await,
            Ok(Some(serde_json::Value::Bool(true)))
        )
    }

    /// Pause / reprise.
    pub async fn set_paused(&self, paused: bool) -> Result<(), PlayerError> {
        self.command(vec![
            "set_property".into(),
            "pause".into(),
            serde_json::Value::Bool(paused),
        ])
        .await
        .map(|_| ())
    }

    /// En pause ?
    pub async fn paused(&self) -> bool {
        matches!(
            self.command(vec!["get_property".into(), "pause".into()])
                .await,
            Ok(Some(serde_json::Value::Bool(true)))
        )
    }

    /// Déplacement absolu dans l'épisode.
    pub async fn seek(&self, position: f64) -> Result<(), PlayerError> {
        self.command(vec!["seek".into(), position.into(), "absolute".into()])
            .await
            .map(|_| ())
    }

    /// Vitesse de lecture (1.0 à 2.0, POD-08).
    pub async fn set_speed(&self, speed: f64) -> Result<(), PlayerError> {
        self.command(vec!["set_property".into(), "speed".into(), speed.into()])
            .await
            .map(|_| ())
    }

    /// Vitesse courante (utilisée par les tests d'intégration et le
    /// sprint téléchargements).
    #[allow(dead_code)]
    pub async fn speed(&self) -> f64 {
        self.command(vec!["get_property".into(), "speed".into()])
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
    }
}

/// Compteurs de nommage (socket IPC, requêtes IPC).
static PLAY_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static IPC_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Intégration lecture sur le gestionnaire : reprise de position
/// (POD-07), progression throttlée, fin réelle ≠ interruption, avance
/// automatique dans la file (POD-04/08).
impl super::PodcastManager {
    /// Lit un épisode (exclusivité des sources via le coordinateur).
    /// Reprise automatique : un épisode « en cours » repart de sa
    /// dernière position.
    pub async fn play(
        self: &std::sync::Arc<Self>,
        episode_id: &str,
    ) -> Result<(), super::PodcastError> {
        let Some(view) = self.episode_view(episode_id).await else {
            return Err(super::PodcastError::NotFound(episode_id.to_string()));
        };
        let progress = self.episode_progress(episode_id).await;
        let resume_at = match progress.state {
            crate::sources::podcast::models::PlaybackState::InProgress
                if progress.position > 5.0
                    && progress
                        .duration
                        .map(|duration| progress.position < duration - 30.0)
                        .unwrap_or(true) =>
            {
                Some(progress.position)
            }
            _ => None,
        };
        let (mpv_path, speed, preference) = {
            let config = self.config.read().await;
            (
                config.media_player_path.clone(),
                config.podcast_speed as f64,
                config.podcast_playback_mode,
            )
        };
        // Fichier local téléchargé ou flux distant, selon la
        // préférence (POD-05 : streaming / local).
        let source = self.resolve_source(&view.episode, preference).await?;
        self.player
            .play(&mpv_path, &source, resume_at, speed)
            .await
            .map_err(|err| super::PodcastError::Playback(err.to_string()))?;
        *self.current.lock().await = Some(episode_id.to_string());
        *self.speed.lock().await = speed;
        *self.paused.lock().await = false;
        *self.last_known.lock().await = (resume_at.unwrap_or(0.0), view.duration);
        // État « en cours », position de départ persistée : un arrêt
        // du serveur juste après garde la reprise.
        self.mutate_progress(episode_id, |progress| {
            progress.state = crate::sources::podcast::models::PlaybackState::InProgress;
            progress.position = resume_at.unwrap_or(0.0);
            progress.duration = progress.duration.or(view.duration);
            progress.last_played_at = Some(crate::sources::podcast::models::now_utc());
            progress.finished_at = None;
        })
        .await;
        self.spawn_watcher(episode_id.to_string());
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        Ok(())
    }

    /// Arrêt de la lecture : la position est sauvegardée avant l'arrêt
    /// de mpv — une interruption n'est jamais une fin (POD-07).
    pub async fn stop_playback(&self) {
        if let Some(episode_id) = self.queue_current().await {
            self.persist_last_known(&episode_id).await;
        }
        self.player.stop().await;
        *self.current.lock().await = None;
        *self.paused.lock().await = false;
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
    }

    /// Pause (repérable : reprise à la même position).
    pub async fn pause(&self) -> Result<(), super::PodcastError> {
        self.player
            .set_paused(true)
            .await
            .map_err(|err| super::PodcastError::Playback(err.to_string()))?;
        if let Some(episode_id) = self.queue_current().await {
            self.persist_last_known(&episode_id).await;
        }
        *self.paused.lock().await = true;
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        Ok(())
    }

    /// Reprise après pause.
    pub async fn resume(&self) -> Result<(), super::PodcastError> {
        self.player
            .set_paused(false)
            .await
            .map_err(|err| super::PodcastError::Playback(err.to_string()))?;
        *self.paused.lock().await = false;
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        Ok(())
    }

    /// Déplacement dans l'épisode.
    pub async fn seek(&self, position: f64) -> Result<(), super::PodcastError> {
        self.player
            .seek(position.max(0.0))
            .await
            .map_err(|err| super::PodcastError::Playback(err.to_string()))?;
        if let Some(episode_id) = self.queue_current().await {
            self.mutate_progress(&episode_id, |progress| {
                progress.position = position.max(0.0);
            })
            .await;
        }
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        Ok(())
    }

    /// Saute en avant/arrière de `podcast_skip_seconds` (POD-08).
    pub async fn skip(&self, forward: bool) -> Result<(), super::PodcastError> {
        let (position, duration) = self
            .player
            .position()
            .await
            .map_err(|err| super::PodcastError::Playback(err.to_string()))?;
        let Some(position) = position else {
            return Ok(());
        };
        let skip = self.config.read().await.podcast_skip_seconds as f64;
        let target = if forward {
            position + skip
        } else {
            (position - skip).max(0.0)
        };
        if let Some(duration) = duration {
            if target > duration - 1.0 {
                return Ok(());
            }
        }
        self.seek(target).await
    }

    /// Vitesse de lecture (persistée dans la configuration, POD-08).
    pub async fn set_speed(&self, speed: f64) -> Result<(), super::PodcastError> {
        let speed = speed.clamp(0.5, 4.0);
        self.player
            .set_speed(speed)
            .await
            .map_err(|err| super::PodcastError::Playback(err.to_string()))?;
        *self.speed.lock().await = speed;
        {
            let mut config = self.config.write().await;
            config.podcast_speed = speed as f32;
            if let Err(err) = config.save(&self.config_path) {
                tracing::warn!(error = %err, "vitesse non persistée");
            }
        }
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        Ok(())
    }

    /// Marque un épisode lu / non lu / réinitialisé (POD-07).
    pub async fn mark_state(
        &self,
        episode_id: &str,
        mark: EpisodeMark,
    ) -> Result<(), super::PodcastError> {
        if self.episode_view(episode_id).await.is_none() {
            return Err(super::PodcastError::NotFound(episode_id.to_string()));
        }
        self.mutate_progress(episode_id, |progress| match mark {
            EpisodeMark::Read => {
                progress.state = crate::sources::podcast::models::PlaybackState::Finished;
                progress.finished_at = Some(crate::sources::podcast::models::now_utc());
            }
            EpisodeMark::Unread => {
                progress.state = crate::sources::podcast::models::PlaybackState::Unread;
                progress.position = 0.0;
                progress.finished_at = None;
            }
            EpisodeMark::Reset => {
                progress.state = crate::sources::podcast::models::PlaybackState::InProgress;
                progress.position = 0.0;
                progress.finished_at = None;
            }
        })
        .await;
        // Un épisode marqué lu quitte la file (comme Podcast Addict).
        if matches!(mark, EpisodeMark::Read) {
            self.queue_remove(episode_id).await;
        }
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastLibraryChanged);
        Ok(())
    }

    /// État de lecture (UI, coordinateur, tests).
    pub async fn playback_status(&self) -> PlaybackStatus {
        let current = self.queue_current().await;
        let running = self.player.running().await;
        let episode = match (&current, running) {
            (Some(episode_id), true) => self.episode_view(episode_id).await,
            _ => None,
        };
        let (position, duration) = *self.last_known.lock().await;
        PlaybackStatus {
            episode,
            position: if current.is_some() && running {
                Some(position)
            } else {
                None
            },
            duration,
            paused: *self.paused.lock().await,
            speed: *self.speed.lock().await,
            queue_length: self.queue_len().await,
        }
    }

    /// Progression en mémoire (mutateurs ci-dessus).
    pub(crate) async fn mutate_progress(
        &self,
        episode_id: &str,
        mutate: impl FnOnce(&mut crate::sources::podcast::models::EpisodeProgress),
    ) {
        let mut book = self.progress.write().await;
        let entry = book.episodes.entry(episode_id.to_string()).or_default();
        mutate(entry);
        if let Err(err) = super::storage::save_progress(&self.files, &book) {
            tracing::warn!(error = %err, "progression non persistée");
        }
    }

    /// Sauvegarde la dernière position connue d'un épisode.
    async fn persist_last_known(&self, episode_id: &str) {
        let (position, duration) = *self.last_known.lock().await;
        self.mutate_progress(episode_id, |progress| {
            progress.position = position;
            progress.duration = progress.duration.or(duration);
        })
        .await;
    }

    /// Surveille la lecture : position sauvegardée régulièrement, fin
    /// réelle détectée (eof) — une interruption ou un arrêt de mpv
    /// n'est jamais une fin. Fin réelle ⇒ épisode terminé, retiré de
    /// la file, avance automatique si activée.
    fn spawn_watcher(self: &std::sync::Arc<Self>, episode_id: String) {
        let manager = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            let mut since_save = 0u32;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                let current = manager.queue_current().await;
                if current.as_deref() != Some(episode_id.as_str()) {
                    return; // un autre épisode a pris la main
                }
                if !manager.player.running().await {
                    // mpv est sorti. Deux cas, tranchés par la dernière
                    // position connue : proche de la durée = fin réelle
                    // (mpv sort de lui-même en fin de fichier) ; sinon
                    // interruption (crash, kill, réseau) — jamais une
                    // fin (POD-07).
                    let (position, duration) = *manager.last_known.lock().await;
                    let natural_end = duration
                        .map(|duration| position >= duration - 2.0)
                        .unwrap_or(false);
                    if natural_end {
                        manager.episode_finished(&episode_id).await;
                        return;
                    }
                    manager.persist_last_known(&episode_id).await;
                    if manager.queue_current().await.as_deref() == Some(episode_id.as_str()) {
                        *manager.current.lock().await = None;
                        let _ = manager
                            .events
                            .send(crate::api::ws::Event::PodcastPlaybackChanged);
                    }
                    return;
                }
                if let Ok((Some(position), duration)) = manager.player.position().await {
                    *manager.last_known.lock().await = (position, duration);
                    since_save += 1;
                    if since_save >= 3 {
                        // Sauvegarde throttlée (~3 s) : la reprise est
                        // précise sans user la carte SD.
                        since_save = 0;
                        manager.persist_last_known(&episode_id).await;
                    }
                    *manager.paused.lock().await = manager.player.paused().await;
                    let _ = manager
                        .events
                        .send(crate::api::ws::Event::PodcastPlaybackChanged);
                }
                // Fin réelle : eof explicite, ou position collée à la
                // durée connue.
                let finished = manager.player.eof_reached().await;
                if !finished {
                    let (position, duration) = *manager.last_known.lock().await;
                    if let Some(duration) = duration {
                        if position >= duration - 2.0 {
                            // Laisse mpv atteindre eof (ou sortir) pour
                            // distinguer fin et seek en fin de fichier.
                            continue;
                        }
                    }
                }
                if finished {
                    manager.episode_finished(&episode_id).await;
                    return;
                }
            }
        });
    }

    /// Fin réelle de l'épisode : marqué terminé, retiré de la file,
    /// avance automatique vers le prochain épisode si activée.
    async fn episode_finished(self: &std::sync::Arc<Self>, episode_id: &str) {
        let (_, duration) = *self.last_known.lock().await;
        self.mutate_progress(episode_id, |progress| {
            progress.state = crate::sources::podcast::models::PlaybackState::Finished;
            progress.finished_at = Some(crate::sources::podcast::models::now_utc());
            if let Some(duration) = duration {
                progress.position = duration;
                progress.duration = Some(duration);
            }
        })
        .await;
        self.queue_remove(episode_id).await;
        self.player.stop().await;
        *self.current.lock().await = None;
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastLibraryChanged);
        let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
        let _ = self
            .events
            .send(crate::api::ws::Event::PodcastPlaybackChanged);
        if self.config.read().await.podcast_auto_advance {
            if let Some(next) = self.take_next(None).await {
                tracing::info!(episode = %next, "épisode suivant dans la file");
                if let Err(err) = self.play(&next).await {
                    tracing::warn!(error = %err, "avance automatique impossible");
                }
            }
        }
    }
}

/// Marquage manuel d'un épisode (POD-07).
#[derive(Debug, Clone, Copy)]
pub enum EpisodeMark {
    Read,
    Unread,
    Reset,
}

/// État de lecture exposé à l'UI.
#[derive(Debug, serde::Serialize)]
pub struct PlaybackStatus {
    pub episode: Option<crate::sources::podcast::models::EpisodeView>,
    pub position: Option<f64>,
    pub duration: Option<f64>,
    pub paused: bool,
    pub speed: f64,
    pub queue_length: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un vrai fichier audio minimal : quelques secondes de silence
    /// WAV produit en mémoire — mpv le lit réellement.
    fn wav_of(dir: &std::path::Path, seconds: u32) -> std::path::PathBuf {
        // Silence mono 8 kHz 16 bits, la durée demandée.
        let samples: u32 = 8000 * seconds;
        let data_len: u32 = samples * 2;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        let riff_len: u32 = 36 + data_len;
        wav.extend_from_slice(&riff_len.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&8000u32.to_le_bytes()); // échantillons/s
        wav.extend_from_slice(&16000u32.to_le_bytes()); // octets/s
        wav.extend_from_slice(&2u16.to_le_bytes()); // alignement
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend(std::iter::repeat_n(0u8, data_len as usize));
        let path = dir.join("silence.wav");
        std::fs::write(&path, wav).expect("wav de test");
        path
    }

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "piondes-podcast-player-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("répertoire");
        dir
    }

    #[tokio::test]
    async fn plays_seeks_and_reports_position() {
        let dir = test_dir("play");
        let wav = wav_of(&dir, 2);
        let player = PodcastPlayer::new();
        player
            .play("mpv", wav.to_str().unwrap(), None, 1.0)
            .await
            .expect("lancement mpv");
        // Laisse mpv charger et jouer un peu.
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let (position, duration) = player.position().await.expect("position");
        assert!(position.is_some(), "une position est rendue");
        let duration = duration.expect("durée rendue");
        assert!(
            (duration - 2.0).abs() < 0.1,
            "durée attendue 2 s : {duration}"
        );
        // Seek au milieu.
        player.seek(1.0).await.expect("seek");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let (position, _) = player.position().await.expect("position après seek");
        let position = position.expect("position");
        assert!(
            (0.9..=1.4).contains(&position),
            "position après seek : {position}"
        );
        // Pause puis reprise.
        player.set_paused(true).await.expect("pause");
        assert!(player.paused().await, "en pause");
        player.set_paused(false).await.expect("reprise");
        player.stop().await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!player.running().await, "arrêté");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn starts_at_position_for_resume() {
        // Reprise sur un fichier de 10 s : --start à 7 s (le lecteur ne
        // reprend que les positions > 5 s).
        let dir = test_dir("resume");
        let wav = wav_of(&dir, 10);
        let player = PodcastPlayer::new();
        player
            .play("mpv", wav.to_str().unwrap(), Some(7.0), 1.0)
            .await
            .expect("lancement avec reprise");
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let (position, _) = player.position().await.expect("position");
        let position = position.expect("position");
        assert!(
            position >= 6.9,
            "la lecture démarre vers 7 s (reprise) : {position}"
        );
        player.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn speed_is_applied() {
        let dir = test_dir("speed");
        let wav = wav_of(&dir, 2);
        let player = PodcastPlayer::new();
        player
            .play("mpv", wav.to_str().unwrap(), None, 1.5)
            .await
            .expect("lancement à 1,5x");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let speed = player.speed().await;
        assert!((speed - 1.5).abs() < 0.01, "vitesse : {speed}");
        player.set_speed(2.0).await.expect("changement de vitesse");
        assert!((player.speed().await - 2.0).abs() < 0.01);
        player.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn eof_is_detected_after_natural_end() {
        let dir = test_dir("eof");
        let wav = wav_of(&dir, 2);
        let player = PodcastPlayer::new();
        // À 4x, 2 s de silence durent 0,5 s.
        player
            .play("mpv", wav.to_str().unwrap(), None, 4.0)
            .await
            .expect("lancement rapide");
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(
            player.eof_reached().await || !player.running().await,
            "fin atteinte (eof ou mpv sorti)"
        );
        player.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
