//! Source DAB+ : orchestration de `welle-cli` (welle.io).
//!
//! Prévu : subprocess welle-cli pilotant le dongle RTL-SDR, scan et
//! métadonnées via son API HTTP locale (`/mux.json` : services, DLS, SNR),
//! lecture audio via ALSA (`pipewire-alsa`) ou flux FLAC/MP3 de son serveur
//! HTTP embarqué.

use super::{SourceKind, SourceStatus};

#[derive(Debug)]
pub struct DabSource;

impl DabSource {
    /// État réel : dongle RTL-SDR présent et welle-cli exécutable.
    pub fn status(&self) -> SourceStatus {
        SourceStatus {
            kind: SourceKind::Dab,
            available: false,
            detail: Some(String::from("orchestration de welle-cli à venir")),
        }
    }
}
