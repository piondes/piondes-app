//! Réglage de `/boot/firmware/config.txt` (overlay du DAC I2S, audio
//! intégré) depuis l'interface.
//!
//! PiOndes ne réécrit jamais le fichier entier à la main de l'utilisateur :
//! il gère un **bloc délimité** qu'il possède, ajouté en fin de fichier et
//! remplacé à chaque application. Le reste du fichier est préservé tel quel.
//!
//! Écriture : directe quand le processus peut écrire (root), sinon via le
//! helper root `piondes-boot-config` appelé par `sudo` avec une entrée
//! NOPASSWD dédiée (posée par `install/install.sh`). Le helper copie une
//! sauvegarde (`config.txt.piondes-bak`) avant d'écrire.
//!
//! Les changements ne prennent effet qu'après redémarrage du Pi — l'UI
//! affiche ce rappel.

use std::{path::Path, process::Stdio};

use serde::Serialize;

/// Début du bloc géré par PiOndes dans config.txt.
const BLOCK_BEGIN: &str = "# --- PiOndes (géré par l'application — ne pas éditer à la main) ---";
/// Fin du bloc géré.
const BLOCK_END: &str = "# --- fin PiOndes ---";

/// Chemin de config.txt (surchargeable pour les tests).
pub fn config_path() -> std::path::PathBuf {
    std::env::var_os("PIONDES_BOOT_CONFIG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/boot/firmware/config.txt"))
}

/// Helper root d'écriture (surchargeable pour les tests).
pub fn helper_path() -> String {
    std::env::var("PIONDES_BOOT_HELPER")
        .unwrap_or_else(|_| String::from("/usr/local/bin/piondes-boot-config"))
}

#[derive(Debug, thiserror::Error)]
pub enum BootConfigError {
    #[error("config.txt illisible : {0}")]
    Io(String),
    #[error("sudo a échoué : {0}")]
    Sudo(String),
    #[error("paramètre refusé : {0}")]
    Invalid(String),
}

/// Paramètres overlays acceptés : lettres, chiffres et ponctuation d'overlay
/// (ex. `hifiberry-dacplus`, `iqaudio-dacplus,auto_mute`).
fn validate_overlay(overlay: &str) -> Result<(), BootConfigError> {
    let valid = !overlay.is_empty()
        && overlay
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+=,.:@-_".contains(c));
    if valid {
        Ok(())
    } else {
        Err(BootConfigError::Invalid(format!(
            "« {overlay} » (lettres, chiffres et + = , . : @ - _ uniquement)"
        )))
    }
}

/// Extrait la valeur d'une ligne `dtparam=audio=…` (on/off).
fn audio_of_line(line: &str) -> Option<bool> {
    let value = line.trim().strip_prefix("dtparam=audio=")?;
    match value.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Extrait la valeur d'une ligne `dtoverlay=…` (sans préfixe).
fn overlay_of_line(line: &str) -> Option<&str> {
    line.trim().strip_prefix("dtoverlay=")
}

/// Contenu découpé : lignes hors bloc + lignes du bloc géré.
fn split_block(content: &str) -> (Vec<String>, Vec<String>) {
    let mut outside = Vec::new();
    let mut block = Vec::new();
    let mut in_block = false;
    for line in content.lines() {
        if line.trim() == BLOCK_BEGIN {
            in_block = true;
            continue;
        }
        if line.trim() == BLOCK_END {
            in_block = false;
            continue;
        }
        if in_block {
            block.push(line.to_string());
        } else {
            outside.push(line.to_string());
        }
    }
    (outside, block)
}

/// Valeurs du bloc géré (None = pas encore de bloc).
fn block_values(block: &[String]) -> (Option<bool>, Vec<String>) {
    let audio = block.iter().find_map(|line| audio_of_line(line));
    let overlays = block
        .iter()
        .filter_map(|line| overlay_of_line(line))
        .map(str::to_string)
        .collect();
    (audio, overlays)
}

/// État du boot, exposé par l'API.
#[derive(Debug, Clone, Serialize)]
pub struct BootConfigStatus {
    /// config.txt existe et est lisible.
    pub readable: bool,
    /// Une écriture est possible : directe (root) ou via sudo.
    pub writable: bool,
    /// Comment l'écriture se fera : « direct », « sudo », sinon None.
    pub mode: Option<&'static str>,
    /// Explication quand une écriture est impossible.
    pub detail: Option<String>,
    /// État de l'audio intégré (dtparam=audio, défaut activé).
    pub audio: bool,
    /// Overlays gérés par PiOndes.
    pub overlays: Vec<String>,
    /// Overlays/dtparam posés manuellement hors du bloc géré (informatif).
    pub external_lines: Vec<String>,
}

/// État actuel : lecture de config.txt + capacité d'écriture.
pub async fn status() -> BootConfigStatus {
    let path = config_path();
    let content = std::fs::read_to_string(&path).ok();
    let Some(content) = content else {
        return BootConfigStatus {
            readable: false,
            writable: false,
            mode: None,
            detail: Some(format!("{} illisible (existe-t-il ?)", path.display())),
            audio: true,
            overlays: Vec::new(),
            external_lines: Vec::new(),
        };
    };
    let (outside, block) = split_block(&content);
    let (block_audio, block_overlays) = block_values(&block);
    // Hors bloc : l'état effectif vient aussi des lignes manuelles.
    let external_audio = outside.iter().find_map(|line| audio_of_line(line));
    let external_lines = outside
        .iter()
        .filter(|line| audio_of_line(line).is_some() || overlay_of_line(line).is_some())
        .map(|line| line.trim().to_string())
        .collect::<Vec<_>>();
    let audio = block_audio.or(external_audio).unwrap_or(true);

    let direct = writable_directly(&path).await;
    let (writable, mode, detail) = if direct {
        (true, Some("direct"), None)
    } else {
        match sudo_helper_available().await {
            true => (true, Some("sudo"), None),
            false => (
                false,
                None,
                Some(format!(
                    "ni accès direct ni sudo : installez le helper « {} » (install/install.sh)",
                    helper_path()
                )),
            ),
        }
    };
    BootConfigStatus {
        readable: true,
        writable,
        mode,
        detail,
        audio,
        overlays: block_overlays,
        external_lines,
    }
}

/// Le processus peut-il écrire config.txt directement (root) ?
async fn writable_directly(path: &Path) -> bool {
    std::fs::OpenOptions::new().append(true).open(path).is_ok()
}

/// Le helper root répond-il à `sudo -n … --check` (entrée NOPASSWD posée) ?
async fn sudo_helper_available() -> bool {
    let output = tokio::process::Command::new("sudo")
        .arg("-n")
        .arg(helper_path())
        .arg("--check")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    matches!(output, Ok(out) if out.status.success())
}

/// Nouvelle configuration à appliquer.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BootConfigPatch {
    /// Audio intégré du Pi (dtparam=audio=on/off).
    pub audio: bool,
    /// Overlays du DAC (remplacent le bloc PiOndes, ex. « hifiberry-dacplus »).
    pub overlays: Vec<String>,
}

/// Construit le contenu du bloc géré.
fn build_block(patch: &BootConfigPatch) -> Result<String, BootConfigError> {
    let mut overlays = Vec::new();
    for overlay in &patch.overlays {
        let overlay = overlay.trim().trim_start_matches("dtoverlay=");
        validate_overlay(overlay)?;
        if !overlays.contains(&overlay.to_string()) {
            overlays.push(overlay.to_string());
        }
    }
    let mut block = format!(
        "{BLOCK_BEGIN}\ndtparam=audio={}\n",
        if patch.audio { "on" } else { "off" }
    );
    for overlay in overlays {
        block.push_str(&format!("dtoverlay={overlay}\n"));
    }
    block.push_str(BLOCK_END);
    block.push('\n');
    Ok(block)
}

/// Fusionne : fichier original sans l'ancien bloc + nouveau bloc en fin.
fn merge(original: &str, block: &str) -> String {
    let (outside, _) = split_block(original);
    // Lignes vides de queue retirées, le bloc est séparé par une ligne vide.
    let mut content = outside.join("\n").trim_end().to_string();
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(block);
    content
}

/// Applique le patch : lit, fusionne, écrit (direct ou sudo), retourne le
/// nouvel état. Préserve tout ce qui est hors du bloc géré.
pub async fn apply(patch: BootConfigPatch) -> Result<BootConfigStatus, BootConfigError> {
    let path = config_path();
    let block = build_block(&patch)?;
    let original = std::fs::read_to_string(&path)
        .map_err(|err| BootConfigError::Io(format!("{} : {err}", path.display())))?;
    let merged = merge(&original, &block);

    if writable_directly(&path).await {
        write_direct(&path, &merged)?;
    } else {
        write_sudo(&merged).await?;
    }
    tracing::info!(
        overlays = ?patch.overlays,
        audio = patch.audio,
        "config.txt mis à jour (effective après redémarrage)"
    );
    Ok(status().await)
}

/// Écriture directe : fichier temporaire + renommage (atomique).
fn write_direct(path: &Path, content: &str) -> Result<(), BootConfigError> {
    let tmp = path.with_extension("piondes-tmp");
    std::fs::write(&tmp, content)
        .map_err(|err| BootConfigError::Io(format!("{} : {err}", tmp.display())))?;
    std::fs::rename(&tmp, path)
        .map_err(|err| BootConfigError::Io(format!("{} : {err}", path.display())))
}

/// Écriture via le helper root (sudo NOPASSWD), contenu passé sur stdin.
async fn write_sudo(content: &str) -> Result<(), BootConfigError> {
    let helper = helper_path();
    let mut child = tokio::process::Command::new("sudo")
        .arg("-n")
        .arg(&helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| BootConfigError::Sudo(format!("sudo : {err}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| BootConfigError::Sudo(String::from("stdin du helper inaccessible")))?;
    use tokio::io::AsyncWriteExt;
    stdin
        .write_all(content.as_bytes())
        .await
        .map_err(|err| BootConfigError::Sudo(format!("écriture vers le helper : {err}")))?;
    drop(stdin);
    let output = child
        .wait_with_output()
        .await
        .map_err(|err| BootConfigError::Sudo(format!("attente du helper : {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(BootConfigError::Sudo(format!(
            "helper « {helper} » : {stderr}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "piondes-bootconfig-{name}-{}.txt",
            std::process::id()
        ))
    }

    #[test]
    fn block_split_and_values() {
        let content = "dtparam=audio=off\n\
                       dtoverlay=vc4-kms-v3d\n\
                       # --- PiOndes (géré par l'application — ne pas éditer à la main) ---\n\
                       dtparam=audio=on\n\
                       dtoverlay=hifiberry-dacplus\n\
                       # --- fin PiOndes ---\n\
                       dtoverlay=manual-thing\n";
        let (outside, block) = split_block(content);
        assert!(outside.contains(&"dtoverlay=vc4-kms-v3d".to_string()));
        assert!(outside.contains(&"dtoverlay=manual-thing".to_string()));
        let (audio, overlays) = block_values(&block);
        assert_eq!(audio, Some(true));
        assert_eq!(overlays, vec!["hifiberry-dacplus".to_string()]);
    }

    #[test]
    fn merge_preserves_outside_and_replaces_block() {
        let original = "# comment\n\
                        dtoverlay=vc4-kms-v3d\n\
                        # --- PiOndes (géré par l'application — ne pas éditer à la main) ---\n\
                        dtparam=audio=on\n\
                        dtoverlay=old-dac\n\
                        # --- fin PiOndes ---\n";
        let patch = BootConfigPatch {
            audio: false,
            overlays: vec![String::from("hifiberry-dacplus")],
        };
        let block = build_block(&patch).expect("bloc valide");
        let merged = merge(original, &block);
        assert!(merged.contains("# comment"));
        assert!(merged.contains("dtoverlay=vc4-kms-v3d"));
        assert!(!merged.contains("old-dac"));
        assert!(merged.contains("dtparam=audio=off"));
        assert!(merged.contains("dtoverlay=hifiberry-dacplus"));
        // Idempotent : re-fusionner le résultat ne duplique rien.
        let again = merge(&merged, &block);
        assert_eq!(
            again.matches(BLOCK_BEGIN).count(),
            1,
            "un seul bloc géré après re-application"
        );
    }

    #[test]
    fn overlay_validation() {
        assert!(build_block(&BootConfigPatch {
            audio: true,
            overlays: vec![]
        })
        .is_ok());
        assert!(build_block(&BootConfigPatch {
            audio: true,
            overlays: vec!["hifiberry-dacplus".into()]
        })
        .is_ok());
        // Injection multi-ligne refusée.
        assert!(build_block(&BootConfigPatch {
            audio: true,
            overlays: vec!["dac\nmalicieux".into()]
        })
        .is_err());
        assert!(build_block(&BootConfigPatch {
            audio: true,
            overlays: vec!["dac; rm -rf".into()]
        })
        .is_err());
        // Le préfixe dtoverlay= déjà présent est accepté et retiré.
        let block = build_block(&BootConfigPatch {
            audio: true,
            overlays: vec!["dtoverlay=hifiberry-dac".into()],
        })
        .expect("préfixe accepté");
        assert!(block.contains("dtoverlay=hifiberry-dac\n"));
    }

    #[tokio::test]
    async fn apply_direct_writes_and_replaces() {
        let path = temp_path("apply");
        std::fs::write(&path, "# header\ndtoverlay=vc4-kms-v3d\n").expect("écriture initiale");
        let patch = BootConfigPatch {
            audio: false,
            overlays: vec![String::from("iqaudio-dacplus")],
        };
        // Fichier temporaire : l'écriture directe passe (pas de sudo).
        let saved = std::fs::read_to_string(&path).expect("lecture");
        let block = build_block(&patch).expect("bloc valide");
        let merged = merge(&saved, &block);
        write_direct(&path, &merged).expect("écriture directe");
        let content = std::fs::read_to_string(&path).expect("relecture");
        assert!(content.contains("# header"));
        assert!(content.contains("dtoverlay=iqaudio-dacplus"));
        assert!(content.contains("dtparam=audio=off"));
        let _ = std::fs::remove_file(&path);
    }
}
