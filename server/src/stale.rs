//! Nettoyage des processus orphelins au démarrage.
//!
//! Un arrêt brutal du serveur (SIGKILL, coupure) ne passe pas par l'arrêt
//! gracieux : les processus enfants survivent et gardent leurs ressources —
//! Soloist verrouille son répertoire de données (« another session is
//! running »), welle-cli garde le dongle RTL-SDR, mpv continue de jouer.
//! Avant de (re)démarrer ces éléments, on tue ce qui traîne d'une exécution
//! précédente. Le Bluetooth n'a pas de processus dédié : les enregistrements
//! D-Bus (agent, watcher) meurent avec la connexion du serveur.
//!
//! ## Qui peut être tué (PRO-01, durcissement 0.7.1)
//!
//! Un processus n'est signalé que s'il cumule **toutes** les conditions :
//!
//! 1. **propriété** : son UID réel est celui du serveur courant (le service
//!    utilisateur) — le snapclient d'un autre service système (root ou
//!    autre utilisateur) n'est jamais touché ;
//! 2. **identité complète** : son binaire correspond à la configuration
//!    **et** ses arguments portent les marqueurs exacts de PiOndes
//!    (`--logsink stderr` pour snapclient, `-w <port>` pour welle-cli,
//!    `-c <config>/snapserver.conf` pour snapserver, `-o pipewire` pour
//!    shairport-sync, `--no-video --really-quiet` pour mpv, `--ws` pour
//!    Soloist) — un processus homonyme sans ces marqueurs est épargné ;
//! 3. **identité re-vérifiée avant chaque signal** : la ligne de commande
//!    est relue dans `/proc` avant le SIGTERM et avant le SIGKILL — un PID
//!    réutilisé entre-temps par un autre processus n'est jamais signalé ;
//! 4. ce n'est pas le processus courant.
//!
//! L'arrêt reste progressif : SIGTERM, délai de grâce, puis SIGKILL sur les
//! survivants. Quand la cible est un chef de groupe de processus (cas des
//! enfants supervisés : groupe dédié posé au lancement), le signal part au
//! groupe entier pour emporter aussi ses enfants — jamais sinon.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::config::Config;

/// Délai de grâce entre SIGTERM et SIGKILL.
const GRACE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Un processus orphelin identifié : PID et ligne de commande au moment du
/// scan — l'identité sera re-vérifiée avant chaque signal.
#[derive(Debug, Clone)]
struct Victim {
    pid: i32,
    argv: Vec<String>,
}

/// Tue les processus enfants orphelins d'une exécution précédente.
///
/// `config_dir` : répertoire de la configuration PiOndes — le snapserver
/// local n'est reconnu que par son fichier `-c <config_dir>/snapserver.conf`.
pub fn kill_stale_processes(config: &Config, config_dir: &Path) {
    let victims = scan_stale(config, config_dir);
    if victims.is_empty() {
        return;
    }
    // Diagnostic : la ligne de commande exacte de chaque cible part au
    // journal — on sait *qui* a été arrêté et pourquoi.
    for victim in &victims {
        tracing::info!(
            pid = victim.pid,
            argv = %victim.argv.join(" "),
            "processus orphelin d'une exécution précédente : arrêt"
        );
    }
    for victim in &victims {
        if still_ours(victim, config, config_dir) {
            signal(victim, libc::SIGTERM);
        }
    }
    // Laisse le temps de s'arrêter proprement, puis force les survivants
    // (après re-identification : un PID réutilisé n'est jamais signalé).
    std::thread::sleep(GRACE);
    for victim in &victims {
        if is_alive(victim.pid) && still_ours(victim, config, config_dir) {
            tracing::warn!(
                pid = victim.pid,
                "processus orphelin récalcitrant : SIGKILL"
            );
            signal(victim, libc::SIGKILL);
        }
    }
}

/// Envoie un signal à la cible — au groupe de processus entier si elle en
/// est le chef (cas des enfants supervisés : leur groupe est dédié), sinon
/// au seul PID.
fn signal(victim: &Victim, sig: i32) {
    let target = if pgid_of(victim.pid) == Some(victim.pid) {
        -victim.pid
    } else {
        victim.pid
    };
    unsafe {
        libc::kill(target, sig);
    }
}

/// Liste les processus orphelins de PiOndes encore vivants.
fn scan_stale(config: &Config, config_dir: &Path) -> Vec<Victim> {
    let own_pid = std::process::id() as i32;
    let uid = current_uid();
    let mut victims = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return victims;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        // Propriété : ne jamais signaler un processus d'un autre
        // utilisateur (autre service, session root…).
        if real_uid_of(pid) != Some(uid) {
            continue;
        }
        let Some(argv) = read_cmdline(pid) else {
            continue;
        };
        if is_stale_child(&argv, config, config_dir) {
            victims.push(Victim { pid, argv });
        }
    }
    victims
}

/// Le processus vit-il encore (kill 0) ?
fn is_alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Re-vérifie l'identité d'une cible avant un signal : le PID doit
/// exister, appartenir au même utilisateur et porter une ligne de
/// commande encore reconnue comme la nôtre. Un PID réutilisé par un
/// autre processus (ou un processus déjà terminé) n'est pas signalé.
fn still_ours(victim: &Victim, config: &Config, config_dir: &Path) -> bool {
    if !is_alive(victim.pid) {
        return false;
    }
    if real_uid_of(victim.pid) != Some(current_uid()) {
        return false;
    }
    match read_cmdline(victim.pid) {
        Some(argv) => is_stale_child(&argv, config, config_dir),
        None => false,
    }
}

/// UID réel du serveur courant.
fn current_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .unwrap_or(u32::MAX)
}

/// UID réel d'un processus (le propriétaire de l'entrée `/proc/<pid>`).
fn real_uid_of(pid: i32) -> Option<u32> {
    std::fs::metadata(format!("/proc/{pid}"))
        .ok()
        .map(|meta| meta.uid())
}

/// Groupe de processus d'un PID (`/proc/<pid>/stat`, champ pgrp).
fn pgid_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Le champ comm (2) peut contenir des espaces et des parenthèses :
    // tout ce qui suit la dernière ')' est sûr.
    let after = stat.rsplit(')').next()?;
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    fields.next().and_then(|pgrp| pgrp.parse::<i32>().ok())
}

/// Reconstitue la ligne de commande d'un PID (`/proc/<pid>/cmdline`,
/// arguments séparés par des NUL).
fn read_cmdline(pid: i32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let argv: Vec<String> = raw
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    if argv.is_empty() {
        None
    } else {
        Some(argv)
    }
}

/// Un argument `flag` suivi de la valeur `value` est-il présent ?
fn argv_has_pair(argv: &[String], flag: &str, value: &str) -> bool {
    argv.windows(2)
        .any(|pair| pair[0] == flag && pair[1] == value)
}

/// Le binaire d'un processus correspond-il à un binaire snapcast
/// configuré, par chemin exact ou par nom nu ?
fn snap_binary_matches(argv0: &str, configured: &str) -> bool {
    if argv0 == configured {
        return true;
    }
    let name = Path::new(configured)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    !argv0.contains('/') && argv0 == name
}

/// Le processus correspond-il à un enfant que piondes sait gérer ?
/// Chaque règle combine le binaire configuré **et** des marqueurs
/// d'arguments propres à PiOndes — jamais le seul nom du binaire.
fn is_stale_child(argv: &[String], config: &Config, config_dir: &Path) -> bool {
    let Some(argv0) = argv.first() else {
        return false;
    };
    // Soloist (y compris son sous-processus crashpad) : binaire configuré
    // et API WebSocket locale de PiOndes.
    if argv0 == &config.soloist_path && argv.iter().any(|arg| arg == "--ws") {
        return true;
    }
    // welle-cli : binaire configuré et port HTTP de PiOndes.
    if argv0 == &config.welle_cli_path
        && argv_has_pair(argv, "-w", &config.welle_http_port.to_string())
    {
        return true;
    }
    // snapclient : binaire configuré et logs forcés sur stderr (comme
    // PiOndes le fait toujours) — un snapclient lancé à la main pour un
    // autre usage est épargné.
    if snap_binary_matches(argv0, &config.snapclient_path)
        && argv_has_pair(argv, "--logsink", "stderr")
    {
        return true;
    }
    // snapserver local : binaire configuré et fichier de configuration
    // écrit par PiOndes dans son répertoire.
    let expected_conf = config_dir.join("snapserver.conf");
    if snap_binary_matches(argv0, &config.snapserver_path)
        && argv_has_pair(argv, "-c", &expected_conf.to_string_lossy())
    {
        return true;
    }
    // Lecteur (mpv) : binaire configuré ET arguments exacts de piondes
    // (--no-video --really-quiet), pour ne jamais tuer le lecteur d'une
    // autre utilisation de la machine.
    if argv0 == &config.media_player_path
        && argv.iter().any(|arg| arg == "--no-video")
        && argv.iter().any(|arg| arg == "--really-quiet")
    {
        return true;
    }
    // mpv de la source Cast (R4/F2.6) : lancé SANS --really-quiet
    // (les erreurs d'ouverture sont journalisées), donc invisible
    // pour la règle générique — marqueurs exacts du lecteur Cast :
    // pas de hook yt-dlp et socket IPC piondes cast-*. Sans eux, un
    // SIGKILL du serveur laisserait l'audio Cast tourner.
    if argv0 == &config.media_player_path
        && argv.iter().any(|arg| arg == "--ytdl=no")
        && argv
            .iter()
            .any(|arg| arg.starts_with("--input-ipc-server=") && arg.contains("cast-"))
    {
        return true;
    }
    // mpv du renderer UPnP (U2) : mêmes marqueurs exacts que le lecteur
    // Cast, avec la socket IPC upnp-* — l'orphelin d'un SIGKILL du
    // serveur continuerait à jouer l'URL du control point.
    if argv0 == &config.media_player_path
        && argv.iter().any(|arg| arg == "--ytdl=no")
        && argv
            .iter()
            .any(|arg| arg.starts_with("--input-ipc-server=") && arg.contains("upnp-"))
    {
        return true;
    }
    // Daemon Cast vibecast (R4/F2.6) : après un SIGKILL/OOM du
    // serveur, l'orphelin garde les ports fixes 8009/8008/8443 et le
    // nouveau daemon ne peut plus s'y lier. Binaire configuré (chemin
    // exact ou nom nu) ET répertoire de données de PiOndes
    // (`--data-dir <config_dir>/cast`) — un vibecast d'un autre usage
    // est épargné.
    if snap_binary_matches(argv0, &config.vibecast_path)
        && argv_has_pair(
            argv,
            "--data-dir",
            &config_dir.join("cast").to_string_lossy(),
        )
    {
        return true;
    }
    // shairport-sync : binaire configuré et sortie PipeWire comme
    // PiOndes la configure toujours.
    if argv0 == &config.airplay_binary && argv_has_pair(argv, "-o", "pipewire") {
        return true;
    }
    // camillaDSP : binaire configuré et configuration écrite par
    // PiOndes dans son répertoire — un camillaDSP lancé à la main
    // avec sa propre config est épargné.
    let expected_camilla = config_dir.join("camilladsp").join("camilladsp.yml");
    argv0 == &config.camilladsp_path
        && argv_has_pair(argv, "-c", expected_camilla.to_string_lossy().as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    fn config() -> Config {
        Config::default()
    }

    fn tmp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "piondes-stale-test-{pid}-{label}",
            pid = std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("répertoire de test");
        dir
    }

    /// Binaire d'essai compilé une fois pour tout le process de test :
    /// un vrai ELF (argv0 = son chemin, arguments ignorés, tourne
    /// indéfiniment) — contrairement à un script, dont `/proc/<pid>/cmdline`
    /// aurait argv0 = /bin/sh, et aux binaires multi-appels (coreutils
    /// Rust) qui rejettent un argv0 inconnu.
    fn helper_binary() -> std::path::PathBuf {
        static HELPER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        HELPER
            .get_or_init(|| {
                let dir = std::env::temp_dir().join(format!(
                    "piondes-stale-helper-{pid}",
                    pid = std::process::id()
                ));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).expect("répertoire du helper");
                let src = dir.join("lecteur.rs");
                let path = dir.join("lecteur");
                std::fs::write(
                    &src,
                    "fn main() { loop { std::thread::sleep(std::time::Duration::from_secs(3600)) } }\n",
                )
                .expect("source du helper");
                let output = Command::new("rustc")
                    .arg("-O")
                    .arg(&src)
                    .arg("-o")
                    .arg(&path)
                    .output()
                    .expect("rustc (les tests exigent la chaîne Rust)");
                assert!(
                    output.status.success(),
                    "compilation du helper échouée : {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                path
            })
            .clone()
    }

    fn spawn(path: &std::path::Path, args: &[&str]) -> Child {
        spawn_with(path, args, false)
    }

    /// `ignore_term` : SIGTERM bloqué avant l'exec — le processus survit
    /// à la phase gracieuse et doit tomber au SIGKILL.
    fn spawn_with(path: &std::path::Path, args: &[&str], ignore_term: bool) -> Child {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(path);
        command
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if ignore_term {
            unsafe {
                command.pre_exec(|| {
                    let mut set: libc::sigset_t = std::mem::zeroed();
                    libc::sigemptyset(&mut set);
                    libc::sigaddset(&mut set, libc::SIGTERM);
                    if libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        command.spawn().expect("processus de test")
    }

    fn exited(child: &mut Child) -> bool {
        matches!(child.try_wait(), Ok(Some(_)))
    }

    #[test]
    fn matches_soloist_with_ws_marker() {
        let config = config();
        let argv = [
            String::from("/usr/local/bin/soloist"),
            String::from("--ws"),
            String::from("127.0.0.1:9000"),
        ];
        assert!(is_stale_child(&argv, &config, Path::new("/tmp")));
        // Sans le marqueur --ws (lancement manuel) : épargné.
        let argv = [
            String::from("/usr/local/bin/soloist"),
            String::from("--help"),
        ];
        assert!(!is_stale_child(&argv, &config, Path::new("/tmp")));
    }

    #[test]
    fn matches_welle_cli_with_configured_port() {
        let config = config();
        let argv = [
            String::from("welle-cli"),
            String::from("-c"),
            String::from("12A"),
            String::from("-w"),
            config.welle_http_port.to_string(),
        ];
        assert!(is_stale_child(&argv, &config, Path::new("/tmp")));
        // Port différent : épargné.
        let argv = [
            String::from("welle-cli"),
            String::from("-w"),
            String::from("12345"),
        ];
        assert!(!is_stale_child(&argv, &config, Path::new("/tmp")));
        // Pas de -w du tout : épargné.
        let argv = [
            String::from("welle-cli"),
            String::from("-c"),
            String::from("12A"),
        ];
        assert!(!is_stale_child(&argv, &config, Path::new("/tmp")));
    }

    #[test]
    fn matches_player_only_with_piondes_flags() {
        let config = config();
        let ours = [
            String::from("mpv"),
            String::from("--no-video"),
            String::from("--really-quiet"),
            String::from("http://stream.example/stream.mp3"),
        ];
        assert!(is_stale_child(&ours, &config, Path::new("/tmp")));
        // Une vidéo regardée avec mpv : jamais touchée.
        let user_video = [
            String::from("mpv"),
            String::from("--fullscreen"),
            String::from("film.mkv"),
        ];
        assert!(!is_stale_child(&user_video, &config, Path::new("/tmp")));
    }

    /// R4/F2.6 : orphelins de la source Cast — vibecast (ports fixes
    /// 8009/8008/8443) et mpv Cast (sans --really-quiet).
    #[test]
    fn matches_vibecast_with_data_dir_marker() {
        let config = config();
        // vibecast de PiOndes : répertoire de données dans la config.
        assert!(is_stale_child(
            &[
                String::from("vibecast"),
                String::from("--data-dir"),
                String::from("/tmp/cast"),
                String::from("--player-port"),
                String::from("8010"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // vibecast d'un autre usage (autre répertoire) : épargné.
        assert!(!is_stale_child(
            &[
                String::from("vibecast"),
                String::from("--data-dir"),
                String::from("/home/autre/.config/vibecast"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // Sans --data-dir du tout : épargné.
        assert!(!is_stale_child(
            &[String::from("vibecast"), String::from("--version")],
            &config,
            Path::new("/tmp")
        ));
    }

    /// U2 : l'orphelin du renderer UPnP est reconnu (socket upnp-* +
    /// --ytdl=no) — et les mpv podcast/Cast restent hors de cette règle.
    #[test]
    fn matches_upnp_mpv_with_ipc_and_ytdl_markers() {
        let config = config();
        assert!(is_stale_child(
            &[
                String::from("mpv"),
                String::from("--no-video"),
                String::from("--ytdl=no"),
                String::from("--input-ipc-server=/run/user/1000/piondes/upnp-42.0.sock"),
                String::from("http://192.168.1.50/radio.aac"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // Un mpv podcast (socket piondes-podcast-*, jamais --ytdl=no) :
        // ni la règle upnp, ni la cast ne l'attrapent.
        assert!(!is_stale_child(
            &[
                String::from("mpv"),
                String::from("--no-video"),
                String::from("--input-ipc-server=/tmp/piondes-podcast-7.1.sock"),
                String::from("https://exemple.fr/ep.mp3"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // Un mpv Cast reste reconnu — par SA règle (socket cast-*),
        // pas par la règle upnp : le couple --ytdl=no + upnp- ne
        // suffit pas à attraper une socket cast-*.
        assert!(is_stale_child(
            &[
                String::from("mpv"),
                String::from("--ytdl=no"),
                String::from("--input-ipc-server=/run/user/1000/piondes/cast-42.0.sock"),
                String::from("https://r1.googlevideo.com/v"),
            ],
            &config,
            Path::new("/tmp")
        ));
    }

    #[test]
    fn matches_cast_mpv_with_ipc_and_ytdl_markers() {
        let config = config();
        // mpv Cast de PiOndes : socket IPC cast-* et --ytdl=no
        // (lancé sans --really-quiet, invisible à la règle générique).
        assert!(is_stale_child(
            &[
                String::from("mpv"),
                String::from("--no-video"),
                String::from("--ytdl=no"),
                String::from("--input-ipc-server=/run/user/1000/piondes/cast-42.0.sock"),
                String::from("https://r1.googlevideo.com/v"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // Repli temporaire de la socket : reconnu aussi.
        assert!(is_stale_child(
            &[
                String::from("mpv"),
                String::from("--ytdl=no"),
                String::from("--input-ipc-server=/tmp/piondes-cast-42.1.sock"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // mpv podcast (socket piondes-podcast-*) : pas la règle
        // cast, mais la règle générique le prend (si --really-quiet).
        let podcast_mpv = [
            String::from("mpv"),
            String::from("--no-video"),
            String::from("--really-quiet"),
            String::from("--input-ipc-server=/tmp/piondes-podcast-7.1.sock"),
        ];
        assert!(is_stale_child(&podcast_mpv, &config, Path::new("/tmp")));
        // Un mpv cast sans les marqueurs yt-dlp : épargné (l'utilisateur
        // a pu lancer mpv --ytdl=no à la main).
        assert!(!is_stale_child(
            &[
                String::from("mpv"),
                String::from("--input-ipc-server=/tmp/piondes-cast-42.1.sock"),
            ],
            &config,
            Path::new("/tmp")
        ));
    }

    #[test]
    fn matches_snap_binaries_with_piondes_markers() {
        let config = config();
        // snapclient de PiOndes : logs forcés sur stderr.
        assert!(is_stale_child(
            &[
                String::from("snapclient"),
                String::from("tcp://h:1704"),
                String::from("--logsink"),
                String::from("stderr"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // snapclient lancé à la main : épargné.
        assert!(!is_stale_child(
            &[String::from("snapclient"), String::from("tcp://h:1704")],
            &config,
            Path::new("/tmp")
        ));
        // snapserver de PiOndes : configuration dans son répertoire.
        assert!(is_stale_child(
            &[
                String::from("snapserver"),
                String::from("-c"),
                String::from("/tmp/snapserver.conf"),
            ],
            &config,
            Path::new("/tmp")
        ));
        // Configuration ailleurs : épargné.
        assert!(!is_stale_child(
            &[
                String::from("snapserver"),
                String::from("-c"),
                String::from("/etc/mon-autre-service/snapserver.conf"),
            ],
            &config,
            Path::new("/tmp")
        ));
    }

    #[test]
    fn matches_shairport_with_pipewire_output() {
        let config = config();
        let argv = [
            String::from("shairport-sync"),
            String::from("-a"),
            String::from("PiOndes"),
            String::from("-o"),
            String::from("pipewire"),
        ];
        assert!(is_stale_child(&argv, &config, Path::new("/tmp")));
        // shairport-sync d'un autre usage (autre sortie) : épargné.
        let argv = [
            String::from("shairport-sync"),
            String::from("-a"),
            String::from("Mon-autre-enceinte"),
            String::from("-o"),
            String::from("alsa"),
        ];
        assert!(!is_stale_child(&argv, &config, Path::new("/tmp")));
    }

    #[test]
    fn ignores_unknown_processes() {
        let config = config();
        let argv = [String::from("/usr/bin/firefox")];
        assert!(!is_stale_child(&argv, &config, Path::new("/tmp")));
        assert!(!is_stale_child(&[], &config, Path::new("/tmp")));
    }

    #[test]
    fn kill_spares_lookalikes_without_piondes_markers() {
        let dir = tmp_dir("lookalikes");
        let player = helper_binary();
        let mut config = config();
        config.media_player_path = player.to_string_lossy().into_owned();

        // Les DEUX sont notre « lecteur » configuré… mais un seul porte
        // les arguments exacts de PiOndes.
        let mut ours = spawn(&player, &["--no-video", "--really-quiet", "http://x/y"]);
        let mut theirs = spawn(&player, &["--fullscreen", "film.mkv"]);

        // Laisse les processus démarrer.
        std::thread::sleep(std::time::Duration::from_millis(200));
        kill_stale_processes(&config, &dir);
        std::thread::sleep(std::time::Duration::from_millis(200));

        assert!(exited(&mut ours), "le processus PiOndes est arrêté");
        assert!(
            !exited(&mut theirs),
            "l'homonyme sans marqueurs PiOndes est épargné"
        );
        let _ = theirs.kill();
        let _ = theirs.wait();
    }

    #[test]
    fn kill_escalates_to_sigkill_for_term_resistant_process() {
        let dir = tmp_dir("sigkill");
        let player = helper_binary();
        let mut config = config();
        config.media_player_path = player.to_string_lossy().into_owned();

        // SIGTERM bloqué : seul le SIGKILL de dernier recours peut le tuer.
        let mut ours = spawn_with(
            &player,
            &["--no-video", "--really-quiet", "http://x/y"],
            true,
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        kill_stale_processes(&config, &dir);
        std::thread::sleep(std::time::Duration::from_millis(200));

        assert!(
            exited(&mut ours),
            "un processus ignorant SIGTERM doit tomber au SIGKILL"
        );
        // Statut de sortie : tué par signal (SIGKILL = 9).
        match ours.try_wait() {
            Ok(Some(status)) => assert_eq!(
                status.code(),
                None,
                "mort par signal, pas par sortie normale"
            ),
            other => panic!("statut inattendu : {other:?}"),
        }
    }

    #[test]
    fn still_ours_rejects_dead_or_reused_pid() {
        let dir = tmp_dir("identity");
        let player = helper_binary();
        let mut config = config();
        config.media_player_path = player.to_string_lossy().into_owned();

        let mut child = spawn(&player, &["--no-video", "--really-quiet", "http://x/y"]);
        let pid = child.id() as i32;
        let victim = Victim {
            pid,
            argv: vec![player.to_string_lossy().into_owned()],
        };

        // Vivant et nôtre : identité confirmée. Sous charge, l'enfant
        // peut tarder à exec — le retry borne l'attente (le fichier
        // cmdline pré-exec montre le fork du binaire de test, sans
        // marqueurs, d'où l'échec possible du premier essai).
        let identified = (0..100).any(|_| {
            if still_ours(&victim, &config, &dir) {
                true
            } else {
                std::thread::sleep(std::time::Duration::from_millis(50));
                false
            }
        });
        assert!(identified, "l'enfant n'a pas été identifié à temps");

        // Mort : plus jamais signalé, même si le PID resservait.
        child.kill().expect("kill du processus de test");
        let _ = child.wait();
        assert!(
            !still_ours(&victim, &config, &dir),
            "un processus terminé n'est pas re-signalé"
        );
        // Le PID existe peut-être encore un instant côté noyau (zombie
        // récolté par wait) : la relecture de cmdline doit échouer.
        assert!(read_cmdline(pid).is_none() || !is_alive(pid));
    }

    #[test]
    fn pgid_matches_process_group_of_spawned_child() {
        // Vérification plomberie : la lecture de /proc/<pid>/stat donne le
        // bon groupe pour un processus vivant.
        let player = helper_binary();
        let mut child = spawn(&player, &[]);
        let pid = child.id() as i32;
        std::thread::sleep(std::time::Duration::from_millis(200));
        // Un enfant de test est dans le groupe du processus de test, pas
        // chef de groupe — la fonction doit retourner un pgid valide.
        let pgid = pgid_of(pid);
        assert!(pgid.is_some(), "pgid lisible pour un processus vivant");
        child.kill().expect("kill");
        let _ = child.wait();
    }
}
