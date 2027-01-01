//! WebSocket temps réel : un seul client WS côté front (now-playing, changements
//! d'état), reconnecté automatiquement avec backoff côté front.

use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    extract::State,
    response::Response,
};
use serde::Serialize;
use serde_json::json;

use super::AppState;

/// Événements poussés vers le front. Le premier message envoyé à chaque client
/// est un instantané de l'état (`init`), puis les événements au fil de l'eau.
/// Les noms des variantes (suffixe `Changed`) sont le protocole WebSocket :
/// le front les filtre sous la forme `*_changed`.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    ConfigChanged,
    SourceChanged,
    VolumeChanged,
    DspChanged,
    /// Réveils ou minuterie d'endormissement : programmation modifiée,
    /// réveil déclenché, arrêté ou reporté.
    AlarmChanged,
    /// Podcasts : bibliothèque modifiée (abonnements, épisodes).
    PodcastLibraryChanged,
    /// Podcasts : file de lecture modifiée.
    PodcastQueueChanged,
    /// Podcasts : lecture en cours modifiée (épisode, pause, position).
    PodcastPlaybackChanged,
    /// Podcasts : téléchargements (progression, fin, annulation,
    /// erreur) — le front rafraîchit l'état des téléchargements.
    PodcastDownloadChanged,
    /// Analyseur de spectre : activé ou arrêté. Les frames eux-mêmes
    /// ne passent PAS par ce bus (coalesceur à fenêtre de calme) :
    /// le front les poll (GET /api/dsp/spectrum).
    SpectrumChanged,
}

pub async fn handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    // Instantané initial : le front repart de l'état réel du serveur.
    let snapshot = {
        let config = state.config.read().await.clone();
        json!({
            "type": "init",
            "config": config,
            "sources": crate::sources::all_statuses(
                &state.dab,
                &state.fm,
                &state.spotify,
                &state.bluetooth,
                &state.multiroom,
                &state.radio,
                &state.airplay,
                &state.podcasts,
                &state.cast,
                &state.upnp,
            )
            .await,
        })
    };
    if socket
        .send(Message::Text(snapshot.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let mut events = state.events.subscribe();
    // Coalescence : les sources peuvent émettre en rafale (propriétés D-Bus,
    // logs de processus retentant chaque seconde...). On attend une fenêtre
    // de calme de 150 ms et n'envoie chaque type d'événement qu'une fois —
    // le front resynchronise tout son état de toute façon.
    const QUIET_WINDOW: std::time::Duration = std::time::Duration::from_millis(150);
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "client WebSocket lent, événements perdus");
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        let mut pending = vec![event];
        let quiet = tokio::time::sleep(QUIET_WINDOW);
        tokio::pin!(quiet);
        loop {
            tokio::select! {
                _ = &mut quiet => break,
                next = events.recv() => match next {
                    Ok(event) => {
                        if !pending.contains(&event) {
                            pending.push(event);
                        }
                        quiet.as_mut().reset(tokio::time::Instant::now());
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        flush(&mut socket, &pending).await;
                        return;
                    }
                }
            }
        }
        if !flush(&mut socket, &pending).await {
            return;
        }
    }
}

/// Envoie les événements coalescés (types dédupliqués, ordre préservé).
/// Retourne false si le socket est cassé.
async fn flush(socket: &mut WebSocket, pending: &[Event]) -> bool {
    for event in pending {
        let Ok(payload) = serde_json::to_string(event) else {
            continue;
        };
        if socket.send(Message::Text(payload.into())).await.is_err() {
            return false;
        }
    }
    true
}
