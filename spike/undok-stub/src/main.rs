//! Spike UNDOK/FSAPI — serveur factice qui journalise tout ce que l'app
//! Android UNDOK (Frontier Silicon) envoie, en répondant des XML plausibles
//! pour la faire progresser le plus loin possible.
//!
//! But : capturer le protocole réel (clés netRemote utilisées, séquence,
//! endpoints non documentés) avant de décider l'implémentation complète.
//!
//! Usage : undok-stub [--port 8081] [--name PiOndes] [--advertise-ip <ip>]
//! Toutes les requêtes sont logguées sur stdout ET dans ./undok-stub.log.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

static REQUESTS: AtomicU64 = AtomicU64::new(0);

type Shared = Arc<AppState>;

struct AppState {
    /// Valeurs SET par l'app (pour voir ce qu'elle configure).
    values: Mutex<HashMap<String, String>>,
    advertise_ip: Ipv4Addr,
    name: String,
    port: u16,
}

fn detect_lan_ip() -> Ipv4Addr {
    // « Connecter » un UDP vers une adresse publique révèle l'IP source
    // locale sans émettre de paquet réel.
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").expect("bind UDP");
    if sock.connect("8.8.8.8:53").is_ok() {
        if let Some(addr) = sock
            .local_addr()
            .ok()
            .and_then(|a| match a.ip() {
                std::net::IpAddr::V4(v) => Some(v),
                _ => None,
            })
            .filter(|v| !v.is_loopback() && !v.is_unspecified())
        {
            return addr;
        }
    }
    Ipv4Addr::LOCALHOST
}

fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(b);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_pairs(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(qs) = query {
        for pair in qs.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                map.insert(urldecode(k), urldecode(v));
            } else if !pair.is_empty() {
                map.insert(urldecode(pair), String::new());
            }
        }
    }
    map
}

#[tokio::main]
async fn main() {
    // Port 80 par défaut : UNDOK ne permet de configurer que l'IP, pas
    // le port — les radios Frontier servent FSAPI sur le port 80.
    let mut port: u16 = 80;
    let mut name = String::from("PiOndes");
    let mut advertise_ip: Option<Ipv4Addr> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => port = args.next().and_then(|v| v.parse().ok()).unwrap_or(port),
            "--name" => name = args.next().unwrap_or(name),
            "--advertise-ip" => advertise_ip = args.next().and_then(|v| v.parse().ok()),
            other => {
                eprintln!("argument inconnu : {other}");
                std::process::exit(1);
            }
        }
    }

    let lan_ip = advertise_ip.unwrap_or_else(detect_lan_ip);
    println!("undok-stub : http://{lan_ip}:{port}/  (logs dans ./undok-stub.log)");
    println!("SSDP : urn:schemas-frontier-silicon-com:undok:fsapi:1, SPEAKER-NAME: {name}");

    let state: Shared = Arc::new(AppState {
        values: Mutex::new(HashMap::new()),
        advertise_ip: lan_ip,
        name,
        port,
    });

    // SSDP : répondre aux M-SEARCH et annoncer le device (NOTIFY alive).
    tokio::spawn(ssdp_responder(Arc::clone(&state)));

    let app = Router::new()
        .route("/", get(root))
        .route("/device", get(device))
        .route("/dd.xml", get(dd_xml))
        .fallback(fsapi_handler)
        .with_state(Arc::clone(&state));

    let listener = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
        Ok(l) => l,
        Err(err) if port < 1024 => {
            eprintln!(
                "Impossible d'écouter sur le port {port} (port privilégié : {err}).\n\
                 UNDOK ne connaît que l'IP, pas le port : il faut le port 80.\n\
                 Relancez en root : sudo ./target/release/undok-stub\n\
                 ou autorisez le binaire : sudo setcap 'cap_net_bind_service+ep' ./target/release/undok-stub"
            );
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("Impossible d'écouter sur le port {port} : {err}");
            std::process::exit(1);
        }
    };
    axum::serve(listener, app).await.expect("serve");
}

/// Journalise chaque requête dans ./undok-stub.log et sur stdout.
fn log_request(method: &str, path: &str, query: Option<&str>, headers: Vec<String>) {
    let n = REQUESTS.fetch_add(1, Ordering::SeqCst) + 1;
    let mut line = format!("[{n}] {method} {path}");
    if let Some(qs) = query {
        line.push('?');
        line.push_str(qs);
    }
    println!("{line}");
    for h in &headers {
        println!("      {h}");
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("undok-stub.log")
    {
        use std::io::Write;
        let _ = writeln!(f, "{line}");
        for h in headers {
            let _ = writeln!(f, "      {h}");
        }
        let _ = f.flush();
    }
}

fn headers_of(req: &Request) -> Vec<String> {
    const KEPT: [&str; 6] = ["user-agent", "content-type", "host", "accept", "connection", "sid"];
    KEPT.iter()
        .filter_map(|name| {
            req.headers()
                .get(*name)
                .map(|v| format!("{name}: {}", String::from_utf8_lossy(v.as_bytes())))
        })
        .collect()
}

// --- Réponses XML (format FSAPI, cf. lib afsapi / Home Assistant) ----------

const XML_DECL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

fn xml_response(body: String) -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/xml")],
        format!("{XML_DECL}\n{body}"),
    )
}

fn ok_get(value_xml: &str) -> String {
    // Format réel confirmé par la doc leakée (flammy/fsapi, FSAPI.md) :
    // toutes les réponses FSAPI ont pour root <fsapiResponse>, y compris
    // les listes.
    format!("<fsapiResponse><status>FS_OK</status><value>{value_xml}</value></fsapiResponse>")
}

fn ok_empty() -> String {
    "<fsapiResponse><status>FS_OK</status></fsapiResponse>".to_string()
}

async fn root() -> impl IntoResponse {
    xml_response("<device><status>FS_OK</status></device>".to_string())
}

/// Descripteur du device : c'est ici que le client découvre l'URL webfsapi
/// (cf. afsapi.get_webfsapi_endpoint, Home Assistant).
async fn device(State(state): State<Shared>) -> impl IntoResponse {
    log_request("GET", "/device", None, vec![]);
    let xml = format!(
        "<device><webfsapi>http://{}:{}/fsapi</webfsapi><friendly-name>{}</friendly-name><version>1.0.0</version></device>",
        state.advertise_ip, state.port, state.name
    );
    xml_response(xml)
}

/// Requête UPnP d'UNDOK. Expérimental : une réponse valide décla-
/// rant un MediaRenderer générique fait stopper l'app après ce fetch
/// (elle classe l'appareil comme renderer UPnP et abandonne le chemin
/// Frontier). Sans UPnP (404), elle poursuit vers FSAPI — c'est le flux
/// qu'on veut capturer. On journalise donc la requête et on renvoie 404.
async fn dd_xml() -> impl IntoResponse {
    log_request("GET", "/dd.xml", None, vec![]);
    (
        axum::http::StatusCode::NOT_FOUND,
        "pas de descripteur UPnP sur ce device (stub FSAPI)",
    )
}

/// Réponse d'un GET selon la clé netRemote demandée. Valeurs plausibles
/// pour qu'UNDOK affiche l'appareil et progresse dans ses écrans.
fn get_value(state: &AppState, node: &str) -> String {
    // SET mémorisé ? On retourne la valeur que l'app a posée.
    if let Some(v) = state.values.lock().unwrap().get(node) {
        return ok_get(v);
    }
    let xml = match node {
        "netRemote.sys.power" => "<u8>1</u8>".to_string(),
        "netRemote.sys.mode" => "<u32>1</u32>".to_string(),
        "netRemote.sys.audio.volume" => "<u8>20</u8>".to_string(),
        "netRemote.sys.audio.mute" => "<u8>0</u8>".to_string(),
        "netRemote.sys.caps.volumeSteps" => "<u8>32</u8>".to_string(),
        "netRemote.sys.info.friendlyName" => format!("<c8_array>{}</c8_array>", state.name),
        "netRemote.sys.info.radioId" => "<c8_array>1234567890</c8_array>".to_string(),
        "netRemote.sys.info.version" => "<c8_array>ir-mmi-FS2026-0500-0036_V2.5.15.EX51267-4RC2</c8_array>".to_string(),
        // Clés d'identification réclamées par UNDOK (capture du spike) :
        // vendor id Frontier Silicon — valeur à ajuster selon le comportement
        // de l'app.
        "netRemote.sys.info.netRemoteVendorId" => "<u32>1</u32>".to_string(),
        // UUID du MediaRenderer UPnP (cohérent avec /dd.xml).
        "netRemote.sys.info.dmruuid" => format!("<c8_array>{DMR_UUID}</c8_array>"),
        "netRemote.sys.info.serialNumber" => "<c8_array>PIONDES-000001</c8_array>".to_string(),
        "netRemote.sys.info.modelName" => format!("<c8_array>{}</c8_array>", state.name),
        // Multiroom Frontier (Snapcast reste la référence PiOndes, mais
        // l'interroge l'app pour ses capacités).
        "netRemote.multiroom.caps.protocolVersion" => "<u32>2</u32>".to_string(),
        // Capacités FS (« fsdca ») : inconnu, valeur neutre à itérer.
        "netRemote.sys.caps.fsdca" => "<u32>0</u32>".to_string(),
        "netRemote.sys.net.wlan.rssi" => "<u8>80</u8>".to_string(),
        "netRemote.play.status" => "<u8>2</u8>".to_string(), // 2 = playing
        "netRemote.play.info.name" => "<c8_array>PiOndes</c8_array>".to_string(),
        "netRemote.play.info.artist" => "<c8_array>UNDOK spike</c8_array>".to_string(),
        "netRemote.play.info.album" => "<c8_array>Spike</c8_array>".to_string(),
        "netRemote.play.info.text" => "<c8_array>Stub FSAPI</c8_array>".to_string(),
        "netRemote.play.position" => "<u32>0</u32>".to_string(),
        "netRemote.play.duration" => "<u32>0</u32>".to_string(),
        "netRemote.nav.state" => "<u32>0</u32>".to_string(),
        "netRemote.nav.numitems" => "<u32>0</u32>".to_string(),
        "netRemote.sys.sleep" => "<u32>0</u32>".to_string(),
        other => {
            return format!(
                "<fsapiResponse><status>FS_NODE_DOES_NOT_EXIST</status></fsapiResponse><!-- inconnu: {other} -->"
            )
        }
    };
    ok_get(&xml)
}

/// LIST_GET_NEXT : items au format réel (cf. FSAPI.md — validModes d'une
/// vraie radio Frontier). Chaque item porte 5 champs nommés, id est un
/// code court (« IR », « Spotify », « DAB », « MP », « FM »…).
fn list_response(state: &AppState, node: &str) -> String {
    let items: Vec<String> = match node {
        // Format exact de la doc (flammy/fsapi, FSAPI.md) :
        // id c8_array / selectable u8 / label c8_array / streamable u8 /
        // modetype u8 — le root est <fsapiResponse>, comme partout.
        "netRemote.sys.caps.validModes" => vec![
            list_item(0, &[
                ("id", "IR", "c8_array"),
                ("selectable", "1", "u8"),
                ("label", "Internet Radio", "c8_array"),
                ("streamable", "1", "u8"),
                ("modetype", "0", "u8"),
            ]),
            list_item(1, &[
                ("id", "Spotify", "c8_array"),
                ("selectable", "1", "u8"),
                ("label", "Spotify Connect", "c8_array"),
                ("streamable", "1", "u8"),
                ("modetype", "0", "u8"),
            ]),
            list_item(2, &[
                ("id", "DAB", "c8_array"),
                ("selectable", "1", "u8"),
                ("label", "DAB", "c8_array"),
                ("streamable", "1", "u8"),
                ("modetype", "0", "u8"),
            ]),
            list_item(3, &[
                ("id", "MP", "c8_array"),
                ("selectable", "1", "u8"),
                ("label", "Musique", "c8_array"),
                ("streamable", "1", "u8"),
                ("modetype", "1", "u8"),
            ]),
        ],
        // Presets / navigation : champ « name » (cf. FSAPI.md nav.presets).
        "netRemote.nav.presets" => (0..6)
            .map(|i| {
                list_item(i, &[("name", &format!("Preset {i}"), "c8_array")])
            })
            .collect(),
        "netRemote.nav.list" => (0..5)
            .map(|i| list_item(i, &[("name", &format!("Item {i}"), "c8_array")]))
            .collect(),
        other => {
            let _ = state;
            return format!(
                "<fsapiResponse><status>FS_NODE_DOES_NOT_EXIST</status></fsapiResponse><!-- inconnu: {other} -->"
            );
        }
    };
    // Nos pages contiennent toujours la liste entière : c'est la fin
    // (marker <listend/> — sans lui, le client considère que la liste
    // continue et redemande/rejette, cf. afsapi handle_list).
    format!(
        "<fsapiResponse><status>FS_OK</status>{}<listend/></fsapiResponse>",
        items.join("")
    )
}

/// Un item de liste FSAPI : <item key="n"><field name="…"><type>v</type></field>…</item>
fn list_item(key: u32, fields: &[(&str, &str, &str)]) -> String {
    let fields: String = fields
        .iter()
        .map(|(name, value, tag)| format!(r#"<field name="{name}"><{tag}>{value}</{tag}></field>"#))
        .collect();
    format!(r#"<item key="{key}">{fields}</item>"#)
}

async fn fsapi_handler(State(state): State<Shared>, req: Request) -> impl IntoResponse {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|s| s.to_string());
    let params = query_pairs(query.as_deref());
    let headers = headers_of(&req);
    log_request(&method, &path, query.as_deref(), headers);

    let body = match (method.as_str(), path.as_str()) {
        ("GET", "/fsapi/CREATE_SESSION") => {
            // L'app envoie son PIN ; on accepte tout pour le spike.
            "<fsapiResponse><status>FS_OK</status><sessionId>deadbeefcafe0123</sessionId></fsapiResponse>".to_string()
        }
        ("GET", "/fsapi/DELETE_SESSION") => ok_empty(),
        (_, p) if p.starts_with("/fsapi/GET/") => {
            get_value(&state, p.trim_start_matches("/fsapi/GET/"))
        }
        (_, p) if p.starts_with("/fsapi/SET/") => {
            let node = p.trim_start_matches("/fsapi/SET/");
            if let Some(v) = params.get("value") {
                state.values.lock().unwrap().insert(node.to_string(), v.clone());
            }
            ok_empty()
        }
        (_, p) if p.starts_with("/fsapi/LIST_GET_NEXT/") => {
            // LIST_GET_NEXT/<node>/<index>
            let rest = p.trim_start_matches("/fsapi/LIST_GET_NEXT/");
            list_response(&state, rest.split('/').next().unwrap_or(rest))
        }
        ("GET", "/fsapi/GET_NOTIFIES") => {
            // Long polling côté vraies radios : on répond vide immédiatement
            // pour le spike — la cadence des appels nous dira si l'app
            // poll ou long-poll.
            ok_empty()
        }
        other => {
            format!("<unknown><!-- non géré : {} {} --></unknown>", other.0, other.1)
        }
    };
    xml_response(body)
}

// --- SSDP -------------------------------------------------------------------

const FSAPI_ST: &str = "urn:schemas-frontier-silicon-com:undok:fsapi:1";
const LEGACY_ST: &str = "urn:schemas-frontier-silicon-com:invalid:fsapi:1";

/// UUID du MediaRenderer UPnP annoncé dans /dd.xml et netRemote.sys.info.dmruuid.
const DMR_UUID: &str = "0d3b1e64-9b5a-4b7c-8f2a-1e5d4c9b0a7f";

/// Extrait le header `ST:` d'un M-SEARCH SSDP (insensible à la casse).
/// Retourne None si le message n'est pas un M-SEARCH valide.
fn msearch_st(msg: &str) -> Option<String> {
    if !msg.starts_with("M-SEARCH") {
        return None;
    }
    msg.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("st")
            .then(|| v.trim().to_string())
    })
}

/// Rejoint le groupe multicast SSDP (239.255.255.250:1900), répond aux
/// M-SEARCH pour les URN UNDOK et émet des NOTIFY alive périodiques.
async fn ssdp_responder(state: Shared) {
    // Le multicast nécessite l'API std : socket avec SO_REUSEADDR puis
    // jointure du groupe, avant la conversion vers tokio (non-bloquante,
    // sinon le runtime refuse l'enregistrement).
    let std_socket = match std::net::UdpSocket::bind("0.0.0.0:1900") {
        Ok(s) => s,
        Err(err) => {
            eprintln!("SSDP indisponible (port 1900 occupé ?) : {err}");
            return;
        }
    };
    let mcast = Ipv4Addr::new(239, 255, 255, 250);
    if let Err(err) = std_socket.join_multicast_v4(&mcast, &Ipv4Addr::UNSPECIFIED) {
        eprintln!("SSDP join multicast impossible : {err}");
        return;
    }
    if let Err(err) = std_socket.set_nonblocking(true) {
        eprintln!("SSDP set_nonblocking impossible : {err}");
        return;
    }
    let socket = tokio::net::UdpSocket::from_std(std_socket).expect("from_std");

    let alive_socket = tokio::net::UdpSocket::bind("0.0.0.0:0").await.unwrap();
    let alive_target: std::net::SocketAddr = "239.255.255.250:1900".parse().unwrap();
    let location = format!("http://{}:{}/device", state.advertise_ip, state.port);
    let alive = format!(
        "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\nNT: {FSAPI_ST}\r\nNTS: ssdp:alive\r\nUSN: uuid:piondes-undok-stub::{FSAPI_ST}\r\nSPEAKER-NAME: {}\r\n\r\n",
        state.name
    );

    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    let mut buf = vec![0u8; 4096];
    loop {
        tokio::select! {
            _ = interval.tick() => {
                let _ = alive_socket.send_to(alive.as_bytes(), alive_target).await;
            }
            result = socket.recv_from(&mut buf) => {
                let Ok((len, peer)) = result else { continue };
                let msg = String::from_utf8_lossy(&buf[..len]).to_string();
                // Journaliser TOUT le trafic SSDP entrant : la première
                // ligne + le header ST/NT suffisent à comprendre ce que
                // l'app cherche, même pour les URN qu'on ne gère pas.
                {
                    let first = msg.lines().next().unwrap_or("").to_string();
                    let target = msg
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            matches!(k.trim().to_ascii_lowercase().as_str(), "st" | "nt")
                                .then(|| format!("{}={}", k.trim(), v.trim()))
                        })
                        .unwrap_or_default();
                    let line = format!("SSDP IN  {first} {target} de {peer}");
                    println!("{line}");
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open("undok-stub.log")
                    {
                        use std::io::Write;
                        let _ = writeln!(f, "{line}");
                    }
                }
                let Some(st) = msearch_st(&msg) else { continue };
                let matches = [FSAPI_ST, LEGACY_ST, "ssdp:all", "upnp:rootdevice"];
                if !matches.contains(&st.as_str()) {
                    continue;
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nSERVER: piondes/0.1 UPnP/1.0\r\nST: {st}\r\nUSN: uuid:piondes-undok-stub::{st}\r\nSPEAKER-NAME: {}\r\n\r\n",
                    state.name
                );
                let _ = socket.send_to(response.as_bytes(), peer).await;
                println!("SSDP : M-SEARCH (ST: {st}) de {peer}, réponse envoyée");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::msearch_st;

    #[test]
    fn extrait_le_header_st_dun_msearch() {
        let msg = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 3\r\nST: urn:schemas-frontier-silicon-com:undok:fsapi:1\r\n\r\n";
        assert_eq!(
            msearch_st(msg).as_deref(),
            Some("urn:schemas-frontier-silicon-com:undok:fsapi:1")
        );
    }

    #[test]
    fn ignore_les_autres_messages() {
        assert_eq!(msearch_st("NOTIFY * HTTP/1.1\r\nST: x\r\n\r\n"), None);
        // ST absent
        assert_eq!(
            msearch_st("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n\r\n"),
            None
        );
    }
}
