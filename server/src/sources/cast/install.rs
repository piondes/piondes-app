//! Téléchargement de vibecast (récepteur Google Cast) — sans root.
//!
//! vibecast (emilsvennesson/vibecast, MIT) est un binaire Rust pur
//! publié pour Linux x86_64/aarch64 mais **pas pour armv7** (Pi 2) :
//! le workflow `.github/workflows/vibecast.yml` le cross-compile pour
//! aarch64, armv7 et x86_64 et publie les tarballs dans la release
//! `vibecast-v<version>` du dépôt piondes.
//!
//! Ce module télécharge le tarball de cette release sur le Pi de
//! l'utilisateur, vers `~/.local/bin/vibecast` — aucun droit root
//! requis. La configuration suit : l'appelant met à jour
//! `vibecast_path`.
//!
//! vibecast n'est rien sans son certificat de device (authentification
//! Cast) : celui-ci est une **entrée utilisateur** (certs.json, cf.
//! `plans/CAST_CERTS.md`), jamais téléchargé ni embarqué ici.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Version vibecast publiée par le workflow vibecast.yml — la release
/// du même nom doit exister côté piondes (mise à jour à chaque
/// nouvelle version publiée). Le suffixe « -dmrN » distingue la build
/// piondes (patch Default Media Receiver + apps tierces + file, cf.
/// install/vibecast/vibecast-dmr.patch) du tag amont.
pub const VIBECAST_VERSION: &str = "0.2.2-dmr10";

/// Racine des téléchargements de releases du dépôt piondes.
const RELEASE_BASE: &str = "https://github.com/piondes/piondes-app/releases/download";

/// Empreintes SHA-256 des tarballs publiés pour [`VIBECAST_VERSION`],
/// par nom d'architecture de la release. L'installation refuse tout
/// tarball dont l'empreinte diffère
/// ([`VibecastInstallError::Integrity`]) : un miroir compromis (ou un
/// DNS détourné) ne peut pas faire exécuter un binaire arbitraire sur
/// le Pi — on télécharge et exécute ce qu'on a publié.
///
/// Mise à jour quand `VIBECAST_VERSION` change : publier la release
/// (workflow `vibecast.yml`, `workflow_dispatch`), relever les
/// empreintes (`sha256sum` des trois tarballs téléchargés) et les
/// reporter ici en même temps que la version. Cf. `CLAUDE.md`,
/// section vibecast.
pub const VIBECAST_SHA256: &[(&str, &str)] = &[
    (
        "aarch64",
        "b933cd8e89dab7b82c9219ca0249210fee6008939bc9182dbf2ae9ee0a27fe32",
    ),
    (
        "armv7",
        "e99c379d8ea2634699a1cf3ed5fde19f634828277ab788b8d9ccb81015987391",
    ),
    (
        "x86_64",
        "2ff5af838a3902898b9545f2a45622c4770b410f435cafba5d30194c162bd65b",
    ),
];

/// Taille maximale acceptée pour le tarball (le binaire fait ~20 Mo ;
/// la borne protège d'un flux déraillé).
const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;

/// Rapport d'installation, exposé par l'API.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct VibecastInstallReport {
    /// Chemin du binaire installé (sans root).
    pub path: String,
    /// Version installée (constante : vibecast n'a pas de --version).
    pub version: String,
}

#[derive(Debug, thiserror::Error)]
pub enum VibecastInstallError {
    #[error("architecture non supportée pour vibecast : {0} (arm64, arm32 ou x86_64 attendu)")]
    UnsupportedArch(String),
    #[error("téléchargement échoué : {0}")]
    Download(String),
    #[error("archive vibecast invalide : {0}")]
    InvalidArchive(String),
    #[error("empreinte SHA-256 inattendue : attendu {expected}, obtenu {actual}")]
    Integrity { expected: String, actual: String },
    #[error("impossible d'installer vibecast : {0}")]
    Install(String),
}

/// URL du tarball pour une architecture `uname -m` donnée.
///
/// Fonction pure (testée) : le runtime passe `std::env::consts::ARCH`.
/// « arm » (armv6/armv7) vise le binaire armv7 — le Pi 2, seule cible
/// 32 bits supportée par PiOndes.
pub fn archive_url_for(arch: &str) -> Result<String, VibecastInstallError> {
    let name = release_arch(arch)?;
    Ok(format!(
        "{RELEASE_BASE}/vibecast-v{VIBECAST_VERSION}/vibecast-{VIBECAST_VERSION}-{name}.tar.gz"
    ))
}

/// Nom d'architecture de la release pour un `uname -m` / `ARCH`
/// donné (« arm » vise le binaire armv7 du Pi 2).
pub fn release_arch(arch: &str) -> Result<&'static str, VibecastInstallError> {
    match arch {
        "aarch64" => Ok("aarch64"),
        "arm" => Ok("armv7"),
        "x86_64" => Ok("x86_64"),
        other => Err(VibecastInstallError::UnsupportedArch(other.to_string())),
    }
}

/// Empreinte SHA-256 épinglée pour `arch` (None si inconnue : les
/// empreintes n'ont pas encore été relevées pour cette version).
pub fn expected_sha256(arch: &str) -> Option<&'static str> {
    let name = release_arch(arch).ok()?;
    VIBECAST_SHA256
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, sha)| *sha)
}

/// SHA-256 hexadécimal minuscule (fonction pure, testée).
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Destination de l'installation, sans root : `~/.local/bin/vibecast`.
pub fn install_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("bin").join("vibecast")
}

/// Extrait le binaire `vibecast` d'un tarball gzippé (en mémoire), en
/// durcissant l'archive : seul le membre de nom exact `vibecast` (pas
/// de chemin absolu, pas de `..`, pas de lien) est accepté, tout
/// autre membre est ignoré sans jamais être écrit sur le disque.
pub fn extract_vibecast(archive: &[u8]) -> Result<Vec<u8>, VibecastInstallError> {
    let gz = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(gz);
    for entry in tar
        .entries()
        .map_err(|err| VibecastInstallError::InvalidArchive(err.to_string()))?
    {
        let mut entry =
            entry.map_err(|err| VibecastInstallError::InvalidArchive(err.to_string()))?;
        let path = entry
            .path()
            .map_err(|err| VibecastInstallError::InvalidArchive(err.to_string()))?;
        if path != Path::new("vibecast") {
            continue;
        }
        if entry.link_name().ok().flatten().is_some() {
            return Err(VibecastInstallError::InvalidArchive(
                "le membre vibecast est un lien".to_string(),
            ));
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_ARCHIVE_BYTES as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| VibecastInstallError::InvalidArchive(err.to_string()))?;
        return Ok(bytes);
    }
    Err(VibecastInstallError::InvalidArchive(
        "membre « vibecast » absent du tarball".to_string(),
    ))
}

/// Écrit le binaire à sa destination : fichier temporaire dans le
/// même répertoire puis renommage (atomique).
fn place_binary(bytes: &[u8]) -> Result<PathBuf, VibecastInstallError> {
    let dest = install_path();
    let dir = dest
        .parent()
        .ok_or_else(|| VibecastInstallError::Install("chemin sans parent".to_string()))?;
    std::fs::create_dir_all(dir).map_err(|err| {
        VibecastInstallError::Install(format!("création de {} : {err}", dir.display()))
    })?;
    let tmp = dir.join(format!(".vibecast.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|err| VibecastInstallError::Install(format!("écriture : {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|err| VibecastInstallError::Install(err.to_string()))?;
    }
    std::fs::rename(&tmp, &dest)
        .map_err(|err| VibecastInstallError::Install(format!("renommage : {err}")))?;
    Ok(dest)
}

/// Vérifie l'empreinte d'un tarball téléchargé puis en extrait le
/// binaire. Fonction pure (testée) : l'empreinte attendue est
/// injectée par l'appelant (None = pas encore épinglée, on extrait
/// sans vérifier — comportement des versions de test).
pub fn install_archive(
    archive: &[u8],
    expected_sha256: Option<&str>,
) -> Result<Vec<u8>, VibecastInstallError> {
    if archive.len() > MAX_ARCHIVE_BYTES {
        return Err(VibecastInstallError::Download(format!(
            "tarball trop gros : {} octets",
            archive.len()
        )));
    }
    if let Some(expected) = expected_sha256 {
        let actual = sha256_hex(archive);
        if actual != expected {
            return Err(VibecastInstallError::Integrity {
                expected: expected.to_string(),
                actual,
            });
        }
    }
    extract_vibecast(archive)
}

/// Télécharge et installe vibecast depuis `url`, en vérifiant que
/// l'empreinte du tarball correspond à [`VIBECAST_SHA256`] pour
/// l'architecture courante. Ne touche **pas** à la configuration :
/// c'est l'appelant qui met à jour `vibecast_path` et sauvegarde.
/// Renvoie le chemin du binaire installé.
pub async fn install_from(
    http: &reqwest::Client,
    url: &str,
) -> Result<PathBuf, VibecastInstallError> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| VibecastInstallError::Download(err.to_string()))?;
    if !response.status().is_success() {
        return Err(VibecastInstallError::Download(format!(
            "le serveur a répondu {} (la release vibecast-v{VIBECAST_VERSION} existe-t-elle ?)",
            response.status()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|err| VibecastInstallError::Download(err.to_string()))?;
    let binary = install_archive(&bytes, expected_sha256(std::env::consts::ARCH))?;
    place_binary(&binary)
}

/// Télécharge et installe vibecast pour l'architecture courante.
pub async fn install(http: &reqwest::Client) -> Result<PathBuf, VibecastInstallError> {
    let url = archive_url_for(std::env::consts::ARCH)?;
    install_from(http, &url).await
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
            header.set_cksum();
            builder.append_data(&mut header, name, *data).unwrap();
        }
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn archive_url_maps_supported_arches() {
        let expected_suffix =
            format!("vibecast-v{VIBECAST_VERSION}/vibecast-{VIBECAST_VERSION}-{{name}}.tar.gz");
        assert!(archive_url_for("aarch64")
            .unwrap()
            .contains(&expected_suffix.replace("{name}", "aarch64")));
        assert!(archive_url_for("arm")
            .unwrap()
            .contains(&expected_suffix.replace("{name}", "armv7")));
        assert!(archive_url_for("x86_64")
            .unwrap()
            .contains(&expected_suffix.replace("{name}", "x86_64")));
        assert!(archive_url_for("riscv64").is_err());
    }

    #[test]
    fn extract_accepts_only_the_vibecast_member() {
        let archive = make_tarball(&[("README.md", b"docs"), ("vibecast", b"#!/bin/sh\ntrue")]);
        let binary = extract_vibecast(&archive).unwrap();
        assert_eq!(binary, b"#!/bin/sh\ntrue");
    }

    #[test]
    fn extract_rejects_missing_member() {
        let archive = make_tarball(&[("autre", b"pas vibecast")]);
        assert!(extract_vibecast(&archive).is_err());
    }

    #[test]
    fn extract_rejects_traversal_member() {
        let mut builder = tar::Builder::new(Vec::new());
        let name = "../vibecast";
        let data = b"evil";
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        let bytes = name.as_bytes();
        header.as_gnu_mut().unwrap().name[..bytes.len()].copy_from_slice(bytes);
        header.set_cksum();
        builder.append(&header, data as &[u8]).unwrap();
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        let archive = gz.finish().unwrap();
        // Le membre « ../vibecast » n'est pas le membre exact
        // « vibecast » : il est ignoré, et le tarball n'en contient
        // aucun autre → erreur.
        assert!(extract_vibecast(&archive).is_err());
    }

    #[test]
    fn integrity_rejects_a_tampered_tarball() {
        let archive = make_tarball(&[("vibecast", b"#!/bin/sh\ntrue")]);
        let sha = sha256_hex(&archive);
        // Empreinte conforme : le binaire est extrait.
        let binary = install_archive(&archive, Some(&sha)).unwrap();
        assert_eq!(binary, b"#!/bin/sh\ntrue");
        // Tarball modifié d'un octet : refus, rien n'est extrait.
        let mut tampered = archive.clone();
        tampered[0] ^= 0xff;
        let err = install_archive(&tampered, Some(&sha)).unwrap_err();
        assert!(matches!(err, VibecastInstallError::Integrity { .. }));
    }

    #[test]
    fn pinned_sha256_entries_are_well_formed() {
        assert!(!VIBECAST_SHA256.is_empty());
        for (arch, sha) in VIBECAST_SHA256 {
            assert!(["aarch64", "armv7", "x86_64"].contains(arch), "{arch}");
            assert_eq!(sha.len(), 64, "{arch}");
            assert!(
                sha.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{arch}"
            );
        }
        // Chaque architecture supportée a une empreinte épinglée.
        for arch in ["aarch64", "arm", "x86_64"] {
            assert!(expected_sha256(arch).is_some(), "{arch}");
        }
    }

    #[test]
    fn workflow_default_version_matches_constant() {
        let workflow = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.github/workflows/vibecast.yml"
        ))
        .expect("workflow vibecast.yml lisible");
        assert!(
            workflow.contains(&format!("default: \"{VIBECAST_VERSION}\"")),
            "l'input version du workflow vibecast.yml doit avoir {} en défaut (install::VIBECAST_VERSION)",
            VIBECAST_VERSION
        );
    }

    #[test]
    fn patch_series_is_present_numbered_and_used_by_workflow() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../install/vibecast/patches");
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("dossier install/vibecast/patches")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".patch"))
            .collect();
        names.sort();
        assert!(
            names.len() >= 10,
            "série de patchs vibecast incomplète : {names:?}"
        );
        for (index, name) in names.iter().enumerate() {
            assert!(
                name.starts_with(&format!("{:04}-", index + 1)),
                "numérotation de la série : {names:?}"
            );
        }
        // Le workflow applique la série (ordre lexical), pas le patch
        // monolithique historique.
        let workflow = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.github/workflows/vibecast.yml"
        ))
        .expect("workflow vibecast.yml lisible");
        assert!(workflow.contains("patches/*.patch"));
    }

    #[test]
    fn install_path_is_under_local_bin() {
        let path = install_path();
        assert!(path.to_string_lossy().contains(".local/bin"));
        assert!(path.ends_with("vibecast"));
    }
}
