//! Lecteur MPV de la source Cast.
//!
//! vibecast ne joue pas : il livre l'URL du flux au joueur enregistré
//! sur son pont WebSocket. piondes est ce joueur : mpv décode le flux
//! (DASH YouTube ou média direct) et sort vers le sink PipeWire par
//! défaut — donc traverse le DSP et le partage multiroom comme toute
//! source locale.
//!
//! IPC mpv : déplacé en U1.2 vers le module partagé
//! `crate::sources::mpv_ipc` (une connexion persistante par lecture,
//! réponses corrélées par `request_id`, chaque commande bornée par une
//! échéance) — comportement inchangé, cf. plans/UPNP_PLAN.md.

use std::path::{Path, PathBuf};

use tokio::sync::Mutex;

use crate::process::ProcessSupervisor;

pub use crate::sources::mpv_ipc::PlayerError;
use crate::sources::mpv_ipc::{PlayerChannel, IPC_SOCKET_TIMEOUT};

/// Lecteur Cast : un superviseur mpv + une connexion IPC persistante
/// renouvelée à chaque lecture (jamais de réponse d'un mpv précédent).
pub struct CastPlayer {
    supervisor: ProcessSupervisor,
    channel: Mutex<Option<PlayerChannel>>,
    /// Sérialisation des lancements (G2/F6.1.3) : deux `load`
    /// rapprochés ne doivent jamais être simultanément dans
    /// `play()` — le `stop()` d'ouverture tuerait le mpv de
    /// l'autre. La génération est re-testée par l'appelant après
    /// la prise du verrou. Jamais tenu pendant le préchauffage.
    launch_lock: tokio::sync::Mutex<()>,
    /// Seam de test (G8) : lanceur injectable en dessous de
    /// `play_recorder` pour couvrir la course de lancement sans
    /// mpv (F6.1.5) — aucun coût en production.
    #[cfg(test)]
    test_launcher: tokio::sync::Mutex<Option<TestLauncher>>,
}

/// Lanceur de test (F6.1.5) : futureBoxée pour rester `dyn`.
#[cfg(test)]
pub(crate) type TestLauncher = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), PlayerError>> + Send>>
        + Send
        + Sync,
>;

impl CastPlayer {
    pub fn new() -> Self {
        Self {
            // stderr de mpv journalisé : les flux DASH du provider YouTube
            // peuvent mourir à l'ouverture (manifeste proxifié) et c'est
            // la seule façon de voir pourquoi mpv s'arrête.
            supervisor: ProcessSupervisor::new("cast-mpv").with_stderr_trace(),
            channel: Mutex::new(None),
            launch_lock: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            test_launcher: tokio::sync::Mutex::new(None),
        }
    }

    /// Installe un lanceur de test (F6.1.5) : les `play()` suivants
    /// l'appellent au lieu de lancer mpv. Aucun effet en production.
    #[cfg(test)]
    pub(crate) async fn set_test_launcher(&self, launcher: TestLauncher) {
        *self.test_launcher.lock().await = Some(launcher);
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
        headers: &[(String, String)],
    ) -> Result<(), PlayerError> {
        // Un seul lancement à la fois (G2/F6.1.3) : le verrou couvre
        // l'arrêt du lecteur précédent, le spawn et l'attente de la
        // socket (≤ 5 s) — jamais le préchauffage HTTP.
        let _guard = self.launch_lock.lock().await;
        #[cfg(test)]
        if let Some(launcher) = self.test_launcher.lock().await.clone() {
            return launcher().await;
        }
        self.stop().await;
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
        let mpv_path = mpv_path.to_string();
        let url = url.to_string();
        let args = mpv_args(&socket_path, &url, start_at, title, headers);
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
        let deadline = tokio::time::Instant::now() + IPC_SOCKET_TIMEOUT;
        loop {
            if !self.supervisor.running().await {
                return Err(PlayerError::Spawn("mpv s'est arrêté immédiatement".into()));
            }
            if socket_path.exists() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(PlayerError::Ipc("socket IPC non créée".into()));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let channel = PlayerChannel::open(&socket_path).await?;
        channel.observe_properties().await;
        *self.channel.lock().await = Some(channel);
        Ok(())
    }

    /// Arrêt gracieux (SIGTERM au groupe) — le superviseur récolte.
    /// La socket IPC est retirée du disque et le canal coupé.
    pub async fn stop(&self) {
        self.supervisor.stop().await;
        if let Some(channel) = self.channel.lock().await.take() {
            let _ = std::fs::remove_file(channel.socket_path());
        }
    }

    /// Commande IPC avec échéance, None si aucune lecture.
    async fn command(
        &self,
        command: Vec<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, PlayerError> {
        let channel = self.channel.lock().await.clone();
        let Some(channel) = channel else {
            return Err(PlayerError::NotPlaying);
        };
        channel.command(command).await
    }

    /// Position instantanée et durée, en secondes (None si pas chargé) :
    /// lecture pure de l'état observé, aucun appel IPC.
    pub async fn position(&self) -> (Option<f64>, Option<f64>) {
        let channel = self.channel.lock().await.clone();
        let Some(channel) = channel else {
            return (None, None);
        };
        (
            channel.observed(|state| state.position),
            channel.observed(|state| state.duration),
        )
    }

    /// Lecture en pause ? (propriété `pause` observée).
    pub async fn paused(&self) -> bool {
        let channel = self.channel.lock().await.clone();
        let Some(channel) = channel else {
            return false;
        };
        channel.observed(|state| state.paused)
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

    /// Fin de fichier atteinte (le sender voit la lecture finir) :
    /// lecture pure de l'état observé, aucun appel IPC.
    pub async fn eof_reached(&self) -> bool {
        let channel = self.channel.lock().await.clone();
        let Some(channel) = channel else {
            return false;
        };
        channel.observed(|state| state.eof_reached)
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

/// Nombre maximum d'en-têtes HTTP transmis à mpv, et taille maximale
/// d'un en-tête (nom + valeur) : un `load` vient d'un appareil du LAN.
const MAX_HTTP_HEADERS: usize = 8;
const MAX_HTTP_HEADER_BYTES: usize = 512;

/// En-têtes HTTP du flux choisis pour mpv (`--http-header-fields`) :
/// seuls les couples (chaîne, chaîne) sans saut de ligne et de taille
/// bornée sont transmis — un en-tête mal formé est ignoré, pas fatal.
/// Fonction pure (testée).
pub fn sanitize_headers(map: &serde_json::Map<String, serde_json::Value>) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    for (name, value) in map {
        if headers.len() >= MAX_HTTP_HEADERS {
            break;
        }
        let Some(value) = value.as_str() else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        // Un saut de ligne dans un en-tête serait une injection d'en-tête
        // (ou de requête) : refus net.
        if name.contains(['\r', '\n']) || value.contains(['\r', '\n']) {
            continue;
        }
        if name.len() + value.len() > MAX_HTTP_HEADER_BYTES {
            continue;
        }
        headers.push((name.to_string(), value.to_string()));
    }
    headers
}

/// Flux à jouer parmi les candidats du `load` : le premier dont le
/// `contentType` commence par `audio/` (l'appareil est audio-only),
/// sinon le premier. Retourne son URL et ses en-têtes HTTP. Fonction
/// pure (testée).
pub fn choose_stream(streams: &[serde_json::Value]) -> Option<(String, Vec<(String, String)>)> {
    let pick = |stream: &serde_json::Value| -> Option<(String, Vec<(String, String)>)> {
        let url = stream.get("url")?.as_str()?.to_string();
        let headers = stream
            .get("headers")
            .and_then(|h| h.as_object())
            .map(sanitize_headers)
            .unwrap_or_default();
        Some((url, headers))
    };
    streams
        .iter()
        .find(|stream| {
            stream
                .get("contentType")
                .and_then(|t| t.as_str())
                .is_some_and(|t| t.starts_with("audio/"))
        })
        .and_then(pick)
        .or_else(|| streams.first().and_then(pick))
}

/// Ligne de commande mpv d'une lecture Cast (fonction pure, testée) :
/// `--ytdl=no` neutralise le hook yt-dlp (l'URL vient d'un appareil du
/// LAN), `--no-config` ignore la config utilisateur, `--audio-display=no`
/// et `--no-video` garantissent l'audio seul, `--network-timeout` borne
/// l'ouverture d'un flux mort. Les en-têtes du flux passent par un
/// `--http-header-fields-append=` **par en-tête** : vérifié contre un
/// vrai mpv (R1), l'option de base `--http-header-fields=` répétée
/// **remplace** la précédente, la virgule y **découpe** les valeurs,
/// et l'échappement `%n%` n'y est pas honoré — seul `-append` cumule
/// et préserve les valeurs telles quelles.
pub fn mpv_args(
    socket_path: &Path,
    url: &str,
    start_at: f64,
    title: Option<&str>,
    headers: &[(String, String)],
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        // stderr visible au niveau warn (journalisé par le superviseur) :
        // --really-quiet masquait aussi les erreurs d'ouverture de flux.
        "--no-video".into(),
        "--msg-level=all=error".into(),
        "--no-terminal".into(),
        // mpv reste en vie à la fin de fichier : le tick d'état lit
        // `eof-reached` (observé) et rapporte IDLE/FINISHED au pont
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
    for (name, value) in headers {
        // User-Agent a son option dédiée : via --http-header-fields il
        // doublerait l'agent par défaut de mpv (« libmpv »), que
        // certains CDN (googlevideo) refusent d'un 403. Les autres
        // passent par -append : un argument par en-tête, valeurs
        // (virgules comprises) préservées.
        if name.eq_ignore_ascii_case("user-agent") {
            args.push(format!("--user-agent={value}"));
        } else {
            args.push(format!("--http-header-fields-append={name}: {value}"));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::mpv_ipc::test_support::temp_socket;
    use std::time::Duration;

    #[test]
    fn mpv_args_hardening_flags_present() {
        let args = mpv_args(
            Path::new("/run/user/1000/piondes/cast.sock"),
            "https://x/aac",
            0.0,
            None,
            &[],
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
    fn mpv_args_start_title_and_headers() {
        let args = mpv_args(
            Path::new("/s"),
            "https://x",
            42.0,
            Some("Mon titre"),
            &[
                ("Authorization".to_string(), "Bearer abc".to_string()),
                ("X-Extra".to_string(), "a,b".to_string()),
            ],
        );
        assert!(args.contains(&"--start=42".to_string()));
        assert!(args.contains(&"--force-media-title=Mon titre".to_string()));
        // Un -append par en-tête, jamais l'option de base (R1).
        assert!(args
            .iter()
            .any(|arg| arg == "--http-header-fields-append=Authorization: Bearer abc"));
        assert!(args
            .iter()
            .any(|arg| arg == "--http-header-fields-append=X-Extra: a,b"));
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--http-header-fields=")));
        // Position courte (< 5 s) : pas de reprise. Titre vide : absent.
        let args = mpv_args(Path::new("/s"), "https://x", 3.0, Some(""), &[]);
        assert!(!args.iter().any(|arg| arg.starts_with("--start=")));
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--force-media-title=")));
    }

    #[test]
    fn mpv_args_user_agent_gets_its_own_flag() {
        let args = mpv_args(
            Path::new("/s"),
            "https://x",
            0.0,
            None,
            &[
                ("User-Agent".to_string(), "Mozilla/5.0 (test)".to_string()),
                ("Authorization".to_string(), "Bearer abc".to_string()),
            ],
        );
        assert!(args.contains(&"--user-agent=Mozilla/5.0 (test)".to_string()));
        // Jamais de doublon d'agent via --http-header-fields.
        assert!(!args.iter().any(
            |arg| arg.starts_with("--http-header-fields-append=User-Agent")
                || arg.starts_with("--http-header-fields-append=user-agent")
        ));
        assert!(args
            .iter()
            .any(|arg| arg == "--http-header-fields-append=Authorization: Bearer abc"));
        // Insensible à la casse du nom d'en-tête.
        let args = mpv_args(
            Path::new("/s"),
            "https://x",
            0.0,
            None,
            &[("user-agent".to_string(), "PiOndes/1".to_string())],
        );
        assert!(args.contains(&"--user-agent=PiOndes/1".to_string()));
    }

    /// F1.2 : la syntaxe -append cumule sans découpe, quel que soit
    /// le contenu des valeurs.
    #[test]
    fn mpv_headers_use_one_append_per_header() {
        // Zéro en-tête : aucun argument.
        let args = mpv_args(Path::new("/s"), "https://x", 0.0, None, &[]);
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--http-header-fields")));
        // Un en-tête, trois en-têtes, valeurs hostiles (virgule, %, :).
        let hostile = [
            ("Authorization".to_string(), "Bearer a,b".to_string()),
            ("X-Percent".to_string(), "50%25%off".to_string()),
            ("X-Colon".to_string(), "a:b:c".to_string()),
        ];
        let args = mpv_args(Path::new("/s"), "https://x", 0.0, None, &hostile);
        for (name, value) in &hostile {
            assert!(args
                .iter()
                .any(|arg| arg == &format!("--http-header-fields-append={name}: {value}")));
        }
        // Jamais l'option de base, qui remplace la liste au lieu
        // d'ajouter.
        assert!(!args
            .iter()
            .any(|arg| arg.starts_with("--http-header-fields=")));
    }

    #[test]
    fn headers_sanitize_rejects_newlines_and_oversize() {
        let mut map = serde_json::Map::new();
        map.insert("Authorization".into(), "Bearer ok".into());
        map.insert("Bad".into(), "value\r\nHost: evil".into());
        map.insert("Empty".into(), "".into());
        map.insert("NonString".into(), serde_json::json!(42));
        let big = "x".repeat(MAX_HTTP_HEADER_BYTES);
        map.insert("TooBig".into(), big.into());
        for i in 0..20 {
            map.insert(format!("H{i}"), "v".into());
        }
        let headers = sanitize_headers(&map);
        // Borne de 8 en-têtes, aucun saut de ligne, aucun trop gros.
        assert_eq!(headers.len(), MAX_HTTP_HEADERS);
        assert_eq!(headers[0].0, "Authorization");
        assert!(headers.iter().all(|(name, value)| {
            !name.contains('\n') && !value.contains('\n') && name.len() + value.len() <= 512
        }));
    }

    #[test]
    fn choose_stream_prefers_audio_content_type() {
        let streams = serde_json::json!([
            {"url": "https://x/video", "contentType": "video/mp4"},
            {"url": "https://x/audio", "contentType": "audio/mpeg",
             "headers": {"Authorization": "Bearer t"}},
            {"url": "https://x/2", "contentType": "audio/aac"},
        ]);
        let (url, headers) = choose_stream(streams.as_array().unwrap()).unwrap();
        assert_eq!(url, "https://x/audio");
        assert_eq!(
            headers,
            vec![("Authorization".to_string(), "Bearer t".to_string())]
        );
        // Sans flux audio : le premier.
        let streams = serde_json::json!([
            {"url": "https://x/a", "contentType": "application/x-mpegurl"},
            {"url": "https://x/b", "contentType": "video/mp4"},
        ]);
        let (url, _) = choose_stream(streams.as_array().unwrap()).unwrap();
        assert_eq!(url, "https://x/a");
        // Sans flux du tout.
        assert!(choose_stream(&[]).is_none());
    }

    /// Premier `mpv` du PATH, s'il existe (test d'intégration
    /// ignorable sur un poste sans mpv).
    fn mpv_binary() -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join("mpv"))
            .find(|candidate| candidate.is_file())
    }

    /// R1 (test d'intégration) : un vrai mpv doit comprendre TOUS
    /// les en-têtes produits par `mpv_args`, y compris une valeur
    /// contenant une virgule. Une option-liste répétée remplace la
    /// précédente et une virgule découpe la valeur : tant que
    /// `mpv_args` émet un argument `--http-header-fields` par
    /// en-tête, ce test échoue pour la bonne raison.
    #[tokio::test]
    async fn mpv_headers_survive_real_mpv_parsing() {
        let Some(mpv) = mpv_binary() else {
            eprintln!("mpv absent du PATH : test d'intégration ignoré");
            return;
        };
        let socket = temp_socket("headers-live");
        let _ = std::fs::remove_file(&socket);
        let headers = vec![
            ("Authorization".to_string(), "Bearer abc".to_string()),
            (
                "Referer".to_string(),
                "https://radio.example/app".to_string(),
            ),
            ("X-Extra".to_string(), "a,b".to_string()),
        ];
        // Arguments de production, sans l'URL positionnelle : mpv
        // reste en idle et n'ouvre aucun flux.
        let mut args = mpv_args(&socket, "https://x.invalid/stream", 0.0, None, &headers);
        args.pop();
        args.push("--idle=yes".into());
        args.push("--vo=null".into());
        args.push("--ao=null".into());
        let mut child = std::process::Command::new(&mpv)
            .args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // mpv crée la socket IPC à son démarrage : borné à 5 s.
        let mut connected = false;
        for _ in 0..50 {
            if socket.exists() {
                connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !connected {
            let _ = child.kill();
            let _ = child.wait();
            panic!("mpv n'a pas ouvert sa socket IPC");
        }
        let channel = PlayerChannel::open(&socket).await.unwrap();
        let reply = channel
            .command(vec!["get_property".into(), "http-header-fields".into()])
            .await
            .unwrap()
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&socket);
        assert_eq!(
            reply,
            serde_json::json!([
                "Authorization: Bearer abc",
                "Referer: https://radio.example/app",
                "X-Extra: a,b",
            ]),
            "mpv doit recevoir les trois en-têtes intacts, virgule comprise"
        );
    }
}
