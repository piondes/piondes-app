//! Découverte multi-Pi : énumère les autres piondes du réseau local.
//!
//! Chaque piondes s'annonce déjà en SSDP pour UNDOK (NOTIFY alive +
//! réponses M-SEARCH, cf. `fsapi::ssdp`), avec des headers
//! propriétaires `SPEAKER-NAME`, `PIODES-LOCATION` et `PIODES-WEBPORT`.
//! Le présent module émet un M-SEARCH sur le groupe multicast, écoute
//! les réponses unicast quelques secondes et expose la liste au front
//! (route `GET /api/devices`) pour le switcher de pièces.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use utoipa::ToSchema;

use crate::fsapi::ssdp::DISCOVERY_ST;

/// Fenêtre d'écoute des réponses M-SEARCH (MX annoncé aux appareils).
const SCAN_WINDOW: Duration = Duration::from_secs(2);

/// Durée de validité du cache de découverte : le switcher du front
/// rouvre le menu rarement, inutile de scanner à chaque fois.
const CACHE_TTL: Duration = Duration::from_secs(30);

/// Un piondes vu sur le réseau local.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DiscoveredDevice {
    /// Nom annoncé (hostname du Pi).
    pub name: String,
    /// Lieu configuré (`device_location`, ex. « Cuisine ») — vide si non renseigné.
    pub room: String,
    /// Adresse IP locale.
    pub ip: String,
    /// Port HTTP de l'interface web (pour y naviguer).
    pub web_port: u16,
    /// Identifiant unique de l'installation (dmruuid).
    pub uuid: String,
}

/// Extrait la valeur d'un header HTTP (insensible à la casse, None si
/// absent).
fn header<'a>(msg: &'a str, key: &str) -> Option<&'a str> {
    msg.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(key).then_some(v.trim())
    })
}

/// Analyse une réponse M-SEARCH (`HTTP/1.1 200 OK` + headers) en
/// `DiscoveredDevice`. Retourne None si la réponse est incomplète
/// (l'appareil n'est pas un piondes : headers propriétaires absents).
fn parse_response(msg: &str) -> Option<DiscoveredDevice> {
    if !msg.starts_with("HTTP/1.1 200") {
        return None;
    }
    let name = header(msg, "SPEAKER-NAME")?;
    let room = header(msg, "PIODES-LOCATION").unwrap_or_default();
    let web_port = header(msg, "PIODES-WEBPORT")?.parse().ok()?;
    let location = header(msg, "LOCATION")?;
    // LOCATION : http://<ip>:<port>/dd.xml — le port FSAPI ne nous
    // sert pas, seule l'IP identifie l'appareil.
    let ip = location
        .strip_prefix("http://")?
        .split([':', '/'])
        .next()?
        .to_string();
    let uuid = header(msg, "USN")?
        .strip_prefix("uuid:")?
        .split("::")
        .next()?
        .to_string();
    Some(DiscoveredDevice {
        name: name.to_string(),
        room: room.to_string(),
        ip,
        web_port,
        uuid,
    })
}

/// Cache de découverte : un scan prend la fenêtre complète, le front
/// ne doit pas la payer à chaque ouverture du switcher.
#[derive(Default)]
pub struct DiscoveryCache {
    last: Mutex<Option<(Instant, Vec<DiscoveredDevice>)>>,
}

impl DiscoveryCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Retourne les autres piondes du réseau local : le cache est
    /// servi s'il est frais, sinon un M-SEARCH est relancé.
    /// `self_uuid` (dmruuid local) exclut ce Pi de sa propre liste.
    pub async fn devices(&self, self_uuid: &str) -> Vec<DiscoveredDevice> {
        {
            let guard = self.last.lock().expect("cache découverte verrouillée");
            if let Some((at, devices)) = guard.as_ref() {
                if at.elapsed() < CACHE_TTL {
                    return devices.clone();
                }
            }
        }
        let devices = scan(self_uuid).await;
        *self.last.lock().expect("cache découverte verrouillée") =
            Some((Instant::now(), devices.clone()));
        devices
    }
}

/// Un M-SEARCH sur le groupe multicast SSDP, puis écoute des réponses
/// unicast pendant la fenêtre. Doublon émis deux fois (perte possible
/// du premier datagramme sur le wifi). Best-effort : multicast filtré
/// → liste vide, le front affiche « aucun autre piondes ».
async fn scan(self_uuid: &str) -> Vec<DiscoveredDevice> {
    let Ok(socket) = tokio::net::UdpSocket::bind("0.0.0.0:0").await else {
        return Vec::new();
    };
    let target: std::net::SocketAddr = "239.255.255.250:1900"
        .parse()
        .expect("adresse multicast SSDP");
    let msearch = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {DISCOVERY_ST}\r\n\r\n"
    );
    let _ = socket.send_to(msearch.as_bytes(), target).await;
    let deadline = tokio::time::Instant::from_std(Instant::now() + SCAN_WINDOW);
    // Second envoi 300 ms après le premier : le premier datagramme
    // multicast est parfois perdu (jointure du groupe par les points
    // d'accès, wifi).
    let resend_at = tokio::time::Instant::now() + tokio::time::Duration::from_millis(300);
    let mut resent = false;
    let mut seen: HashMap<String, DiscoveredDevice> = HashMap::new();
    let mut buf = vec![0u8; 4096];
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            result = socket.recv(&mut buf) => {
                let Ok(len) = result else { break };
                let msg = String::from_utf8_lossy(&buf[..len]).to_string();
                let Some(device) = parse_response(&msg) else {
                    continue;
                };
                // Exclut ce Pi (dmruuid local) de sa propre liste.
                if device.uuid == self_uuid {
                    continue;
                }
                seen.entry(device.uuid.clone()).or_insert(device);
            }
            _ = tokio::time::sleep_until(resend_at), if !resent => {
                resent = true;
                let _ = socket.send_to(msearch.as_bytes(), target).await;
            }
        }
    }
    let mut devices: Vec<DiscoveredDevice> = seen.into_values().collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    tracing::debug!(count = devices.len(), "découverte multi-Pi");
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPONSE: &str = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: http://192.168.1.38:80/dd.xml\r\nSERVER: piondes/0.4.2 UPnP/1.0\r\nST: urn:schemas-frontier-silicon-com:undok:fsapi:1\r\nUSN: uuid:11223344-5566-7788-99aa-bbccddeeff00::urn:schemas-frontier-silicon-com:undok:fsapi:1\r\nSPEAKER-NAME: piondes2\r\nPIODES-LOCATION: Cuisine\r\nPIODES-WEBPORT: 8080\r\n\r\n";

    #[test]
    fn parse_une_reponse_complete() {
        let device = parse_response(RESPONSE).expect("réponse piondes valide");
        assert_eq!(device.name, "piondes2");
        assert_eq!(device.room, "Cuisine");
        assert_eq!(device.ip, "192.168.1.38");
        assert_eq!(device.web_port, 8080);
        assert_eq!(device.uuid, "11223344-5566-7788-99aa-bbccddeeff00");
    }

    #[test]
    fn ignore_les_appareils_non_piondes() {
        // Une vraie radio Frontier : headers propriétaires absents.
        let frontier = "HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.5:80/dd.xml\r\nUSN: uuid:abc::urn:x\r\n\r\n";
        assert_eq!(parse_response(frontier), None);
        // Ni les NOTIFY (seules les réponses M-SEARCH commencent par 200).
        assert_eq!(parse_response("NOTIFY * HTTP/1.1\r\n\r\n"), None);
    }

    #[test]
    fn tolerate_room_vide() {
        let sans_room = RESPONSE.replace("PIODES-LOCATION: Cuisine\r\n", "");
        let device = parse_response(&sans_room).expect("lieu optionnel");
        assert_eq!(device.room, "");
    }
}
