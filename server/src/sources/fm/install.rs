//! Téléchargement de redsea (RDS FM) — sans root.
//!
//! redsea (windytan/redsea, GPL-3.0 : redistribution autorisée) n'est
//! packagé nulle part et ne publie aucun prébuilt : le workflow
//! `.github/workflows/redsea.yml` le compile pour aarch64, armv7 et
//! x86_64 avec liquid-dsp, libfec et fftw3f liés **statiquement** —
//! le binaire ne dépend dynamiquement que de `libsndfile.so.1`
//! (présente sur le Pi avec la pile audio) et du runtime C++ — et
//! publie les tarballs dans la release `redsea-v<version>` du dépôt
//! piondes.
//!
//! Ce module télécharge le tarball de cette release sur le Pi de
//! l'utilisateur, vers `~/.local/bin/redsea` — aucun droit root
//! requis, le service piondes tourne comme l'utilisateur. La
//! configuration suit : l'appelant met à jour `fm_redsea_path`.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Version redsea publiée par le workflow redsea.yml — la release du
/// même nom doit exister côté piondes (mise à jour à chaque nouvelle
/// version publiée).
pub const REDSEA_VERSION: &str = "1.3.1";

/// Racine des téléchargements de releases du dépôt piondes.
const RELEASE_BASE: &str = "https://github.com/piondes/piondes-app/releases/download";

/// Taille maximale acceptée pour le tarball (le binaire strippé fait
/// ~2-3 Mo ; la borne protège d'un flux déraillé).
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;

/// Rapport d'installation, exposé par l'API.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct RedseaInstallReport {
    /// Chemin du binaire installé (sans root).
    pub path: String,
    /// Version rapportée par `redsea --version`, si récupérable.
    pub version: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RedseaInstallError {
    #[error("architecture non supportée pour redsea : {0} (arm64, arm32 ou x86_64 attendu)")]
    UnsupportedArch(String),
    #[error("téléchargement échoué : {0}")]
    Download(String),
    #[error("archive redsea invalide : {0}")]
    InvalidArchive(String),
    #[error("impossible d'installer redsea : {0}")]
    Install(String),
}

/// URL du tarball pour une architecture `uname -m` donnée.
///
/// Fonction pure (testée) : le runtime passe `std::env::consts::ARCH`.
/// « arm » (armv6/armv7) vise le binaire armv7 — le Pi 2, seule cible
/// 32 bits supportée par PiOndes.
pub fn archive_url_for(arch: &str) -> Result<String, RedseaInstallError> {
    let name = match arch {
        "aarch64" => "aarch64",
        "arm" => "armv7",
        "x86_64" => "x86_64",
        other => return Err(RedseaInstallError::UnsupportedArch(other.to_string())),
    };
    Ok(format!(
        "{RELEASE_BASE}/redsea-v{REDSEA_VERSION}/redsea-{REDSEA_VERSION}-{name}.tar.gz"
    ))
}

/// Destination de l'installation, sans root : `~/.local/bin/redsea`.
pub fn install_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("bin").join("redsea")
}

/// Extrait le binaire `redsea` d'un tarball gzippé (en mémoire), en
/// durcissant l'archive : seul le membre de nom exact `redsea` (pas
/// de chemin absolu, pas de `..`, pas de lien) est accepté, tout
/// autre membre est ignoré sans jamais être écrit sur le disque.
pub fn extract_redsea(archive: &[u8]) -> Result<Vec<u8>, RedseaInstallError> {
    let gz = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(gz);
    for entry in tar
        .entries()
        .map_err(|err| RedseaInstallError::InvalidArchive(err.to_string()))?
    {
        let mut entry = entry.map_err(|err| RedseaInstallError::InvalidArchive(err.to_string()))?;
        let path = entry
            .path()
            .map_err(|err| RedseaInstallError::InvalidArchive(err.to_string()))?;
        // Le tarball publié contient un unique membre « redsea » à la
        // racine ; les chemins malveillants (absolus, « .. », liens)
        // ne correspondent jamais et ne sont pas extraits.
        if path != Path::new("redsea") {
            continue;
        }
        if entry.link_name().ok().flatten().is_some() {
            return Err(RedseaInstallError::InvalidArchive(
                "le membre redsea est un lien".to_string(),
            ));
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_ARCHIVE_BYTES as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| RedseaInstallError::InvalidArchive(err.to_string()))?;
        return Ok(bytes);
    }
    Err(RedseaInstallError::InvalidArchive(
        "membre « redsea » absent du tarball".to_string(),
    ))
}

/// Écrit le binaire à sa destination : fichier temporaire dans le
/// même répertoire puis renommage (atomique) — un binaire existant
/// (re-téléchargement d'une mise à jour) n'est jamais remplacé à
/// moitié.
fn place_binary(bytes: &[u8]) -> Result<PathBuf, RedseaInstallError> {
    let dest = install_path();
    let dir = dest
        .parent()
        .ok_or_else(|| RedseaInstallError::Install("chemin sans parent".to_string()))?;
    std::fs::create_dir_all(dir).map_err(|err| {
        RedseaInstallError::Install(format!("création de {} : {err}", dir.display()))
    })?;
    let tmp = dir.join(format!(".redsea.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|err| RedseaInstallError::Install(format!("écriture : {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|err| RedseaInstallError::Install(err.to_string()))?;
    }
    std::fs::rename(&tmp, &dest)
        .map_err(|err| RedseaInstallError::Install(format!("renommage : {err}")))?;
    Ok(dest)
}

/// Télécharge et installe redsea depuis `url`. Ne touche **pas** à la
/// configuration : c'est l'appelant qui met à jour `fm_redsea_path`
/// et sauvegarde. Renvoie le chemin du binaire installé.
pub async fn install_from(
    http: &reqwest::Client,
    url: &str,
) -> Result<PathBuf, RedseaInstallError> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| RedseaInstallError::Download(err.to_string()))?;
    if !response.status().is_success() {
        return Err(RedseaInstallError::Download(format!(
            "le serveur a répondu {} (la release redsea-v{REDSEA_VERSION} existe-t-elle ?)",
            response.status()
        )));
    }
    // Archive entière en mémoire — bornée : le tarball fait quelques
    // Mo, tout le reste est suspect.
    let bytes = response
        .bytes()
        .await
        .map_err(|err| RedseaInstallError::Download(err.to_string()))?;
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(RedseaInstallError::Download(format!(
            "tarball trop gros : {} octets",
            bytes.len()
        )));
    }
    let binary = extract_redsea(&bytes)?;
    place_binary(&binary)
}

/// Télécharge et installe redsea pour l'architecture courante.
pub async fn install(http: &reqwest::Client) -> Result<PathBuf, RedseaInstallError> {
    let url = archive_url_for(std::env::consts::ARCH)?;
    install_from(http, &url).await
}

/// Version rapportée par le binaire installé (`redsea --version`),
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
                // `set_path` (donc `append_data`) refuse un chemin
                // avec « .. » : pour forger un tarball hostile, le
                // nom est écrit directement dans le header brut.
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
    fn archive_url_maps_supported_arches() {
        let expected_suffix =
            format!("redsea-v{REDSEA_VERSION}/redsea-{REDSEA_VERSION}-{{name}}.tar.gz");
        assert!(archive_url_for("aarch64")
            .unwrap()
            .contains(&expected_suffix.replace("{name}", "aarch64")));
        assert!(archive_url_for("arm")
            .unwrap()
            .contains(&expected_suffix.replace("{name}", "armv7")));
        assert!(archive_url_for("x86_64")
            .unwrap()
            .contains(&expected_suffix.replace("{name}", "x86_64")));
    }

    #[test]
    fn archive_url_rejects_unsupported_arch() {
        assert!(matches!(
            archive_url_for("riscv64"),
            Err(RedseaInstallError::UnsupportedArch(_))
        ));
    }

    #[test]
    fn extracts_the_redsea_member() {
        let archive = make_tarball(&[("redsea", b"#!/bin/sh\n")]);
        let binary = extract_redsea(&archive).expect("binaire extrait");
        assert_eq!(binary, b"#!/bin/sh\n");
    }

    #[test]
    fn ignores_other_members_and_rejects_missing_binary() {
        // Membres inattendus : ignorés, jamais écrits.
        let archive = make_tarball(&[("readme.txt", b"hello"), ("redsea", b"bin")]);
        assert_eq!(extract_redsea(&archive).unwrap(), b"bin");
        // Aucun membre redsea : erreur explicite.
        let archive = make_tarball(&[("other", b"x")]);
        assert!(matches!(
            extract_redsea(&archive),
            Err(RedseaInstallError::InvalidArchive(_))
        ));
    }

    #[test]
    fn rejects_hostile_paths_and_links() {
        // Le chemin hostile ne correspond jamais au membre attendu :
        // pas d'écriture hors destination.
        let hostile = make_tarball(&[("../../etc/passwd", b"evil")]);
        assert!(extract_redsea(&hostile).is_err());
    }
}
