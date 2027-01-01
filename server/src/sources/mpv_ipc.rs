//! Canal IPC mpv partagé (U1.2 de `plans/UPNP_PLAN.md`).
//!
//! Une **connexion persistante par lecture** (plus une connexion par
//! appel — jusqu'à trois par seconde en lecture) : une tâche lectrice
//! corrèle les réponses par `request_id` et met à jour les propriétés
//! observées (`observe_property`). **Chaque commande porte une
//! échéance** (1,5 s, envoi et réponse compris) : un mpv bloqué à
//! l'ouverture d'un flux réseau ne peut pas figer son appelant (cf.
//! plans/CAST_HARDENING_PLAN.md, P8).
//!
//! Déplacement pur depuis `sources/cast/player.rs` (U1.2) : le lecteur
//! Cast est le premier utilisateur, son comportement est inchangé. Le
//! lecteur podcast garde ses connexions ponctuelles (`podcast/
//! playback.rs`) — **dette notée** : migration hors périmètre. Le
//! renderer UPnP (U2) réutilisera ce canal avec sa propre liste de
//! propriétés observées (`observe_properties_list`, cf. U3 :
//! `metadata`, `idle-active`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, Mutex};

/// Délai d'attente de la socket IPC de mpv après le lancement (elle
/// apparaît quand mpv a fini de s'initialiser).
pub(crate) const IPC_SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
/// Échéance d'une commande IPC : un mpv bloqué ne doit jamais figer la
/// boucle de l'appelant.
pub(crate) const IPC_COMMAND_TIMEOUT: Duration = Duration::from_millis(1500);
/// Le journal des dépassements d'échéance est limité : au plus un
/// avertissement par cet intervalle.
pub(crate) const IPC_WARN_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error("impossible de lancer mpv : {0}")]
    Spawn(String),
    #[error("mpv ne répond pas (IPC) : {0}")]
    Ipc(String),
    #[error("aucune lecture en cours")]
    NotPlaying,
}

/// Propriétés observées en continu de mpv (état lu sans I/O). Le jeu
/// actuel est celui du lecteur Cast ; le renderer UPnP ajoutera les
/// siennes en U3 (`metadata`, `idle-active`).
#[derive(Default)]
pub(crate) struct Observed {
    pub(crate) position: Option<f64>,
    pub(crate) duration: Option<f64>,
    pub(crate) paused: bool,
    pub(crate) eof_reached: bool,
    /// Titre ICY du flux (`icy-title` dans la propriété mpv
    /// `metadata`, U3 du renderer UPnP).
    pub(crate) icy_title: Option<String>,
}

/// Résultat d'une commande IPC, véhiculé par le canal `oneshot`.
type IpcReply = Result<Option<serde_json::Value>, String>;

/// Liste de propriétés observées par le lecteur Cast (jeu par défaut
/// de [`PlayerChannel::observe_properties`]).
const CAST_OBSERVED: [(u64, &str); 4] = [
    (1, "time-pos"),
    (2, "duration"),
    (3, "pause"),
    (4, "eof-reached"),
];

/// Liste du renderer UPnP (U3) : le jeu du lecteur Cast plus
/// `metadata` (titre ICY du flux radio).
pub(crate) const UPNP_OBSERVED: [(u64, &str); 5] = [
    CAST_OBSERVED[0],
    CAST_OBSERVED[1],
    CAST_OBSERVED[2],
    CAST_OBSERVED[3],
    (5, "metadata"),
];

/// Connexion IPC persistante vers un mpv vivant : writer partagé,
/// réponses corrélées par `request_id`, état observé en lecture pure.
#[derive(Clone)]
pub(crate) struct PlayerChannel {
    socket: PathBuf,
    writer: mpsc::Sender<String>,
    next_request_id: Arc<AtomicU64>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<IpcReply>>>>,
    observed: Arc<RwLock<Observed>>,
}

impl PlayerChannel {
    /// Ouvre la connexion persistante : writer et lecteur en tâches
    /// de fond. Le lecteur complète les `oneshot` des commandes et met
    /// à jour les propriétés observées ; les deux tâches meurent avec
    /// le canal (writer fermé) ou la socket (mpv arrêté).
    pub(crate) async fn open(socket: &Path) -> Result<PlayerChannel, PlayerError> {
        let stream = UnixStream::connect(socket)
            .await
            .map_err(|err| PlayerError::Ipc(err.to_string()))?;
        let (read_half, write_half) = tokio::io::split(stream);
        let (writer_tx, writer_rx) = mpsc::channel::<String>(32);
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<IpcReply>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let observed = Arc::new(RwLock::new(Observed::default()));

        // Writer : draine le canal vers la socket. Le canal meurt avec
        // le dernier `PlayerChannel` cloné — le writer s'arrête alors
        // et la socket se ferme.
        tokio::spawn(async move {
            let mut write_half = write_half;
            let mut writer_rx = writer_rx;
            while let Some(line) = writer_rx.recv().await {
                if write_half.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        // Lecteur : corrèle les réponses, observe les propriétés.
        {
            let pending = Arc::clone(&pending);
            let observed = Arc::clone(&observed);
            tokio::spawn(async move {
                let mut lines = BufReader::new(read_half).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                        continue;
                    };
                    if let Some(request_id) = value.get("request_id").and_then(|id| id.as_u64()) {
                        let reply = match value.get("error").and_then(|e| e.as_str()) {
                            Some("success") => Ok(value.get("data").cloned()),
                            Some(error) => Err(error.to_string()),
                            None => continue,
                        };
                        if let Some(sender) = pending.lock().await.remove(&request_id) {
                            let _ = sender.send(reply);
                        }
                        continue;
                    }
                    if value.get("event").and_then(|e| e.as_str()) == Some("property-change") {
                        let name = value.get("name").and_then(|n| n.as_str()).unwrap_or("");
                        let data = value.get("data");
                        let mut observed = observed
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        match name {
                            "time-pos" => observed.position = data.and_then(|d| d.as_f64()),
                            "duration" => observed.duration = data.and_then(|d| d.as_f64()),
                            "pause" => {
                                observed.paused = data.and_then(|d| d.as_bool()).unwrap_or(false)
                            }
                            "eof-reached" => {
                                observed.eof_reached =
                                    data.and_then(|d| d.as_bool()).unwrap_or(false)
                            }
                            "metadata" => observed.icy_title = icy_title_of(data),
                            _ => {}
                        }
                    }
                }
            });
        }

        Ok(PlayerChannel {
            socket: socket.to_path_buf(),
            writer: writer_tx,
            next_request_id: Arc::new(AtomicU64::new(1)),
            pending,
            observed,
        })
    }

    /// Envoie une commande et attend sa réponse avec échéance. En cas
    /// de dépassement, l'entrée est retirée des réponses attendues
    /// (une réponse tardive est ignorée) et l'erreur est journalisée
    /// de façon limitée.
    pub(crate) async fn command(
        &self,
        command: Vec<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, PlayerError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        self.pending.lock().await.insert(request_id, reply_tx);
        let request = serde_json::json!({
            "command": command,
            "request_id": request_id,
        });
        if self.writer.send(format!("{request}\n")).await.is_err() {
            self.pending.lock().await.remove(&request_id);
            return Err(PlayerError::Ipc("lecteur arrêté".into()));
        }
        match tokio::time::timeout(IPC_COMMAND_TIMEOUT, reply_rx).await {
            Ok(Ok(reply)) => reply.map_err(PlayerError::Ipc),
            // Répondeur disparu avant la réponse : connexion morte.
            Ok(Err(_)) => Err(PlayerError::Ipc("réponse perdue".into())),
            Err(_) => {
                self.pending.lock().await.remove(&request_id);
                warn_ipc_timeout(&self.socket);
                Err(PlayerError::Ipc("délai dépassé".into()))
            }
        }
    }

    /// Envoie une commande sans attendre de réponse (installation des
    /// observateurs) : les réponses non attendues sont ignorées par le
    /// lecteur.
    pub(crate) async fn fire(&self, command: Vec<serde_json::Value>) {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let request = serde_json::json!({
            "command": command,
            "request_id": request_id,
        });
        let _ = self.writer.send(format!("{request}\n")).await;
    }

    /// S'abonne au jeu de propriétés du lecteur Cast (une seule fois
    /// par lecture, à l'ouverture du canal).
    pub(crate) async fn observe_properties(&self) {
        self.observe_properties_list(&CAST_OBSERVED).await;
    }

    /// S'abonne à une liste de propriétés arbitraire — le renderer
    /// UPnP (U2/U3) y ajoutera `metadata` et `idle-active`.
    pub(crate) async fn observe_properties_list(&self, properties: &[(u64, &str)]) {
        for (id, property) in properties {
            self.fire(vec![
                "observe_property".into(),
                (*id).into(),
                (*property).into(),
            ])
            .await;
        }
    }

    /// Chemin de la socket IPC (retrait du disque à l'arrêt).
    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn observed<T>(&self, read: impl Fn(&Observed) -> T) -> T {
        let guard = self
            .observed
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        read(&guard)
    }
}

/// Titre ICY d'un objet `metadata` mpv : les serveurs icecast
/// l'exposent sous `icy-title` (mpv normalise le champ
/// `StreamTitle` du protocole ICY en `icy-title`), certains flux
/// gardent `StreamTitle` tel quel — les deux formes sont lues.
fn icy_title_of(data: Option<&serde_json::Value>) -> Option<String> {
    data?
        .as_object()?
        .iter()
        .find(|(key, _)| {
            matches!(
                key.as_str(),
                "icy-title" | "icy_title" | "StreamTitle" | "streamtitle"
            )
        })?
        .1
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Journalise un dépassement d'échéance IPC, au plus un par
/// [`IPC_WARN_INTERVAL`] (un mpv qui s'étouffe sur un flux réseau
/// ne doit pas noyer le journal à chaque tick).
fn warn_ipc_timeout(socket: &Path) {
    use std::sync::atomic::AtomicU64 as Milli;
    static LAST_WARN: Milli = Milli::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let interval_ms = IPC_WARN_INTERVAL.as_millis() as u64;
    let last = LAST_WARN.load(Ordering::Relaxed);
    if now.saturating_sub(last) >= interval_ms
        && LAST_WARN
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        tracing::warn!(
            socket = %socket.display(),
            "mpv ne répond pas à l'IPC dans {:?} (flux réseau bloqué ?)",
            IPC_COMMAND_TIMEOUT
        );
    }
}

/// Répertoire des sockets IPC mpv : `$XDG_RUNTIME_DIR/piondes`, créé
/// en 0700 (le repli est la racine du répertoire temporaire, renvoyée
/// en `Err` pour rester contrôlé par l'appelant). Déplacé du lecteur
/// Cast (U2) : le lecteur UPnP l'utilise aussi.
pub(crate) fn socket_dir() -> Result<PathBuf, PathBuf> {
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

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// Socket IPC temporaire unique (emprunt d'`XDG_RUNTIME_DIR` non
    /// requis en test : répertoire temporaire du système).
    pub(crate) fn temp_socket(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "piondes-mpv-ipc-{tag}-{pid}-{nanos}.sock",
            pid = std::process::id()
        ))
    }

    /// Faux serveur IPC mpv : accepte une connexion, répond (ou pas)
    /// aux commandes et peut émettre des événements property-change.
    pub(crate) async fn fake_ipc(listener: tokio::net::UnixListener, respond: bool) {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let (read_half, mut write_half) = tokio::io::split(stream);
        let mut lines = BufReader::new(read_half).lines();
        let mut tick = 0.0f64;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if !respond {
                continue;
            }
            let request_id = value.get("request_id").cloned();
            let reply = serde_json::json!({
                "error": "success",
                "data": value.get("command").and_then(|c| c.as_array())
                    .and_then(|c| c.first()).and_then(|a| a.as_str())
                    .map(|cmd| format!("ack:{cmd}")),
                "request_id": request_id,
            });
            if write_half
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .is_err()
            {
                break;
            }
            // Comme le vrai mpv après observe_property : événement
            // property-change à chaque commande traitée.
            tick += 1.0;
            let event = serde_json::json!({
                "event": "property-change",
                "id": 1,
                "name": "time-pos",
                "data": tick * 12.5,
            });
            if write_half
                .write_all(format!("{event}\n").as_bytes())
                .await
                .is_err()
            {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{fake_ipc, temp_socket};
    use super::*;

    #[tokio::test]
    async fn ipc_command_roundtrip_and_observations() {
        let socket = temp_socket("roundtrip");
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(fake_ipc(listener, true));
        let channel = PlayerChannel::open(&socket).await.unwrap();
        channel.observe_properties().await;
        // Une commande obtient sa réponse corrélée par request_id.
        let reply = channel
            .command(vec!["get_property".into(), "time-pos".into()])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, serde_json::json!("ack:get_property"));
        // Le faux serveur émet un property-change après chaque
        // réponse : l'état observé suit, sans I/O supplémentaire.
        // observe_properties a déjà coûté 4 événements (ticks 1-4),
        // la commande get_property est le 5e : 5 × 12.5.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(channel.observed(|state| state.position), Some(62.5));
        // Une seconde commande : la position observée avance (6 × 12.5).
        channel
            .command(vec!["get_property".into(), "duration".into()])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(channel.observed(|state| state.position), Some(75.0));
        server.abort();
        let _ = tokio::join!(server);
        let _ = std::fs::remove_file(&socket);
    }

    #[tokio::test]
    async fn ipc_command_times_out_when_mpv_is_stuck() {
        let socket = temp_socket("stuck");
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        // Le serveur accepte mais ne répond jamais : mpv bloqué.
        let server = tokio::spawn(fake_ipc(listener, false));
        let channel = PlayerChannel::open(&socket).await.unwrap();
        let started = std::time::Instant::now();
        let error = channel
            .command(vec!["get_property".into(), "time-pos".into()])
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2), "échéance 1,5 s");
        assert!(error.to_string().contains("délai dépassé"));
        server.abort();
        let _ = tokio::join!(server);
        let _ = std::fs::remove_file(&socket);
    }

    /// U1.2 : la liste de propriétés est paramétrable — le jeu du
    /// lecteur Cast est le jeu par défaut.
    #[test]
    fn observe_properties_list_est_parametrable() {
        let props: Vec<(u64, &str)> = CAST_OBSERVED.to_vec();
        assert_eq!(props.len(), 4);
        assert!(props.iter().any(|(_, name)| *name == "eof-reached"));
    }
}
