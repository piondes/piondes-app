//! Multiroom Snapcast.
//!
//! Prévu :
//! - mode « client » : gestion de snapclient (génération de config, restart)
//!   pour rejoindre un snapserver distant ;
//! - mode « partage » : le monitor du sink virtuel PipeWire est poussé (PCM
//!   sur TCP) vers la source TCP du snapserver distant ;
//! - pilotage du snapserver via son protocole JSON-RPC (port 1705).

use super::{SourceKind, SourceStatus};

#[derive(Debug)]
pub struct SnapcastSource;

impl SnapcastSource {
    /// État réel : snapclient connecté, snapserver joignable.
    pub fn status(&self) -> SourceStatus {
        SourceStatus {
            kind: SourceKind::Multiroom,
            available: false,
            detail: Some(String::from("gestion snapclient/snapserver à venir")),
        }
    }
}
