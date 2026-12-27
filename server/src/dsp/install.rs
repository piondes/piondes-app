//! Téléchargement de camillaDSP (moteur DSP avancé) — sans root.
//!
//! camillaDSP est redistribuable (GPL-3.0/MPL-2.0) : le workflow
//! `.github/workflows/camilladsp.yml` compile les sources de l'amont
//! avec le backend PipeWire pour aarch64, armv7 et x86_64 (l'amont
//! ne fournit **pas** de prébuilt pipewire armv7 — c'est ce que notre
//! release comble pour le Pi 2) et publie les tarballs dans la
//! release `camilladsp-v<version>` du dépôt piondes.
//!
//! Ce module télécharge le tarball de cette release sur le Pi de
//! l'utilisateur, vers `~/.local/bin/camilladsp` — aucun droit root
//! requis, le service piondes tourne comme l'utilisateur. La
//! configuration suit : l'appelant met à jour `camilladsp_path`.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Version camillaDSP publiée par le workflow camilladsp.yml — la
/// release du même nom doit exister côté piondes (mise à jour à
/// chaque nouvelle version publiée).
pub const CAMILLADSP_VERSION: &str = "4.1.3";

/// Racine des téléchargements de releases du dépôt piondes.
const RELEASE_BASE: &str = "https://github.com/piondes/piondes-app/releases/download";

/// Taille maximale acceptée pour le tarball (le binaire strippé fait
/// ~5-10 Mo ; la borne protège d'un flux déraillé).
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;

/// Rapport d'installation, exposé par l'API.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct CamillaInstallReport {
    /// Chemin du binaire installé (sans root).
    pub path: String,
    /// Version rapportée par `camilladsp --version`, si récupérable.
    pub version: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum CamillaInstallError {
    #[error("architecture non supportée pour camillaDSP : {0} (arm64, arm32 ou x86_64 attendu)")]
    UnsupportedArch(String),
    #[error("téléchargement échoué : {0}")]
    Download(String),
    #[error("archive camillaDSP invalide : {0}")]
    InvalidArchive(String),
    #[error("impossible d'installer camillaDSP : {0}")]
    Install(String),
}

/// URL du tarball pour une architecture `uname -m` donnée.
///
/// Fonction pure (testée) : le runtime passe `std::env::consts::ARCH`.
/// « arm » (armv6/armv7) vise le binaire armv7 — le Pi 2, seule
/// cible 32 bits supportée par PiOndes.
pub fn archive_url_for(arch: &str) -> Result<String, CamillaInstallError> {
    let name = match arch {
        "aarch64" => "aarch64",
        "arm" => "armv7",
        "x86_64" => "x86_64",
        other => return Err(CamillaInstallError::UnsupportedArch(other.to_string())),
    };
    Ok(format!(
        "{RELEASE_BASE}/camilladsp-v{CAMILLADSP_VERSION}/camilladsp-{CAMILLADSP_VERSION}-{name}.tar.gz"
    ))
}

/// Destination de l'installation, sans root :
/// `~/.local/bin/camilladsp`.
pub fn install_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("bin").join("camilladsp")
}

/// Extrait le binaire `camilladsp` d'un tarball gzippé (en mémoire),
/// en durcissant l'archive : seul le membre de nom exact
/// `camilladsp` (pas de chemin absolu, pas de `..`, pas de lien)
/// est accepté, tout autre membre est ignoré sans jamais être écrit
/// sur le disque.
pub fn extract_camilladsp(archive: &[u8]) -> Result<Vec<u8>, CamillaInstallError> {
    let gz = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(gz);
    for entry in tar
        .entries()
        .map_err(|err| CamillaInstallError::InvalidArchive(err.to_string()))?
    {
        let mut entry =
            entry.map_err(|err| CamillaInstallError::InvalidArchive(err.to_string()))?;
        let path = entry
            .path()
            .map_err(|err| CamillaInstallError::InvalidArchive(err.to_string()))?;
        // Le tarball publié contient un unique membre « camilladsp »
        // à la racine ; les chemins malveillants (absolus, « .. »,
        // liens) ne correspondent jamais et ne sont pas extraits.
        if path != Path::new("camilladsp") {
            continue;
        }
        if entry.link_name().ok().flatten().is_some() {
            return Err(CamillaInstallError::InvalidArchive(
                "le membre camilladsp est un lien".to_string(),
            ));
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_ARCHIVE_BYTES as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| CamillaInstallError::InvalidArchive(err.to_string()))?;
        return Ok(bytes);
    }
    Err(CamillaInstallError::InvalidArchive(
        "membre « camilladsp » absent du tarball".to_string(),
    ))
}

/// Écrit le binaire à sa destination : fichier temporaire dans le
/// même répertoire puis renommage (atomique) — un binaire existant
/// (re-téléchargement d'une mise à jour) n'est jamais remplacé à
/// moitié.
fn place_binary(bytes: &[u8]) -> Result<PathBuf, CamillaInstallError> {
    let dest = install_path();
    let dir = dest
        .parent()
        .ok_or_else(|| CamillaInstallError::Install("chemin sans parent".to_string()))?;
    std::fs::create_dir_all(dir).map_err(|err| {
        CamillaInstallError::Install(format!("création de {} : {err}", dir.display()))
    })?;
    let tmp = dir.join(format!(".camilladsp.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|err| CamillaInstallError::Install(format!("écriture : {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|err| CamillaInstallError::Install(err.to_string()))?;
    }
    std::fs::rename(&tmp, &dest)
        .map_err(|err| CamillaInstallError::Install(format!("renommage : {err}")))?;
    Ok(dest)
}

/// Télécharge et installe camillaDSP depuis `url`. Ne touche **pas**
/// à la configuration : c'est l'appelant qui met à jour
/// `camilladsp_path` et sauvegarde. Renvoie le chemin du binaire
/// installé.
pub async fn install_from(
    http: &reqwest::Client,
    url: &str,
) -> Result<PathBuf, CamillaInstallError> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| CamillaInstallError::Download(err.to_string()))?;
    if !response.status().is_success() {
        return Err(CamillaInstallError::Download(format!(
            "le serveur a répondu {} (la release camilladsp-v{CAMILLADSP_VERSION} existe-t-elle ?)",
            response.status()
        )));
    }
    // Archive entière en mémoire — bornée : le tarball fait quelques
    // Mo, tout le reste est suspect.
    let bytes = response
        .bytes()
        .await
        .map_err(|err| CamillaInstallError::Download(err.to_string()))?;
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(CamillaInstallError::Download(format!(
            "tarball trop gros : {} octets",
            bytes.len()
        )));
    }
    let binary = extract_camilladsp(&bytes)?;
    place_binary(&binary)
}

/// Télécharge et installe camillaDSP pour l'architecture courante.
pub async fn install(http: &reqwest::Client) -> Result<PathBuf, CamillaInstallError> {
    let url = archive_url_for(std::env::consts::ARCH)?;
    install_from(http, &url).await
}

/// Version rapportée par le binaire installé
/// (`camilladsp --version`), pour l'affichage — best-effort.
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
    fn url_par_architecture() {
        let url = archive_url_for("aarch64").unwrap();
        assert!(url.contains("camilladsp-v4.1.3/camilladsp-4.1.3-aarch64.tar.gz"));
        assert!(archive_url_for("arm").unwrap().contains("armv7.tar.gz"));
        assert!(archive_url_for("x86_64").unwrap().contains("x86_64.tar.gz"));
        assert!(archive_url_for("riscv64").is_err());
    }

    #[test]
    fn extraction_du_binaire_seulement() {
        let archive = make_tarball(&[
            ("camilladsp", b"#!/bin/sh\nexit 0\n"),
            ("README.md", b"ignor"),
        ]);
        let binary = extract_camilladsp(&archive).unwrap();
        assert!(binary.starts_with(b"#!/bin/sh"));
    }

    #[test]
    fn extraction_rejette_les_chemins_hostiles() {
        // Un binaire placé ailleurs qu'à la racine est ignoré :
        // le membre racine est absent -> erreur.
        let archive = make_tarball(&[("bin/camilladsp", b"nope")]);
        assert!(extract_camilladsp(&archive).is_err());
        // Chemin de traversée : jamais extrait, membre racine
        // absent -> erreur.
        let hostile = make_tarball(&[("../camilladsp", b"nope")]);
        assert!(extract_camilladsp(&hostile).is_err());
        // Données non gzippées.
        assert!(extract_camilladsp(b"ceci n'est pas une archive").is_err());
    }
}
