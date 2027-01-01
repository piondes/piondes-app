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
use crate::alarm::AlarmSource;
use crate::sources::coordinator::SourceOp;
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
        {
            "name": "list_alarms",
            "description":
                "Réveils programmés de ce piondes (heure, jours, station, prochain \
                 déclenchement), réveil en cours et état du sleep timer.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "set_alarm",
            "description":
                "Programme ou modifie un réveil (par id, sinon création). La station \
                 doit être un favori DAB+ ou une station radio internet favorite de \
                 ce piondes (cf. get_playback_status pour les favoris DAB+ et \
                 list_internet_radio_stations). Exemple : réveil à 07:30 du lundi au \
                 vendredi sur FIP avec fade-in.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time": { "type": "string", "description": "Heure locale \"HH:MM\" (ex. \"07:30\")" },
                    "days": {
                        "type": "array",
                        "items": { "type": ["integer", "string"] },
                        "description": "Jours de répétition : 0-6 (0 = dimanche), \"lun\"...\"dim\", \
                            \"mon\"...\"sun\", ou noms complets. Vide ou absent = réveil ponctuel.",
                    },
                    "station": { "type": "string", "description": "Station favorite (nom exact ou partiel)" },
                    "source": { "type": "string", "enum": ["dab", "radio"], "description": "Source (défaut : déduit de la station)" },
                    "id": { "type": "string", "description": "Identifiant du réveil à modifier (sinon création)" },
                    "label": { "type": "string", "description": "Libellé libre" },
                    "volume": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Volume cible (défaut 30)" },
                    "fade": { "type": "boolean", "description": "Fade-in 60 s (défaut true)" },
                    "enabled": { "type": "boolean", "description": "Réveil actif (défaut true)" },
                },
                "required": ["time", "station"],
            },
        },
        {
            "name": "cancel_alarm",
            "description": "Supprime un réveil (par id, ou par heure \"HH:MM\" + station).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "time": { "type": "string", "description": "Heure du réveil à supprimer \"HH:MM\"" },
                    "station": { "type": "string", "description": "Station du réveil à supprimer" },
                },
            },
        },
        {
            "name": "set_sleep_timer",
            "description":
                "Programme l'arrêt de la lecture après un délai (sleep timer, en \
                 minutes ; 0 annule la minuterie).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "minutes": { "type": "integer", "minimum": 0, "maximum": 1440 },
                },
                "required": ["minutes"],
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
        "list_alarms" => list_alarms(state).await,
        "set_alarm" => set_alarm(state, &args).await,
        "cancel_alarm" => cancel_alarm(state, &args).await,
        "set_sleep_timer" => {
            let minutes = args
                .get("minutes")
                .and_then(Value::as_i64)
                .ok_or_else(|| rpc_error_payload(-32602, "minutes (0-1440) requis"))?;
            if !(0..=1440).contains(&minutes) {
                return Err(tool_error(String::from("minutes hors bornes (0-1440)")));
            }
            if minutes == 0 {
                state.alarm.cancel_sleep().await;
                return Ok(json!({ "sleep_timer": null }));
            }
            state.alarm.set_sleep(minutes as u64).await;
            Ok(json!({ "sleep_timer": state.alarm.sleep_state().await }))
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
        SourceKind::Fm => serde_json::to_value(state.fm.status().await),
        SourceKind::Radio => serde_json::to_value(state.radio.status().await),
        SourceKind::Bluetooth => serde_json::to_value(state.bluetooth.status().await),
        SourceKind::Multiroom => serde_json::to_value(state.multiroom.status().await),
        SourceKind::Airplay => serde_json::to_value(state.airplay.status().await),
        SourceKind::Podcast => serde_json::to_value(state.podcasts.playback_status().await),
        SourceKind::Cast => serde_json::to_value(state.cast.status().await),
        SourceKind::Upnp => serde_json::to_value(state.upnp.status().await),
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
        "fm" => SourceKind::Fm,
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
    state
        .coordinator
        .transition(SourceOp::DabPlay {
            channel: Some(channel.clone()),
            sid: sid.clone(),
        })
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
    state
        .coordinator
        .transition(SourceOp::RadioPlay { url: url.clone() })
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

// --- Réveils et sleep timer ---

/// Réveils, réveil en cours et sleep timer.
async fn list_alarms(state: &AppState) -> Result<Value, (i64, String)> {
    let alarms = state.config.read().await.alarms.clone();
    let now = chrono::Local::now();
    let alarms: Vec<Value> = alarms
        .iter()
        .map(|alarm| {
            let mut value = serde_json::to_value(alarm).unwrap_or(Value::Null);
            if let Some(next) = crate::alarm::next_occurrence(alarm, now) {
                value["next_trigger"] = json!(next.to_rfc3339());
            }
            value
        })
        .collect();
    Ok(json!({
        "alarms": alarms,
        "ringing": state.alarm.ringing().await,
        "sleep_timer": state.alarm.sleep_state().await,
    }))
}

/// Analyse une heure « HH:MM » (ou « H:MM », « HHhMM »).
fn parse_time(text: &str) -> Option<(u8, u8)> {
    let text = text.trim().replace(['h', 'H'], ":");
    let (hour, minute) = text.split_once(':')?;
    let hour: u8 = hour.trim().parse().ok()?;
    let minute: u8 = minute.trim().parse().ok()?;
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

/// Analyse un jour de répétition : nombre 0-6, abréviation ou nom
/// (français ou anglais).
fn parse_day(value: &Value) -> Option<u8> {
    let day = match value {
        Value::Number(number) => return number.as_u64().filter(|d| *d <= 6).map(|d| d as u8),
        Value::String(text) => text.trim().to_lowercase(),
        _ => return None,
    };
    Some(match day.as_str() {
        "0" | "dimanche" | "dim" | "di" | "sun" | "sunday" | "su" => 0,
        "1" | "lundi" | "lun" | "lu" | "mon" | "monday" | "mo" => 1,
        "2" | "mardi" | "mar" | "ma" | "tue" | "tuesday" | "tu" => 2,
        "3" | "mercredi" | "mer" | "me" | "wed" | "wednesday" | "we" => 3,
        "4" | "jeudi" | "jeu" | "je" | "thu" | "thursday" | "th" => 4,
        "5" | "vendredi" | "ven" | "ve" | "fri" | "friday" | "fr" => 5,
        "6" | "samedi" | "sam" | "sa" | "sat" | "saturday" => 6,
        _ => return None,
    })
}

/// Résout la station d'un réveil parmi les favoris : favori DAB+ par
/// libellé, station internet favorite par nom (exact puis partiel,
/// insensible à la casse). Sans source explicite, le favori trouvé
/// décide.
struct ResolvedStation {
    source: AlarmSource,
    dab_channel: Option<String>,
    dab_sid: Option<String>,
    radio_url: Option<String>,
    station_name: String,
}

fn resolve_alarm_station(
    config: &crate::config::Config,
    station: &str,
    source: Option<AlarmSource>,
) -> Result<ResolvedStation, String> {
    let wanted = station.trim().to_lowercase();
    if wanted.is_empty() {
        return Err(String::from("station requise"));
    }
    let dab = config
        .dab_favorites
        .iter()
        .find(|f| f.label.to_lowercase() == wanted)
        .or_else(|| {
            config
                .dab_favorites
                .iter()
                .find(|f| f.label.to_lowercase().contains(&wanted))
        });
    let radio = config
        .radio_stations
        .iter()
        .find(|s| s.favorite && s.name.to_lowercase() == wanted)
        .or_else(|| {
            config
                .radio_stations
                .iter()
                .find(|s| s.favorite && s.name.to_lowercase().contains(&wanted))
        });
    let pick_dab = || {
        dab.map(|f| ResolvedStation {
            source: AlarmSource::Dab,
            dab_channel: Some(f.channel.clone()),
            dab_sid: Some(f.sid.clone()),
            radio_url: None,
            station_name: f.label.clone(),
        })
        .ok_or_else(|| format!("favori DAB+ introuvable : {wanted}"))
    };
    let pick_radio = || {
        radio
            .map(|s| ResolvedStation {
                source: AlarmSource::Radio,
                dab_channel: None,
                dab_sid: None,
                radio_url: Some(s.url.clone()),
                station_name: s.name.clone(),
            })
            .ok_or_else(|| format!("station internet favorite introuvable : {wanted}"))
    };
    match source {
        Some(AlarmSource::Dab) => pick_dab(),
        Some(AlarmSource::Radio) => pick_radio(),
        None => {
            if dab.is_some() {
                pick_dab()
            } else {
                pick_radio()
            }
        }
    }
}

async fn set_alarm(state: &AppState, args: &Value) -> Result<Value, (i64, String)> {
    let time = args
        .get("time")
        .and_then(Value::as_str)
        .ok_or_else(|| rpc_error_payload(-32602, "time (HH:MM) requis"))?;
    let (hour, minute) = parse_time(time)
        .ok_or_else(|| tool_error(format!("heure invalide : {time} (format HH:MM)")))?;
    let station = args
        .get("station")
        .and_then(Value::as_str)
        .ok_or_else(|| rpc_error_payload(-32602, "station requise"))?;
    let source = match args.get("source").and_then(Value::as_str) {
        Some("dab") => Some(AlarmSource::Dab),
        Some("radio") => Some(AlarmSource::Radio),
        Some(other) => {
            return Err(tool_error(format!(
                "source inconnue : {other} (dab ou radio)"
            )))
        }
        None => None,
    };
    let mut days = Vec::new();
    if let Some(list) = args.get("days").and_then(Value::as_array) {
        for day in list {
            days.push(parse_day(day).ok_or_else(|| tool_error(format!("jour invalide : {day}")))?);
        }
    }
    days.sort_unstable();
    days.dedup();
    let resolved = {
        let config = state.config.read().await;
        resolve_alarm_station(&config, station, source).map_err(tool_error)?
    };
    let request = super::alarms::AlarmUpsertRequest {
        label: args
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        hour,
        minute,
        days,
        enabled: args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        source: resolved.source,
        station_name: resolved.station_name,
        dab_channel: resolved.dab_channel,
        dab_sid: resolved.dab_sid,
        radio_url: resolved.radio_url,
        volume: args
            .get("volume")
            .and_then(Value::as_i64)
            .map(|v| v.clamp(0, 100) as u8)
            .unwrap_or(30),
        fade: args.get("fade").and_then(Value::as_bool).unwrap_or(true),
    };
    match args.get("id").and_then(Value::as_str) {
        Some(id) => super::alarms::alarms_update(
            State(state.clone()),
            axum::extract::Path(id.to_string()),
            Json(request),
        )
        .await
        .map(|Json(alarm)| json!({ "updated": alarm }))
        .map_err(|err| tool_error(err.to_string())),
        None => super::alarms::alarms_create(State(state.clone()), Json(request))
            .await
            .map(|Json(alarm)| json!({ "created": alarm }))
            .map_err(|err| tool_error(err.to_string())),
    }
}

async fn cancel_alarm(state: &AppState, args: &Value) -> Result<Value, (i64, String)> {
    let id = match args.get("id").and_then(Value::as_str) {
        Some(id) => Some(id.to_string()),
        None => {
            let time = args
                .get("time")
                .and_then(Value::as_str)
                .ok_or_else(|| rpc_error_payload(-32602, "id ou time (HH:MM) requis"))?;
            let (hour, minute) =
                parse_time(time).ok_or_else(|| tool_error(format!("heure invalide : {time}")))?;
            let station = args
                .get("station")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_lowercase());
            let matches: Vec<String> = {
                let config = state.config.read().await;
                config
                    .alarms
                    .iter()
                    .filter(|alarm| {
                        alarm.hour == hour
                            && alarm.minute == minute
                            && station.as_deref().is_none_or(|wanted| {
                                alarm.station_name.to_lowercase().contains(wanted)
                            })
                    })
                    .map(|alarm| alarm.id.clone())
                    .collect()
            };
            match matches.as_slice() {
                [id] => Some(id.clone()),
                [] => {
                    return Err(tool_error(String::from(
                        "aucun réveil ne correspond (heure + station)",
                    )))
                }
                many => {
                    return Err(tool_error(format!(
                        "{} réveils correspondent ; préciser l'id : {:?}",
                        many.len(),
                        many
                    )))
                }
            }
        }
    };
    let Some(id) = id else {
        return Err(rpc_error_payload(-32602, "id ou time requis"));
    };
    super::alarms::alarms_delete(State(state.clone()), axum::extract::Path(id.clone()))
        .await
        .map(|_| json!({ "cancelled": id }))
        .map_err(|err| tool_error(err.to_string()))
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
        assert!(names.contains(&"set_alarm"));
        assert!(names.contains(&"list_alarms"));
        assert!(names.contains(&"cancel_alarm"));
        assert!(names.contains(&"set_sleep_timer"));
    }

    /// Appelle un outil MCP et décode le texte JSON du résultat.
    async fn call_tool_json(state: &AppState, name: &str, arguments: Value) -> Value {
        let response = crate::api::router(state.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": name, "arguments": arguments },
                }),
            )
            .await;
        assert_eq!(response.status(), 200);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_ne!(body["result"]["isError"], true, "outil en erreur : {body}");
        serde_json::from_str(body["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn mcp_outils_reveils() {
        let state = test_state();
        state.config.write().await.mcp_enabled = true;
        {
            let mut config = state.config.write().await;
            config
                .radio_stations
                .push(crate::sources::radio::RadioStation {
                    name: String::from("FIP"),
                    url: String::from("http://example.fr/fip"),
                    favorite: true,
                });
        }

        // Création : jours français, heure « 07h30 », volume par défaut.
        let created = call_tool_json(
            &state,
            "set_alarm",
            json!({
                "time": "07h30",
                "days": ["lundi", "mardi", "mercredi", "jeudi", "vendredi"],
                "station": "FIP",
                "label": "Matin",
                "fade": true,
            }),
        )
        .await;
        let alarm = &created["created"];
        assert_eq!(alarm["hour"], 7);
        assert_eq!(alarm["minute"], 30);
        assert_eq!(alarm["days"], json!([1, 2, 3, 4, 5]));
        assert_eq!(alarm["source"], "radio");
        assert_eq!(alarm["radio_url"], "http://example.fr/fip");
        assert_eq!(alarm["fade"], true);
        let id = alarm["id"].as_str().unwrap().to_string();

        // Liste : le réveil y est avec son prochain déclenchement.
        let listed = call_tool_json(&state, "list_alarms", json!({})).await;
        assert_eq!(listed["alarms"].as_array().map(Vec::len), Some(1));
        assert!(listed["alarms"][0]["next_trigger"].is_string());

        // Modification via id : passage en ponctuel, volume explicite.
        let updated = call_tool_json(
            &state,
            "set_alarm",
            json!({
                "id": id,
                "time": "08:00",
                "station": "fip",
                "volume": 40,
                "fade": false,
            }),
        )
        .await;
        assert_eq!(updated["updated"]["hour"], 8);
        assert_eq!(updated["updated"]["volume"], 40);
        assert_eq!(updated["updated"]["days"], json!([]));

        // Station hors favoris : erreur d'outil, pas de création.
        let state_bis = test_state();
        state_bis.config.write().await.mcp_enabled = true;
        let response = crate::api::router(state_bis.clone())
            .oneshot_post_json(
                "/mcp",
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "set_alarm", "arguments": {
                        "time": "07:30", "station": "Inconnue" } },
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
        assert!(state_bis.config.read().await.alarms.is_empty());

        // Suppression par heure + station.
        let cancelled = call_tool_json(
            &state,
            "cancel_alarm",
            json!({ "time": "08:00", "station": "fip" }),
        )
        .await;
        assert_eq!(cancelled["cancelled"], id);
        assert!(state.config.read().await.alarms.is_empty());

        // Sleep timer : programmation puis annulation.
        let sleep = call_tool_json(&state, "set_sleep_timer", json!({ "minutes": 30 })).await;
        assert!(sleep["sleep_timer"]["remaining_seconds"].as_i64().unwrap() > 0);
        let cancelled = call_tool_json(&state, "set_sleep_timer", json!({ "minutes": 0 })).await;
        assert!(cancelled["sleep_timer"].is_null());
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
