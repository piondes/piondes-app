//! Source Spotify : Soloist, le client headless officiel de Spotify.
//!
//! Prévu : proxy WebSocket vers l'API locale de Soloist (contrôle de lecture,
//! événements temps réel, file d'attente). Le binaire Soloist n'est pas
//! redistribuable : il est téléchargé à l'installation (cf. `install/`).
//! L'audio sort via PipeWire, rien à gérer de notre côté.

use super::{SourceKind, SourceStatus};

#[derive(Debug)]
pub struct SpotifySource;

impl SpotifySource {
    /// État réel : Soloist lancé et API WebSocket joignable.
    pub fn status(&self) -> SourceStatus {
        SourceStatus {
            kind: SourceKind::Spotify,
            available: false,
            detail: Some(String::from("proxy WebSocket Soloist à venir")),
        }
    }
}
