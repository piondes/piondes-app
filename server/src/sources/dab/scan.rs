//! Scan des canaux DAB+ : parcours de la bande III, progression, annulation.

use serde::{Deserialize, Serialize};

/// Canaux DAB bande III (5A–13F), dans l'ordre des fréquences.
pub const SCAN_CHANNELS: [&str; 38] = [
    "5A", "5B", "5C", "5D", "6A", "6B", "6C", "6D", "7A", "7B", "7C", "7D", "8A", "8B", "8C", "8D",
    "9A", "9B", "9C", "9D", "10A", "10B", "10C", "10D", "11A", "11B", "11C", "11D", "12A", "12B",
    "12C", "12D", "13A", "13B", "13C", "13D", "13E", "13F",
];

/// Service trouvé pendant le scan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScanHit {
    /// Canal DAB sur lequel le service a été trouvé (ex. « 12A »).
    pub channel: String,
    /// Identifiant hexadécimal du service (ex. « 0x1002 »).
    pub sid: String,
    pub label: String,
    pub pty: Option<String>,
}

/// Phase d'un scan.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScanPhase {
    /// Aucun scan n'a encore été lancé depuis le démarrage.
    Idle,
    Running,
    Done,
    Cancelled,
}

/// État d'un scan, exposé à l'UI.
#[derive(Debug, Clone, Serialize)]
pub struct ScanStatus {
    pub phase: ScanPhase,
    /// Canal en cours d'analyse pendant l'exécution.
    pub current_channel: Option<String>,
    /// Nombre de canaux déjà analysés.
    pub channels_done: usize,
    /// Nombre total de canaux à analyser.
    pub channels_total: usize,
    /// Services trouvés (tous canaux confondus).
    pub hits: Vec<ScanHit>,
    pub error: Option<String>,
}

impl ScanStatus {
    pub fn idle() -> Self {
        Self {
            phase: ScanPhase::Idle,
            current_channel: None,
            channels_done: 0,
            channels_total: 0,
            hits: Vec::new(),
            error: None,
        }
    }
}

/// Dernier scan persisté dans la configuration (survit aux redémarrages).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DabScanResult {
    pub channels_done: usize,
    pub channels_total: usize,
    pub hits: Vec<ScanHit>,
}

/// État interne du scan (verrouillé par le manager).
pub(crate) struct ScanState {
    pub status: ScanStatus,
    pub cancel: bool,
}

impl ScanState {
    pub fn idle() -> Self {
        Self {
            status: ScanStatus::idle(),
            cancel: false,
        }
    }
}
