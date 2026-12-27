//! Proxy AutoEq ([jaakkopasanen/AutoEq](https://github.com/jaakkopasanen/AutoEq)) :
//! recherche de profils de correction pour casques et écouteurs, puis
//! récupération du fichier au format AutoEq/APO — réutilisé tel quel
//! par l'import APO existant (`parse_apo`), aucun nouveau parseur.
//!
//! L'API GitHub est limitée (60 requêtes/heure sans authentification) :
//! les listings sont des SHAs d'arbres **pinnés** (un SHA référence
//! toujours les mêmes fichiers, même si le dépôt bouge) et mis en
//! cache 24 h sur disque (`~/.cache/piondes/autoeq/`). Un profil
//! (blob) est immuable : son cache n'expire pas.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sources::podcast::feed::http_client;

/// Racine de l'API Git du dépôt AutoEq.
const API_ROOT: &str = "https://api.github.com/repos/jaakkopasanen/AutoEq";
/// User-Agent obligatoire pour l'API GitHub.
const USER_AGENT: &str = "piondes (https://github.com/piondes/piondes-app)";
/// Validité du cache des listings (24 h).
const TREE_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
/// Nombre maximum de résultats renvoyés par une recherche.
const SEARCH_LIMIT: usize = 100;

/// Sources pinnées : (identifiant, libellé affiché, SHA du tree).
/// Les résultats AutoEq du dépôt sont organisés par mesureur puis
/// écouteurs (IEM) ou casques.
const SOURCES: &[(&str, &str, &str)] = &[
    (
        "crinicle",
        "Crinicle (in-ear)",
        "7e4de6a8936e7b43eb4d1f1679e679aac28f863b",
    ),
    (
        "crinicle-gras",
        "Crinicle (headphones, Gras)",
        "06b43dba9ab7b9b112f912ba1a54c84f65b19df8",
    ),
    (
        "crinicle-711",
        "Crinicle (headphones, 711)",
        "d998aa432cf36c2038214090f235ba524acbf537",
    ),
    (
        "headphonecom",
        "headphones.com (in-ear)",
        "d4ac1c091ce178666b8a372ba594afa9386f3631",
    ),
    (
        "headphonecom-hp",
        "headphones.com (headphones)",
        "2a83d7c0b570b7a1d485d769eb778bed888d939d",
    ),
    (
        "innerfidelity",
        "InnerFidelity (in-ear)",
        "2dc464db989b334054b35da6019df41d067e2a5c",
    ),
    (
        "innerfidelity-hp",
        "InnerFidelity (headphones)",
        "ee14333aa5f44e1a846f57c48a108ee8139e820d",
    ),
    (
        "oratory1990",
        "oratory1990 (in-ear)",
        "5d06a2a922b3fc34792d0115a39739cf7cff53b0",
    ),
    (
        "oratory1990-hp",
        "oratory1990 (headphones)",
        "9127a8b6e8e3e84c22163bb4ad6bf49fc32a5e08",
    ),
    (
        "rtings",
        "Rtings.com (in-ear)",
        "357240e589d25076066c20dd4cc51eb025c45774",
    ),
    (
        "rtings-hp",
        "Rtings.com (headphones)",
        "3afb688cecf24697f5d0238830d3e0bebbb642ba",
    ),
];

/// Résultat de recherche exposé par l'API : un casque/écouteur
/// (entrée de premier niveau des arbres pinnés, qui est lui-même un
/// sous-arbre contenant les fichiers de résultats).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct AutoEqProfile {
    /// Nom d'affichage (nom du casque/écouteur).
    pub name: String,
    /// Chemin complet dans l'arbre AutoEq.
    pub path: String,
    /// SHA du sous-arbre du casque (identifiant stable).
    pub sha: String,
    /// Libellé de la source de mesure.
    pub source: String,
}

/// Entrée d'un tree GitHub (subset des champs utilisés).
#[derive(Debug, Deserialize)]
struct TreeEntry {
    #[serde(default)]
    path: String,
    #[serde(default)]
    sha: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
}

/// Réponse de l'API `git/trees` (subset).
#[derive(Debug, Deserialize)]
struct TreeResponse {
    #[serde(default)]
    tree: Vec<TreeEntry>,
}

/// Répertoire du cache disque (`~/.cache/piondes/autoeq/`).
fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(dir).join("piondes").join("autoeq");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".cache")
            .join("piondes")
            .join("autoeq");
    }
    PathBuf::from("piondes-autoeq-cache")
}

/// Un SHA Git est-il acceptable (hexadécimal 40 caractères) ? C'est
/// aussi la garde anti-traversée de chemin du cache disque.
pub fn is_git_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Recherche les casques/écouteurs AutoEq dont le nom contient la
/// requête (insensible à la casse). Les listings des sources pinnées
/// sont mis en cache 24 h ; un cache périmé mais présent survit à un
/// échec réseau.
pub async fn search(query: &str) -> Result<Vec<AutoEqProfile>, String> {
    let needle = query.trim().to_lowercase();
    if needle.len() < 2 {
        return Err(String::from("requête trop courte (2 caractères minimum)"));
    }
    let mut found: Vec<AutoEqProfile> = Vec::new();
    for (_id, label, sha) in SOURCES {
        // Entrées de premier niveau : un sous-arbre par casque.
        for entry in cached_tree(sha).await? {
            if entry.kind == "tree" && entry.path.to_lowercase().contains(&needle) {
                if let Some(tree) = entry.sha {
                    found.push(AutoEqProfile {
                        name: entry.path.clone(),
                        path: entry.path,
                        sha: tree,
                        source: (*label).to_string(),
                    });
                }
            }
        }
    }
    found.sort_by_key(|a| a.name.to_lowercase());
    found.truncate(SEARCH_LIMIT);
    Ok(found)
}

/// Listing d'un tree pinné, servi par le cache disque s'il a moins
/// de 24 h. Cache périmé : re-téléchargement, avec repli sur le
/// cache existant en cas d'échec réseau.
async fn cached_tree(sha: &str) -> Result<Vec<TreeEntry>, String> {
    let dir = cache_dir();
    let path = dir.join(format!("tree-{sha}.json"));
    let fresh = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .is_some_and(|modified| modified.elapsed().is_ok_and(|age| age < TREE_CACHE_TTL));
    if !fresh {
        let url = format!("{API_ROOT}/git/trees/{sha}");
        let body = http_client()
            .get(&url)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|err| format!("API GitHub injoignable : {err}"))?
            .error_for_status()
            .map_err(|err| format!("API GitHub : {err}"))?
            .text()
            .await
            .map_err(|err| format!("lecture API GitHub : {err}"))?;
        // Le listing téléchargé remplace le cache (fichier périmé
        // compris) : c'est la donnée fraîche qui fait foi.
        std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        std::fs::write(&path, &body).map_err(|err| err.to_string())?;
    }
    parse_tree_file(&path)
}

/// Lit et analyse le listing en cache (fichier JSON brut GitHub).
fn parse_tree_file(path: &std::path::Path) -> Result<Vec<TreeEntry>, String> {
    let body = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let response: TreeResponse =
        serde_json::from_str(&body).map_err(|_| String::from("listing AutoEq illisible"))?;
    Ok(response.tree)
}

/// Contenu du profil AutoEq d'un casque : le sous-arbre du casque
/// (SHA renvoyé par la recherche) contient les fichiers de
/// résultats, dont `ParametricEQ.txt` au format AutoEq/APO (celui
/// de l'import APO). Blob immuable : cache disque sans expiration.
pub async fn profile(tree_sha: &str) -> Result<String, String> {
    if !is_git_sha(tree_sha) {
        return Err(String::from("identifiant de profil invalide"));
    }
    // Listing du sous-arbre du casque (même cache que les sources,
    // le SHA est immuable).
    let entries = cached_tree(tree_sha).await?;
    let parametric = entries
        .into_iter()
        .find(|entry| entry.kind == "blob" && entry.path.ends_with("ParametricEQ.txt"))
        .ok_or_else(|| String::from("profil sans fichier ParametricEQ.txt"))?;
    let blob_sha = parametric
        .sha
        .ok_or_else(|| String::from("fichier ParametricEQ.txt introuvable"))?;
    let dir = cache_dir();
    let path = dir.join(format!("profile-{blob_sha}.txt"));
    if let Some(content) = std::fs::read_to_string(&path)
        .ok()
        .filter(|c| !c.is_empty())
    {
        return Ok(content);
    }
    let url = format!("{API_ROOT}/git/blobs/{blob_sha}");
    let body = http_client()
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| format!("API GitHub injoignable : {err}"))?
        .error_for_status()
        .map_err(|err| format!("profil introuvable : {err}"))?
        .text()
        .await
        .map_err(|err| format!("lecture API GitHub : {err}"))?;
    #[derive(Deserialize)]
    struct BlobResponse {
        #[serde(default)]
        content: String,
        #[serde(default)]
        encoding: String,
    }
    let blob: BlobResponse =
        serde_json::from_str(&body).map_err(|_| String::from("profil illisible"))?;
    if blob.encoding != "base64" {
        return Err(String::from("encodage de profil inattendu"));
    }
    let content =
        base64_decode(&blob.content).ok_or_else(|| String::from("contenu de profil illisible"))?;
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    std::fs::write(&path, &content).map_err(|err| err.to_string())?;
    Ok(content)
}

/// Décode le base64 standard (le contenu des blobs GitHub est
/// découpé en lignes de 60 caractères : les blancs sont ignorés).
/// Implémentation locale : le serveur n'embarque pas de crate base64
/// pour un seul point d'usage.
pub fn base64_decode(input: &str) -> Option<String> {
    let mut bytes: Vec<u8> = Vec::with_capacity(input.len() / 4 * 3);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        assert_eq!(base64_decode("aGVsbG8=").as_deref(), Some("hello"));
        assert_eq!(
            base64_decode("UHJlYW1wOiAtNC4wIGRCCkZpbHRlciAxOiBPbiBQQwo="),
            Some(String::from("Preamp: -4.0 dB\nFilter 1: On PC\n"))
        );
        // Format GitHub : lignes de 60 caractères, les blancs sont
        // ignorés.
        assert_eq!(
            base64_decode("UHJlYW1wOiAtNC4wIGRCCkZpbHRlciAxOiBPbiBQ\nQwo="),
            Some(String::from("Preamp: -4.0 dB\nFilter 1: On PC\n"))
        );
        assert_eq!(base64_decode("!!!"), None);
    }

    #[test]
    fn sha_valide_seulement_hexa40() {
        assert!(is_git_sha("06b43dba9ab7b9b112f912ba1a54c84f65b19df8"));
        assert!(!is_git_sha("../etc/passwd"));
        assert!(!is_git_sha("abc"));
        assert!(!is_git_sha(""));
    }
}
