//! Lecteur MPV de la source Cast.
//!
//! vibecast ne joue pas : il livre l'URL du flux au joueur enregistré
//! sur son pont WebSocket. piondes est ce joueur : mpv décode le flux
//! (DASH YouTube ou média direct) et sort vers le sink PipeWire par
//! défaut — donc traverse le DSP et le partage multiroom comme toute
//! source locale. Le pilotage (position, pause, seek, volume) passe par
//! la socket IPC de mpv, sur le modèle du lecteur podcast.

use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use crate::process::ProcessSupervisor;

/// Délai d'attente de la socket IPC de mpv après le lancement.
const IPC_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error("impossible de lancer mpv : {0}")]
    Spawn(String),
    #[error("mpv ne répond pas (IPC) : {0}")]
    Ipc(String),
    #[error("aucune lecture en cours")]
    NotPlaying,
}

/// Lecteur Cast : un superviseur mpv + une socket IPC renouvelée à
/// chaque lecture (jamais de réponse d'un mpv précédent).
pub struct CastPlayer {
    supervisor: ProcessSupervisor,
    socket: Mutex<Option<PathBuf>>,
}

impl CastPlayer {
    pub fn new() -> Self {
        Self {
            // stderr de mpv journalisé : les flux DASH du provider YouTube
            // peuvent mourir à l'ouverture (manifeste proxifié) et c'est
            // la seule façon de voir pourquoi mpv s'arrête.
            supervisor: ProcessSupervisor::new("cast-mpv").with_stderr_trace(),
            socket: Mutex::new(None),
        }
    }

    /// Le lecteur vit-il ?
    pub async fn running(&self) -> bool {
        self.supervisor.running().await
    }

    /// Lance la lecture d'un flux à partir d'une position donnée
    /// (reprise de session demandée par le sender).
    pub async fn play(
        &self,
        mpv_path: &str,
        url: &str,
        start_at: f64,
        title: Option<&str>,
    ) -> Result<(), PlayerError> {
        self.supervisor.stop().await;
        let socket_path = std::env::temp_dir().join(format!(
            "piondes-cast-{}.{}.sock",
            std::process::id(),
            PLAY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        *self.socket.lock().await = Some(socket_path.clone());
        let mpv_path = mpv_path.to_string();
        let url = url.to_string();
        let mut args: Vec<String> = vec![
            String::from("--no-video"),
            // stderr visible au niveau warn (journalisé par le supervisor) :
            // --really-quiet masquait aussi les erreurs d'ouverture de flux.
            String::from("--msg-level=all=error"),
            String::from("--no-terminal"),
            // mpv reste en vie à la fin de fichier : le tick d'état lit
            // `eof-reached` par IPC et rapporte IDLE/FINISHED au pont
            // (l'avance de file côté vibecast en dépend), puis arrête
            // mpv ; sans cela mpv quitte et la fin n'est pas
            // distinguable d'un crash.
            String::from("--keep-open=always"),
        ];
        if let Some(title) = title {
            args.push(format!("--force-media-title={title}"));
        }
        if start_at > 5.0 {
            args.push(format!("--start={start_at}"));
        }
        args.push(format!("--input-ipc-server={}", socket_path.display()));
        args.push(url);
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

    /// Envoie une commande à mpv et attend sa réponse.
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

    /// Position instantanée et durée, en secondes (None si pas chargé).
    pub async fn position(&self) -> (Option<f64>, Option<f64>) {
        let position = self
            .command(vec!["get_property".into(), "time-pos".into()])
            .await;
        let duration = self
            .command(vec!["get_property".into(), "duration".into()])
            .await;
        (
            position.ok().flatten().and_then(|v| v.as_f64()),
            duration.ok().flatten().and_then(|v| v.as_f64()),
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

    /// Déplacement absolu dans le média (seek du sender Cast).
    pub async fn seek(&self, position: f64) -> Result<(), PlayerError> {
        self.command(vec!["seek".into(), position.into(), "absolute".into()])
            .await
            .map(|_| ())
    }

    /// Volume du lecteur (commande Volume du sender Cast), 0-100.
    pub async fn set_volume(&self, volume: f64) -> Result<(), PlayerError> {
        self.command(vec!["set_property".into(), "volume".into(), volume.into()])
            .await
            .map(|_| ())
    }

    /// Fin de fichier atteinte (le sender voit la lecture finir).
    pub async fn eof_reached(&self) -> bool {
        matches!(
            self.command(vec!["get_property".into(), "eof-reached".into()])
                .await,
            Ok(Some(serde_json::Value::Bool(true)))
        )
    }
}

static PLAY_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static IPC_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
