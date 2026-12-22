//! Serveur MCP (Model Context Protocol) intégré : un assistant IA (Claude,
//! etc.) pilote piondes comme un outil — lecture en cours, volume, source
//! active, radios, Snapcast.
//!
//! Transport « streamable HTTP » du protocole (POST /mcp, JSON-RPC 2.0)
//! dans sa forme la plus simple : réponse JSON directe à chaque requête,
//! 202 aux notifications, pas de flux SSE ni de session. Compatible avec
//! les clients MCP qui négocient `initialize` puis `tools/list`/`tools/call`.
//!
//! Désactivé par défaut : activé dans Réglages (persisté en configuration,
//! `mcp_enabled`) — sinon le point d'accès répond 404.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::AppState;
use crate::sources::SourceKind;

/// Version du protocole MCP annoncée à l'initialisation.
const PROTOCOL_VERSION: &str = "2025-06-18";

pub fn routes() -> Router<AppState> {
    Router::new().route("/mcp", post(mcp_post).get(mcp_get))
}

/// Pas de flux SSE serveur : le transport reste le POST JSON-RPC.
async fn mcp_get(State(state): State<AppState>) -> Response {
    if !state.config.read().await.mcp_enabled {
        return not_enabled();
    }
    (StatusCode::METHOD_NOT_ALLOWED, "flux SSE non supporté").into_response()
}

async fn mcp_post(State(state): State<AppState>, body: Bytes) -> Response {
    if !state.config.read().await.mcp_enabled {
        return not_enabled();
    }
    // Les lots (batch) ont été retirés du protocole : message unique.
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(err) => return rpc_error(Value::Null, -32700, &format!("JSON invalide : {err}")),
    };
    if !message.is_object() {
        return rpc_error(Value::Null, -32600, "le message doit être un objet JSON");
    }
    // Notification (sans id) : accusé de réception silencieux.
    let Some(id) = message.get("id").cloned() else {
        return (StatusCode::ACCEPTED, "").into_response();
    };
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": {
                "name": "piondes",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions":
                "Pilote la plateforme audio PiOndes : lecture en cours, volume, \
                 sources (DAB+, Spotify, radio internet, Bluetooth, multiroom), \
                 sélection de radios et serveur Snapcast.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools_descriptions() })),
        "tools/call" => {
            match call_tool(&state, &params).await {
                Ok(result) => Ok(json!({
                    "content": [{ "type": "text", "text": result.to_string() }],
                    "isError": false,
                })),
                // Erreur d'exécution : l'appel est valide, c'est l'outil
                // qui échoue — MCP exige un résultat `isError`, pas une
                // erreur JSON-RPC.
                Err((-32000, message)) => Ok(json!({
                    "content": [{ "type": "text", "text": message }],
                    "isError": true,
                })),
                // Erreur de requête (outil inconnu, arguments invalides).
                Err((code, message)) => Err(rpc_error_payload(code, &message)),
            }
        }
        _ => Err(rpc_error_payload(
            -32601,
            &format!("méthode inconnue : {method}"),
        )),
    };
    match result {
        Ok(result) => rpc_success(id, result),
        Err(error) => rpc_error(id, error.0, &error.1),
    }
}

fn not_enabled() -> Response {
    (StatusCode::NOT_FOUND, "serveur MCP désactivé (Réglages)").into_response()
}

/// Réponse JSON-RPC de succès, en `application/json` (le client MCP a
/// annoncé `Accept: application/json, text/event-stream`).
fn rpc_success(id: Value, result: Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
    )
        .into_response()
}

/// Réponse JSON-RPC d'erreur.
fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        })),
    )
        .into_response()
}

fn rpc_error_payload(code: i64, message: &str) -> (i64, String) {
    (code, message.to_string())
}

/// Description des outils exposés (schémas d'entrée JSON Schema).
fn tools_descriptions() -> Value {
    json!([
        {
            "name": "get_device_info",
            "description":
                "Identité de cette instance piondes : nom du Pi (nom d'hôte) et \
                 emplacement dans la maison (ex. « Cuisine »), pour cibler la \
                 bonne pièce (« augmente le volume dans la cuisine »).",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "get_playback_status",
            "description":
                "État audio de piondes : source active, volume, morceau ou station \
                 en cours de lecture, favoris DAB+ et services du dernier scan. \
                 Pour toutes les stations radio internet, utiliser \
                 list_internet_radio_stations.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "list_internet_radio_stations",
            "description":
                "Toutes les stations radio internet configurées dans piondes \
                 (nom + URL), pour en jouer une ensuite avec \
                 play_internet_radio.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "set_volume",
            "description": "Règle le volume global (0-100).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "volume": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 100,
                        "description": "Nouveau volume en pourcentage",
                    },
                },
                "required": ["volume"],
            },
        },
        {
            "name": "select_source",
            "description":
                "Sélectionne la source audio active : \"dab\", \"spotify\", \
                 \"radio\" (radio internet), \"bluetooth\" ou \"multiroom\".",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {
                        "type": "string",
                        "enum": ["dab", "spotify", "radio", "bluetooth", "multiroom"],
                    },
                },
                "required": ["source"],
            },
        },
        {
            "name": "play_dab_station",
            "description":
                "Joue une radio DAB+ : par nom (favori ou service du dernier \
                 scan, insensible à la casse) ou par canal + sid (ex. 12A, 0x1002).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "station": { "type": "string", "description": "Nom de la station" },
                    "channel": { "type": "string", "description": "Canal DAB (ex. \"12A\")" },
                    "sid": { "type": "string", "description": "Identifiant du service (ex. \"0x1002\")" },
                },
            },
        },
        {
            "name": "play_internet_radio",
            "description":
                "Joue une radio internet : par nom de station (celles de \
                 piondes, insensible à la casse) ou par URL directe du flux.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "station": { "type": "string", "description": "Nom de la station" },
                    "url": { "type": "string", "description": "URL du flux audio" },
                },
            },
        },
        {
            "name": "next_track",
            "description":
                "Passe à la chanson suivante (Spotify ; sans effet sur les \
                 autres sources).",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "snapcast_server",
            "description":
                "Démarre ou arrête le snapserver local du multiroom.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean", "description": "true = démarre, false = arrête" },
                },
                "required": ["enabled"],
            },
        },
        {
            "name": "snapcast_sharing",
            "description":
                "Active ou désactive le mode « partage » : le son des sources \
                 locales du Pi est routé vers le snapserver pour toutes les pièces.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean", "description": "true = partage, false = arrêt" },
                },
                "required": ["enabled"],
            },
        },
    ])
}

/// Exécution d'un appel d'outil : Ok(payload) renvoyé en contenu texte,
/// Err(message) en résultat d'erreur.
async fn call_tool(state: &AppState, params: &Value) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| rpc_error_payload(-32602, "outil manquant"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    match name {
        "get_device_info" => {
            let config = state.config.read().await;
            Ok(json!({
                "name": crate::fsapi::hostname(),
                "location": config.device_location,
            }))
        }
        "get_playback_status" => playback_status(state).await,
        "list_internet_radio_stations" => {
            let config = state.config.read().await;
            Ok(json!({ "stations": config.radio_stations }))
        }
        "set_volume" => {
            let volume = args
                .get("volume")
                .and_then(Value::as_i64)
                .ok_or_else(|| rpc_error_payload(-32602, "volume (0-100) requis"))?;
            if !(0..=100).contains(&volume) {
                return Err(tool_error(String::from("volume hors bornes (0-100)")));
            }
            set_volume(state, volume as u8).await.map_err(tool_error)?;
            playback_status(state).await
        }
        "select_source" => select_source(state, &args).await,
        "play_dab_station" => play_dab(state, &args).await,
        "play_internet_radio" => play_radio(state, &args).await,
        "next_track" => {
            let status = state
                .spotify
                .command("skip_next", None)
                .await
                .map_err(|err| tool_error(err.to_string()))?;
            Ok(json!({
                "action": "next_track",
                "spotify": status,
            }))
        }
        "snapcast_server" => {
            let enabled = args
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| rpc_error_payload(-32602, "enabled (booléen) requis"))?;
            let status = if enabled {
                state.multiroom.start_server().await
            } else {
                Ok(state.multiroom.stop_server().await)
            };
            status
                .map(|status| json!({ "snapserver_started": enabled, "multiroom": status }))
                .map_err(|err| tool_error(err.to_string()))
        }
        "snapcast_sharing" => {
            let enabled = args
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| rpc_error_payload(-32602, "enabled (booléen) requis"))?;
            state
                .multiroom
                .set_sharing(enabled)
                .await
                .map(|status| json!({ "sharing": enabled, "multiroom": status }))
                .map_err(|err| tool_error(err.to_string()))
        }
        other => Err(rpc_error_payload(
            -32602,
            &format!("outil inconnu : {other}"),
        )),
    }
}

/// Erreur d'outil : renvoyée en `isError: true` (pas une erreur JSON-RPC —
/// c'est l'exécution qui a échoué, pas l'appel).
fn tool_error(message: String) -> (i64, String) {
    (-32000, message)
}

async fn playback_status(state: &AppState) -> Result<Value, (i64, String)> {
    let config = state.config.read().await;
    let now_playing = match config.active_source {
        SourceKind::Spotify => serde_json::to_value(state.spotify.status().await),
        SourceKind::Dab => serde_json::to_value(state.dab.status().await),
        SourceKind::Radio => serde_json::to_value(state.radio.status().await),
        SourceKind::Bluetooth => serde_json::to_value(state.bluetooth.status().await),
        SourceKind::Multiroom => serde_json::to_value(state.multiroom.status().await),
        SourceKind::Airplay => serde_json::to_value(state.airplay.status().await),
    }
    .map_err(|err| tool_error(err.to_string()))?;
    Ok(json!({
        "device": {
            "name": crate::fsapi::hostname(),
            "location": config.device_location,
        },
        "active_source": config.active_source,
        "volume": config.volume,
        "now_playing": now_playing,
        "dab_favorites": config.dab_favorites,
        "dab_scan_hits": config
            .dab_last_scan
            .as_ref()
            .map(|scan| scan.hits.clone())
            .unwrap_or_default(),
        "internet_radio_favorites": config
            .radio_stations
            .iter()
            .filter(|station| station.favorite)
            .cloned()
            .collect::<Vec<_>>(),
        "internet_radio_stations_count": config.radio_stations.len(),
    }))
}

async fn set_volume(state: &AppState, volume: u8) -> Result<(), String> {
    {
        let mut config = state.config.write().await;
        config.volume = volume;
        config
            .save(&state.config_path)
            .map_err(|err| err.to_string())?;
    }
    // Même tolérance que l'API REST : sans pactl, la config reste sauvegardée.
    // Cible = DAC (le multiroom résout le sink matériel en mode partage).
    let sink = state.multiroom.output_sink().await;
    if let Err(err) = crate::audio::set_global_volume(volume, sink.as_deref()).await {
        tracing::warn!(error = %err, "MCP : volume non appliqué à PipeWire");
    }
    let _ = state.events.send(super::ws::Event::ConfigChanged);
    let _ = state.events.send(super::ws::Event::VolumeChanged);
    Ok(())
}

async fn select_source(state: &AppState, args: &Value) -> Result<Value, (i64, String)> {
    let source = args.get("source").and_then(Value::as_str).ok_or_else(|| {
        rpc_error_payload(
            -32602,
            "source requis (dab, spotify, radio, bluetooth, multiroom)",
        )
    })?;
    let kind = match source {
        "dab" => SourceKind::Dab,
        "spotify" => SourceKind::Spotify,
        "radio" => SourceKind::Radio,
        "bluetooth" => SourceKind::Bluetooth,
        "multiroom" => SourceKind::Multiroom,
        other => {
            return Err(rpc_error_payload(
                -32602,
                &format!("source inconnue : {other}"),
            ))
        }
    };
    {
        let mut config = state.config.write().await;
        if config.active_source != kind {
            config.active_source = kind;
            config
                .save(&state.config_path)
                .map_err(|err| tool_error(err.to_string()))?;
        }
    }
    let _ = state.events.send(super::ws::Event::ConfigChanged);
    let _ = state.events.send(super::ws::Event::SourceChanged);
    playback_status(state).await
}

async fn play_dab(state: &AppState, args: &Value) -> Result<Value, (i64, String)> {
    let station = args.get("station").and_then(Value::as_str);
    let (channel, sid, label) = {
        let config = state.config.read().await;
        resolve_dab(&config, station, args.get("channel"), args.get("sid"))?
    };
    super::stop_other_sources(state, SourceKind::Dab).await;
    state
        .dab
        .play(Some(&channel), &sid)
        .await
        .map_err(|err| tool_error(err.to_string()))?;
    set_active_source(state, SourceKind::Dab).await;
    Ok(json!({
        "playing": {
            "station": label,
            "channel": channel,
            "sid": sid,
        },
    }))
}

/// Résout la station DAB+ : par nom (favoris puis hits du dernier scan),
/// sinon par canal + sid explicites.
fn resolve_dab(
    config: &crate::config::Config,
    station: Option<&str>,
    channel: Option<&Value>,
    sid: Option<&Value>,
) -> Result<(String, String, String), (i64, String)> {
    if let Some(station) = station {
        let wanted = station.trim();
        let favorite = config
            .dab_favorites
            .iter()
            .find(|favorite| favorite.label.eq_ignore_ascii_case(wanted));
        if let Some(favorite) = favorite {
            return Ok((
                favorite.channel.clone(),
                favorite.sid.clone(),
                favorite.label.clone(),
            ));
        }
        let hit = config.dab_last_scan.as_ref().and_then(|scan| {
            scan.hits
                .iter()
                .find(|hit| hit.label.eq_ignore_ascii_case(wanted))
        });
        if let Some(hit) = hit {
            return Ok((hit.channel.clone(), hit.sid.clone(), hit.label.clone()));
        }
        return Err(rpc_error_payload(
            -32602,
            &format!("station DAB inconnue : {wanted}"),
        ));
    }
    let (channel, sid) = match (channel.and_then(Value::as_str), sid.and_then(Value::as_str)) {
        (Some(channel), Some(sid)) => (channel.to_string(), sid.to_string()),
        _ => return Err(rpc_error_payload(-32602, "donner station, ou canal + sid")),
    };
    let label = config
        .dab_favorites
        .iter()
        .find(|favorite| favorite.channel == channel && favorite.sid == sid)
        .map(|favorite| favorite.label.clone())
        .unwrap_or_else(|| format!("{channel} {sid}"));
    Ok((channel, sid, label))
}

async fn play_radio(state: &AppState, args: &Value) -> Result<Value, (i64, String)> {
    let url = {
        let config = state.config.read().await;
        resolve_radio(&config, args.get("station"), args.get("url"))?
    };
    super::stop_other_sources(state, SourceKind::Radio).await;
    state
        .radio
        .play(&url)
        .await
        .map_err(|err| tool_error(err.to_string()))?;
    set_active_source(state, SourceKind::Radio).await;
    Ok(json!({
        "playing": { "url": url },
    }))
}

/// Résout une station radio internet : par URL directe, sinon par nom
/// (exact puis partiel, insensible à la casse).
fn resolve_radio(
    config: &crate::config::Config,
    station: Option<&Value>,
    url: Option<&Value>,
) -> Result<String, (i64, String)> {
    if let Some(url) = url.and_then(Value::as_str) {
        return Ok(url.trim().to_string());
    }
    let Some(wanted) = station.and_then(Value::as_str).map(str::trim) else {
        return Err(rpc_error_payload(-32602, "donner station ou url"));
    };
    if wanted.is_empty() {
        return Err(rpc_error_payload(-32602, "nom de station vide"));
    }
    let found = config
        .radio_stations
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(wanted))
        .or_else(|| {
            config
                .radio_stations
                .iter()
                .find(|s| s.name.to_lowercase().contains(&wanted.to_lowercase()))
        });
    found
        .map(|s| s.url.clone())
        .ok_or_else(|| rpc_error_payload(-32602, &format!("station inconnue : {wanted}")))
}

async fn set_active_source(state: &AppState, kind: SourceKind) {
    {
        let mut config = state.config.write().await;
        if config.active_source != kind {
            config.active_source = kind;
            let _ = config.save(&state.config_path);
        }
    }
    let _ = state.events.send(super::ws::Event::ConfigChanged);
    let _ = state.events.send(super::ws::Event::SourceChanged);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{test_state, OneShotExt};

    #[tokio::test]
    async fn mcp_desactive_repond_404() {
        let state = test_state();
        // mcp_enabled est faux par défaut.
        let app = crate::api::router(state);
        let response = app
            .oneshot_post_json(
                "/mcp",
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
            )
            .await;
        assert_eq!(response.status(), 404);
    }

    #[tokio::test]
    async fn mcp_negociation_et_outils() {
        let state = test_state();
        state.config.write().await.mcp_enabled = true;

        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            )
            .await;
        assert_eq!(response.status(), 200);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["result"]["serverInfo"]["name"], "piondes");

        // La liste des outils contient les outils attendus.
        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            )
            .await;
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let names: Vec<&str> = body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"get_device_info"));
        assert!(names.contains(&"get_playback_status"));
        assert!(names.contains(&"list_internet_radio_stations"));
        assert!(names.contains(&"set_volume"));
        assert!(names.contains(&"play_dab_station"));
        assert!(names.contains(&"snapcast_sharing"));
    }

    #[tokio::test]
    async fn mcp_identite_du_pi() {
        let state = test_state();
        state.config.write().await.mcp_enabled = true;
        state.config.write().await.device_location = String::from("Cuisine");

        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "get_device_info", "arguments": {} },
                }),
            )
            .await;
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let info: Value =
            serde_json::from_str(body["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(info["location"], "Cuisine");
        assert!(!info["name"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn mcp_volume_et_erreurs() {
        let state = test_state();
        state.config.write().await.mcp_enabled = true;

        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "set_volume", "arguments": { "volume": 42 } },
                }),
            )
            .await;
        assert_eq!(response.status(), 200);
        assert_eq!(state.config.read().await.volume, 42);

        // Volume hors bornes : outil en erreur, pas la requête JSON-RPC.
        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": { "name": "set_volume", "arguments": { "volume": 200 } },
                }),
            )
            .await;
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["result"]["isError"], true);

        // Outil inconnu : erreur JSON-RPC -32602.
        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({
                    "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                    "params": { "name": "inexistant" },
                }),
            )
            .await;
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["error"]["code"], -32602);
    }
}
