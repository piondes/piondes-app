//! Actions RenderingControl (U2) : volume et muet du canal `Master`,
//! volume **global PiOndes** (décision D9 — même valeur que l'IHM,
//! FSAPI et Cast), appliqué via le hook câblé par main.rs (E6 : cible
//! DAC, sauvegarde différée).

use std::collections::HashMap;

use super::soap::{ActionRequest, SoapError};
use super::UpnpManager;

/// Dispatch d'une action RenderingControl.
pub(crate) async fn dispatch(
    manager: &UpnpManager,
    request: ActionRequest,
) -> Result<String, SoapError> {
    match request.action.as_str() {
        "GetVolume" => rc_get_volume(manager, &request.args).await,
        "SetVolume" => rc_set_volume(manager, &request.args).await,
        "GetMute" => rc_get_mute(manager, &request.args).await,
        "SetMute" => rc_set_mute(manager, &request.args).await,
        "ListPresets" => Ok(String::from(
            "<CurrentPresetNameList>FactoryDefaults</CurrentPresetNameList>",
        )),
        other => Err(SoapError::new(
            401,
            format!("action RenderingControl inconnue « {other} »"),
        )),
    }
}

/// Le canal doit être `Master` (seul canal d'un renderer audio).
fn check_channel(args: &HashMap<String, String>) -> Result<(), SoapError> {
    match args.get("Channel").map(String::as_str) {
        Some("Master") => Ok(()),
        Some(other) => Err(SoapError::new(
            402,
            format!("canal non supporté « {other} » (Master uniquement)"),
        )),
        None => Err(SoapError::new(402, "Channel manquant")),
    }
}

async fn rc_get_volume(
    manager: &UpnpManager,
    args: &HashMap<String, String>,
) -> Result<String, SoapError> {
    check_channel(args)?;
    let volume = manager.config.read().await.volume;
    Ok(format!("<CurrentVolume>{volume}</CurrentVolume>"))
}

async fn rc_set_volume(
    manager: &UpnpManager,
    args: &HashMap<String, String>,
) -> Result<String, SoapError> {
    check_channel(args)?;
    let raw = args
        .get("DesiredVolume")
        .ok_or_else(|| SoapError::new(402, "DesiredVolume manquant"))?;
    let volume: u8 = raw
        .parse()
        .map_err(|_| SoapError::new(402, format!("volume illisible « {raw} »")))?;
    if volume > 100 {
        return Err(SoapError::new(402, "volume hors bornes (0-100)"));
    }
    manager.apply_volume(volume).await;
    let muted = manager.inner.lock().await.muted;
    manager.publish_rc_with(volume, muted).await;
    Ok(String::new())
}

async fn rc_get_mute(
    manager: &UpnpManager,
    args: &HashMap<String, String>,
) -> Result<String, SoapError> {
    check_channel(args)?;
    let muted = manager.inner.lock().await.muted;
    Ok(format!(
        "<CurrentMute>{}</CurrentMute>",
        if muted { "1" } else { "0" }
    ))
}

async fn rc_set_mute(
    manager: &UpnpManager,
    args: &HashMap<String, String>,
) -> Result<String, SoapError> {
    check_channel(args)?;
    let raw = args
        .get("DesiredMute")
        .ok_or_else(|| SoapError::new(402, "DesiredMute manquant"))?;
    let muted = match raw.as_str() {
        "0" | "false" => false,
        "1" | "true" => true,
        other => return Err(SoapError::new(402, format!("muet illisible « {other} »"))),
    };
    manager.set_muted(muted).await;
    let volume = manager.config.read().await.volume;
    manager.publish_rc_with(volume, muted).await;
    Ok(String::new())
}

impl UpnpManager {
    /// Volume global via le hook main.rs (même chemin que Cast : sink
    /// DAC résolu, persistance différée, ConfigChanged immédiat).
    pub(crate) async fn apply_volume(&self, percent: u8) {
        let muted = self.inner.lock().await.muted;
        if let Some(hook) = self.volume_hook.lock().await.as_ref() {
            hook(percent, muted);
        }
    }

    /// Muet global (même chemin).
    pub(crate) async fn set_muted(&self, muted: bool) {
        let percent = self.config.read().await.volume;
        self.inner.lock().await.muted = muted;
        if let Some(hook) = self.volume_hook.lock().await.as_ref() {
            hook(percent, muted);
        }
    }
}
