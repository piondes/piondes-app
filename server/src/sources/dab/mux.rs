//! Parsing de l'API HTTP de welle-cli (`/mux.json`).
//!
//! Le schéma est volontairement tolérant (champs optionnels) : il évolue avec
//! welle.io et notre backend ne doit pas planter si un champ apparaît/disparaît.
//! Source du schéma : src/welle-cli/jsonconvert.cpp du dépôt welle.io.

use serde::{Deserialize, Serialize};

/// Réponse brute de `/mux.json` (sous-ensemble utile).
#[derive(Debug, Deserialize)]
pub(crate) struct MuxJson {
    #[serde(default)]
    pub(crate) ensemble: Option<EnsembleJson>,
    #[serde(default)]
    pub(crate) services: Vec<ServiceJson>,
    #[serde(default)]
    pub(crate) demodulator: DemodulatorJson,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EnsembleJson {
    #[serde(default)]
    pub(crate) label: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ServiceJson {
    pub(crate) sid: u32,
    #[serde(default)]
    pub(crate) label: Option<LabelJson>,
    #[serde(default)]
    pub(crate) ptystring: Option<String>,
    #[serde(default)]
    pub(crate) dls: Option<DlsJson>,
    /// URL du flux MP3 (ex. `/mp3/4097`) ; absente pour les services de données.
    #[serde(default)]
    pub(crate) url_mp3: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct LabelJson {
    #[serde(default)]
    pub(crate) label: Option<String>,
    #[serde(default)]
    pub(crate) shortlabel: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DlsJson {
    #[serde(default)]
    pub(crate) label: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DemodulatorJson {
    #[serde(default)]
    pub(crate) synced: bool,
    #[serde(default)]
    pub(crate) snr: Option<f32>,
}

/// Service DAB exposé à l'UI (audio uniquement).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DabService {
    pub sid: u32,
    pub label: String,
    pub short_label: Option<String>,
    pub pty: Option<String>,
    /// DLS (texte dynamique) si le service est en cours de décodage.
    pub dls: Option<String>,
}

/// Convertit la réponse brute en DTOs applicatifs, en filtrant les services
/// sans flux audio (TMC, données routières, etc.).
pub(crate) fn to_services(mux: &MuxJson) -> Vec<DabService> {
    mux.services
        .iter()
        .filter(|s| s.url_mp3.is_some())
        .map(|s| DabService {
            sid: s.sid,
            label: s
                .label
                .as_ref()
                .and_then(|l| l.label.clone())
                .unwrap_or_default(),
            short_label: s.label.as_ref().and_then(|l| l.shortlabel.clone()),
            pty: s.ptystring.clone(),
            dls: s.dls.as_ref().and_then(|d| d.label.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "receiver": {"hardware": {"name": "rtl-sdr", "gain": 29.0}, "software": {"name": "welle-cli", "version": "1.0"}},
        "ensemble": {"label": "MF II", "id": 4096, "ecc": 225},
        "services": [
            {
                "sid": 4097,
                "programType": 2,
                "ptystring": "Pop Music",
                "language": 11,
                "languagestring": "French",
                "label": {"label": "FIP", "shortlabel": "FIP", "fig2label": "", "fig2rfu": 0, "fig2charset": "UTF-8"},
                "components": [{"componentnr": 0, "primary": true, "caflag": false, "transportmode": "audio", "label": {}, "subchannel": {"subchid": 5, "bitrate": 112, "cu": 92, "sad": 688, "protection": "1,2", "language": 0, "languagestring": "Unknown"}, "scid": null, "ascty": 63, "dscty": null}],
                "channels": "12A",
                "samplerate": "48000",
                "mode": "aaic",
                "mot": {"time": 0, "lastchange": 0},
                "dls": {"label": "FIP - tout irradie", "time": 1000, "lastchange": 1000},
                "errorcounters": {"frameerrors": 0, "rserrors": 0, "aacerrors": 0, "time": 0},
                "xpaderror": {"haserror": false},
                "url_mp3": "/mp3/4097",
                "audiolevel": {"time": 1000, "left": -18.5, "right": -18.7}
            },
            {
                "sid": 4100,
                "programType": 0,
                "ptystring": "None",
                "label": {"label": "TMC", "shortlabel": "TMC", "fig2label": "", "fig2rfu": 0, "fig2charset": "UTF-8"},
                "components": [],
                "channels": "12A",
                "mot": {"time": 0, "lastchange": 0},
                "dls": {"label": "", "time": 0, "lastchange": 0},
                "url_mp3": null,
                "audiolevel": null
            }
        ],
        "utctime": {"year": 2026, "month": 12, "day": 19, "hour": 10, "minutes": 30, "lto": 0},
        "messages": [],
        "tii": [],
        "cir_peaks": [],
        "demodulator": {"synced": true, "fic": {"numcrcerrors": 0}, "time_last_fct0_frame": 1000, "snr": 21.5, "frequencycorrection": 0.5}
    }"#;

    #[test]
    fn parses_mux_json_sample() {
        let mux: MuxJson = serde_json::from_str(SAMPLE).expect("parsing de l'échantillon");
        assert!(mux.demodulator.synced);
        assert_eq!(mux.demodulator.snr, Some(21.5));
        assert_eq!(
            mux.ensemble.as_ref().unwrap().label.as_deref(),
            Some("MF II")
        );

        let services = to_services(&mux);
        assert_eq!(services.len(), 1, "le service de données doit être filtré");
        assert_eq!(services[0].sid, 4097);
        assert_eq!(services[0].label, "FIP");
        assert_eq!(services[0].dls.as_deref(), Some("FIP - tout irradie"));
        assert_eq!(services[0].pty.as_deref(), Some("Pop Music"));
    }

    #[test]
    fn parses_empty_mux_json() {
        let mux: MuxJson = serde_json::from_str("{}").expect("mux vide accepté");
        assert!(!mux.demodulator.synced);
        assert!(to_services(&mux).is_empty());
    }
}
