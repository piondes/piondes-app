//! Documentation OpenAPI de l'API REST, générée depuis les annotations
//! `#[utoipa::path]` des handlers — la spec ne peut pas dériver du code.
//! Swagger UI est servi sur `/swagger-ui` (assets embarqués dans le
//! binaire : fonctionne sans accès Internet).

use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "PiOndes",
        version = env!("CARGO_PKG_VERSION"),
        description = "Serveur de la plateforme audio multi-sources du même nom : radio DAB+ \
            (welle-cli), Spotify Connect (Soloist), radio internet, enceinte Bluetooth A2DP, \
            multiroom Snapcast. La documentation couvre l'API REST du port HTTP (8080 par \
            défaut). Les interfaces hors REST : `GET /api/ws` (événements temps réel, \
            WebSocket) et `POST /mcp` (pilotage par assistant IA, JSON-RPC, activable dans \
            les réglages). Le protocole FSAPI/UNDOK est servi sur un port dédié (80)."
    ),
    paths(
        crate::api::health,
        crate::api::get_tools,
        crate::api::get_config,
        crate::api::put_config,
        crate::api::list_sources,
        crate::api::dab::dab_status,
        crate::api::dab::dab_start,
        crate::api::dab::dab_stop,
        crate::api::dab::dab_services,
        crate::api::dab::dab_play,
        crate::api::dab::dab_stop_playback,
        crate::api::dab::dab_scan_status,
        crate::api::dab::dab_scan_start,
        crate::api::dab::dab_scan_cancel,
        crate::api::dab::dab_favorites_list,
        crate::api::dab::dab_favorite_add,
        crate::api::dab::dab_favorite_remove,
        crate::api::radio::radio_status,
        crate::api::radio::radio_stations_list,
        crate::api::radio::radio_import,
        crate::api::radio::radio_remove_station,
        crate::api::radio::radio_toggle_favorite,
        crate::api::radio::radio_play,
        crate::api::radio::radio_stop_playback,
        crate::api::spotify::spotify_status,
        crate::api::spotify::spotify_start,
        crate::api::spotify::spotify_stop,
        crate::api::spotify::spotify_play,
        crate::api::spotify::spotify_pause,
        crate::api::spotify::spotify_next,
        crate::api::spotify::spotify_prev,
        crate::api::spotify::spotify_seek,
        crate::api::spotify::spotify_volume,
        crate::api::spotify::spotify_shuffle,
        crate::api::spotify::spotify_repeat,
        crate::api::spotify::spotify_activate,
        crate::api::bluetooth::bluetooth_status,
        crate::api::bluetooth::bluetooth_settings,
        crate::api::bluetooth::bluetooth_disconnect,
        crate::api::bluetooth::bluetooth_trust,
        crate::api::bluetooth::bluetooth_forget,
        crate::api::multiroom::multiroom_status,
        crate::api::multiroom::multiroom_start,
        crate::api::multiroom::multiroom_stop,
        crate::api::multiroom::multiroom_sharing,
        crate::api::multiroom::multiroom_server_start,
        crate::api::multiroom::multiroom_server_stop,
        crate::api::boot::boot_config_status,
        crate::api::boot::boot_config_apply,
        crate::api::system::poweroff_status,
        crate::api::system::poweroff_request,
        crate::api::system::system_info,
        crate::api::update::update_status,
        crate::api::update::update_download,
        crate::api::update::update_apply,
    ),
    components(schemas(
        crate::api::ToolStatus,
        crate::api::system::PoweroffStatus,
        crate::api::system::SystemInfo,
        crate::api::update::UpdateStatus,
        crate::api::update::UpdateDownload,
        crate::api::update::UpdateApplied,
        crate::boot_config::BootConfigStatus,
        crate::boot_config::BootConfigPatch,
        crate::api::dab::DabStartRequest,
        crate::api::dab::DabPlayRequest,
        crate::api::dab::DabScanStartRequest,
        crate::api::dab::DabFavoriteRequest,
        crate::api::radio::RadioImportRequest,
        crate::api::radio::RadioUrlRequest,
        crate::api::spotify::SpotifyPlayRequest,
        crate::api::spotify::SpotifySeekRequest,
        crate::api::spotify::SpotifyVolumeRequest,
        crate::api::spotify::SpotifyShuffleRequest,
        crate::api::spotify::SpotifyRepeatRequest,
        crate::api::bluetooth::BluetoothSettingsRequest,
        crate::api::bluetooth::BtAddressRequest,
        crate::api::bluetooth::BtTrustRequest,
        crate::api::multiroom::MultiroomSharingRequest,
    )),
    tags(
        (name = "système", description = "Santé, outils, arrêt du Pi"),
        (name = "configuration", description = "Configuration persistée"),
        (name = "sources", description = "État de toutes les sources audio"),
        (name = "dab", description = "Radio DAB+ (welle-cli)"),
        (name = "radio", description = "Radio internet (playlists, favoris, lecture)"),
        (name = "spotify", description = "Spotify Connect (Soloist)"),
        (name = "bluetooth", description = "Enceinte Bluetooth A2DP (BlueZ)"),
        (name = "multiroom", description = "Snapcast : client, serveur local, partage"),
        (name = "boot", description = "Réglages de la carte (config.txt)"),
    )
)]
pub struct ApiDoc;
