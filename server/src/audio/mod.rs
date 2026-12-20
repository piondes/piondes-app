//! Couche audio PipeWire : volume global, sinks virtuels, routage multiroom
//! (monitor du sink « multiroom » poussé vers snapserver).
//!
//! Le volume global (0-100) est appliqué au sink par défaut de PipeWire via
//! `pactl` (paquet `pulseaudio-utils`) : toutes les sources qui jouent via
//! PipeWire (DAB+, Soloist, Bluetooth, snapclient) en héritent.

use tokio::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("pactl est introuvable : installez le paquet pulseaudio-utils")]
    Missing,
    #[error("impossible de lancer pactl : {0}")]
    Spawn(String),
    #[error("pactl a échoué : {0}")]
    Command(String),
}

/// Applique le volume global (0-100 %) au sink par défaut de PipeWire.
pub async fn set_global_volume(percent: u8) -> Result<(), AudioError> {
    let output = Command::new("pactl")
        .args(["set-sink-volume", "@DEFAULT_SINK@", &format!("{percent}%")])
        .output()
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => AudioError::Missing,
            _ => AudioError::Spawn(err.to_string()),
        })?;
    if !output.status.success() {
        return Err(AudioError::Command(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

/// Coupe ou rétablit le son du sink par défaut (mute PipeWire).
pub async fn set_mute(muted: bool) -> Result<(), AudioError> {
    let output = Command::new("pactl")
        .args([
            "set-sink-mute",
            "@DEFAULT_SINK@",
            if muted { "1" } else { "0" },
        ])
        .output()
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => AudioError::Missing,
            _ => AudioError::Spawn(err.to_string()),
        })?;
    if !output.status.success() {
        return Err(AudioError::Command(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

/// Applique le volume configuré au démarrage, en réessayant quelques fois :
/// au boot du Pi, la session PipeWire peut ne pas être prête quand le
/// service démarre. Best-effort : une erreur n'empêche pas le démarrage.
pub async fn apply_configured_volume_at_startup(percent: u8) {
    tokio::spawn(async move {
        for attempt in 1..=5 {
            match set_global_volume(percent).await {
                Ok(()) => {
                    tracing::info!(percent, "volume global appliqué");
                    return;
                }
                Err(err) => {
                    tracing::warn!(attempt, error = %err, "volume global non appliqué, nouvel essai");
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        tracing::warn!(
            "abandon : le volume global ne peut pas être appliqué (pactl/PipeWire indisponible ?)"
        );
    });
}
