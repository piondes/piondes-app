//! Téléchargement de Soloist (client Spotify Connect) — sans root.
//!
//! Les termes de Spotify interdisent de redistribuer les binaires
//! (« Do not redistribute Spotify Soloist archives or binaries
//! directly ») : ils ne sont **pas** embarqués dans l'image SD ni dans
//! les releases. Ce module télécharge le tarball **depuis le CDN
//! officiel de Spotify** sur le Pi de l'utilisateur (le schéma que les
//! termes imposent), vers `~/.local/bin` — aucun droit root requis, le
//! service piondes tourne comme l'utilisateur.
//!
//! Les builds Soloist **expirent 90 jours après leur construction** :
//! un binaire expiré se termine avec le code de sortie `10`
//! (cf. `super::SpotifyError::Expired`). Ce module sert aussi au
//! re-téléchargement à l'expiration.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Code de sortie d'un build Soloist expiré (90 jours).
pub const EXPIRED_EXIT_CODE: i32 = 10;

/// Taille maximale acceptée pour le tarball (le tarball officiel fait
/// ~20 Mo ; la borne protège d'un flux déraillé).
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;

/// Rapport d'installation, exposé par l'API.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct InstallReport {
    /// Chemin du binaire installé (sans root).
    pub path: String,
    /// Version rapportée par `soloist --version`, si récupérable.
    pub version: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("architecture non supportée pour Soloist : {0} (arm64, arm32 ou x86_64 attendu)")]
    UnsupportedArch(String),
    #[error("téléchargement échoué : {0}")]
    Download(String),
    #[error("archive Soloist invalide : {0}")]
    InvalidArchive(String),
    #[error("impossible d'installer Soloist : {0}")]
    Install(String),
}

/// URL du tarball pour une architecture `uname -m` donnée.
///
/// Fonction pure (testée) : le runtime passe `std::env::consts::ARCH`.
pub fn archive_url_for(arch: &str) -> Result<&'static str, InstallError> {
    match arch {
        "aarch64" => Ok("https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz"),
        "arm" => Ok("https://soloist-builds.spotifycdn.com/soloist_release_arm32.tar.gz"),
        // Pas de build Pi : le tarball x86_64 du CDN sert à tester
        // l'installation et Spotify Connect sur la machine de dev.
        "x86_64" => Ok("https://soloist-builds.spotifycdn.com/soloist_release_x86_64.tar.gz"),
        other => Err(InstallError::UnsupportedArch(other.to_string())),
    }
}

/// Destination de l'installation, sans root : `~/.local/bin/soloist`.
pub fn install_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("bin").join("soloist")
}

/// Extrait le binaire `soloist` d'un tarball gzippé (en mémoire), en
/// durcissant l'archive : seul le membre de nom exact `soloist` (pas
/// de chemin absolu, pas de `..`, pas de lien) est accepté, tout autre
/// membre est ignoré sans jamais être écrit sur le disque.
pub fn extract_soloist(archive: &[u8]) -> Result<Vec<u8>, InstallError> {
    let gz = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(gz);
    for entry in tar
        .entries()
        .map_err(|err| InstallError::InvalidArchive(err.to_string()))?
    {
        let mut entry = entry.map_err(|err| InstallError::InvalidArchive(err.to_string()))?;
        let path = entry
            .path()
            .map_err(|err| InstallError::InvalidArchive(err.to_string()))?;
        // Le tarball officiel contient un unique membre « soloist » à
        // la racine ; les chemins malveillants (absolus, « .. », liens)
        // ne correspondent jamais et ne sont pas extraits.
        if path != Path::new("soloist") {
            continue;
        }
        if entry.link_name().ok().flatten().is_some() {
            return Err(InstallError::InvalidArchive(
                "le membre soloist est un lien".to_string(),
            ));
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_ARCHIVE_BYTES as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| InstallError::InvalidArchive(err.to_string()))?;
        return Ok(bytes);
    }
    Err(InstallError::InvalidArchive(
        "membre « soloist » absent du tarball".to_string(),
    ))
}

/// Écrit le binaire à sa destination : fichier temporaire dans le
/// même répertoire puis renommage (atomique) — un binaire existant
/// (re-téléchargement après expiration) n'est jamais remplacé à
/// moitié.
fn place_binary(bytes: &[u8]) -> Result<PathBuf, InstallError> {
    let dest = install_path();
    let dir = dest
        .parent()
        .ok_or_else(|| InstallError::Install("chemin sans parent".to_string()))?;
    std::fs::create_dir_all(dir)
        .map_err(|err| InstallError::Install(format!("création de {} : {err}", dir.display())))?;
    let tmp = dir.join(format!(".soloist.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|err| InstallError::Install(format!("écriture : {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|err| InstallError::Install(err.to_string()))?;
    }
    std::fs::rename(&tmp, &dest)
        .map_err(|err| InstallError::Install(format!("renommage : {err}")))?;
    Ok(dest)
}

/// Télécharge et installe Soloist depuis `url`. Ne touche **pas** à la
/// configuration : c'est l'appelant qui met à jour `soloist_path` et
/// sauvegarde. Renvoie le chemin du binaire installé.
pub async fn install_from(http: &reqwest::Client, url: &str) -> Result<PathBuf, InstallError> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| InstallError::Download(err.to_string()))?;
    if !response.status().is_success() {
        return Err(InstallError::Download(format!(
            "le serveur a répondu {}",
            response.status()
        )));
    }
    // Archive entière en mémoire — bornée : le tarball officiel fait
    // ~20 Mo, tout le reste est suspect.
    let bytes = response
        .bytes()
        .await
        .map_err(|err| InstallError::Download(err.to_string()))?;
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(InstallError::Download(format!(
            "tarball trop gros : {} octets",
            bytes.len()
        )));
    }
    let binary = extract_soloist(&bytes)?;
    place_binary(&binary)
}

/// Télécharge et installe Soloist pour l'architecture courante.
pub async fn install(http: &reqwest::Client) -> Result<PathBuf, InstallError> {
    let url = archive_url_for(std::env::consts::ARCH)?;
    install_from(http, url).await
}

/// Version rapportée par le binaire installé (`soloist --version`),
/// pour l'affichage — best-effort.
pub async fn version_of(path: &Path) -> Option<String> {
    let output = tokio::process::Command::new(path)
        .arg("--version")
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version.is_empty() {
        None
    } else {
        Some(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tarball(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, data) in members {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            if name.contains("..") {
                // `set_path` (donc `append_data`) refuse un chemin avec
                // « .. » : pour forger un tarball hostile, le nom est
                // écrit directement dans le header brut.
                let bytes = name.as_bytes();
                header.as_gnu_mut().unwrap().name[..bytes.len()].copy_from_slice(bytes);
                header.set_cksum();
                builder.append(&header, *data).unwrap();
            } else {
                header.set_cksum();
                builder.append_data(&mut header, name, *data).unwrap();
            }
        }
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn url_par_architecture() {
        assert!(archive_url_for("aarch64")
            .unwrap()
            .contains("soloist_release_arm64.tar.gz"));
        assert!(archive_url_for("arm")
            .unwrap()
            .contains("soloist_release_arm32.tar.gz"));
        assert!(archive_url_for("x86_64")
            .unwrap()
            .contains("soloist_release_x86_64.tar.gz"));
        assert!(archive_url_for("riscv64").is_err());
    }

    #[test]
    fn extrait_le_membre_soloist_et_ignore_le_reste() {
        let bytes = make_tarball(&[("soloist", b"#!/bin/sh\necho v1\n"), ("README", b"ignored")]);
        assert_eq!(extract_soloist(&bytes).unwrap(), b"#!/bin/sh\necho v1\n");
    }

    #[test]
    fn rejette_un_tarball_sans_soloist_ou_avec_chemin_dangereux() {
        // Pas de membre soloist → erreur.
        assert!(extract_soloist(&make_tarball(&[("README", b"rien")])).is_err());

        // Un membre qui tente de s'échapper du répertoire : seul
        // « soloist » est extrait, le reste (y compris « ../evil »)
        // reste en mémoire et n'est jamais écrit.
        let bytes = make_tarball(&[("../evil", b"pwned"), ("soloist", b"good")]);
        assert_eq!(extract_soloist(&bytes).unwrap(), b"good");
    }

    #[test]
    fn chemin_dinstallation_sans_root() {
        // HOME contrôlé : la destination est ~/.local/bin/soloist.
        std::env::set_var("HOME", "/tmp/fake-home");
        assert_eq!(
            install_path(),
            Path::new("/tmp/fake-home/.local/bin/soloist")
        );
    }

    #[tokio::test]
    async fn installe_depuis_un_serveur_local() {
        // Serveur HTTP local qui sert un tarball valide : le binaire
        // atterrit dans le HOME du test (variable HOME détournée),
        // exécutable.
        let bytes = make_tarball(&[("soloist", b"#!/bin/sh\nexit 0\n")]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                use tokio::io::AsyncReadExt;
                let _ = socket.read(&mut buf).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&bytes).await;
            }
        });

        let home = std::env::temp_dir().join(format!("soloist-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);

        let url = format!("http://{addr}/soloist.tar.gz");
        let http = crate::sources::podcast::feed::http_client();
        let dest = install_from(&http, &url).await.unwrap();
        assert_eq!(dest, home.join(".local").join("bin").join("soloist"));
        let content = std::fs::read(&dest).unwrap();
        assert_eq!(content, b"#!/bin/sh\nexit 0\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        server.abort();
        std::fs::remove_dir_all(&home).ok();
    }
}
