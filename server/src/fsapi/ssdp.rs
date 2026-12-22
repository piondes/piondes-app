//! Découverte SSDP : rend piondes visible par UNDOK sur le réseau local.
//!
//! Les radios Frontier s'annoncent par SSDP (pas mDNS) avec l'URN
//! `urn:schemas-frontier-silicon-com:undok:fsapi:1` (et une seconde URN
//! « invalid »), un header custom `SPEAKER-NAME`, et des NOTIFY alive
//! périodiques. Validé par le spike : UNDOK y répond.

use std::net::Ipv4Addr;

const FSAPI_ST: &str = "urn:schemas-frontier-silicon-com:undok:fsapi:1";
const LEGACY_ST: &str = "urn:schemas-frontier-silicon-com:invalid:fsapi:1";

/// ST du M-SEARCH émis par la découverte multi-Pi (cf. `discovery`).
pub(crate) const DISCOVERY_ST: &str = FSAPI_ST;

/// « Connecte » un UDP vers une adresse publique : révèle l'IP source
/// locale sans émettre de paquet réel.
pub fn detect_lan_ip() -> Ipv4Addr {
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return Ipv4Addr::LOCALHOST;
    };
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

/// Extrait le header `ST:` d'un M-SEARCH SSDP (insensible à la casse).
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

/// Prépare la socket SSDP : bind 0.0.0.0:1900, jointure du groupe
/// multicast, passage en non bloquant, enregistrement runtime tokio.
fn try_setup_socket(mcast: &Ipv4Addr) -> Result<tokio::net::UdpSocket, std::io::Error> {
    let std_socket = std::net::UdpSocket::bind("0.0.0.0:1900")?;
    std_socket.join_multicast_v4(mcast, &Ipv4Addr::UNSPECIFIED)?;
    std_socket.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(std_socket)
}

/// Rejoint le groupe multicast SSDP (239.255.255.250:1900), répond aux
/// M-SEARCH pour les URN UNDOK et émet des NOTIFY alive périodiques.
/// Best-effort : en cas d'échec (multicast filtré, port occupé), le
/// serveur FSAPI reste joignable par IP manuelle dans l'app. Le port
/// 1900 est un cas réel au redémarrage du service : l'ancien processus
/// peut encore le tenir quelques instants — la préparation de la
/// socket est donc **retentée indéfiniment** (5 s puis 30 s) au lieu
/// d'abandonner, sinon la découverte ne reviendrait jamais.
///
/// `room` et `web_port` alimentent les headers propriétaires
/// `PIODES-LOCATION` / `PIODES-WEBPORT` : ignorés par UNDOK, lus par la
/// découverte multi-Pi (`discovery`) pour peupler le switcher du front.
pub async fn spawn(
    name: String,
    ip: Ipv4Addr,
    port: u16,
    uuid: String,
    room: String,
    web_port: u16,
) {
    let mcast = Ipv4Addr::new(239, 255, 255, 250);
    let socket = loop {
        let setup = try_setup_socket(&mcast);
        match setup {
            Ok(socket) => break socket,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "SSDP : socket indisponible (port 1900 occupé par l'ancien processus ?), nouvel essai"
                );
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let setup = try_setup_socket(&mcast);
                match setup {
                    Ok(socket) => break socket,
                    // Erreur persistante (multicast filtré, port pris
                    // par un autre service) : on continue d'essayer au
                    // rythme lent — la découverte reviendra d'elle-même
                    // si le port se libère.
                    Err(err) => {
                        tracing::warn!(error = %err, "SSDP toujours indisponible, réessai dans 30 s");
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    }
                }
            }
        }
    };

    let location = format!("http://{ip}:{port}/dd.xml");
    // L'USN identifie l'appareil : dérivé du dmruuid unique par
    // installation, sinon UNDOK fusionne plusieurs piondes en une
    // seule SmartRadio.
    let alive = format!(
        "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\nNT: {FSAPI_ST}\r\nNTS: ssdp:alive\r\nUSN: uuid:{uuid}::{FSAPI_ST}\r\nSPEAKER-NAME: {name}\r\nPIODES-LOCATION: {room}\r\nPIODES-WEBPORT: {web_port}\r\n\r\n"
    );
    tracing::info!(%ip, port, %name, "SSDP : annonce UNDOK active");

    let alive_socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .expect("bind UDP éphémère");
    let alive_target: std::net::SocketAddr = "239.255.255.250:1900".parse().expect("adresse SSDP");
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
                let Some(st) = msearch_st(&msg) else { continue };
                let matches = [FSAPI_ST, LEGACY_ST, "ssdp:all", "upnp:rootdevice"];
                if !matches.contains(&st.as_str()) {
                    continue;
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: {location}\r\nSERVER: piondes/{} UPnP/1.0\r\nST: {st}\r\nUSN: uuid:{uuid}::{st}\r\nSPEAKER-NAME: {name}\r\nPIODES-LOCATION: {room}\r\nPIODES-WEBPORT: {web_port}\r\n\r\n",
                    env!("CARGO_PKG_VERSION")
                );
                let _ = socket.send_to(response.as_bytes(), peer).await;
                tracing::debug!(%st, %peer, "SSDP : M-SEARCH répondu");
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
        assert_eq!(
            msearch_st("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n\r\n"),
            None
        );
    }
}
