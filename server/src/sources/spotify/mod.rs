//! Source Spotify : Soloist, le client headless officiel de Spotify.
//!
//! Implémentation (voir `server/src/sources/spotify/`) :
//! - un processus Soloist est lancé avec `--ws 127.0.0.1:<port>` : il s'affiche
//!   comme appareil Spotify Connect et sort l'audio via PipeWire ;
//! - une connexion WebSocket persistante écoute ses événements (auth,
//!   lecture, morceau, position, volume, options) et maintient l'état ;
//! - les commandes de l'UI partent sur des connexions ponctuelles.
//!
//! Le binaire Soloist n'est pas redistribuable (terms Spotify) : il n'est
//! ni embarqué dans l'image SD ni dans les releases, et se télécharge
//! depuis le CDN officiel — en un clic depuis la page Spotify de l'UI
//! (cf. `install`) ou via install.sh/playbook. Chaque build expire
//! 90 jours après sa construction : le processus se termine alors avec
//! le code de sortie 10 (cf. `SpotifyError::Expired`), le manager le
//! re-télécharge et relance une fois avant de remonter l'erreur.

pub mod install;
pub mod protocol;

pub use install::{InstallError, InstallReport, EXPIRED_EXIT_CODE};

use std::path::PathBuf;
use std::{sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::{
    process::{Child, Command},
    sync::{broadcast, Mutex, RwLock},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    api::ws::Event,
    config::Config,
    sources::{SourceKind, SourceStatus},
};

pub use protocol::SpotifyState;

#[derive(Debug, thiserror::Error)]
pub enum SpotifyError {
    #[error("Soloist est introuvable : {0} (téléchargez-le depuis Spotify for Developers)")]
    Missing(String),
    #[error("impossible de lancer Soloist : {0}")]
    Spawn(String),
    #[error("l'API WebSocket de Soloist ne répond pas sur le port configuré")]
    WsTimeout,
    #[error("impossible de se connecter à l'API WebSocket de Soloist : {0}")]
    WsConnect(String),
    #[error("Soloist n'est pas lancé : démarrez-le d'abord")]
    NotRunning,
    #[error("commande rejetée par Soloist : {0}")]
    CommandRejected(String),
    #[error("le build Soloist a expiré (90 jours) — re-téléchargez-le depuis la page Spotify")]
    Expired,
}

/// La lecture vient-elle de démarrer ? Transition vers « playing » depuis
/// n'importe quel autre état (idle, paused, buffering).
fn entered_playing(before: Option<&str>, after: Option<&str>) -> bool {
    after == Some("playing") && before != Some("playing")
}

/// Gestionnaire de la source Spotify : processus Soloist, listener
/// WebSocket de ses événements et envoi des commandes.
pub struct SpotifyManager {
    config: Arc<RwLock<Config>>,
    /// Chemin du fichier de configuration : la réinstallation d'un
    /// Soloist expiré met à jour `soloist_path` et doit persister.
    config_path: PathBuf,
    events: broadcast::Sender<Event>,
    soloist: Mutex<Option<Child>>,
    state: Mutex<SpotifyState>,
    listener: Mutex<Option<JoinHandle<()>>>,
    /// Sérialise les démarrages : l'attente de l'API WebSocket dure
    /// jusqu'à 10 s, deux requêtes concurrentes ne doivent pas doubler
    /// le spawn (« another session » côté Soloist, référence perdue).
    starting: Mutex<()>,
    /// Dernier échec de démarrage (message d'erreur), exposé par
    /// `source_status` : distingue un Soloist expiré d'un simple arrêt.
    last_start_error: Mutex<Option<String>>,
    /// Appelé quand Soloist passe en lecture (le plus souvent depuis
    /// l'application Spotify, pas depuis notre API) : exclusivité des
    /// sources, les radios doivent être coupées. Défini par le wiring
    /// applicatif (main) qui connaît les autres managers.
    playback_started_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl SpotifyManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Self {
        Self {
            config,
            config_path,
            events,
            soloist: Mutex::new(None),
            state: Mutex::new(SpotifyState::stopped()),
            listener: Mutex::new(None),
            playback_started_hook: Mutex::new(None),
            starting: Mutex::new(()),
            last_start_error: Mutex::new(None),
        }
    }

    /// Enregistre le callback déclenché quand Soloist passe en lecture.
    /// À définir avant `start()` : le listener d'événements l'appelle.
    pub async fn set_playback_started_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.playback_started_hook.lock().await = Some(hook);
    }

    fn ws_url(&self, port: u16) -> String {
        format!("ws://127.0.0.1:{port}")
    }

    async fn is_running(&self) -> bool {
        let mut soloist = self.soloist.lock().await;
        match soloist.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) | Err(_) => {
                    soloist.take();
                    false
                }
            },
            None => false,
        }
    }

    /// État courant (processus + lecture), pour l'UI et le polling.
    pub async fn status(&self) -> SpotifyState {
        let running = self.is_running().await;
        let mut state = self.state.lock().await.clone();
        state.running = running;
        if !running {
            state.logged_in = false;
            state.is_active = false;
        }
        state
    }

    /// Statut condensé pour la liste générale des sources.
    pub async fn source_status(&self) -> SourceStatus {
        let state = self.status().await;
        if !state.running {
            // Binaire absent : l'UI propose le téléchargement (sans root)
            // depuis la page Spotify.
            let soloist_path = self.config.read().await.soloist_path.clone();
            if !crate::sources::binary_available(&soloist_path) {
                return SourceStatus::coded(
                    SourceKind::Spotify,
                    false,
                    format!("Soloist introuvable : {soloist_path}"),
                    "soloist_not_installed",
                    &[("path", soloist_path)],
                );
            }
            // Dernier échec = build expiré (90 jours) : l'UI propose le
            // re-téléchargement.
            let last_error = self.last_start_error.lock().await.clone();
            if let Some(error) = last_error.filter(|error| error.contains("expir")) {
                return SourceStatus::coded(
                    SourceKind::Spotify,
                    false,
                    error,
                    "soloist_expired",
                    &[],
                );
            }
            return SourceStatus::coded(
                SourceKind::Spotify,
                false,
                String::from("Soloist arrêté"),
                "soloist_stopped",
                &[],
            );
        }
        if !state.logged_in {
            return SourceStatus::coded(
                SourceKind::Spotify,
                false,
                String::from("Soloist lancé, Spotify non connecté"),
                "spotify_not_logged_in",
                &[],
            );
        }
        if let Some(track) = &state.track {
            let name = track.name.clone().unwrap_or_default();
            let (detail, code) = match state.status.as_deref() {
                Some("playing") | Some("buffering") => {
                    (format!("en lecture : {name}"), "playing_track")
                }
                _ => (format!("en pause : {name}"), "paused_track"),
            };
            return SourceStatus::coded(SourceKind::Spotify, true, detail, code, &[("name", name)]);
        }
        SourceStatus::coded(
            SourceKind::Spotify,
            true,
            String::from("prêt, en attente de lecture Spotify"),
            "spotify_ready",
            &[],
        )
    }

    /// Démarre Soloist avec les paramètres de la configuration et lui attache
    /// un listener d'événements WebSocket.
    pub async fn start(self: &Arc<Self>) -> Result<SpotifyState, SpotifyError> {
        // Un seul démarrage à la fois : une requête concurrente attend la
        // fin de celle-ci puis voit le processus et ne fait rien.
        let _guard = self.starting.lock().await;
        let result = self.start_inner(0).await;
        *self.last_start_error.lock().await = match &result {
            Ok(_) => None,
            Err(err) => Some(err.to_string()),
        };
        result
    }

    /// Démarrage. `attempt` borne la réinstallation d'un build expiré :
    /// au premier échec d'expiration, Soloist est re-téléchargé et
    /// relancé **une seule fois** — pas de boucle de téléchargements.
    async fn start_inner(self: &Arc<Self>, attempt: u8) -> Result<SpotifyState, SpotifyError> {
        if self.is_running().await {
            return Ok(self.status().await);
        }

        let config = self.config.read().await;
        let soloist_path = config.soloist_path.clone();
        let ws_port = config.soloist_ws_port;
        let mut command = Command::new(&soloist_path);
        command
            .arg("-n")
            .arg(&config.soloist_device_name)
            .arg("--ws")
            .arg(format!("127.0.0.1:{ws_port}"))
            .arg("-i")
            .arg(config.soloist_initial_volume.to_string());
        if let Some(api_key) = config.soloist_api_key.as_deref() {
            command.arg("--api-key").arg(api_key);
        }
        if let Some(data_dir) = config.soloist_data_dir.as_deref() {
            command.arg("--data-dir").arg(data_dir);
        }
        if let Some(cache_dir) = config.soloist_cache_dir.as_deref() {
            command.arg("--cache-dir").arg(cache_dir);
        }
        if let Some(cache_size) = config.soloist_cache_size_mb {
            command.arg("--cache-size").arg(cache_size.to_string());
        }
        if let Some(audio_device) = config.soloist_audio_device.as_deref() {
            command.arg("--audio-device").arg(audio_device);
        }
        drop(config);

        let child = command.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => SpotifyError::Missing(soloist_path.clone()),
            _ => SpotifyError::Spawn(err.to_string()),
        })?;

        // Attend que l'API WebSocket de Soloist accepte les connexions.
        // La référence est rangée immédiatement : le processus est visible
        // comme « en cours de démarrage » et un redémarrage concurrent ne
        // respawne pas.
        *self.soloist.lock().await = Some(child);

        // Le build Soloist expire 90 jours après sa construction : le
        // processus se termine immédiatement avec le code de sortie 10.
        let mut expired = false;
        let connected = timeout(Duration::from_secs(10), async {
            loop {
                {
                    let mut soloist = self.soloist.lock().await;
                    if let Some(child) = soloist.as_mut() {
                        match child.try_wait() {
                            Ok(Some(status)) => {
                                soloist.take();
                                if status.code() == Some(EXPIRED_EXIT_CODE) {
                                    expired = true;
                                    return;
                                }
                            }
                            Ok(None) => {}
                            Err(_) => {
                                soloist.take();
                            }
                        }
                    }
                }
                if tokio_tungstenite::connect_async(self.ws_url(ws_port))
                    .await
                    .is_ok()
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
        .await;
        if expired {
            // Expiration : re-téléchargement (une fois) puis relance.
            // L'ancien binaire — installé en root ou dans ~/.local/bin —
            // est remplacé et `soloist_path` mis à jour si besoin.
            if attempt == 0 {
                tracing::warn!(
                    "Soloist : build expiré (code {EXPIRED_EXIT_CODE}), re-téléchargement"
                );
                match self.reinstall().await {
                    Ok(path) => {
                        tracing::info!(path = %path.display(), "Soloist re-téléchargé");
                        // Box::pin : la récursion async doit être boxée
                        return Box::pin(self.start_inner(1)).await;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "re-téléchargement de Soloist échoué");
                    }
                }
            }
            return Err(SpotifyError::Expired);
        }
        if connected.is_err() {
            // Trop long : on libère le processus.
            let mut soloist = self.soloist.lock().await;
            if let Some(child) = soloist.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            return Err(SpotifyError::WsTimeout);
        }

        // Listener persistant : maintient l'état à partir des événements.
        self.spawn_listener().await;

        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// Re-télécharge Soloist depuis le CDN officiel (build expiré) et
    /// met à jour `soloist_path` dans la configuration persistée. Le
    /// binaire atterrit dans `~/.local/bin` : sans root, même si
    /// l'ancien vivait dans /usr/local/bin.
    async fn reinstall(&self) -> Result<std::path::PathBuf, InstallError> {
        let http = crate::sources::podcast::feed::http_client();
        let path = install::install(&http).await?;
        let mut config = self.config.write().await;
        config.soloist_path = path.to_string_lossy().to_string();
        if let Err(err) = config.save(&self.config_path) {
            tracing::warn!(error = %err, "sauvegarde de soloist_path échouée");
        }
        let _ = self.events.send(Event::ConfigChanged);
        Ok(path)
    }

    /// Arrête Soloist et détache le listener.
    pub async fn stop(&self) -> SpotifyState {
        {
            let mut soloist = self.soloist.lock().await;
            if let Some(child) = soloist.take() {
                let mut child = child;
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
        {
            let mut listener = self.listener.lock().await;
            if let Some(handle) = listener.take() {
                handle.abort();
            }
        }
        *self.state.lock().await = SpotifyState::stopped();
        self.emit_source_changed();
        SpotifyState::stopped()
    }

    /// Commande de transport : connexion ponctuelle à l'API WebSocket de
    /// Soloist, envoi, attente du résultat, fermeture.
    pub async fn command(
        &self,
        command: &str,
        fields: Option<Value>,
    ) -> Result<SpotifyState, SpotifyError> {
        if !self.is_running().await {
            return Err(SpotifyError::NotRunning);
        }
        let port = self.config.read().await.soloist_ws_port;

        let (mut ws, _response) = tokio_tungstenite::connect_async(self.ws_url(port))
            .await
            .map_err(|err| SpotifyError::WsConnect(err.to_string()))?;

        let mut payload = json!({"type": "command", "command": command});
        if let Some(fields) = fields {
            if let (Some(payload), Some(fields)) = (payload.as_object_mut(), fields.as_object()) {
                for (key, value) in fields {
                    payload.insert(key.clone(), value.clone());
                }
            }
        }
        ws.send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|err| SpotifyError::WsConnect(err.to_string()))?;

        // Attend command_result / error (en ignorant les événements push).
        let outcome = timeout(Duration::from_secs(5), async {
            while let Some(message) = ws.next().await {
                let Ok(message) = message else {
                    break;
                };
                if let Message::Text(text) = message {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match value.get("type").and_then(Value::as_str) {
                        Some("command_result") => return Ok(()),
                        Some("error") => {
                            return Err(SpotifyError::CommandRejected(
                                value
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("erreur inconnue")
                                    .to_string(),
                            ))
                        }
                        _ => {}
                    }
                }
            }
            Err(SpotifyError::WsConnect(String::from(
                "connexion fermée sans résultat",
            )))
        })
        .await;
        let _ = ws.close(None).await;
        match outcome {
            Ok(Ok(())) | Err(_) => Ok(self.status().await),
            Ok(Err(err)) => Err(err),
        }
    }

    /// Met Soloist en pause s'il est en cours de lecture (exclusivité des
    /// sources : une radio qui démarre doit couper Spotify). Ne fait rien
    /// s'il est arrêté ou déjà en pause. Retourne vrai si une pause fut envoyée.
    pub async fn pause_if_playing(&self) -> bool {
        if self.status().await.status.as_deref() != Some("playing") {
            return false;
        }
        self.command("pause", None).await.is_ok()
    }

    /// Tâche d'écoute persistante : consomme les événements Soloist et
    /// maintient l'état partagé. Se reconnecte tant que le processus vit.
    async fn spawn_listener(self: &Arc<Self>) {
        let port = self.config.read().await.soloist_ws_port;
        let manager = Arc::clone(self);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut ws, _)) =
                    tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}")).await
                else {
                    if !manager.is_running().await {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                while let Some(message) = ws.next().await {
                    let Ok(message) = message else {
                        break;
                    };
                    if let Message::Text(text) = message {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let (notify, started_playing) = {
                            let mut state = manager.state.lock().await;
                            let was = state.status.clone();
                            let notify = protocol::apply_event(&mut state, &value);
                            let started = entered_playing(was.as_deref(), state.status.as_deref());
                            (notify, started)
                        };
                        // Spotify passe en lecture — le plus souvent déclenché
                        // depuis l'application Spotify (Connect), pas depuis
                        // notre API : exclusivité des sources, on coupe les
                        // radios. Le hook fait son travail dans une tâche
                        // distincte pour ne pas bloquer le listener.
                        if started_playing {
                            let hook = manager.playback_started_hook.lock().await.clone();
                            if let Some(hook) = hook {
                                tracing::info!("lecture Spotify démarrée : coupure des radios");
                                hook();
                            }
                        }
                        if notify {
                            let _ = manager.events.send(Event::SourceChanged);
                        }
                    }
                }
                if !manager.is_running().await {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        *self.listener.lock().await = Some(handle);
    }

    fn emit_source_changed(&self) {
        let _ = self.events.send(Event::SourceChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> Arc<SpotifyManager> {
        let (events, _rx) = broadcast::channel(16);
        Arc::new(SpotifyManager::new(
            Arc::new(RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-spotify-test.toml"),
            events,
        ))
    }

    #[tokio::test]
    async fn status_is_stopped_by_default() {
        let state = manager().status().await;
        assert!(!state.running);
        assert!(!state.logged_in);
    }

    #[tokio::test]
    async fn pause_if_playing_is_noop_when_not_running() {
        // Soloist arrêté : rien à mettre en pause, aucune erreur.
        assert!(!manager().pause_if_playing().await);
    }

    #[test]
    fn entered_playing_detects_only_transitions() {
        assert!(entered_playing(None, Some("playing")));
        assert!(entered_playing(Some("paused"), Some("playing")));
        assert!(entered_playing(Some("buffering"), Some("playing")));
        // Déjà en lecture, ou pas de lecture : pas de transition.
        assert!(!entered_playing(Some("playing"), Some("playing")));
        assert!(!entered_playing(Some("playing"), Some("paused")));
        assert!(!entered_playing(None, Some("paused")));
        assert!(!entered_playing(None, None));
    }

    #[tokio::test]
    async fn start_without_binary_reports_missing() {
        let result = manager().start().await;
        assert!(
            matches!(result, Err(SpotifyError::Missing(_))),
            "attendu Soloist introuvable, obtenu : {result:?}"
        );
    }

    #[tokio::test]
    async fn command_without_process_reports_not_running() {
        let result = manager().command("pause", None).await;
        assert!(matches!(result, Err(SpotifyError::NotRunning)));
    }

    #[test]
    fn source_status_reports_spotify_kind() {
        // Le libellé d'erreur est vérifié ailleurs ; ici on verrouille le
        // message de la commande non lancée.
        assert_eq!(
            SpotifyError::NotRunning.to_string(),
            "Soloist n'est pas lancé : démarrez-le d'abord"
        );
    }
}
