//! Lecteur MPV de la source Cast.
//!
//! vibecast ne joue pas : il livre l'URL du flux au joueur enregistré
//! sur son pont WebSocket. piondes est ce joueur : mpv décode le flux
//! (DASH YouTube ou média direct) et sort vers le sink PipeWire par
//! défaut — donc traverse le DSP et le partage multiroom comme toute
//! source locale. Le pilotage (position, pause, seek, volume) passe par
//! la socket IPC de mpv, sur le modèle du lecteur podcast.

use std::path::{Path, PathBuf};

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
        // Socket IPC hors /tmp : $XDG_RUNTIME_DIR (0700, par utilisateur),
        // repli temporaire si indisponible ou non créable.
        let socket_path = match ipc_socket_dir() {
            Ok(dir) => dir.join(format!(
                "cast-{}.{}.sock",
                std::process::id(),
                PLAY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            )),
            Err(dir) => dir.join(format!(
                "piondes-cast-{}.{}.sock",
                std::process::id(),
                PLAY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            )),
        };
        // Retire la socket de la lecture précédente (mpv la supprime en
        // quittant normalement ; ce nettoyage couvre l'arrêt forcé).
        if let Some(previous) = self.socket.lock().await.replace(socket_path.clone()) {
            let _ = std::fs::remove_file(&previous);
        }
        let mpv_path = mpv_path.to_string();
        let url = url.to_string();
        let args = mpv_args(&socket_path, &url, start_at, title);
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
    /// La socket IPC est retirée du disque.
    pub async fn stop(&self) {
        self.supervisor.stop().await;
        if let Some(socket) = self.socket.lock().await.take() {
            let _ = std::fs::remove_file(&socket);
        }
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

/// Répertoire des sockets IPC de Cast : `$XDG_RUNTIME_DIR/piondes`,
/// créé en 0700 (le repli est la racine du répertoire temporaire,
/// renvoyée en `Err` pour rester contrôlé par l'appelant).
fn ipc_socket_dir() -> Result<PathBuf, PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("piondes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let create = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir);
        let create = if create.is_err() && dir.is_dir() {
            Ok(())
        } else {
            create
        };
        if create.is_ok() {
            let mode = std::fs::metadata(&dir)
                .map(|meta| meta.permissions().mode())
                .unwrap_or(0o700);
            if mode & 0o777 != 0o700 {
                let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            }
            return Ok(dir);
        }
    }
    #[cfg(not(unix))]
    {
        if std::fs::create_dir_all(&dir).is_ok() {
            return Ok(dir);
        }
    }
    Err(std::env::temp_dir())
}

/// Ligne de commande mpv d'une lecture Cast (fonction pure, testée) :
/// `--ytdl=no` neutralise le hook yt-dlp (l'URL vient d'un appareil du
/// LAN), `--no-config` ignore la config utilisateur, `--audio-display=no`
/// et `--no-video` garantissent l'audio seul, `--network-timeout` borne
/// l'ouverture d'un flux mort.
pub fn mpv_args(socket_path: &Path, url: &str, start_at: f64, title: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = vec![
        // stderr visible au niveau warn (journalisé par le superviseur) :
        // --really-quiet masquait aussi les erreurs d'ouverture de flux.
        "--no-video".into(),
        "--msg-level=all=error".into(),
        "--no-terminal".into(),
        // mpv reste en vie à la fin de fichier : le tick d'état lit
        // `eof-reached` par IPC et rapporte IDLE/FINISHED au pont
        // (l'avance de file côté vibecast en dépend), puis arrête
        // mpv ; sans cela mpv quitte et la fin n'est pas
        // distinguable d'un crash.
        "--keep-open=always".into(),
        // Durcissement : l'URL du flux est fournie par un appareil du
        // LAN — pas de hook yt-dlp, pas de config utilisateur, pas de
        // couche d'affichage audio, ouverture réseau bornée.
        "--ytdl=no".into(),
        "--no-config".into(),
        "--audio-display=no".into(),
        "--network-timeout=15".into(),
    ];
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        // Un seul argument argv : le titre ne peut pas être interprété
        // comme une option mpv.
        args.push(format!("--force-media-title={title}"));
    }
    if start_at > 5.0 {
        args.push(format!("--start={start_at}"));
    }
    args.push(format!("--input-ipc-server={}", socket_path.display()));
    args.push(url.to_string());
    args
}

static PLAY_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static IPC_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpv_args_hardening_flags_present() {
        let args = mpv_args(
            Path::new("/run/user/1000/piondes/cast.sock"),
            "https://x/aac",
            0.0,
            None,
        );
        for flag in [
            "--no-video",
            "--ytdl=no",
            "--no-config",
            "--audio-display=no",
            "--network-timeout=15",
            "--keep-open=always",
        ] {
            assert!(args.contains(&flag.to_string()), "{flag} absent");
        }
        assert!(args
            .iter()
            .any(|arg| arg.starts_with("--input-ipc-server=")));
        assert_eq!(args.last().unwrap(), "https://x/aac");
        assert!(!args.iter().any(|arg| arg.starts_with("--start=")));
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--force-media-title=")));
    }

    #[test]
    fn mpv_args_start_and_title_only_when_meaningful() {
        let args = mpv_args(Path::new("/s"), "https://x", 42.0, Some("Mon titre"));
        assert!(args.contains(&"--start=42".to_string()));
        assert!(args.contains(&"--force-media-title=Mon titre".to_string()));
        // Position courte (< 5 s) : pas de reprise.
        let args = mpv_args(Path::new("/s"), "https://x", 3.0, Some(""));
        assert!(!args.iter().any(|arg| arg.starts_with("--start=")));
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--force-media-title=")));
    }
}
