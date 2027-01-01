//! Actions ConnectionManager (U2) : capacités du renderer (audio
//! uniquement, aucun transcodage) et connexions factices standards —
//! les control points les demandent même à un renderer sans flux.

use super::soap::{ActionRequest, SoapError};
use super::UpnpManager;

/// Protocoles acceptés en **sink** (mpv décode) : audio seul, aucun
/// vidéo/image (le renderer est `--no-video`), pas de transcodage.
/// Public pour l'événement initial GENA du service (U3).
pub(crate) const SINK_PROTOCOL_INFO: &str = "http-get:*:audio/mpeg:*,http-get:*:audio/mp3:*,http-get:*:audio/aac:*,http-get:*:audio/mp4:*,http-get:*:audio/x-m4a:*,http-get:*:audio/flac:*,http-get:*:audio/x-flac:*,http-get:*:audio/wav:*,http-get:*:audio/x-wav:*,http-get:*:audio/ogg:*,http-get:*:application/ogg:*,http-get:*:audio/x-ms-wma:*,http-get:*:audio/L16:*,http-get:*:audio/aiff:*,http-get:*:audio/x-aiff:*";

/// Dispatch d'une action ConnectionManager.
pub(crate) async fn dispatch(
    _manager: &UpnpManager,
    request: ActionRequest,
) -> Result<String, SoapError> {
    match request.action.as_str() {
        "GetProtocolInfo" => Ok(format!(
            "<Source></Source><Sink>{SINK_PROTOCOL_INFO}</Sink>"
        )),
        "GetCurrentConnectionIDs" => Ok(String::from("<ConnectionIDs>0</ConnectionIDs>")),
        "GetCurrentConnectionInfo" => Ok(String::from(
            "<RcsID>0</RcsID><AVTransportID>0</AVTransportID><ProtocolInfo></ProtocolInfo><PeerConnectionManager></PeerConnectionManager><PeerConnectionID>-1</PeerConnectionID><Direction>Input</Direction><Status>OK</Status>",
        )),
        other => Err(SoapError::new(
            401,
            format!("action ConnectionManager inconnue « {other} »"),
        )),
    }
}
