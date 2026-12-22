//! Nettoyage des processus orphelins au démarrage.
//!
//! Un arrêt brutal du serveur (SIGKILL, coupure) ne passe pas par l'arrêt
//! gracieux : les processus enfants survivent et gardent leurs ressources —
//! Soloist verrouille son répertoire de données (« another session is
//! running »), welle-cli garde le dongle RTL-SDR, mpv continue de jouer.
//! Avant de (re)démarrer ces éléments, on tue ce qui traîne d'une exécution
//! précédente. Le Bluetooth n'a pas de processus dédié : les enregistrements
//! D-Bus (agent, watcher) meurent avec la connexion du serveur.

use crate::config::Config;

/// Tue les processus enfants orphelins d'une exécution précédente.
pub fn kill_stale_processes(config: &Config) {
    let victims = scan_stale(config);
    if victims.is_empty() {
        return;
    }
    tracing::info!(
        pids = ?victims,
        "processus orphelins d'une exécution précédente détectés : arrêt"
    );
    for pid in &victims {
        unsafe {
            libc::kill(*pid, libc::SIGTERM);
        }
    }
    // Laisse le temps de s'arrêter proprement, puis force les survivants.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    for pid in &victims {
        if is_alive(*pid) {
            tracing::warn!(pid = *pid, "processus orphelin récalcitrant : SIGKILL");
            unsafe {
                libc::kill(*pid, libc::SIGKILL);
            }
        }
    }
}

/// Liste les PIDs des processus enfants connus de piondes encore vivants.
/// Le matching est strict : binaire exact de la configuration (Soloist,
/// welle-cli) ou lecteur avec les arguments exacts utilisés par piondes
/// (un mpv lancé pour une vidéo n'est jamais touché).
fn scan_stale(config: &Config) -> Vec<i32> {
    let own_pid = std::process::id() as i32;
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
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let argv: Vec<String> = raw
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        if is_stale_child(&argv, config) {
            victims.push(pid);
        }
    }
    victims
}

/// Le processus correspond-il à un enfant que piondes sait gérer ?
fn is_stale_child(argv: &[String], config: &Config) -> bool {
    let Some(argv0) = argv.first() else {
        return false;
    };
    // Soloist (y compris son sous-processus crashpad) : binaire configuré.
    if argv0 == &config.soloist_path {
        return true;
    }
    // welle-cli : binaire configuré (il possède le dongle RTL-SDR).
    if argv0 == &config.welle_cli_path {
        return true;
    }
    // snapclient : binaire configuré (multiroom). Un orphelin d'une
    // exécution précédente peut avoir été lancé avec le chemin nu
    // (« snapclient ») alors que la configuration pointe désormais le
    // chemin complet (ou l'inverse) : les deux formes sont reconnues.
    if snap_binary_matches(argv0, &config.snapclient_path) {
        return true;
    }
    // snapserver local : même reconnaissance (multiroom, serveur).
    if snap_binary_matches(argv0, &config.snapserver_path) {
        return true;
    }
    // shairport-sync (AirPlay) : binaire configuré — un orphelin garde
    // l'annonce mDNS et le nom de l'enceinte, il faut le tuer.
    if argv0 == &config.airplay_binary {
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
    false
}

/// Le binaire d'un processus correspond-il à un binaire snapcast
/// configuré, par chemin exact ou par nom nu ?
fn snap_binary_matches(argv0: &str, configured: &str) -> bool {
    if argv0 == configured {
        return true;
    }
    let name = std::path::Path::new(configured)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    !argv0.contains('/') && argv0 == name
}

/// Le processus vit-il encore (kill 0) ?
fn is_alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::default()
    }

    #[test]
    fn matches_soloist_by_binary_path() {
        let config = config();
        let argv = [String::from("/usr/local/bin/soloist"), String::from("-n")];
        assert!(is_stale_child(&argv, &config));
    }

    #[test]
    fn matches_welle_cli_by_binary() {
        let config = config();
        let argv = [
            String::from("welle-cli"),
            String::from("-c"),
            String::from("12A"),
        ];
        assert!(is_stale_child(&argv, &config));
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
        assert!(is_stale_child(&ours, &config));
        // Une vidéo regardée avec mpv : jamais touchée.
        let user_video = [
            String::from("mpv"),
            String::from("--fullscreen"),
            String::from("film.mkv"),
        ];
        assert!(!is_stale_child(&user_video, &config));
    }

    #[test]
    fn matches_snap_binaries_by_path_or_bare_name() {
        let config = config();
        // Chemin exact de la configuration (défauts nus).
        assert!(is_stale_child(
            &[String::from("snapclient"), String::from("tcp://h:1704")],
            &config
        ));
        assert!(is_stale_child(
            &[
                String::from("snapserver"),
                String::from("-c"),
                String::from("/tmp/s.conf")
            ],
            &config
        ));
        // Configuration en chemin complet, orphelin lancé avec le nom nu.
        let mut configured = config;
        configured.snapserver_path = String::from("/usr/bin/snapserver");
        assert!(is_stale_child(
            &[
                String::from("snapserver"),
                String::from("-c"),
                String::from("/tmp/s.conf")
            ],
            &configured
        ));
        assert!(is_stale_child(
            &[
                String::from("/usr/bin/snapserver"),
                String::from("-c"),
                String::from("/tmp/s.conf")
            ],
            &configured
        ));
        // Un chemin d'un autre répertoire n'est jamais confondu.
        assert!(!is_stale_child(
            &[String::from("/opt/other/snapserver")],
            &configured
        ));
    }

    #[test]
    fn matches_shairport_by_binary() {
        let config = config();
        let argv = [
            String::from("shairport-sync"),
            String::from("-a"),
            String::from("PiOndes"),
        ];
        assert!(is_stale_child(&argv, &config));
    }

    #[test]
    fn ignores_unknown_processes() {
        let config = config();
        let argv = [String::from("/usr/bin/firefox")];
        assert!(!is_stale_child(&argv, &config));
        assert!(!is_stale_child(&[], &config));
    }
}
