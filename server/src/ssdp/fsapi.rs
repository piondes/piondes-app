//! Annonceur SSDP FSAPI/UNDOK : rend piondes visible par UNDOK sur le
//! réseau local. Premier annonceur du service SSDP partagé (U1.1 de
//! `plans/UPNP_PLAN.md`) : les messages sont repris **à l'octet près**
//! de l'ancien `fsapi/ssdp.rs` — l'app UNDOK et la découverte multi-Pi
//! (`discovery`) ne doivent voir aucune différence.
//!
//! Les radios Frontier s'annoncent par SSDP (pas mDNS) avec l'URN
//! `urn:schemas-frontier-silicon-com:undok:fsapi:1` (et une seconde URN
//! « invalid »), un header custom `SPEAKER-NAME`, et des NOTIFY alive
//! périodiques. Validé par le spike : UNDOK y répond.
//!
//! `room` et `web_port` alimentent les headers propriétaires
//! `PIODES-LOCATION` / `PIODES-WEBPORT` : ignorés par UNDOK, lus par la
//! découverte multi-Pi (`discovery`) pour peupler le switcher du front.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::Advertiser;

const FSAPI_ST: &str = "urn:schemas-frontier-silicon-com:undok:fsapi:1";
const LEGACY_ST: &str = "urn:schemas-frontier-silicon-com:invalid:fsapi:1";

/// ST du M-SEARCH émis par la découverte multi-Pi (cf. `discovery`).
pub(crate) const DISCOVERY_ST: &str = FSAPI_ST;

/// Compteur d'ids d'annonceurs FSAPI (un par instance serveur).
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// LOCATION du manifest : http://<ip>:<port>/dd.xml.
fn location_of(ip: Ipv4Addr, port: u16) -> String {
    format!("http://{ip}:{port}/dd.xml")
}

/// Message NOTIFY alive complet (cache 1800 s, comme une radio
/// Frontier).
fn alive_msg(location: &str, name: &str, uuid: &str, room: &str, web_port: u16) -> String {
    format!(
        "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\nNT: {FSAPI_ST}\r\nNTS: ssdp:alive\r\nUSN: uuid:{uuid}::{FSAPI_ST}\r\nSPEAKER-NAME: {name}\r\nPIODES-LOCATION: {room}\r\nPIODES-WEBPORT: {web_port}\r\n\r\n"
    )
}

/// Réponse à un M-SEARCH avec le ST demandé.
fn msearch_response(
    location: &str,
    st: &str,
    name: &str,
    uuid: &str,
    room: &str,
    web_port: u16,
) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nSERVER: piondes/{} UPnP/1.0\r\nST: {st}\r\nUSN: uuid:{uuid}::{st}\r\nSPEAKER-NAME: {name}\r\nPIODES-LOCATION: {room}\r\nPIODES-WEBPORT: {web_port}\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    )
}

/// L'USN identifie l'appareil : dérivé du dmruuid unique par
/// installation, sinon UNDOK fusionne plusieurs piondes en une
/// seule SmartRadio.
pub(crate) struct FsapiAdvertiser {
    id: u64,
    name: String,
    port: u16,
    uuid: String,
    room: String,
    web_port: u16,
}

impl FsapiAdvertiser {
    pub(crate) fn new(name: String, port: u16, uuid: String, room: String, web_port: u16) -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            name,
            port,
            uuid,
            room,
            web_port,
        }
    }
}

impl Advertiser for FsapiAdvertiser {
    fn id(&self) -> u64 {
        self.id
    }
    fn label(&self) -> &str {
        "fsapi"
    }
    fn location(&self, ip: Ipv4Addr) -> String {
        location_of(ip, self.port)
    }
    fn alive_targets(&self) -> Vec<String> {
        vec![FSAPI_ST.to_string()]
    }
    fn search_targets(&self) -> Vec<String> {
        vec![
            FSAPI_ST.to_string(),
            LEGACY_ST.to_string(),
            String::from("ssdp:all"),
            String::from("upnp:rootdevice"),
        ]
    }
    fn alive_message(&self, _target: &str, location: &str) -> String {
        alive_msg(location, &self.name, &self.uuid, &self.room, self.web_port)
    }
    fn msearch_response(&self, st: &str, location: &str) -> String {
        msearch_response(
            location,
            st,
            &self.name,
            &self.uuid,
            &self.room,
            self.web_port,
        )
    }
    fn byebye_message(&self, target: &str) -> String {
        format!(
            "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nNT: {target}\r\nNTS: ssdp:byebye\r\nUSN: uuid:{}::{target}\r\n\r\n",
            self.uuid
        )
    }
    /// Réponse immédiate (comportement FSAPI historique, conservé).
    fn response_delay(&self) -> Duration {
        Duration::ZERO
    }
    fn alive_interval(&self) -> Duration {
        Duration::from_secs(30)
    }
}

#[cfg(test)]
mod tests {
    use super::{location_of, Advertiser, FsapiAdvertiser, FSAPI_ST};

    fn advertiser() -> FsapiAdvertiser {
        FsapiAdvertiser::new("Salon".into(), 80, "uuid-42".into(), "Salon".into(), 8080)
    }

    #[test]
    fn location_utilise_lip_passee_en_argument() {
        assert_eq!(
            location_of("127.0.0.1".parse().unwrap(), 80),
            "http://127.0.0.1:80/dd.xml"
        );
        assert_eq!(
            location_of("192.168.1.38".parse().unwrap(), 8080),
            "http://192.168.1.38:8080/dd.xml"
        );
    }

    #[test]
    fn alive_contient_location_et_identifiants() {
        let advertiser = advertiser();
        let alive =
            advertiser.alive_message(FSAPI_ST, &location_of("192.168.1.38".parse().unwrap(), 80));
        assert!(alive.contains("LOCATION: http://192.168.1.38:80/dd.xml\r\n"));
        assert!(alive.contains(&format!("NT: {FSAPI_ST}\r\n")));
        assert!(alive.contains("USN: uuid:uuid-42::"));
        assert!(alive.contains("SPEAKER-NAME: Salon\r\n"));
        assert!(alive.contains("PIODES-WEBPORT: 8080\r\n"));
    }

    #[test]
    fn msearch_reponse_reflete_lip_courante() {
        // Simule un changement d'IP : la réponse doit porter la
        // nouvelle adresse, pas celle du démarrage.
        let advertiser = advertiser();
        let response = advertiser
            .msearch_response(FSAPI_ST, &location_of("192.168.1.99".parse().unwrap(), 80));
        assert!(response.contains("LOCATION: http://192.168.1.99:80/dd.xml\r\n"));
        assert!(response.contains(&format!("ST: {FSAPI_ST}\r\n")));
        assert!(response.contains("USN: uuid:uuid-42::"));
        // Aucune trace de l'ancienne IP du boot.
        assert!(!response.contains("127.0.0.1"));
    }

    /// U1.1 : la réponse à `ssdp:all` porte bien `ST: ssdp:all` (le ST
    /// demandé, pas l'URN FSAPI).
    #[test]
    fn msearch_ssdp_all_reflete_le_st_demande() {
        let advertiser = advertiser();
        let response = advertiser.msearch_response(
            "ssdp:all",
            &location_of("192.168.1.38".parse().unwrap(), 80),
        );
        assert!(response.contains("ST: ssdp:all\r\n"));
        assert!(response.contains("USN: uuid:uuid-42::ssdp:all\r\n"));
    }

    /// U1.1 : le byebye cite l'USN complet (uuid::NT) pour que les
    /// caches expirent proprement à l'arrêt.
    #[test]
    fn byebye_cite_lusn_complet() {
        let advertiser = advertiser();
        let byebye = advertiser.byebye_message(FSAPI_ST);
        assert!(byebye.starts_with("NOTIFY * HTTP/1.1\r\n"));
        assert!(byebye.contains(&format!("NT: {FSAPI_ST}\r\n")));
        assert!(byebye.contains("NTS: ssdp:byebye\r\n"));
        assert!(byebye.contains(&format!("USN: uuid:uuid-42::{FSAPI_ST}\r\n")));
    }
}
