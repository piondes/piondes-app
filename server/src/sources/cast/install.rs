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
pub const VIBECAST_VERSION: &str = "0.2.2-dmr14";

/// Version minimale qui accepte les réglages du récepteur (grâces,
/// ids DMR, alias — options CLI du patch dmr11). Un binaire plus
/// ancien les refuse et meurt aussitôt lancé.
pub const VIBECAST_SETTINGS_MIN_VERSION: &str = "0.2.2-dmr11";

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
        "74ae3fd1e94945c5f534058a6249166709d70308d0b4a93abfc7225cbad0b093",
    ),
    (
        "armv7",
        "e80310dfd9de02e61ffe9af13f734e094b789083f316e1688abf842bed92f4b0",
    ),
    (
        "x86_64",
        "3adf523a8456b0ab27e320edda4b472ec88d2aaf57d5b6199d52da7c1de39d49",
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

/// Extrait la version d'une ligne « vibecast X » imprimée par le
/// drapeau `--version` (patch 0018). Fonction pure : `None` si la
/// ligne n'a pas la forme attendue.
pub fn parse_version_line(line: &str) -> Option<String> {
    let mut token = line.split_whitespace().last()?.trim();
    // « vibecast 0.2.2-dmr14 » (prise en charge des variantes de préfixe)
    if let Some(stripped) = token.strip_prefix('v') {
        if stripped.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            token = stripped;
        }
    }
    if token.chars().any(|c| c.is_ascii_digit()) {
        Some(token.to_string())
    } else {
        None
    }
}

/// Version du binaire installé (`--version`), ou `None` si le binaire
/// est absent, non exécutable, ou d'une build sans le drapeau (ce qui
/// se lit comme « pas à jour »).
pub async fn installed_version(binary: &str) -> Option<String> {
    let output = tokio::process::Command::new(binary)
        .arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_version_line(&String::from_utf8_lossy(&output.stdout))
}

/// Clé de comparaison d'une version vibecast (`0.2.2-dmrN`) :
/// composantes numériques de la base, puis numéro du suffixe `dmrN`
/// (absent = 0). `None` si la chaîne ne se parse pas.
fn version_key(version: &str) -> Option<(Vec<u64>, u64)> {
    let (base, suffix) = match version.split_once('-') {
        Some((base, suffix)) => (base, suffix),
        None => (version, ""),
    };
    let mut key = Vec::new();
    for part in base.split('.') {
        key.push(part.parse::<u64>().ok()?);
    }
    let dmr = if suffix.is_empty() {
        0
    } else {
        suffix.strip_prefix("dmr")?.parse::<u64>().ok()?
    };
    Some((key, dmr))
}

/// La version installée est-elle **strictement plus ancienne** que la
/// version attendue ? F2.3/R3b : jamais de rétrogradation — une
/// version plus récente (build locale, test) est laissée en place ;
/// une version illisible est traitée comme obsolète (la release
/// épinglée la remplace) ; `None` (binaire sans `--version` = build
/// ancienne) est obsolète.
pub fn is_outdated(installed: Option<&str>, expected: &str) -> bool {
    let Some(installed) = installed else {
        return true;
    };
    let Some(installed_key) = version_key(installed) else {
        return true;
    };
    let Some(expected_key) = version_key(expected) else {
        // Attendu illisible : ne rien télécharger qu'on ne saurait
        // pas comparer — traiter l'installé comme à jour.
        return false;
    };
    installed_key < expected_key
}

/// Décision d'auto-mise-à-jour de vibecast (G4/F6.2.1) — pure,
/// testée seule : le manager n'a plus qu'à l'exécuter.
#[derive(Debug, PartialEq, Eq)]
pub enum UpdateDecision {
    /// Ne rien télécharger ; la raison (si matière à signaler dans
    /// le statut `update_note`) explique pourquoi.
    Skip(Option<String>),
    /// Installer la release épinglée.
    Install,
}

/// Décide de l'auto-mise-à-jour à partir de l'état du binaire
/// (G4/F6.2.1) :
/// - absent : le bouton d'installation de la vue reste le chemin
///   explicite — rien à mettre à jour, rien à signaler ;
/// - chemin personnalisé (hors `~/.local/bin`) : jamais touché ni
///   réécrit, l'écart est signalé dans `update_note` ;
/// - version illisible (sonde `--version` sans réponse) : traitée
///   comme obsolète (F2.3) ;
/// - version plus récente que l'épinglée : jamais rétrogradée,
///   l'écart est signalé.
pub fn update_decision(
    available: bool,
    managed: bool,
    installed: Option<&str>,
    expected: &str,
) -> UpdateDecision {
    if !available {
        return UpdateDecision::Skip(None);
    }
    if !managed {
        return UpdateDecision::Skip(Some(String::from(
            "chemin personnalisé — mise à jour automatique désactivée (bouton d'installation manuel)",
        )));
    }
    match installed {
        None => UpdateDecision::Install,
        Some(v) if v == expected => UpdateDecision::Skip(None),
        Some(v) if !is_outdated(Some(v), expected) => UpdateDecision::Skip(Some(format!(
            "version installée {v} plus récente que {expected} — laissée en place"
        ))),
        Some(_) => UpdateDecision::Install,
    }
}

/// Résout un **nom nu** (sans `/`) dans les répertoires donnés :
/// premier répertoire contenant un fichier exécutable de ce nom
/// (G4/F6.2.3). Pur : le test passe ses propres répertoires.
pub fn resolve_in_path(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Résout `vibecast_path` avant la décision « géré ou personnalisé »
/// (G4/F6.2.3) : le défaut de configuration est le nom nu
/// `vibecast`, traité jusqu'ici comme chemin personnalisé — donc
/// jamais auto-mis-à-jour. Un nom nu est résolu via le `PATH`
/// (premier répertoire qui le contient) ; un chemin absolu ou
/// relatif avec `/` est laissé tel quel.
pub fn resolve_binary_path(binary: &str) -> String {
    let binary = binary.trim();
    if binary.contains('/') {
        return binary.to_string();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return binary.to_string();
    };
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    resolve_in_path(binary, &dirs)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| binary.to_string())
}

/// Compare les chemins : après canonicalisation quand les deux
/// existent (liens, `..`), sinon par chaîne. Deux chemins
/// **différents** inexistants ne sont PAS identiques (l'ancienne
/// comparaison `Option == Option` les confondait, G4/F6.2.1).
/// Appelé via `spawn_blocking` — jamais `block_in_place`, qui
/// panique sous le runtime `current_thread` des tests.
pub fn same_path(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Télécharge et installe vibecast pour l'architecture courante.
pub async fn install(http: &reqwest::Client) -> Result<PathBuf, VibecastInstallError> {
    let url = archive_url_for(std::env::consts::ARCH)?;
    install_from(http, &url).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G4/F6.2.1 : la décision d'auto-mise-à-jour, seule.
    #[test]
    fn update_decision_couvre_tous_les_cas() {
        let expected = "0.2.2-dmr14";
        // Binaire absent : rien à faire, rien à signaler.
        assert_eq!(
            update_decision(false, true, Some(expected), expected),
            UpdateDecision::Skip(None)
        );
        // Chemin personnalisé : jamais touché, écart signalé.
        let UpdateDecision::Skip(note) = update_decision(true, false, Some(expected), expected)
        else {
            panic!("chemin personnalisé : Skip attendu");
        };
        assert!(note.unwrap_or_default().contains("personnalisé"));
        // Version illisible : traitée comme obsolète.
        assert_eq!(
            update_decision(true, true, None, expected),
            UpdateDecision::Install
        );
        // Identique : rien à faire.
        assert_eq!(
            update_decision(true, true, Some(expected), expected),
            UpdateDecision::Skip(None)
        );
        // Plus ancienne : installer.
        assert_eq!(
            update_decision(true, true, Some("0.2.2-dmr9"), expected),
            UpdateDecision::Install
        );
        // Plus récente : jamais rétrogradée, écart signalé.
        let UpdateDecision::Skip(note) = update_decision(true, true, Some("0.2.2-dmr15"), expected)
        else {
            panic!("plus récent : Skip attendu");
        };
        assert!(note.unwrap_or_default().contains("plus récente"));
    }

    /// G4/F6.2.3 : résolution d'un nom nu dans des répertoires.
    #[test]
    fn resolve_in_path_trouve_le_premier_repertoire() {
        let tmp = std::env::temp_dir().join(format!("piondes-resolve-{}", std::process::id()));
        let a = tmp.join("a");
        let b = tmp.join("b");
        let _ = std::fs::create_dir_all(&a);
        let _ = std::fs::create_dir_all(&b);
        let bin = b.join("vibecast");
        std::fs::write(&bin, b"#!/bin/sh\n").ok();
        let dirs = vec![a.clone(), b.clone()];
        assert_eq!(resolve_in_path("vibecast", &dirs), Some(bin.clone()));
        assert_eq!(resolve_in_path("absent", &dirs), None);
        let _ = std::fs::remove_file(&bin);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Chaînes identiques : même chemin, même si les fichiers
    /// n'existent pas (la comparaison string évite un faux « géré »
    /// quand ni l'un ni l'autre n'existe sur le disque).
    #[test]
    fn same_path_compare_les_chaines() {
        assert!(same_path("/tmp/x/vibecast", "/tmp/x/vibecast"));
        assert!(!same_path("/tmp/a/vibecast", "/tmp/b/vibecast"));
    }

    /// F2.3 : la comparaison ne rétrograde jamais et traite
    /// l'illisible comme obsolète.
    #[test]
    fn is_outdated_compare_sans_retrograder() {
        let expected = "0.2.2-dmr14";
        // Plus ancien.
        assert!(is_outdated(Some("0.2.2-dmr9"), expected));
        assert!(is_outdated(Some("0.2.2"), expected));
        assert!(is_outdated(Some("0.2.1-dmr20"), expected));
        // Identique : rien à faire.
        assert!(!is_outdated(Some("0.2.2-dmr14"), expected));
        // Plus récent : jamais de rétrogradation.
        assert!(!is_outdated(Some("0.2.2-dmr15"), expected));
        assert!(!is_outdated(Some("0.3.0-dmr1"), expected));
        // Binaire sans --version (build ancienne) ou chaîne
        // illisible : remplacement par la release épinglée.
        assert!(is_outdated(None, expected));
        assert!(is_outdated(Some("n'importe quoi"), expected));
        assert!(is_outdated(Some("0.2.2-dmr14c"), expected));
        // Attendu illisible : ne rien tenter.
        assert!(!is_outdated(Some("0.2.2-dmr14"), "lisible-pas"));
    }

    #[test]
    fn parse_version_line_extrait_la_version() {
        assert_eq!(
            parse_version_line("vibecast 0.2.2-dmr14"),
            Some(String::from("0.2.2-dmr14"))
        );
        assert_eq!(
            parse_version_line("vibecast 0.2.2"),
            Some(String::from("0.2.2"))
        );
        assert_eq!(
            parse_version_line("vibecast v1.2.3\n"),
            Some(String::from("1.2.3"))
        );
        // Le drapeau échoue sur les builds anciennes : pas de ligne
        // exploitable.
        assert_eq!(parse_version_line("error: unexpected argument"), None);
        assert_eq!(parse_version_line(""), None);
        assert_eq!(parse_version_line("vibecast"), None);
    }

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
        // R8/F5.3 : une seule occurrence littérale de la version —
        // les replis `|| '0.2.2-dmrN'` dupliqués ont déjà dérivé du
        // défaut d'input (5 occurrences fausses à dmr14).
        // `0.2.2-dmrN` (avec un chiffre) : les exemples « dmrN » en
        // commentaire/label sont autorisés.
        let occurrences: Vec<&str> = workflow
            .lines()
            .filter(|line| (1..=9).any(|n| line.contains(&format!("0.2.2-dmr{n}"))))
            .collect();
        assert_eq!(
            occurrences.len(),
            1,
            "une seule ligne doit mentionner la version vibecast (le défaut d'input) : {occurrences:?}"
        );
    }

    #[test]
    fn patch_series_is_present_numbered_and_used_by_workflow() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../install/vibecast/patches-v2"
        );
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("dossier install/vibecast/patches-v2")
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
        // Le workflow applique la série v2 (ordre lexical) — le
        // redécoupage thématique du lot dmr11, arbre identique à
        // l'octet près (cf. install/vibecast/patches-v2/README.md).
        let workflow = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.github/workflows/vibecast.yml"
        ))
        .expect("workflow vibecast.yml lisible");
        assert!(workflow.contains("patches-v2/*.patch"));
    }

    #[test]
    fn install_path_is_under_local_bin() {
        let path = install_path();
        assert!(path.to_string_lossy().contains(".local/bin"));
        assert!(path.ends_with("vibecast"));
    }
}
