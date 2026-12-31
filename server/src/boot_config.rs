//! Réglage de `/boot/firmware/config.txt` (overlay du DAC I2S, audio
//! intégré, HDMI, Bluetooth/WiFi intégrés, LEDs) depuis l'interface.
//!
//! Modèle hybride, à la manière de moOde : les clés déjà présentes dans le
//! fichier sont **éditées en place** (`dtparam=audio`, paramètre `nohdmi`
//! de la ligne `vc4-kms-v3d`, `disable-bt` posé à la main…), et seules les
//! clés absentes sont ajoutées dans un **bloc délimité** en fin de fichier,
//! précédé d'un `[all]` pour sortir de toute section conditionnelle. Tout
//! ce que PiOndes ne gère pas est préservé tel quel.
//!
//! Le firmware applique les lignes dans l'ordre (la dernière valeur gagne) :
//! l'état exposé par l'API est donc calculé sur l'ensemble du fichier.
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

/// Extrait la valeur d'une ligne `dtoverlay=…` (sans préfixe).
fn overlay_of_line(line: &str) -> Option<&str> {
    line.trim().strip_prefix("dtoverlay=")
}

/// Ligne active (non vide, non commentaire) — seules les lignes actives
/// comptent pour le firmware.
fn is_active(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && !trimmed.starts_with('#')
}

/// Nom d'overlay d'une ligne `dtoverlay=` active : premier fragment avant
/// la première virgule (ex. `vc4-kms-v3d` dans `vc4-kms-v3d,nohdmi`).
fn active_overlay_name(line: &str) -> Option<&str> {
    if !is_active(line) {
        return None;
    }
    overlay_of_line(line).map(|value| value.split(',').next().unwrap_or(value))
}

/// (clé, valeur) d'une ligne `dtparam=clé=valeur` active.
fn active_dtparam(line: &str) -> Option<(&str, &str)> {
    if !is_active(line) {
        return None;
    }
    line.trim()
        .strip_prefix("dtparam=")?
        .split_once('=')
        .map(|(key, value)| (key.trim(), value.trim()))
}

/// Valeur d'un réglage firmware direct `clé=valeur` actif (hors
/// `dtparam`/`dtoverlay`, ex. `force_eeprom_read=0`).
fn active_setting<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    if !is_active(line) {
        return None;
    }
    line.trim()
        .split_once('=')
        .filter(|(k, _)| k.trim() == key)
        .map(|(_, value)| value.trim())
}

/// Extrait la valeur d'une ligne `dtparam=clé=valeur`.
fn dtparam_of_line<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.trim()
        .strip_prefix("dtparam=")?
        .split_once('=')
        .filter(|(k, _)| k.trim() == key)
        .map(|(_, value)| value.trim())
}

/// Extrait la valeur d'une ligne `dtparam=audio=…` (on/off).
fn audio_of_line(line: &str) -> Option<bool> {
    match dtparam_of_line(line, "audio")? {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Overlays de carte son du catalogue PiOndes (noms exacts des overlays
/// Raspberry Pi). Une ligne active portant l'un de ces noms est **gérée** :
/// elle reste en place, mais un changement de DAC la retire (moOde fait
/// de même — deux overlays I2S sur le même bus cassent l'audio).
pub const SOUND_CARD_OVERLAYS: &[&str] = &[
    "hifiberry-dac",
    "hifiberry-dacplus",
    "hifiberry-dacplus-pro",
    "hifiberry-dacplus-std",
    "hifiberry-dac2pro",
    "hifiberry-dacplusadc",
    "hifiberry-dacplusadcpro",
    "hifiberry-dacplushd",
    "hifiberry-dacplusdsp",
    "hifiberry-dac8x",
    "hifiberry-digi",
    "hifiberry-digi-pro",
    "hifiberry-amp",
    "hifiberry-amp100",
    "hifiberry-amp3",
    "hifiberry-amp4pro",
    "iqaudio-dac",
    "iqaudio-dacplus",
    "iqaudio-codec",
    "iqaudio-digi-wm8804-audio",
    "rpi-dac",
    "rpi-dacplus",
    "rpi-dacpro",
    "rpi-digiampplus",
    "rpi-codeczero",
    "allo-boss-dac-pcm512x-audio",
    "allo-boss2-dac-audio",
    "allo-katana-dac-audio",
    "allo-piano-dac-pcm512x-audio",
    "allo-piano-dac-plus-pcm512x-audio",
    "allo-digione",
    "justboom-dac",
    "justboom-digi",
    "justboom-both",
    "pifi-dac-hd",
    "pifi-dac-zero",
    "i-sabre-q2m",
    "superaudioboard",
    "audioinjector-ultra",
    "audioinjector-wm8731-audio",
    "audioinjector-addons",
    "audioinjector-isolated-soundcard",
    "audioinjector-bare-i2s",
    "audiosense-pi",
    "akkordion-iqdacplus",
    "dionaudio-loco",
    "dionaudio-loco-v2",
    "interludeaudio-analog",
    "interludeaudio-digital",
    "rra-digidac1-wm8741-audio",
    "wm8960-soundcard",
    "chipdip-dac",
    "applepi-dac",
    "adafruit-max98357a",
];

/// Overlays dont le pilote accepte le paramètre `leds_off` : la LED
/// d'activité reliée à la puce PCM512x (GPIO4) est éteinte en permanence
/// (README des overlays Raspberry Pi). Concerne aussi les clones PCM5122
/// configurés comme un HiFiBerry DAC+ (PiFi DAC+ 2.0…). Une LED
/// d'alimentation câblée en dur n'est pas pilotable.
pub const LEDS_OFF_OVERLAYS: &[&str] = &[
    "hifiberry-adc",
    "hifiberry-amp100",
    "hifiberry-amp4pro",
    "hifiberry-dacplus",
    "hifiberry-dacplus-pro",
    "hifiberry-dacplus-std",
    "hifiberry-dacplusadc",
    "hifiberry-dacplusadcpro",
];

/// Paramètre d'overlay qui éteint les LED du DAC (`leds_off`,
/// `leds_off=true`, `=on`, `=1`, `=yes`). `leds_off=false` ne compte pas.
fn is_leds_off_param(param: &str) -> bool {
    match param.trim().split_once('=') {
        None => param.trim() == "leds_off",
        Some((key, value)) => {
            key.trim() == "leds_off" && matches!(value.trim(), "true" | "on" | "1" | "yes" | "y")
        }
    }
}

/// Paramètre `leds_off` sous toutes ses formes (y compris `=false`).
fn is_leds_param(param: &str) -> bool {
    param.trim().split('=').next().map(str::trim) == Some("leds_off")
}

/// Valeur d'overlay (`nom,param,…`) sans ses paramètres `leds_off`, et
/// indicateur « LED éteintes » (dernière valeur gagne, comme le firmware).
fn split_leds_param(overlay: &str) -> (String, bool) {
    let mut parts = overlay.split(',');
    let mut value = parts.next().unwrap_or(overlay).to_string();
    let mut leds_off = false;
    for param in parts {
        if is_leds_param(param) {
            leds_off = is_leds_off_param(param);
        } else {
            value.push(',');
            value.push_str(param);
        }
    }
    (value, leds_off)
}

/// Valeur d'overlay avec ou sans `leds_off` : les autres paramètres sont
/// conservés ; seuls les overlays de [`LEDS_OFF_OVERLAYS`] sont touchés.
fn with_leds_param(overlay: &str, leds_off: bool) -> String {
    let name = overlay.split(',').next().unwrap_or(overlay);
    if !LEDS_OFF_OVERLAYS.contains(&name) {
        return overlay.to_string();
    }
    let (mut value, _) = split_leds_param(overlay);
    if leds_off {
        value.push_str(",leds_off");
    }
    value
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

/// État effectif des réglages, calculé sur l'ensemble du fichier : le
/// firmware applique les lignes dans l'ordre (la dernière valeur gagne),
/// qu'elles soient posées par l'utilisateur, par l'OS ou par le bloc
/// PiOndes en fin de fichier. Chaque ligne est fournie avec un indicateur
/// « dans le bloc PiOndes ».
#[derive(Debug, Clone, PartialEq, Default)]
struct BlockValues {
    audio: Option<bool>,
    overlays: Vec<String>,
    hdmi: Option<bool>,
    bluetooth: Option<bool>,
    wifi: Option<bool>,
    leds: Option<bool>,
    eth_leds: Option<bool>,
    dac_leds: Option<bool>,
    external_lines: Vec<String>,
}

/// Valeurs effectives des lignes actives.
fn effective_values<'a>(lines: impl IntoIterator<Item = (&'a str, bool)>) -> BlockValues {
    let mut values = BlockValues::default();
    for (line, in_block) in lines {
        if !is_active(line) {
            continue;
        }
        if let Some(audio) = audio_of_line(line) {
            values.audio = Some(audio);
            continue;
        }
        if let Some(name) = active_overlay_name(line) {
            match name {
                "disable-bt" => values.bluetooth = Some(false),
                "disable-wifi" => values.wifi = Some(false),
                "vc4-kms-v3d" => {
                    let overlay = overlay_of_line(line).unwrap_or(name);
                    if overlay.contains("nohdmi") || overlay.contains("noaudio") {
                        values.hdmi = Some(false);
                    }
                }
                _ => {
                    // Overlay de DAC : une carte du catalogue, ou un overlay
                    // que PiOndes a posé dans son bloc (entrée personnalisée).
                    // La valeur exposée garde les paramètres (round-trip de
                    // l'IHM) sauf `leds_off`, porté par `dac_leds`.
                    if in_block || SOUND_CARD_OVERLAYS.contains(&name) {
                        let overlay = overlay_of_line(line).unwrap_or(name);
                        let (value, leds_off) = split_leds_param(overlay);
                        if LEDS_OFF_OVERLAYS.contains(&name) {
                            values.dac_leds = Some(!leds_off);
                        }
                        let same_name =
                            |o: &String| o.split(',').next().unwrap_or(o.as_str()) == name;
                        match values.overlays.iter_mut().find(|o| same_name(o)) {
                            Some(existing) => *existing = value,
                            None => values.overlays.push(value),
                        }
                    } else {
                        values.external_lines.push(line.trim().to_string());
                    }
                }
            }
            continue;
        }
        if let Some((key, value)) = active_dtparam(line) {
            match key {
                "act_led_trigger" if value == "none" => values.leds = Some(false),
                "eth_led0" if value == "4" => values.eth_leds = Some(false),
                "audio" | "act_led_activelow" | "pwr_led_trigger" | "pwr_led_activelow"
                | "act_led_trigger" | "eth_led0" | "eth_led1" | "i2c_arm" | "i2s" => {}
                _ => values.external_lines.push(line.trim().to_string()),
            }
        }
    }
    values
}

/// État du boot, exposé par l'API.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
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
    /// Overlays du DAC gérés par PiOndes.
    pub overlays: Vec<String>,
    /// Sortie HDMI (audio et vidéo) active (défaut activé).
    pub hdmi: bool,
    /// Bluetooth intégré actif (défaut activé).
    pub bluetooth: bool,
    /// WiFi intégré actif (défaut activé).
    pub wifi: bool,
    /// LEDs de la carte allumées (défaut allumées).
    pub leds: bool,
    /// LEDs du port Ethernet allumées (Pi 4B/400, défaut allumées).
    pub eth_leds: bool,
    /// Le modèle courant expose-t-il les dtparam eth_led (BCM2711) ?
    pub eth_leds_supported: bool,
    /// LED du DAC allumées : faux si l'overlay du DAC porte `leds_off`
    /// (cartes de [`LEDS_OFF_OVERLAYS`] uniquement ; défaut allumées).
    pub dac_leds: bool,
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
            hdmi: true,
            bluetooth: true,
            wifi: true,
            leds: true,
            eth_leds: true,
            eth_leds_supported: eth_leds_supported(),
            dac_leds: true,
            external_lines: Vec::new(),
        };
    };
    let (outside, block) = split_block(&content);
    let lines = outside
        .iter()
        .map(|line| (line.as_str(), false))
        .chain(block.iter().map(|line| (line.as_str(), true)));
    let values = effective_values(lines);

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
        audio: values.audio.unwrap_or(true),
        overlays: values.overlays,
        hdmi: values.hdmi.unwrap_or(true),
        bluetooth: values.bluetooth.unwrap_or(true),
        wifi: values.wifi.unwrap_or(true),
        leds: values.leds.unwrap_or(true),
        eth_leds: values.eth_leds.unwrap_or(true),
        eth_leds_supported: eth_leds_supported(),
        dac_leds: values.dac_leds.unwrap_or(true),
        external_lines: values.external_lines,
    }
}

/// LEDs Ethernet contrôlables (dtparam eth_led0/1) ? Ces overrides
/// n'existent que sur les Pi à base de BCM2711 avec éthernet intégré
/// (4B, 400). Pi 2/3 : éthernet USB LAN9514, LEDs câblées ; Pi 5 :
/// overrides absents du DT.
fn eth_leds_supported() -> bool {
    std::fs::read_to_string("/proc/device-tree/compatible")
        .map(|c| c.contains("bcm2711"))
        .unwrap_or(false)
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

fn default_true() -> bool {
    true
}

/// Nouvelle configuration à appliquer.
#[derive(Debug, Clone, serde::Deserialize, utoipa::ToSchema)]
pub struct BootConfigPatch {
    /// Audio intégré du Pi (dtparam=audio=on/off).
    pub audio: bool,
    /// Overlays du DAC (remplacent le bloc PiOndes, ex. « hifiberry-dacplus »).
    pub overlays: Vec<String>,
    /// Sortie HDMI (audio et vidéo) : off écrit `vc4-kms-v3d,nohdmi`.
    #[serde(default = "default_true")]
    pub hdmi: bool,
    /// Bluetooth intégré : off écrit `dtoverlay=disable-bt` (dongle USB…).
    #[serde(default = "default_true")]
    pub bluetooth: bool,
    /// WiFi intégré : off écrit `dtoverlay=disable-wifi`.
    #[serde(default = "default_true")]
    pub wifi: bool,
    /// LEDs de la carte (ACT et PWR) : off les éteint via dtparam.
    #[serde(default = "default_true")]
    pub leds: bool,
    /// LEDs du port Ethernet (Pi 4B/400 seulement) : off les éteint
    /// via dtparam=eth_led0=4/eth_led1=4.
    #[serde(default = "default_true")]
    pub eth_leds: bool,
    /// LED du DAC : off ajoute `leds_off` à l'overlay (cartes de
    /// [`LEDS_OFF_OVERLAYS`]). Un `leds_off` saisi dans l'overlay compte
    /// aussi comme off.
    #[serde(default = "default_true")]
    pub dac_leds: bool,
}

/// Normalize et valide les overlays du patch (sans doublon).
fn selected_overlays(patch: &BootConfigPatch) -> Result<Vec<String>, BootConfigError> {
    let mut overlays = Vec::new();
    for overlay in &patch.overlays {
        let overlay = overlay.trim().trim_start_matches("dtoverlay=");
        validate_overlay(overlay)?;
        let (_, explicit_off) = split_leds_param(overlay);
        let overlay = with_leds_param(overlay, explicit_off || !patch.dac_leds);
        if !overlays.contains(&overlay) {
            overlays.push(overlay);
        }
    }
    Ok(overlays)
}

/// Applique le patch au contenu de config.txt.
///
/// Modèle hybride, à la manière de moOde :
/// - les clés **déjà présentes** sont éditées **en place** : valeur de
///   `dtparam=audio` réécrite, paramètre `nohdmi` ajouté/retiré de la
///   ligne `vc4-kms-v3d` existante, `dtoverlay=disable-bt` posé par
///   l'utilisateur reconnu et conservé ;
/// - les clés **absentes** sont ajoutées dans le bloc PiOndes en fin de
///   fichier (précédé d'un `[all]` pour sortir de toute section
///   conditionnelle) ;
/// - un changement de DAC retire les lignes d'overlays du catalogue
///   devenues inutiles (deux overlays I2S sur le même bus cassent
///   l'audio) et ajoute les interfaces `dtparam=i2c_arm=on` et
///   `dtparam=i2s=on` avant la ligne `dtparam=audio` si elles
///   manquent ;
/// - réactivé, un composant voit sa ligne de désactivation retirée
///   (notamment les lignes que PiOndes avait posées dans son bloc).
fn apply_to_content(original: &str, patch: &BootConfigPatch) -> Result<String, BootConfigError> {
    let selected = selected_overlays(patch)?;
    let (outside, _) = split_block(original);
    let mut body: Vec<String> = outside;

    // --- DAC : retirer les overlays du catalogue non sélectionnés. ---
    let selected_names: Vec<&str> = selected
        .iter()
        .map(|o| o.split(',').next().unwrap_or(o))
        .collect();
    body.retain(|line| match active_overlay_name(line) {
        Some(name) => !(SOUND_CARD_OVERLAYS.contains(&name) && !selected_names.contains(&name)),
        None => true,
    });

    // --- LED du DAC : `leds_off` ajouté/retiré en place sur les lignes
    // existantes de l'overlay sélectionné (les autres paramètres restent).
    for line in body.iter_mut() {
        let Some(name) = active_overlay_name(line) else {
            continue;
        };
        if !LEDS_OFF_OVERLAYS.contains(&name) {
            continue;
        }
        if let Some(wanted) = selected
            .iter()
            .find(|o| o.split(',').next().unwrap_or(o.as_str()) == name)
        {
            let (_, leds_off) = split_leds_param(wanted);
            let current = overlay_of_line(line).unwrap_or(name);
            *line = format!("dtoverlay={}", with_leds_param(current, leds_off));
        }
    }

    // --- Réactivé : retirer les lignes de désactivation. ---
    if patch.bluetooth {
        body.retain(|line| active_overlay_name(line) != Some("disable-bt"));
    }
    if patch.wifi {
        body.retain(|line| active_overlay_name(line) != Some("disable-wifi"));
    }
    if patch.leds {
        body.retain(|line| {
            !matches!(
                active_dtparam(line),
                Some(("act_led_trigger", _))
                    | Some(("act_led_activelow", _))
                    | Some(("pwr_led_trigger", _))
                    | Some(("pwr_led_activelow", _))
            )
        });
    } else {
        // LEDs éteintes : les dtparam de polarité (bloc historique du
        // Pi 3) doivent disparaître — sur Pi 4 ils inversent les LEDs
        // et les laissent allumées en état « éteint ». Seuls les
        // `trigger=none` subsistent, la polarité revient au DT du modèle.
        body.retain(|line| {
            !matches!(
                active_dtparam(line),
                Some(("act_led_activelow", _)) | Some(("pwr_led_activelow", _))
            )
        });
    }
    // LEDs Ethernet : réactivées, les dtparam disparaissent.
    if patch.eth_leds {
        body.retain(|line| {
            !matches!(
                active_dtparam(line),
                Some(("eth_led0", _)) | Some(("eth_led1", _))
            )
        });
    }

    // --- HDMI : édition en place de(s) ligne(s) vc4-kms-v3d. ---
    let vc4_indices: Vec<usize> = body
        .iter()
        .enumerate()
        .filter(|(_, line)| active_overlay_name(line) == Some("vc4-kms-v3d"))
        .map(|(index, _)| index)
        .collect();
    for (position, &index) in vc4_indices.iter().enumerate() {
        let params: Vec<&str> = overlay_of_line(&body[index])
            .unwrap_or("vc4-kms-v3d")
            .split(',')
            .skip(1)
            .filter(|param| *param != "nohdmi" && *param != "noaudio")
            .collect();
        // nohdmi sur la dernière occurrence : c'est la valeur effective.
        let mut params = params;
        if !patch.hdmi && position == vc4_indices.len() - 1 {
            params.push("nohdmi");
        }
        let mut value = String::from("vc4-kms-v3d");
        for param in params {
            value.push(',');
            value.push_str(param);
        }
        body[index] = format!("dtoverlay={value}");
    }

    // --- Audio intégré : édition en place de chaque dtparam=audio. ---
    let audio_in_place = body
        .iter()
        .any(|line| matches!(active_dtparam(line), Some(("audio", "on" | "off"))));
    if audio_in_place {
        for line in body.iter_mut() {
            if matches!(active_dtparam(line), Some(("audio", "on" | "off"))) {
                *line = format!("dtparam=audio={}", if patch.audio { "on" } else { "off" });
            }
        }
    }

    // --- Interfaces I2C/I2S : requises par un DAC I2S. ---
    // Ajoutées (dans cet ordre) juste avant la ligne dtparam=audio ; si
    // elle n'existe pas, avant la ligne vc4-kms-v3d, sinon dans le bloc.
    // Jamais retirées : l'utilisateur peut avoir d'autres périphériques
    // I2C, et i2s/i2c actifs sans DAC sont inoffensifs.
    let mut block_prefix: Vec<String> = Vec::new();
    if !selected.is_empty() {
        for key in ["i2c_arm", "i2s"] {
            let present = body
                .iter()
                .any(|line| matches!(active_dtparam(line), Some((k, "on")) if k == key));
            if present {
                continue;
            }
            let line = format!("dtparam={key}=on");
            let insert_at = body
                .iter()
                .position(|line| matches!(active_dtparam(line), Some(("audio", _))))
                .or_else(|| {
                    body.iter()
                        .position(|line| active_overlay_name(line) == Some("vc4-kms-v3d"))
                });
            match insert_at {
                Some(index) => body.insert(index, line),
                // Aucun point d'ancrage dans le corps : devant le bloc.
                None => block_prefix.push(line),
            }
        }

        // --- EEPROM du HAT : pas de lecture au boot (force_eeprom_read=0).
        // Certaines cartes DAC ont une EEPROM vide ou défectueuse qui tient
        // l'I2C au boot — précisément le bus du DAC — et empêche la carte
        // de se configurer. Ligne existante éditée en place, sinon le
        // réglage part en fin de fichier (bloc PiOndes) : la dernière
        // valeur gagne.
        if let Some(index) = body
            .iter()
            .position(|line| active_setting(line, "force_eeprom_read").is_some())
        {
            body[index] = String::from("force_eeprom_read=0");
        } else {
            block_prefix.push(String::from("force_eeprom_read=0"));
        }
    }

    // --- Clés absentes : collectées pour le bloc de fin de fichier. ---
    let has_active = |predicate: &dyn Fn(&str) -> bool| body.iter().any(|line| predicate(line));
    let mut block_lines: Vec<String> = block_prefix;
    // `on` est le défaut du firmware : une ligne audio n'est ajoutée au
    // bloc que pour couper l'audio intégré.
    if !audio_in_place && !patch.audio {
        block_lines.push("dtparam=audio=off".to_string());
    }
    if !patch.hdmi && vc4_indices.is_empty() {
        block_lines.push("dtoverlay=vc4-kms-v3d,nohdmi".to_string());
    }
    if !patch.bluetooth && !has_active(&|line| active_overlay_name(line) == Some("disable-bt")) {
        block_lines.push("dtoverlay=disable-bt".to_string());
    }
    if !patch.wifi && !has_active(&|line| active_overlay_name(line) == Some("disable-wifi")) {
        block_lines.push("dtoverlay=disable-wifi".to_string());
    }
    // LEDs : recette minimaliste — `trigger=none` seul suffit. Le kernel
    // pilote chaque LED vers son niveau électriquement inactif selon la
    // polarité réelle du modèle (DT par défaut). Les dtparam
    // `*_activelow` sont dangereux : la polarité varie entre générations
    // (ACT active-basse sur Pi 3, active-haute sur Pi 4 ; PWR l'inverse)
    // — les valeurs héritées du Pi 3 appliquées à un Pi 4 laissent les
    // deux LEDs physiquement allumées en état « éteint ».
    if !patch.leds
        && !has_active(&|line| matches!(active_dtparam(line), Some(("act_led_trigger", "none"))))
    {
        block_lines.push("dtparam=act_led_trigger=none".to_string());
        block_lines.push("dtparam=pwr_led_trigger=none".to_string());
    }
    // LEDs Ethernet éteintes (Pi 4B/400 — le garde de `apply` a déjà
    // vérifié le modèle). Valeurs 4 : LEDs éteintes pour le PHY du Pi 4.
    if !patch.eth_leds
        && !has_active(&|line| matches!(active_dtparam(line), Some(("eth_led0", _))))
    {
        block_lines.push("dtparam=eth_led0=4".to_string());
        block_lines.push("dtparam=eth_led1=4".to_string());
    }
    for overlay in &selected {
        let name = overlay.split(',').next().unwrap_or(overlay);
        if !has_active(&|line| active_overlay_name(line) == Some(name)) {
            block_lines.push(format!("dtoverlay={overlay}"));
        }
    }

    // --- Assemblage : corps + bloc (seulement s'il y a du nouveau). ---
    let mut content = body.join("\n").trim_end().to_string();
    if !block_lines.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(BLOCK_BEGIN);
        content.push('\n');
        // [all] : le bloc s'applique à tous les modèles, même si le
        // fichier se termine dans une section conditionnelle.
        content.push_str("[all]\n");
        for line in block_lines {
            content.push_str(&line);
            content.push('\n');
        }
        content.push_str(BLOCK_END);
        content.push('\n');
    }
    // Convention du fichier d'origine : un retour à la ligne final est
    // conservé (et un fichier qui n'en avait pas n'en reçoit pas).
    if original.ends_with('\n') && !content.ends_with('\n') {
        content.push('\n');
    }
    Ok(content)
}

/// Applique le patch : lit, édite, écrit (direct ou sudo), retourne le
/// nouvel état. Tout ce que PiOndes ne gère pas est préservé tel quel.
pub async fn apply(patch: BootConfigPatch) -> Result<BootConfigStatus, BootConfigError> {
    if !patch.eth_leds && !eth_leds_supported() {
        return Err(BootConfigError::Invalid(
            "les LEDs du port Ethernet ne sont pas contrôlables sur ce modèle (dtparam eth_led : Pi 4B/400)".to_string(),
        ));
    }
    let path = config_path();
    selected_overlays(&patch)?;
    let original = std::fs::read_to_string(&path)
        .map_err(|err| BootConfigError::Io(format!("{} : {err}", path.display())))?;
    let merged = apply_to_content(&original, &patch)?;

    if merged != original {
        if writable_directly(&path).await {
            write_direct(&path, &merged)?;
        } else {
            write_sudo(&merged).await?;
        }
    }
    tracing::info!(
        overlays = ?patch.overlays,
        audio = patch.audio,
        hdmi = patch.hdmi,
        bluetooth = patch.bluetooth,
        wifi = patch.wifi,
        leds = patch.leds,
        eth_leds = patch.eth_leds,
        dac_leds = patch.dac_leds,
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

    fn patch(
        audio: bool,
        overlays: &[&str],
        hdmi: bool,
        bluetooth: bool,
        wifi: bool,
        leds: bool,
    ) -> BootConfigPatch {
        patch_eth(audio, overlays, hdmi, bluetooth, wifi, leds, true)
    }

    fn patch_eth(
        audio: bool,
        overlays: &[&str],
        hdmi: bool,
        bluetooth: bool,
        wifi: bool,
        leds: bool,
        eth_leds: bool,
    ) -> BootConfigPatch {
        BootConfigPatch {
            audio,
            overlays: overlays.iter().map(|s| s.to_string()).collect(),
            hdmi,
            bluetooth,
            wifi,
            leds,
            eth_leds,
            dac_leds: true,
        }
    }

    #[test]
    fn stock_file_edited_in_place() {
        // Fichier standard Raspberry Pi OS : audio et KMS déjà présents.
        let original = "# comment\ndtparam=audio=on\ndtoverlay=vc4-kms-v3d\nmax_framebuffers=2\n";
        // DAC + audio off + HDMI off + BT off : tout se passe en place.
        let merged = apply_to_content(
            original,
            &patch(false, &["hifiberry-dacplus"], false, false, true, true),
        )
        .expect("application valide");
        assert!(merged.contains("# comment"));
        assert!(merged.contains("max_framebuffers=2"));
        assert!(merged.contains("dtparam=audio=off"));
        assert!(merged.contains("dtoverlay=vc4-kms-v3d,nohdmi"));
        // Seuls les overlays absents vont dans le bloc.
        assert!(merged.contains("dtoverlay=hifiberry-dacplus"));
        assert!(merged.contains("dtoverlay=disable-bt"));
        assert_eq!(merged.matches(BLOCK_BEGIN).count(), 1);
    }

    #[test]
    fn existing_lines_are_reused_not_duplicated() {
        // disable-bt déjà posé par l'utilisateur (dongle USB) : conservé
        // tel quel, pas de doublon dans le bloc.
        let original = "dtparam=audio=on\ndtoverlay=vc4-kms-v3d\ndtoverlay=disable-bt\n";
        let merged = apply_to_content(
            original,
            &patch(false, &["iqaudio-dacplus"], true, false, true, true),
        )
        .expect("application valide");
        assert_eq!(merged.matches("disable-bt").count(), 1);
        assert!(!merged.contains(BLOCK_BEGIN) || merged.contains("dtoverlay=iqaudio-dacplus"));
        // Le DAC existant (aucun) : iqaudio ajouté dans le bloc.
        assert!(merged.contains("dtoverlay=iqaudio-dacplus"));
    }

    #[test]
    fn hdmi_toggle_edits_and_restores_vc4_line() {
        let original = "dtoverlay=vc4-kms-v3d,cma-512\n";
        let off = apply_to_content(original, &patch(true, &[], false, true, true, true))
            .expect("application valide");
        assert!(off.contains("dtoverlay=vc4-kms-v3d,cma-512,nohdmi"));
        // Retour à l'état initial : le paramètre est retiré, le reste
        // (cma-512, posé par l'utilisateur) est conservé.
        let back = apply_to_content(&off, &patch(true, &[], true, true, true, true))
            .expect("application valide");
        assert_eq!(back, original);
    }

    #[test]
    fn dac_switch_removes_previous_catalog_overlay() {
        // Changement de DAC : la ligne du précédent (catalogue) est
        // retirée — deux overlays I2S sur le même bus cassent l'audio.
        let original = "dtoverlay=hifiberry-dacplus\n";
        let merged = apply_to_content(
            original,
            &patch(false, &["iqaudio-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        assert!(!merged.contains("hifiberry-dacplus"));
        assert!(merged.contains("dtoverlay=iqaudio-dacplus"));
    }

    #[test]
    fn reenabling_removes_disabling_lines() {
        let original =
            "dtoverlay=disable-bt\ndtoverlay=disable-wifi\ndtparam=act_led_trigger=none\n";
        let merged = apply_to_content(original, &patch(true, &[], true, true, true, true))
            .expect("application valide");
        assert!(!merged.contains("disable-bt"));
        assert!(!merged.contains("disable-wifi"));
        assert!(!merged.contains("act_led_trigger"));
        assert!(
            !merged.contains(BLOCK_BEGIN),
            "aucune clé absente : pas de bloc"
        );
    }

    #[test]
    fn eth_leds_lines_only_when_off() {
        let original = "dtparam=audio=on\n";
        let merged = apply_to_content(
            original,
            &patch_eth(true, &[], true, true, true, true, false),
        )
        .expect("application valide");
        assert!(merged.contains("dtparam=eth_led0=4"));
        assert!(merged.contains("dtparam=eth_led1=4"));
        // Réactivées : les dtparam disparaissent.
        let back = apply_to_content(
            &merged,
            &patch_eth(true, &[], true, true, true, true, true),
        )
        .expect("application valide");
        assert!(!back.contains("eth_led0"));
        assert!(!back.contains("eth_led1"));
    }

    #[test]
    fn led_lines_only_when_absent() {
        let original = "dtparam=audio=on\n";
        let merged = apply_to_content(original, &patch(true, &[], true, true, true, false))
            .expect("application valide");
        assert!(merged.contains("dtparam=act_led_trigger=none"));
        assert!(merged.contains("dtparam=pwr_led_trigger=none"));
        // Les dtparam de polarité ne doivent plus être générés : leur
        // valeur dépend de la génération du Pi (cf. commentaire du bloc).
        assert!(!merged.contains("activelow"));
        // Déjà présent (posé par l'utilisateur) : pas de doublon.
        let present = "dtparam=audio=on\ndtparam=act_led_trigger=none\n";
        let again = apply_to_content(present, &patch(true, &[], true, true, true, false))
            .expect("application valide");
        assert_eq!(again.matches("act_led_trigger").count(), 1);
    }

    #[test]
    fn old_block_is_replaced_and_keys_converge() {
        // Fichier issu de l'ancien modèle (bloc complet) : re-application
        // avec les mêmes réglages édite en place / ne duplique rien.
        let original = "dtparam=audio=on\ndtoverlay=vc4-kms-v3d\n\
                       # --- PiOndes (géré par l'application — ne pas éditer à la main) ---\n\
                       dtparam=audio=off\n\
                       dtoverlay=hifiberry-dacplus\n\
                       dtoverlay=disable-bt\n\
                       # --- fin PiOndes ---\n";
        let merged = apply_to_content(
            original,
            &patch(false, &["hifiberry-dacplus"], true, false, true, true),
        )
        .expect("application valide");
        // audio édité en place (la ligne d'origine), hifiberry ré-ajouté
        // au bloc (absent du corps), disable-bt ré-ajouté au bloc.
        assert!(merged.contains("dtparam=audio=off"));
        assert!(!merged.contains("dtparam=audio=on"));
        assert_eq!(merged.matches(BLOCK_BEGIN).count(), 1);
        // Idempotent : re-application → fichier identique.
        let twice = apply_to_content(
            &merged,
            &patch(false, &["hifiberry-dacplus"], true, false, true, true),
        )
        .expect("application valide");
        assert_eq!(merged, twice);
    }

    #[test]
    fn overlay_validation() {
        assert!(apply_to_content("# x\n", &patch(true, &[], true, true, true, true)).is_ok());
        assert!(apply_to_content(
            "# x\n",
            &patch(true, &["dac\nmalicieux"], true, true, true, true)
        )
        .is_err());
        assert!(apply_to_content(
            "# x\n",
            &patch(true, &["dac; rm -rf"], true, true, true, true)
        )
        .is_err());
        // Le préfixe dtoverlay= déjà présent est accepté et retiré.
        let merged = apply_to_content(
            "# x\n",
            &patch(true, &["dtoverlay=hifiberry-dac"], true, true, true, true),
        )
        .expect("préfixe accepté");
        assert!(merged.contains("dtoverlay=hifiberry-dac\n"));
    }

    #[test]
    fn patch_defaults_to_everything_enabled() {
        // Charge utile sans les nouveaux champs (ancien client) : tout actif.
        let parsed: BootConfigPatch = serde_json::from_value(serde_json::json!({
            "audio": true,
            "overlays": []
        }))
        .expect("champs optionnels absents acceptés");
        assert!(parsed.hdmi && parsed.bluetooth && parsed.wifi && parsed.leds && parsed.dac_leds);
    }

    #[test]
    fn dac_selection_adds_i2c_i2s_interfaces() {
        // DAC sélectionné sur un fichier standard : les interfaces
        // I2C/I2S sont ajoutées juste avant la ligne dtparam=audio.
        let original = "# comment\ndtparam=audio=on\ndtoverlay=vc4-kms-v3d\n";
        let merged = apply_to_content(
            original,
            &patch(true, &["hifiberry-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        let audio = merged.find("dtparam=audio=on").expect("ligne audio");
        let i2c = merged.find("dtparam=i2c_arm=on").expect("i2c_arm");
        let i2s = merged.find("dtparam=i2s=on").expect("i2s");
        assert!(
            i2c < i2s && i2s < audio,
            "i2c_arm, i2s puis audio :\n{merged}"
        );
        // Sans DAC : pas d'ajout.
        let no_dac = apply_to_content(original, &patch(true, &[], true, true, true, true))
            .expect("application valide");
        assert!(!no_dac.contains("i2s"));
        assert!(!no_dac.contains("i2c_arm"));
        // Déjà présentes : pas de doublon.
        let present = "dtparam=i2c_arm=on\ndtparam=audio=on\n";
        let again = apply_to_content(
            present,
            &patch(true, &["hifiberry-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        assert_eq!(again.matches("i2c_arm").count(), 1);
        assert!(again.contains("dtparam=i2s=on"));
    }

    #[test]
    fn dac_selection_forces_eeprom_read_off() {
        // Absente : force_eeprom_read=0 part dans le bloc, en fin de
        // fichier (la dernière valeur gagne).
        let original = "dtparam=audio=on\n";
        let merged = apply_to_content(
            original,
            &patch(true, &["hifiberry-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        let begin = merged.find(BLOCK_BEGIN).expect("bloc présent");
        assert!(merged[begin..].contains("force_eeprom_read=0"));
        // Présente avec une autre valeur : éditée en place.
        let present = "force_eeprom_read=1\ndtparam=audio=on\n";
        let edited = apply_to_content(
            present,
            &patch(true, &["hifiberry-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        assert!(edited.contains("force_eeprom_read=0"));
        assert!(!edited.contains("force_eeprom_read=1"));
        // Sans DAC : le réglage ajouté par PiOndes disparaît.
        let back = apply_to_content(&merged, &patch(true, &[], true, true, true, true))
            .expect("application valide");
        assert!(!back.contains("force_eeprom_read"));
    }

    #[test]
    fn dac_without_anchor_puts_interfaces_in_block() {
        // Pas de ligne audio ni vc4-kms dans le corps : les interfaces
        // vont en tête du bloc, avant le reste.
        let original = "# comment\n";
        let merged = apply_to_content(
            original,
            &patch(false, &["hifiberry-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        let begin = merged.find(BLOCK_BEGIN).expect("bloc présent");
        let i2c = merged[begin..].find("dtparam=i2c_arm=on").expect("i2c");
        let audio = merged[begin..].find("dtparam=audio=off").expect("audio");
        assert!(i2c < audio);
    }

    #[test]
    fn effective_state_reads_whole_file() {
        // L'état exposé vient du fichier entier, lignes utilisateur
        // comprises — pas seulement du bloc PiOndes.
        let content = "dtparam=audio=off\n\
                       dtoverlay=vc4-kms-v3d,nohdmi\n\
                       dtoverlay=disable-bt\n\
                       dtoverlay=disable-wifi\n\
                       dtparam=act_led_trigger=none\n\
                       dtoverlay=hifiberry-dacplus\n\
                       dtoverlay=i2c-rtc,ds1307\n\
                       dtparam=i2c_arm=on\n";
        let values = effective_values(content.lines().map(|line| (line, false)));
        assert_eq!(values.audio, Some(false));
        assert_eq!(values.hdmi, Some(false));
        assert_eq!(values.bluetooth, Some(false));
        assert_eq!(values.wifi, Some(false));
        assert_eq!(values.leds, Some(false));
        assert_eq!(values.overlays, vec!["hifiberry-dacplus".to_string()]);
        // Lignes non gérées : informatives. Les interfaces i2c/i2s
        // (associées à un DAC) ne sont pas signalées.
        assert!(values
            .external_lines
            .contains(&"dtoverlay=i2c-rtc,ds1307".to_string()));
        assert!(!values
            .external_lines
            .iter()
            .any(|line| line.contains("i2c_arm") || line.contains("i2s")));
    }

    #[test]
    fn dac_leds_off_adds_param_to_block_overlay() {
        let original = "dtparam=audio=on\n";
        let mut off = patch(false, &["hifiberry-dacplus"], true, true, true, true);
        off.dac_leds = false;
        let merged = apply_to_content(original, &off).expect("application valide");
        assert!(merged.contains("dtoverlay=hifiberry-dacplus,leds_off\n"));

        // État relu : overlay nu (sélection du catalogue), LED éteintes.
        let (outside, block) = split_block(&merged);
        let values = effective_values(
            outside
                .iter()
                .map(|l| (l.as_str(), false))
                .chain(block.iter().map(|l| (l.as_str(), true))),
        );
        assert_eq!(values.overlays, vec!["hifiberry-dacplus".to_string()]);
        assert_eq!(values.dac_leds, Some(false));

        // Rallumées : le paramètre disparaît.
        let back = apply_to_content(
            &merged,
            &patch(false, &["hifiberry-dacplus"], true, true, true, true),
        )
        .expect("application valide");
        assert!(back.contains("dtoverlay=hifiberry-dacplus\n"));
        assert!(!back.contains("leds_off"));
    }

    #[test]
    fn dac_leds_edited_in_place_keeping_other_params() {
        let original = "dtparam=i2c_arm=on\n\
                        dtparam=i2s=on\n\
                        force_eeprom_read=0\n\
                        dtoverlay=hifiberry-dacplus,slave\n";
        let mut off = patch(true, &["hifiberry-dacplus,slave"], true, true, true, true);
        off.dac_leds = false;
        let merged = apply_to_content(original, &off).expect("application valide");
        assert_eq!(
            merged,
            original.replace("dacplus,slave", "dacplus,slave,leds_off")
        );
        let values = effective_values(merged.lines().map(|l| (l, false)));
        assert_eq!(values.overlays, vec!["hifiberry-dacplus,slave".to_string()]);
        assert_eq!(values.dac_leds, Some(false));

        let back = apply_to_content(
            &merged,
            &patch(true, &["hifiberry-dacplus,slave"], true, true, true, true),
        )
        .expect("application valide");
        assert_eq!(back, original);
    }

    #[test]
    fn dac_leds_ignored_for_unsupported_overlays() {
        let mut off = patch(true, &["iqaudio-dacplus,auto_mute"], true, true, true, true);
        off.dac_leds = false;
        let merged = apply_to_content("", &off).expect("application valide");
        assert!(merged.contains("dtoverlay=iqaudio-dacplus,auto_mute\n"));
        assert!(!merged.contains("leds_off"));
        // Les paramètres d'un overlay sont exposés (round-trip de l'IHM).
        let (_, block) = split_block(&merged);
        let values = effective_values(block.iter().map(|l| (l.as_str(), true)));
        assert_eq!(
            values.overlays,
            vec!["iqaudio-dacplus,auto_mute".to_string()]
        );
        assert_eq!(values.dac_leds, None);
    }

    #[test]
    fn explicit_leds_off_in_overlay_is_kept() {
        // Saisie libre « hifiberry-dacplus,leds_off=true » : vaut LED éteintes.
        let merged = apply_to_content(
            "",
            &patch(
                true,
                &["hifiberry-dacplus,leds_off=true"],
                true,
                true,
                true,
                true,
            ),
        )
        .expect("application valide");
        assert!(merged.contains("dtoverlay=hifiberry-dacplus,leds_off\n"));
        assert!(!is_leds_off_param("leds_off=false"));
        assert_eq!(
            split_leds_param("hifiberry-dacplus,leds_off=false"),
            ("hifiberry-dacplus".to_string(), false)
        );
    }

    #[tokio::test]
    async fn apply_direct_writes_and_replaces() {
        let path = temp_path("apply");
        std::fs::write(&path, "# header\ndtoverlay=vc4-kms-v3d\n").expect("écriture initiale");
        let merged = apply_to_content(
            &std::fs::read_to_string(&path).expect("lecture"),
            &patch(false, &["iqaudio-dacplus"], false, true, true, true),
        )
        .expect("application valide");
        write_direct(&path, &merged).expect("écriture directe");
        let content = std::fs::read_to_string(&path).expect("relecture");
        assert!(content.contains("# header"));
        assert!(content.contains("dtoverlay=iqaudio-dacplus"));
        assert!(content.contains("dtparam=audio=off"));
        assert!(content.contains("dtoverlay=vc4-kms-v3d,nohdmi"));
        let _ = std::fs::remove_file(&path);
    }
}
