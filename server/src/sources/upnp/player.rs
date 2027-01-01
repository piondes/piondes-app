//! Lecteur UPnP : mpv piloté par le canal IPC partagé (`mpv_ipc`),
//! avec un **trait injectable** pour les tests (faux lecteur sans
//! mpv — la CI n'en a pas, cf. règles du dépôt).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use crate::process::ProcessSupervisor;
use crate::sources::mpv_ipc::{PlayerChannel, IPC_SOCKET_TIMEOUT};

/// Future boxée des méthodes du lecteur, liée à l'emprunt du lecteur
/// (trait objet sans async_trait, pas de nouvelle dépendance).
type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Lecteur d'un renderer UPnP : un média à la fois, borné par
/// échéances IPC (un mpv bloqué ne fige jamais le handler SOAP).
pub(crate) trait UpnpPlayer: Send + Sync {
    /// Lance la lecture d'une URI (http/https validée en amont) à une
    /// position donnée (reprise). Tuer le média précédent est à la
    /// charge du lecteur (comme `CastPlayer::play`).
    fn play<'a>(&'a self, uri: String, start_at: f64) -> BoxFut<'a, Result<(), String>>;
    fn pause<'a>(&'a self) -> BoxFut<'a, ()>;
    fn resume<'a>(&'a self) -> BoxFut<'a, ()>;
    /// Seek absolu en secondes.
    fn seek<'a>(&'a self, position: f64) -> BoxFut<'a, Result<(), String>>;
    /// Arrêt du lecteur (le renderer reste découvrable).
    fn stop<'a>(&'a self) -> BoxFut<'a, ()>;
    /// (position, durée) observées, secondes.
    fn position<'a>(&'a self) -> BoxFut<'a, (Option<f64>, Option<f64>)>;
    /// Lecture en pause ? (réservé aux sémantiques futures du
    /// `LastChange` — l'état de pause vit dans le transport).
    #[allow(dead_code)]
    fn paused<'a>(&'a self) -> BoxFut<'a, bool>;
    /// Titre ICY du flux radio (`icy-title`, propriété mpv
    /// `metadata`) — alimente `CurrentTrackMetaData` en cours de
    /// lecture (U3).
    fn icy_title<'a>(&'a self) -> BoxFut<'a, Option<String>>;
    /// Fin de fichier atteinte.
    fn eof<'a>(&'a self) -> BoxFut<'a, bool>;
    /// Le lecteur vit-il ? (un PLAYING sans lecteur vivant est un mensonge.)
    fn running<'a>(&'a self) -> BoxFut<'a, bool>;
}

/// Lecteur réel : superviseur mpv + canal IPC persistant renouvelé à
/// chaque lecture. Le flag `--keep-open=always` garde mpv en vie à la
/// fin du média : `eof_reached` est observable (même raisonnement que
/// le lecteur Cast, cf. CAST_HARDENING R4).
pub(crate) struct MpvPlayer {
    supervisor: ProcessSupervisor,
    channel: tokio::sync::Mutex<Option<PlayerChannel>>,
    counter: std::sync::atomic::AtomicUsize,
}

impl MpvPlayer {
    pub(crate) fn new() -> Self {
        sweep_stale_sockets(
            &crate::sources::mpv_ipc::socket_dir().unwrap_or_else(|fallback| fallback),
        );
        Self {
            supervisor: ProcessSupervisor::new("upnp-mpv").with_stderr_trace(),
            channel: tokio::sync::Mutex::new(None),
            counter: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Chemin de socket IPC unique pour cette lecture : préfixe
    /// `upnp-` (règle du tueur d'orphelins, `stale.rs`).
    fn socket_path(&self) -> PathBuf {
        let n = self
            .counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::sources::mpv_ipc::socket_dir()
            .unwrap_or_else(|dir| dir)
            .join(format!("upnp-{}.{}.sock", std::process::id(), n))
    }
}

impl UpnpPlayer for MpvPlayer {
    fn play<'a>(&'a self, uri: String, start_at: f64) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async move {
            // Un lancement à la fois : le superviseur ne porte qu'un
            // mpv (relancer tuerait le précédent en cours d'appel).
            let mut guard = self.channel.lock().await;
            self.supervisor.stop().await;
            if let Some(channel) = guard.take() {
                let _ = std::fs::remove_file(channel.socket_path());
            }
            let socket_path = self.socket_path();
            let args = mpv_args(&socket_path, &uri, start_at);
            let supervisor = &self.supervisor;
            supervisor
                .spawn(move || {
                    let mut command = tokio::process::Command::new("mpv");
                    for arg in args.clone() {
                        command.arg(arg);
                    }
                    command
                })
                .await
                .map_err(|err| err.to_string())?;
            let deadline = tokio::time::Instant::now() + IPC_SOCKET_TIMEOUT;
            loop {
                if !supervisor.running().await {
                    return Err("mpv s'est arrêté immédiatement".into());
                }
                if socket_path.exists() {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err("socket IPC non créée".into());
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            let channel = PlayerChannel::open(&socket_path)
                .await
                .map_err(|err| err.to_string())?;
            channel
                .observe_properties_list(&crate::sources::mpv_ipc::UPNP_OBSERVED)
                .await;
            *guard = Some(channel);
            Ok(())
        })
    }

    fn pause<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move {
            if let Some(channel) = self.channel.lock().await.as_ref() {
                let _ = channel
                    .command(vec![
                        "set_property".into(),
                        "pause".into(),
                        serde_json::Value::Bool(true),
                    ])
                    .await;
            }
        })
    }

    fn resume<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move {
            if let Some(channel) = self.channel.lock().await.as_ref() {
                let _ = channel
                    .command(vec![
                        "set_property".into(),
                        "pause".into(),
                        serde_json::Value::Bool(false),
                    ])
                    .await;
            }
        })
    }

    fn seek<'a>(&'a self, position: f64) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async move {
            let guard = self.channel.lock().await;
            let Some(channel) = guard.as_ref() else {
                return Err("aucune lecture en cours".into());
            };
            channel
                .command(vec!["seek".into(), position.into(), "absolute".into()])
                .await
                .map(|_| ())
                .map_err(|err| err.to_string())
        })
    }

    fn stop<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.supervisor.stop().await;
            if let Some(channel) = self.channel.lock().await.take() {
                let _ = std::fs::remove_file(channel.socket_path());
            }
        })
    }

    fn position<'a>(&'a self) -> BoxFut<'a, (Option<f64>, Option<f64>)> {
        Box::pin(async move {
            let guard = self.channel.lock().await;
            let Some(channel) = guard.as_ref() else {
                return (None, None);
            };
            (
                channel.observed(|state| state.position),
                channel.observed(|state| state.duration),
            )
        })
    }

    fn paused<'a>(&'a self) -> BoxFut<'a, bool> {
        Box::pin(async move {
            let guard = self.channel.lock().await;
            let Some(channel) = guard.as_ref() else {
                return false;
            };
            channel.observed(|state| state.paused)
        })
    }

    fn icy_title<'a>(&'a self) -> BoxFut<'a, Option<String>> {
        Box::pin(async move {
            let guard = self.channel.lock().await;
            let channel = guard.as_ref()?;
            channel.observed(|state| state.icy_title.clone())
        })
    }

    fn eof<'a>(&'a self) -> BoxFut<'a, bool> {
        Box::pin(async move {
            let guard = self.channel.lock().await;
            let Some(channel) = guard.as_ref() else {
                return false;
            };
            channel.observed(|state| state.eof_reached)
        })
    }

    fn running<'a>(&'a self) -> BoxFut<'a, bool> {
        Box::pin(async move { self.supervisor.running().await })
    }
}

/// Nettoyage des sockets IPC orphelines (U5) : une extinction brutale
/// (SIGKILL du serveur) ne peut pas exécuter le retrait fait par
/// `stop` — les fichiers `upnp-<pid>.<n>.sock` d'un serveur mort
/// restent sur disque. Au démarrage du lecteur, on retire ceux dont
/// le processus propriétaire (`<pid>` du nom, le serveur) n'existe
/// plus ; une socket appartenant à un processus vivant (ce serveur ou
/// une autre instance) n'est jamais touchée.
pub(crate) fn sweep_stale_sockets(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let me = std::process::id();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        let Some(rest) = name.strip_prefix("upnp-") else {
            continue;
        };
        let Some(owner) = rest
            .split('.')
            .next()
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if owner == me
            || std::path::Path::new("/proc")
                .join(owner.to_string())
                .exists()
        {
            continue;
        }
        if std::fs::remove_file(entry.path()).is_ok() {
            tracing::debug!(socket = %name, "UPnP : socket IPC orpheline retirée");
        }
    }
}

/// Ligne de commande mpv d'une lecture UPnP (fonction pure, testée) :
/// l'URI est validée en amont (http/https, pas de loopback — le
/// renderer n'est pas un relais vers l'API locale) et passe **en
/// dernier argument** : jamais interprétée comme une option. Pas de
/// hook yt-dlp ni de config utilisateur, audio seul, ouverture réseau
/// bornée, scripts désactivés.
pub(crate) fn mpv_args(socket_path: &Path, uri: &str, start_at: f64) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--no-video".into(),
        "--msg-level=all=error".into(),
        "--no-terminal".into(),
        // mpv survit à la fin du média : `eof-reached` est observable
        // (la boucle de surveillance mène la machine d'états à STOPPED
        // avec position = durée).
        "--keep-open=always".into(),
        "--ytdl=no".into(),
        "--no-config".into(),
        "--load-scripts=no".into(),
        "--audio-display=no".into(),
        "--network-timeout=15".into(),
        "--user-agent=PiOndes".into(),
    ];
    if start_at > 0.0 {
        args.push(format!("--start={start_at}"));
    }
    args.push(format!("--input-ipc-server={}", socket_path.display()));
    args.push(uri.to_string());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U5 : le nettoyage retire les sockets de serveurs morts, garde
    /// celles des processus vivants (le nôtre, un pid existant).
    #[test]
    fn sweep_retire_les_sockets_des_processus_morts() {
        let dir = std::env::temp_dir().join(format!("piondes-upnp-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dead = dir.join(format!("upnp-{}.0.sock", u32::MAX - 1));
        let mine = dir.join(format!("upnp-{}.0.sock", std::process::id()));
        let other_alive = dir.join("upnp-1.0.sock"); // pid 1 = init, vivant
        std::fs::write(&dead, b"").unwrap();
        std::fs::write(&mine, b"").unwrap();
        std::fs::write(&other_alive, b"").unwrap();
        sweep_stale_sockets(&dir);
        assert!(!dead.exists(), "la socket du processus mort est retirée");
        assert!(mine.exists(), "la socket du serveur courant est gardée");
        assert!(
            other_alive.exists(),
            "la socket d'un processus vivant est gardée"
        );
        let _ = std::fs::remove_file(&mine);
        let _ = std::fs::remove_file(&other_alive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mpv_args_durcis_et_uri_derniere() {
        let args = mpv_args(
            Path::new("/run/upnp-1.0.sock"),
            "http://192.168.1.50/a.mp3",
            12.5,
        );
        for flag in [
            "--no-video",
            "--ytdl=no",
            "--no-config",
            "--load-scripts=no",
            "--user-agent=PiOndes",
            "--keep-open=always",
            "--network-timeout=15",
        ] {
            assert!(args.contains(&flag.to_string()), "{flag} absent");
        }
        assert!(args
            .iter()
            .any(|arg| arg.starts_with("--input-ipc-server=") && arg.contains("upnp-")));
        assert!(args.contains(&"--start=12.5".to_string()));
        // L'URI en dernier : un `--` ne serait pas de trop, mais
        // jamais d'option interprétable (l'URI est validée en amont).
        assert_eq!(args.last().unwrap(), "http://192.168.1.50/a.mp3");
        // Position nulle : pas de --start.
        let args = mpv_args(Path::new("/s"), "http://x/a", 0.0);
        assert!(!args.iter().any(|arg| arg.starts_with("--start=")));
    }
}
