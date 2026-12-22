//! Source AirPlay : shairport-sync en sous-processus (backend PipeWire).
//!
//! shairport-sync reçoit les flux AirPlay (protocole RAOP), les décode
//! (ALAC ou PCM) et les pousse dans PipeWire via son backend natif —
//! le flux apparaît comme un sink-input sur le sink par défaut, donc
//! traverse le DSP et le partage multiroom sans routement spécifique.
//! L'annonce réseau (mDNS `_raop._tcp`) passe par avahi, livré avec
//! Raspberry Pi OS. piondes pilote le processus : l'unité systemd du
//! paquet éventuel doit être désactivée (install).

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::process::Command;
use tokio::sync::{broadcast, Mutex, RwLock};
use utoipa::ToSchema;

use super::{binary_available, SourceKind, SourceStatus};
use crate::config::Config;

/// Nom du sink-input PipeWire créé par shairport-sync (media.name) :
/// sert à détecter une session AirPlay active sans dépendre des
/// interfaces D-Bus/MQTT (compilées ou non dans le binaire).
const STREAM_MEDIA_NAME: &str = "shairport-sync";

/// État de la source AirPlay, exposé par l'API.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AirplayStatus {
    /// shairport-sync est installé et exécutable.
    pub available: bool,
    /// Activée dans la configuration (processus lancé au boot).
    pub enabled: bool,
    /// Le processus tourne (annonce mDNS active).
    pub running: bool,
    /// Un appareil streame (sink-input shairport présent).
    pub streaming: bool,
    /// Nom annoncé sur le réseau (configuration ou hostname).
    pub device_name: String,
    /// Détail d'état (français, comme les autres sources).
    pub detail: Option<String>,
}

pub struct AirplayManager {
    config: Arc<RwLock<Config>>,
    #[allow(dead_code)]
    config_path: PathBuf,
    events: broadcast::Sender<crate::api::ws::Event>,
    /// Dernière erreur de lancement (exposée dans les logs).
    last_error: RwLock<Option<String>>,
    /// shairport-sync : supervisé — groupe de processus dédié, arrêt
    /// gracieux, relance automatique sur crash (backoff borné : un
    /// binaire cassé ne ressuscite pas en boucle, le watcher de la
    /// source reste le filet de sécurité de plus haut niveau).
    child: crate::process::ProcessSupervisor,
    /// Déclenché quand une session AirPlay passe en lecture : coupe
    /// les autres sources. Câblé par main.rs.
    streaming_started_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl AirplayManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<crate::api::ws::Event>,
    ) -> Self {
        Self {
            config,
            config_path,
            events,
            last_error: RwLock::new(None),
            child: crate::process::ProcessSupervisor::new("shairport-sync")
                .with_restart_policy(crate::process::RestartPolicy::OnCrash {
                    initial_backoff: std::time::Duration::from_secs(1),
                    max_backoff: std::time::Duration::from_secs(8),
                    max_restarts: 5,
                })
                .with_stderr_trace(),
            streaming_started_hook: Mutex::new(None),
        }
    }

    pub async fn set_streaming_started_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.streaming_started_hook.lock().await = Some(hook);
    }

    /// Nom annoncé : le nom configuré, sinon le hostname du Pi
    /// (cohérent avec UNDOK et Soloist).
    async fn announced_name(&self) -> String {
        let config = self.config.read().await;
        let name = config.airplay_device_name.trim();
        if name.is_empty() {
            crate::fsapi::hostname()
        } else {
            name.to_string()
        }
    }

    /// Lance shairport-sync avec le nom et le binaire configurés.
    /// Le processus vit tant que la source est activée ; le watcher
    /// le relance s'il meurt.
    pub async fn spawn_process(self: &Arc<Self>) {
        let (enabled, binary) = {
            let config = self.config.read().await;
            (config.airplay_enabled, config.airplay_binary.clone())
        };
        if !enabled {
            return;
        }
        if !binary_available(&binary) {
            tracing::warn!(
                binary = %binary,
                "AirPlay : binaire introuvable — source non démarrée (installez shairport-sync, cf. réglages)"
            );
            *self.last_error.write().await = Some(format!("binaire introuvable : {binary}"));
            return;
        }
        let name = self.announced_name().await;
        let spawn_name = name.clone();
        let spawn_binary = binary.clone();
        if let Err(err) = self
            .child
            .spawn(move || {
                let mut command = Command::new(&spawn_binary);
                command
                    .arg("-a")
                    .arg(&spawn_name)
                    .arg("-o")
                    .arg("pipewire")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null());
                command
            })
            .await
        {
            tracing::warn!(error = %err, "AirPlay : lancement impossible");
            *self.last_error.write().await = Some(err.to_string());
            return;
        }
        tracing::info!(%name, "AirPlay : shairport-sync lancé");
        *self.last_error.write().await = None;
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
    }

    /// Tue le processus (et donc toute session AirPlay en cours) —
    /// arrêt gracieux par le superviseur, relances annulées.
    async fn stop_process(&self) {
        self.child.stop().await;
    }

    /// Le processus vit-il encore ? Le superviseur récolte le statut
    /// de sortie au passage : un enfant tué de l'extérieur ne reste
    /// pas zombie.
    async fn child_alive(&self) -> bool {
        self.child.running().await
    }

    /// Applique la configuration : redémarre le processus pour
    /// prendre en compte activation, désactivation ou renommage
    /// (le nom n'est lisible qu'au lancement).
    pub async fn apply(self: &Arc<Self>) {
        self.stop_process().await;
        self.spawn_process().await;
    }

    /// Coupe une session AirPlay en cours (exclusivité des sources) :
    /// le processus est relancé immédiatement — l'appareil émetteur
    /// voit l'enceinte disparaître, comme le téléphone en Bluetooth.
    pub async fn stop_playback(self: &Arc<Self>) {
        self.apply().await;
    }

    /// Un sink-input shairport-sync existe-t-il ? (pactl, best-effort :
    /// absence de pactl = jamais en lecture — le statut reste honnête)
    async fn detect_streaming() -> bool {
        let Ok(output) = Command::new("pactl")
            .args(["list", "sink-inputs"])
            .output()
            .await
        else {
            return false;
        };
        String::from_utf8_lossy(&output.stdout)
            .contains(&format!("media.name = \"{STREAM_MEDIA_NAME}\""))
    }

    /// Boucle de surveillance : maintient le processus vivant tant
    /// que la source est activée, détecte les sessions AirPlay
    /// (sink-input) et déclenche l'exclusivité à l'arrivée d'un flux.
    pub async fn watch(self: Arc<Self>) {
        let mut last_spawn_attempt = Instant::now() - Duration::from_secs(10);
        let mut streaming = false;
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        loop {
            interval.tick().await;
            let enabled = self.config.read().await.airplay_enabled;

            // Maintien : relance le processus s'il est mort (backoff
            // 5 s pour ne pas ressusciter en boucle sur un crash).
            let child_alive = self.child_alive().await;
            if !enabled {
                if child_alive {
                    self.stop_process().await;
                    let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                }
            } else if !child_alive && last_spawn_attempt.elapsed() > Duration::from_secs(5) {
                last_spawn_attempt = Instant::now();
                self.spawn_process().await;
            }

            // Détection de session : le sink-input n'existe que pendant
            // qu'un appareil streame.
            let now_streaming = enabled && Self::detect_streaming().await;
            if now_streaming && !streaming {
                tracing::info!("AirPlay : session de lecture démarrée");
                if let Some(hook) = self.streaming_started_hook.lock().await.clone() {
                    hook();
                }
            }
            if now_streaming != streaming {
                streaming = now_streaming;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            }
        }
    }

    pub async fn status(&self) -> AirplayStatus {
        let config = self.config.read().await;
        let enabled = config.airplay_enabled;
        let binary = config.airplay_binary.clone();
        drop(config);
        let available = binary_available(&binary);
        let running = self.child_alive().await;
        let streaming = Self::detect_streaming().await;
        let device_name = self.announced_name().await;
        let detail = if !enabled {
            Some(String::from("source désactivée"))
        } else if !available {
            Some(format!("binaire introuvable : {binary}"))
        } else if streaming {
            Some(String::from("un appareil streame"))
        } else if !running {
            // Le superviseur connaît la raison (crash, relances
            // épuisées) : l'IHM peut la montrer.
            Some(
                self.child
                    .last_exit()
                    .await
                    .map(|exit| exit.detail)
                    .unwrap_or_else(|| String::from("processus arrêté")),
            )
        } else {
            Some(String::from("en attente d'un appareil"))
        };
        AirplayStatus {
            available,
            enabled,
            running,
            streaming,
            device_name,
            detail,
        }
    }

    pub async fn source_status(&self) -> SourceStatus {
        let status = self.status().await;
        let code = if !status.enabled {
            "airplay_disabled"
        } else if !status.available {
            "airplay_missing"
        } else if status.streaming {
            "airplay_streaming"
        } else {
            "airplay_waiting"
        };
        SourceStatus {
            kind: SourceKind::Airplay,
            available: status.enabled && status.available,
            detail: status.detail,
            code: Some(code),
            params: Some(
                [("name".to_string(), status.device_name)]
                    .into_iter()
                    .collect(),
            ),
            phase: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn status_disabled_par_defaut() {
        let (events, _rx) = broadcast::channel(16);
        let manager = AirplayManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-airplay-test.toml"),
            events,
        );
        let status = manager.status().await;
        assert!(!status.enabled);
        assert!(!status.streaming);
        // Le binaire configuré est introuvable dans l'environnement de
        // test : la disponibilité est honnête, pas optimiste.
        assert!(!status.available);
    }
}
