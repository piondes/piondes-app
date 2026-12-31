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

/// Applique le volume global (0-100 %) au sink de sortie réel.
///
/// `sink` : cible explicite (le DAC, résolu par le multiroom pendant le
/// partage) ; `None` = sink par défaut. En mode partage, le défaut est
/// le sink virtuel, dont le monitor capture avant le volume — le virtuel
/// ne doit jamais être la cible du slider (ni le son local ni le PCM
/// envoyé aux pièces ne bougeraient).
pub async fn set_global_volume(percent: u8, sink: Option<&str>) -> Result<(), AudioError> {
    let target = sink.unwrap_or("@DEFAULT_SINK@");
    let output = Command::new("pactl")
        .args(["set-sink-volume", target, &format!("{percent}%")])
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

/// Coupe ou rétablit le son du sink de sortie réel (mute PipeWire).
pub async fn set_mute(muted: bool, sink: Option<&str>) -> Result<(), AudioError> {
    let target = sink.unwrap_or("@DEFAULT_SINK@");
    let output = Command::new("pactl")
        .args(["set-sink-mute", target, if muted { "1" } else { "0" }])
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

/// Lit le volume actuel (pourcentage) du sink de sortie.
pub async fn sink_volume(sink: Option<&str>) -> Result<u8, AudioError> {
    let target = sink.unwrap_or("@DEFAULT_SINK@");
    let output = Command::new("pactl")
        .args(["get-sink-volume", target])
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
    parse_sink_volume(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| AudioError::Command(String::from("réponse de pactl illisible")))
}

/// Extrait le pourcentage d'une sortie pactl :
/// « Volume: front-left: 16384 /  25% / -36.12 dB,   front-right: … ».
fn parse_sink_volume(text: &str) -> Option<u8> {
    let after_slash = text.split('/').nth(1)?;
    let percent = after_slash.trim().split('%').next()?;
    percent.trim().parse().ok()
}

/// Applique le volume configuré au démarrage, en réessayant quelques fois :
/// au boot du Pi, la session PipeWire peut ne pas être prête quand le
/// service démarre. Best-effort : une erreur n'empêche pas le démarrage.
///
/// PipeWire/WirePlumber restaure aussi le volume sauvegardé du périphérique
/// au boot — potentiellement APRÈS notre application : on surveille le sink
/// pendant ~2 min et on réapplique la valeur **configurée** si le volume a
/// dérivé. La valeur est relue à chaque tour : un volume changé par
/// l'utilisateur dans l'intervalle n'est jamais écrasé.
///
/// Quand le DSP est actif, le volume vise le DAC cible mémorisé à
/// l'activation (cf. `DspManager::volume_sink`) : le sink par défaut est
/// alors le sink DSP, et le surveilleur ne doit pas s'acharner dessus.
pub async fn apply_configured_volume_at_startup(
    config: std::sync::Arc<tokio::sync::RwLock<crate::config::Config>>,
    dsp: std::sync::Arc<crate::dsp::DspManager>,
    multiroom: std::sync::Arc<crate::sources::snapcast::MultiroomManager>,
) {
    tokio::spawn(async move {
        let mut applied = false;
        for attempt in 1..=5 {
            let percent = config.read().await.volume;
            // DAC matériel en toutes circonstances : en mode partage le
            // défaut est un sink virtuel, et avec le DSP actif c'est le
            // sink de filtrage — le volume ne doit aller sur aucun des
            // deux.
            let sink = dsp.volume_sink().await.or(multiroom.output_sink().await);
            match set_global_volume(percent, sink.as_deref()).await {
                Ok(()) => {
                    tracing::info!(percent, "volume global appliqué");
                    applied = true;
                    break;
                }
                Err(err) => {
                    tracing::warn!(attempt, error = %err, "volume global non appliqué, nouvel essai");
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        if !applied {
            tracing::warn!(
                "abandon : le volume global ne peut pas être appliqué (pactl/PipeWire indisponible ?)"
            );
            return;
        }
        // WirePlumber peut restaurer son propre volume de carte juste
        // après : on vérifie le volume réel et on réapplique au besoin.
        let mut read_misses = 0u32;
        for _ in 0..24 {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let percent = config.read().await.volume;
            let sink = dsp.volume_sink().await.or(multiroom.output_sink().await);
            match sink_volume(sink.as_deref()).await {
                Ok(current) if current != percent => {
                    match set_global_volume(percent, sink.as_deref()).await {
                        Ok(()) => tracing::info!(
                            current,
                            percent,
                            "volume dérivé (restauré par PipeWire/WirePlumber ?) — réapplication du volume configuré"
                        ),
                        Err(err) => {
                            // Le sink visé a pu disparaître (WirePlumber
                            // recrée le nœud matériel sous un autre nom
                            // au boot) : on oublie la cible mémorisée pour
                            // que le tour suivant reparte du DAC réel.
                            read_misses += 1;
                            tracing::warn!(error = %err, "réapplication du volume impossible");
                            if read_misses >= 2 {
                                dsp.forget_target().await;
                            }
                        }
                    }
                }
                Ok(_) => {
                    read_misses = 0;
                }
                Err(_) => {
                    // pactl/PipeWire momentanément indisponible — ou sink
                    // mémorisé mort (« No such entity ») : après quelques
                    // échecs on oublie la cible pour re-résoudre le DAC.
                    read_misses += 1;
                    if read_misses == 4 {
                        tracing::warn!(
                            "lecture du volume du sink impossible depuis plusieurs tours — cible mémorisée oubliée"
                        );
                        dsp.forget_target().await;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::parse_sink_volume;

    #[test]
    fn extrait_le_pourcentage_dune_ligne_pactl() {
        let ligne = "Volume: front-left: 16384 /  25% / -36.12 dB,   front-right: 16384 /  25% / -36.12 dB\n";
        assert_eq!(parse_sink_volume(ligne), Some(25));
        assert_eq!(
            parse_sink_volume("Volume: front-left: 65536 / 100% / 0.00 dB"),
            Some(100)
        );
        assert_eq!(
            parse_sink_volume("Volume: front-left: 0 /   0% / -inf"),
            Some(0)
        );
    }

    #[test]
    fn refuse_une_reponse_illisible() {
        assert_eq!(parse_sink_volume("n'importe quoi"), None);
        assert_eq!(parse_sink_volume(""), None);
    }
}
