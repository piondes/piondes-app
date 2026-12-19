//! Source Bluetooth : le Pi comme enceinte A2DP.
//!
//! Prévu : contrôle BlueZ via D-Bus (zbus) — visibilité, pairing, nom de
//! l'appareil. L'audio A2DP est capté par PipeWire/WirePlumber sans code
//! spécifique côté backend.

use super::{SourceKind, SourceStatus};

#[derive(Debug)]
pub struct BluetoothSource;

impl BluetoothSource {
    /// État réel : un appareil connecté et en train de streamer.
    pub fn status(&self) -> SourceStatus {
        SourceStatus {
            kind: SourceKind::Bluetooth,
            available: false,
            detail: Some(String::from("contrôle BlueZ/D-Bus à venir")),
        }
    }
}
