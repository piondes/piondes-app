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

/// Consomme un flux de réglages de volume (pourcentage, muet) :
/// chaque valeur est **appliquée** immédiatement et dans l'ordre,
/// mais la **persistance** (config.toml sur la carte SD) est
/// regroupée — au plus une écriture `debounce` après la dernière
/// valeur d'une rafale (R11/F3.3 : le slider du sender Cast émet en
/// rafale ; écrire la config 10×/s use la carte). Un seul worker
/// séquentiel : l'ordre des applications est garanti, contrairement
/// à un `tokio::spawn` par valeur.
pub async fn debounced_volume_worker<F, Fut, P, PFut>(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<(u8, bool)>,
    debounce: std::time::Duration,
    mut apply: F,
    mut persist: P,
) where
    F: FnMut(u8, bool) -> Fut,
    Fut: std::future::Future<Output = ()>,
    P: FnMut(u8) -> PFut,
    PFut: std::future::Future<Output = ()>,
{
    let mut pending: Option<u8> = None;
    let sleep = tokio::time::sleep(debounce);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            // Échéance du regroupement : persister la dernière valeur.
            _ = &mut sleep, if pending.is_some() => {
                if let Some(percent) = pending.take() {
                    persist(percent).await;
                }
            }
            maybe = rx.recv() => {
                match maybe {
                    None => {
                        // Canal fermé (arrêt du serveur) : ne rien perdre.
                        if let Some(percent) = pending.take() {
                            persist(percent).await;
                        }
                        return;
                    }
                    Some((percent, muted)) => {
                        apply(percent, muted).await;
                        pending = Some(percent);
                        sleep.as_mut().reset(tokio::time::Instant::now() + debounce);
                    }
                }
            }
        }
    }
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

    /// G7/F6.2.5 : chaque valeur est appliquée (et rendue visible :
    /// config en mémoire + ConfigChanged) **immédiatement** ; seule
    /// la persistance est différée. La boucle de réapplication au
    /// boot et l'IHM voient donc la valeur courante pendant la
    /// fenêtre de debounce.
    #[tokio::test]
    async fn volume_applique_immediatement_persiste_plus_tard() {
        use super::debounced_volume_worker;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<(u8, bool)>();
        let applied = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let persisted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let applied_hook = std::sync::Arc::clone(&applied);
        let persist_hook = std::sync::Arc::clone(&persisted);
        tokio::spawn(debounced_volume_worker(
            rx,
            std::time::Duration::from_millis(150),
            move |percent, _muted| {
                let hook = std::sync::Arc::clone(&applied_hook);
                async move {
                    hook.lock().unwrap_or_else(|e| e.into_inner()).push(percent);
                }
            },
            move |_percent| {
                let hook = std::sync::Arc::clone(&persist_hook);
                async move {
                    hook.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            },
        ));
        for percent in [10u8, 20, 30] {
            tx.send((percent, false)).expect("canal ouvert");
        }
        // Pendant la fenêtre de debounce : tout est appliqué (donc
        // visible en mémoire), rien n'est persisté.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            *applied.lock().unwrap_or_else(|e| e.into_inner()),
            vec![10, 20, 30],
            "G7 : valeurs visibles pendant la fenêtre"
        );
        assert_eq!(
            persisted.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "aucune écriture pendant la fenêtre"
        );
        // Après le debounce : une seule écriture.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            persisted.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "une seule écriture à la fin de la rafale"
        );
    }

    /// R11/F3.3 : une rafale de 50 valeurs → toutes appliquées dans
    /// l'ordre, au plus 2 écritures de config, la dernière valeur
    /// persistée.
    #[tokio::test]
    async fn rafale_de_volume_applique_tout_et_persiste_peu() {
        use super::debounced_volume_worker;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<(u8, bool)>();
        let applied = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, bool)>::new()));
        let persisted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let applied_hook = std::sync::Arc::clone(&applied);
        let persist_hook = std::sync::Arc::clone(&persisted);
        let worker = tokio::spawn(debounced_volume_worker(
            rx,
            std::time::Duration::from_millis(80),
            move |percent, muted| {
                let hook = std::sync::Arc::clone(&applied_hook);
                async move {
                    hook.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((percent, muted));
                }
            },
            move |percent| {
                let hook = std::sync::Arc::clone(&persist_hook);
                async move {
                    hook.lock().unwrap_or_else(|e| e.into_inner()).push(percent);
                }
            },
        ));
        // Rafale de 50 valeurs en moins du debounce.
        for percent in 1..=50u8 {
            tx.send((percent, false)).expect("canal ouvert");
        }
        // Laisser le debounce expirer.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let applied_snapshot = applied.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(applied_snapshot.len(), 50);
        // Ordre garanti : la première et la dernière appliquées.
        assert_eq!(applied_snapshot.first().map(|(p, _)| *p), Some(1));
        assert_eq!(applied_snapshot.last().map(|(p, _)| *p), Some(50));
        let persisted_snapshot = persisted.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            persisted_snapshot.len() <= 2,
            "au plus 2 écritures, obtenu {persisted_snapshot:?}"
        );
        assert_eq!(
            persisted_snapshot.last(),
            Some(&50),
            "la dernière valeur persistée"
        );
        // Fermeture du canal : flush de ce qui reste.
        drop(tx);
        let _ = worker.await;
        let final_snapshot = persisted.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(
            final_snapshot.len(),
            1,
            "une seule écriture au final : {final_snapshot:?}"
        );
    }
}
