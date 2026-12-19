//! Sources audio du système et abstraction « source » extensible.
//!
//! Chaque source (DAB+, Spotify, Bluetooth, multiroom) vit dans son module.
//! Une future source (webradio IP, fichiers) s'ajoute ici sans toucher au reste.

pub mod bluetooth;
pub mod dab;
pub mod snapcast;
pub mod spotify;

use serde::{Deserialize, Serialize};

/// Source « logique » active dans l'UI. Une seule à la fois.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    Dab,
    Spotify,
    Bluetooth,
    Multiroom,
}

impl SourceKind {}

/// État d'une source, exposé par l'API pour l'UI.
///
/// `available` doit refléter l'état réel du système (processus lancé, matériel
/// présent, serveur distant joignable), jamais seulement l'état interne.
#[derive(Debug, Clone, Serialize)]
pub struct SourceStatus {
    pub kind: SourceKind,
    pub available: bool,
    pub detail: Option<String>,
}

/// Statuts de toutes les sources, dans l'ordre d'affichage de l'UI.
pub fn all_statuses() -> Vec<SourceStatus> {
    vec![
        dab::DabSource.status(),
        spotify::SpotifySource.status(),
        bluetooth::BluetoothSource.status(),
        snapcast::SnapcastSource.status(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_kind_serializes_as_kebab_ids() {
        assert_eq!(serde_json::to_string(&SourceKind::Dab).unwrap(), "\"dab\"");
        assert_eq!(
            serde_json::to_string(&SourceKind::Bluetooth).unwrap(),
            "\"bluetooth\""
        );
    }

    #[test]
    fn source_kind_round_trip() {
        let kinds = [
            SourceKind::Dab,
            SourceKind::Spotify,
            SourceKind::Bluetooth,
            SourceKind::Multiroom,
        ];
        for kind in kinds {
            let json = serde_json::to_string(&kind).expect("sérialisation");
            let back: SourceKind = serde_json::from_str(&json).expect("désérialisation");
            assert_eq!(kind, back);
        }
    }

    #[test]
    fn all_statuses_covers_every_kind() {
        let statuses = all_statuses();
        let kinds = [
            SourceKind::Dab,
            SourceKind::Spotify,
            SourceKind::Bluetooth,
            SourceKind::Multiroom,
        ];
        assert_eq!(statuses.len(), kinds.len());
        for (status, kind) in statuses.iter().zip(kinds) {
            assert_eq!(status.kind, kind);
        }
    }
}
