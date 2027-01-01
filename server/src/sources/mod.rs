//! Sources audio du système et abstraction « source » extensible.
//!
//! Chaque source (DAB+, Spotify, Bluetooth, multiroom) vit dans son module.
//! Une future source (webradio IP, fichiers) s'ajoute ici sans toucher au reste.

pub mod airplay;
pub mod bluetooth;
pub mod cast;
pub mod coordinator;
pub mod dab;
pub mod fm;
pub mod mpv_ipc;
pub mod podcast;
pub mod radio;
pub mod snapcast;
pub mod spotify;
pub mod upnp;

use serde::{Deserialize, Serialize};

use airplay::AirplayManager;
use bluetooth::BluetoothManager;
use cast::CastManager;
use dab::DabManager;
use fm::FmManager;
use radio::RadioManager;
use snapcast::MultiroomManager;
use spotify::SpotifyManager;
use upnp::UpnpManager;

/// Le binaire existe-t-il et est-il exécutable ?
///
/// Chemin avec séparateur (absolu ou relatif) : vérification directe.
/// Nom nu (ex. « welle-cli ») : recherche dans les répertoires du PATH.
/// Sert à marquer une source « disponible » dès que son outil est
/// installé, même arrêtée, et à guider le réglage des chemins.
pub fn binary_available(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let program = program.trim();
    let executable = |path: &std::path::Path| {
        path.is_file()
            && std::fs::metadata(path)
                .map(|meta| meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    };
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        return executable(std::path::Path::new(program));
    }
    std::env::var("PATH")
        .map(|paths| {
            paths
                .split(':')
                .any(|dir| executable(&std::path::Path::new(dir).join(program)))
        })
        .unwrap_or(false)
}

/// Source « logique » active dans l'UI. Une seule à la fois.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    Dab,
    Fm,
    Spotify,
    Bluetooth,
    Multiroom,
    Radio,
    Airplay,
    Podcast,
    Cast,
    Upnp,
}

impl SourceKind {}

/// État d'une source, exposé par l'API pour l'UI.
///
/// `available` doit refléter l'état réel du système (processus lancé, matériel
/// présent, serveur distant joignable), jamais seulement l'état interne.
///
/// `detail` reste en français côté serveur ; pour l'internationalisation de
/// l'UI, `code` identifie l'état de façon stable (clé i18n `source.<code>`)
/// avec ses `params` — le front traduit via son catalogue.
#[derive(Debug, Clone, Serialize)]
pub struct SourceStatus {
    pub kind: SourceKind,
    pub available: bool,
    pub detail: Option<String>,
    /// Code d'état stable pour l'i18n du front (ex. « playing_station »).
    pub code: Option<&'static str>,
    /// Paramètres du code d'état (ex. label, host), déjà formatés en texte.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<std::collections::BTreeMap<String, String>>,
    /// Phase vue par le coordinateur des sources (stopped, starting,
    /// playing, paused, stopping, error) — l'orchestration, pas le détail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<&'static str>,
}

impl SourceStatus {
    /// Statut avec code d'état i18n et ses paramètres.
    pub fn coded(
        kind: SourceKind,
        available: bool,
        detail: String,
        code: &'static str,
        params: &[(&'static str, String)],
    ) -> Self {
        Self {
            kind,
            available,
            detail: Some(detail),
            code: Some(code),
            params: Some(
                params
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.clone()))
                    .collect(),
            ),
            phase: None,
        }
    }
}

/// Statuts de toutes les sources, dans l'ordre d'affichage de l'UI.
#[allow(clippy::too_many_arguments)]
pub async fn all_statuses(
    dab: &DabManager,
    fm: &FmManager,
    spotify: &SpotifyManager,
    bluetooth: &BluetoothManager,
    multiroom: &MultiroomManager,
    radio: &RadioManager,
    airplay: &AirplayManager,
    podcasts: &podcast::PodcastManager,
    cast: &CastManager,
    upnp: &UpnpManager,
) -> Vec<SourceStatus> {
    vec![
        dab.source_status().await,
        fm.source_status().await,
        spotify.source_status().await,
        bluetooth.source_status().await,
        multiroom.source_status().await,
        radio.source_status().await,
        airplay.source_status().await,
        podcasts.source_status().await,
        cast.source_status().await,
        upnp.source_status().await,
    ]
}

/// Faux lecteur UPnP (tests d'énumération des sources, sans mpv).
#[cfg(test)]
pub(crate) use upnp::tests::FakePlayer as FakeUpnpPlayer;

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
            SourceKind::Fm,
            SourceKind::Spotify,
            SourceKind::Bluetooth,
            SourceKind::Multiroom,
            SourceKind::Radio,
            SourceKind::Airplay,
            SourceKind::Podcast,
            SourceKind::Cast,
            SourceKind::Upnp,
        ];
        for kind in kinds {
            let json = serde_json::to_string(&kind).expect("sérialisation");
            let back: SourceKind = serde_json::from_str(&json).expect("désérialisation");
            assert_eq!(kind, back);
        }
    }

    #[tokio::test]
    async fn all_statuses_covers_every_kind() {
        let kinds = [
            SourceKind::Dab,
            SourceKind::Fm,
            SourceKind::Spotify,
            SourceKind::Bluetooth,
            SourceKind::Multiroom,
            SourceKind::Radio,
            SourceKind::Airplay,
            SourceKind::Podcast,
            SourceKind::Cast,
            SourceKind::Upnp,
        ];
        let (events, _rx) = tokio::sync::broadcast::channel(16);
        let dab = DabManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-sources-test.toml"),
            events.clone(),
        );
        let fm = FmManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-fm-sources-test.toml"),
            events.clone(),
        );
        let spotify = SpotifyManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-spotify-sources-test.toml"),
            events.clone(),
        );
        let radio = RadioManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-radio-sources-test.toml"),
            events.clone(),
        );
        let bluetooth = BluetoothManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-bluetooth-sources-test.toml"),
            events.clone(),
        );
        let multiroom = MultiroomManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-multiroom-sources-test.toml"),
            events.clone(),
        );
        let airplay = AirplayManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::api::tests::test_config())),
            std::env::temp_dir().join("piondes-airplay-sources-test.toml"),
            events.clone(),
        );
        let podcasts = podcast::PodcastManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-podcast-sources-test.toml"),
            events.clone(),
        );
        let cast = CastManager::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-cast-sources-test.toml"),
            events.clone(),
        );
        let upnp = UpnpManager::with_player(
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            std::env::temp_dir().join("piondes-upnp-sources-test.toml"),
            events.clone(),
            crate::ssdp::spawn(),
            Box::new(FakeUpnpPlayer::default()),
        );
        let statuses = all_statuses(
            &dab, &fm, &spotify, &bluetooth, &multiroom, &radio, &airplay, &podcasts, &cast, &upnp,
        )
        .await;
        assert_eq!(statuses.len(), kinds.len());
        for (status, kind) in statuses.iter().zip(kinds) {
            assert_eq!(status.kind, kind);
        }
    }
}
