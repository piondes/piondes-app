//! Parsing des événements WebSocket de Soloist.
//!
//! Le protocole est documenté ici :
//! https://developer.spotify.com/documentation/soloist/reference/websocket-api
//! L'analyse est volontairement tolérante (navigation par `serde_json::Value`)
//! pour survivre aux évolutions du schéma.

use serde::Serialize;
use serde_json::Value;

/// Morceau en cours de lecture.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct TrackInfo {
    pub uri: String,
    pub name: Option<String>,
    pub album: Option<String>,
    pub artists: Vec<String>,
    pub cover_url: Option<String>,
    pub duration_ms: Option<u64>,
}

/// État de la source Spotify, maintenu par le listener et exposé à l'UI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SpotifyState {
    /// Le processus Soloist est-il lancé ?
    pub running: bool,
    /// Soloist a-t-il une session Spotify Connect authentifiée ?
    pub logged_in: bool,
    /// Soloist est-il l'appareil Spotify Connect actif ?
    pub is_active: bool,
    /// Nom de l'appareil Spotify Connect.
    pub device_name: Option<String>,
    /// Statut de lecture : idle, playing, paused, buffering.
    pub status: Option<String>,
    pub track: Option<TrackInfo>,
    /// Nom du contexte (playlist, album...).
    pub context_name: Option<String>,
    pub position_ms: Option<u64>,
    /// Horodatage Unix (ms) de l'ancre de position : permet d'interpoler côté front.
    pub position_timestamp_ms: Option<u64>,
    /// Multiplicateur de vitesse (0.0 = position figée).
    pub position_speed: Option<f32>,
    /// Volume Soloist (0-100), distinct du volume global PipeWire.
    pub volume: Option<u8>,
    pub shuffle: Option<bool>,
    /// off, context ou track.
    pub repeat: Option<String>,
}

impl SpotifyState {
    pub fn stopped() -> Self {
        Self {
            running: false,
            logged_in: false,
            is_active: false,
            device_name: None,
            status: None,
            track: None,
            context_name: None,
            position_ms: None,
            position_timestamp_ms: None,
            position_speed: None,
            volume: None,
            shuffle: None,
            repeat: None,
        }
    }
}

/// Extrait le nom d'une entité Soloist (enveloppe commune uri/decorations).
fn entity_name(entity: &Value) -> Option<String> {
    entity
        .get("decorations")
        .and_then(|d| d.get("identity"))
        .and_then(|i| i.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Convertit une entité Soloist (morceau, épisode...) en `TrackInfo`.
fn track_from_entity(entity: &Value) -> TrackInfo {
    let uri = entity
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let decorations = entity.get("decorations");
    let album = decorations
        .and_then(|d| d.get("parent"))
        .and_then(|p| p.get("entity"))
        .and_then(entity_name);
    let artists = decorations
        .and_then(|d| d.get("creators"))
        .and_then(Value::as_array)
        .map(|creators| {
            creators
                .iter()
                .filter_map(|creator| {
                    creator
                        .get("entity")
                        .or(Some(creator))
                        .and_then(entity_name)
                })
                .collect()
        })
        .unwrap_or_default();
    let cover_url = decorations
        .and_then(|d| d.get("visual_identity"))
        .and_then(|v| v.get("cover"))
        .and_then(Value::as_array)
        .and_then(|covers| covers.first())
        .and_then(|cover| cover.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let duration_ms = decorations
        .and_then(|d| d.get("playback"))
        .and_then(|p| p.get("duration_ms"))
        .and_then(Value::as_u64);
    TrackInfo {
        uri,
        name: entity_name(entity),
        album,
        artists,
        cover_url,
        duration_ms,
    }
}

/// Applique un message WebSocket Soloist à l'état maintenu.
/// Renvoie true si le changement mérite d'être poussé aux clients (changement
/// de morceau ou de statut), false pour les mises à jour fines (position...).
pub(crate) fn apply_event(state: &mut SpotifyState, message: &Value) -> bool {
    let Some(kind) = message.get("type").and_then(Value::as_str) else {
        return false;
    };
    match kind {
        "auth_state" => {
            state.logged_in = message
                .get("logged_in")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            state.is_active = message
                .get("is_active")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            state.device_name = message
                .get("device_name")
                .and_then(Value::as_str)
                .map(str::to_string);
            true
        }
        "playback_state" => {
            state.status = message
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string);
            state.track = message.get("item").map(track_from_entity);
            state.context_name = message.get("context").and_then(entity_name);
            if let Some(position) = message.get("position") {
                state.position_ms = position.get("position_ms").and_then(Value::as_u64);
                state.position_timestamp_ms = position.get("timestamp_ms").and_then(Value::as_u64);
                state.position_speed = position
                    .get("speed")
                    .and_then(Value::as_f64)
                    .map(|speed| speed as f32);
            }
            state.volume = message
                .get("volume")
                .and_then(Value::as_u64)
                .and_then(|v| u8::try_from(v).ok());
            state.is_active = message
                .get("is_active")
                .and_then(Value::as_bool)
                .unwrap_or(state.is_active);
            if let Some(options) = message.get("options") {
                state.shuffle = options.get("shuffle").and_then(Value::as_bool);
                state.repeat = options
                    .get("repeat")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            true
        }
        "track_changed" => {
            state.track = message.get("item").map(track_from_entity);
            true
        }
        "playback_changed" => {
            state.status = message
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string);
            true
        }
        "volume_changed" => {
            state.volume = message
                .get("volume")
                .and_then(Value::as_u64)
                .and_then(|v| u8::try_from(v).ok());
            true
        }
        "device_changed" => {
            state.is_active = message
                .get("is_active")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            state.device_name = message
                .get("device_name")
                .and_then(Value::as_str)
                .map(str::to_string);
            true
        }
        "context_changed" => {
            state.context_name = message.get("context").and_then(entity_name);
            true
        }
        "options_changed" => {
            if let Some(options) = message.get("options") {
                state.shuffle = options.get("shuffle").and_then(Value::as_bool);
                state.repeat = options
                    .get("repeat")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            true
        }
        "position_sync" => {
            if let Some(position) = message.get("position") {
                state.position_ms = position.get("position_ms").and_then(Value::as_u64);
                state.position_timestamp_ms = position.get("timestamp_ms").and_then(Value::as_u64);
                state.position_speed = position
                    .get("speed")
                    .and_then(Value::as_f64)
                    .map(|speed| speed as f32);
            }
            false
        }
        // queue_changed, command_result, error : pas de changement d'état.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn applies_auth_state() {
        let mut state = SpotifyState::stopped();
        let event = json!({"type": "auth_state", "logged_in": true, "is_active": false, "device_name": "PiOndes"});
        assert!(apply_event(&mut state, &event));
        assert!(state.logged_in);
        assert!(!state.is_active);
        assert_eq!(state.device_name.as_deref(), Some("PiOndes"));
    }

    #[test]
    fn applies_full_playback_state() {
        let mut state = SpotifyState::stopped();
        let event = json!({
            "type": "playback_state",
            "status": "playing",
            "item": {
                "uri": "spotify:track:2JRo0gjbX4GrCqBYdRohoo",
                "entity_type": "track",
                "decorations": {
                    "identity": {"name": "My Song"},
                    "playback": {"duration_ms": 210000, "content_ratings": []},
                    "visual_identity": {"cover": [{"url": "https://i.scdn.co/image/x", "size": "large"}]},
                    "parent": {"entity": {"uri": "spotify:album:4aawyAB9vmqN3uQ7FjRGTy", "entity_type": "album", "decorations": {"identity": {"name": "Album Name"}}}},
                    "creators": [{"entity": {"uri": "spotify:artist:1", "entity_type": "artist", "decorations": {"identity": {"name": "Artist One"}}}}]
                }
            },
            "context": {"uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", "entity_type": "playlist", "decorations": {"identity": {"name": "Today's Top Hits"}}},
            "position": {"position_ms": 45000, "timestamp_ms": 1747654321000u64, "speed": 1.0},
            "volume": 65,
            "is_active": true,
            "options": {"shuffle": false, "repeat": "off", "playback_speed": 1.0, "modes": {}}
        });
        assert!(apply_event(&mut state, &event));
        assert_eq!(state.status.as_deref(), Some("playing"));
        let track = state.track.as_ref().expect("morceau présent");
        assert_eq!(track.name.as_deref(), Some("My Song"));
        assert_eq!(track.album.as_deref(), Some("Album Name"));
        assert_eq!(track.artists, vec![String::from("Artist One")]);
        assert_eq!(
            track.cover_url.as_deref(),
            Some("https://i.scdn.co/image/x")
        );
        assert_eq!(track.duration_ms, Some(210000));
        assert_eq!(state.context_name.as_deref(), Some("Today's Top Hits"));
        assert_eq!(state.position_ms, Some(45000));
        assert_eq!(state.volume, Some(65));
        assert_eq!(state.repeat.as_deref(), Some("off"));
    }

    #[test]
    fn applies_granular_updates() {
        let mut state = SpotifyState::stopped();
        assert!(apply_event(
            &mut state,
            &json!({"type": "playback_changed", "status": "paused"})
        ));
        assert_eq!(state.status.as_deref(), Some("paused"));

        assert!(apply_event(
            &mut state,
            &json!({"type": "volume_changed", "volume": 42})
        ));
        assert_eq!(state.volume, Some(42));

        assert!(
            !apply_event(
                &mut state,
                &json!({"type": "position_sync", "position": {"position_ms": 45001, "timestamp_ms": 1747654322000u64, "speed": 1.0}})
            ),
            "position_sync est une mise à jour fine"
        );
        assert_eq!(state.position_ms, Some(45001));
    }

    #[test]
    fn ignores_unknown_events() {
        let mut state = SpotifyState::stopped();
        assert!(!apply_event(
            &mut state,
            &json!({"type": "queue_changed", "previous": [], "upcoming": []})
        ));
        assert!(!apply_event(
            &mut state,
            &json!({"type": "command_result", "command": "pause"})
        ));
        assert!(!apply_event(&mut state, &json!({"unrelated": true})));
    }
}
