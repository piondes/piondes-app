//! Service SSDP partagé (U1.1 de `plans/UPNP_PLAN.md`).
//!
//! Une **unique socket** `0.0.0.0:1900` (jointure multicast
//! 239.255.255.250) sert tous les « annonceurs » du serveur : le
//! FSAPI/UNDOK (premier annonceur, messages conservés à l'octet près,
//! cf. [`fsapi`]) et, plus tard, le renderer UPnP (U2). Un second lien
//! du port 1900 échouerait (`EADDRINUSE`) : il n'y en a plus qu'un.
//!
//! Garanties héritées de `fsapi/ssdp.rs` (E9) :
//! - reprise **indéfinie** de la socket (5 s puis 30 s) : au
//!   redémarrage du service, l'ancien processus peut encore tenir le
//!   port quelques instants ;
//! - **IP recalculée à chaque cycle** : jamais d'annonce en
//!   127.0.0.1 ; tant qu'aucune adresse utilisable n'existe, l'annonce
//!   est suspendue et revérifiée toutes les 5 s ;
//! - M-SEARCH dispatché **par annonceur** : chacun ne répond que pour
//!   ses propres ST (le LAN est chargé de bruit DIAL/ZonePlayer —
//!   cf. `plans/UPNP_SPIKE.md`) ;
//! - `NOTIFY ssdp:byebye` à l'arrêt de l'annonceur (retrait ou fin du
//!   service).

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

pub(crate) mod fsapi;

/// Groupe multicast SSDP.
const MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
/// Cadence de re-vérification sans IP utilisable (WiFi en cours
/// d'association) — comportement historique FSAPI.
const RECHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Un annonceur SSDP : tout ce que le service doit savoir pour
/// annoncer et répondre **au nom de** cet annonceur. FSAPI est le
/// premier (octet pour octet ses messages, cf. [`fsapi`]) ; le
/// renderer UPnP (U2) enregistrera le sien.
pub(crate) trait Advertiser: Send + Sync {
    /// Identifiant d'enregistrement (retrait par [`SsdpHandle::remove`]).
    fn id(&self) -> u64;
    /// Nom pour les journaux.
    fn label(&self) -> &str;
    /// LOCATION pour l'IP courante (recalculée à chaque cycle).
    fn location(&self, ip: Ipv4Addr) -> String;
    /// NT émis en NOTIFY alive (une notification par cible, par cycle).
    fn alive_targets(&self) -> Vec<String>;
    /// ST de M-SEARCH auxquels cet annonceur répond (peut contenir
    /// `ssdp:all` / `upnp:rootdevice`).
    fn search_targets(&self) -> Vec<String>;
    /// Corps du NOTIFY alive pour la cible et la LOCATION courante.
    fn alive_message(&self, target: &str, location: &str) -> String;
    /// Corps de la réponse M-SEARCH pour le ST demandé et la LOCATION
    /// courante.
    fn msearch_response(&self, st: &str, location: &str) -> String;
    /// Corps du NOTIFY byebye pour la cible.
    fn byebye_message(&self, target: &str) -> String;
    /// Délai maximal avant réponse M-SEARCH (respect de `MX`) : zéro =
    /// réponse immédiate (comportement FSAPI historique, conservé).
    fn response_delay(&self) -> Duration;
    /// Intervalle entre NOTIFY alive.
    fn alive_interval(&self) -> Duration;
}

/// Commandes internes du service.
enum Command {
    Register(Arc<dyn Advertiser>),
    /// Retrait d'annonceur (consommé par le renderer UPnP, U2).
    #[allow(dead_code)]
    Remove(u64),
}

/// Poignée du service SSDP : enregistrement/retrait d'annonceurs.
/// Clonable ; le service vit tant qu'au moins une poignée existe
/// (byebye général à la fin).
#[derive(Clone)]
pub(crate) struct SsdpHandle {
    tx: tokio::sync::mpsc::Sender<Command>,
    /// Santé du service : vraie dès que la socket 1900 est liée (la
    /// découverte vit), fausse tant que le port est tenu par un
    /// autre service (reprise 5 s puis 30 s — exposée par les
    /// statuts : l'utilisateur voit la dégradation).
    healthy: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SsdpHandle {
    /// La socket SSDP 1900 est-elle liée ? (faux = découverte
    /// dégradée, reprise en cours — pas un crash, pas de boucle
    /// serrée.)
    pub(crate) fn healthy(&self) -> bool {
        self.healthy.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl SsdpHandle {
    /// Enregistre un annonceur : il reçoit les M-SEARCH le concernant
    /// et est annoncé au prochain cycle alive.
    pub(crate) async fn register(&self, advertiser: Arc<dyn Advertiser>) {
        let _ = self.tx.send(Command::Register(advertiser)).await;
    }

    /// Retire un annonceur : `NOTIFY ssdp:byebye` émis pour chacune de
    /// ses cibles alive, puis il ne répond plus aux M-SEARCH.
    /// (Consommé par le renderer UPnP, U2.)
    #[allow(dead_code)]
    pub(crate) async fn remove(&self, id: u64) {
        let _ = self.tx.send(Command::Remove(id)).await;
    }
}

/// Démarre le service SSDP : socket unique sur 1900, boucle
/// d'annonce. Les annonceurs s'enregistrent via la poignée.
pub(crate) fn spawn() -> SsdpHandle {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let healthy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(service_loop(rx, std::sync::Arc::clone(&healthy)));
    SsdpHandle { tx, healthy }
}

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

/// Extrait le header `MX:` d'un M-SEARCH SSDP (insensible à la casse).
fn msearch_mx(msg: &str) -> Option<Duration> {
    msg.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("mx")
            .then(|| v.trim().parse::<u64>().ok())
            .flatten()
            .map(Duration::from_secs)
    })
}

/// NOTIFY alive de tous les annonceurs pour l'IP courante.
pub(crate) fn alive_messages(advertisers: &[Arc<dyn Advertiser>], ip: Ipv4Addr) -> Vec<String> {
    advertisers
        .iter()
        .flat_map(|advertiser| {
            let location = advertiser.location(ip);
            let targets = advertiser.alive_targets();
            targets
                .into_iter()
                .map(move |target| advertiser.alive_message(&target, &location))
        })
        .collect()
}

/// Réponses M-SEARCH : une par annonceur concerné par le ST,
/// appariée à son annonceur (délai de réponse).
pub(crate) fn msearch_responses(
    advertisers: &[Arc<dyn Advertiser>],
    st: &str,
    ip: Ipv4Addr,
) -> Vec<(Arc<dyn Advertiser>, String)> {
    advertisers
        .iter()
        .filter(|advertiser| advertiser.search_targets().contains(&st.to_string()))
        .map(|advertiser| {
            (
                Arc::clone(advertiser),
                advertiser.msearch_response(st, &advertiser.location(ip)),
            )
        })
        .collect()
}

/// NOTIFY byebye de toutes les cibles alive d'un annonceur.
pub(crate) fn byebye_messages(advertiser: &dyn Advertiser) -> Vec<String> {
    advertiser
        .alive_targets()
        .iter()
        .map(|target| advertiser.byebye_message(target))
        .collect()
}

/// Prépare la socket SSDP : bind 0.0.0.0:1900, jointure du groupe
/// multicast, passage en non bloquant, enregistrement runtime tokio.
fn try_setup_socket(mcast: &Ipv4Addr) -> Result<tokio::net::UdpSocket, std::io::Error> {
    let std_socket = std::net::UdpSocket::bind("0.0.0.0:1900")?;
    std_socket.join_multicast_v4(mcast, &Ipv4Addr::UNSPECIFIED)?;
    std_socket.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(std_socket)
}

/// Boucle du service : socket (reprise indéfinie 5 s puis 30 s —
/// comportement historique FSAPI), cycle alive (IP recalculée à
/// chaque cycle), dispatch des M-SEARCH par annonceur.
async fn service_loop(
    mut rx: tokio::sync::mpsc::Receiver<Command>,
    healthy: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let socket = loop {
        let setup = try_setup_socket(&MULTICAST_ADDR);
        match setup {
            Ok(socket) => break socket,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "SSDP : socket indisponible (port 1900 occupé par l'ancien processus ?), nouvel essai"
                );
                healthy.store(false, std::sync::atomic::Ordering::Relaxed);
                tokio::time::sleep(Duration::from_secs(5)).await;
                let setup = try_setup_socket(&MULTICAST_ADDR);
                match setup {
                    Ok(socket) => break socket,
                    // Erreur persistante (multicast filtré, port pris
                    // par un autre service) : on continue d'essayer au
                    // rythme lent — la découverte reviendra d'elle-même
                    // si le port se libère.
                    Err(err) => {
                        tracing::warn!(error = %err, "SSDP toujours indisponible, réessai dans 30 s");
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                }
            }
        }
    };
    healthy.store(true, std::sync::atomic::Ordering::Relaxed);
    let socket = Arc::new(socket);
    let alive_socket = match tokio::net::UdpSocket::bind("0.0.0.0:0").await {
        Ok(socket) => socket,
        Err(err) => {
            tracing::warn!(error = %err, "SSDP : bind UDP éphémère impossible, service arrêté");
            return;
        }
    };
    let alive_target = std::net::SocketAddr::from(([239, 255, 255, 250], 1900));
    let mut advertisers: Vec<Arc<dyn Advertiser>> = Vec::new();
    let mut current = detect_lan_ip();
    let mut buf = vec![0u8; 4096];
    loop {
        // Cadence : la plus courte parmi les annonceurs ; sans IP
        // utilisable, re-vérification rapide et rien d'envoyé.
        let wait = if current.is_loopback() {
            RECHECK_INTERVAL
        } else {
            advertisers
                .iter()
                .map(|advertiser| advertiser.alive_interval())
                .min()
                .unwrap_or(Duration::from_secs(30))
        };
        tokio::select! {
            maybe = rx.recv() => {
                match maybe {
                    Some(Command::Register(advertiser)) => {
                        tracing::info!(
                            annonceur = advertiser.label(),
                            id = advertiser.id(),
                            %current,
                            "SSDP : annonceur enregistré"
                        );
                        advertisers.push(advertiser);
                    }
                    Some(Command::Remove(id)) => {
                        if let Some(position) = advertisers.iter().position(|a| a.id() == id) {
                            let advertiser = advertisers.remove(position);
                            for byebye in byebye_messages(advertiser.as_ref()) {
                                let _ = alive_socket
                                    .send_to(byebye.as_bytes(), alive_target)
                                    .await;
                            }
                            tracing::info!(annonceur = advertiser.label(), "SSDP : annonceur retiré (byebye émis)");
                        }
                    }
                    // Toutes les poignées sont tombées (arrêt du
                    // serveur) : byebye général, service terminé.
                    None => {
                        for advertiser in &advertisers {
                            for byebye in byebye_messages(advertiser.as_ref()) {
                                let _ = alive_socket
                                    .send_to(byebye.as_bytes(), alive_target)
                                    .await;
                            }
                        }
                        tracing::info!("SSDP : service arrêté (byebye émis pour tous les annonceurs)");
                        return;
                    }
                }
            }
            _ = tokio::time::sleep(wait) => {
                let now = detect_lan_ip();
                if now != current {
                    if now.is_loopback() {
                        tracing::warn!("SSDP : plus d'adresse réseau utilisable, annonce suspendue");
                    } else {
                        tracing::info!(ip = %now, "SSDP : adresse réseau changée, annonce mise à jour");
                    }
                    current = now;
                }
                if current.is_loopback() {
                    continue;
                }
                for alive in alive_messages(&advertisers, current) {
                    let _ = alive_socket.send_to(alive.as_bytes(), alive_target).await;
                }
            }
            result = socket.recv_from(&mut buf) => {
                let Ok((len, peer)) = result else { continue };
                let msg = String::from_utf8_lossy(&buf[..len]).to_string();
                let Some(st) = msearch_st(&msg) else { continue };
                // Sans IP utilisable, ne pas répondre : une LOCATION
                // en 127.0.0.1 empoisonnerait les caches des autres
                // appareils.
                if current.is_loopback() {
                    continue;
                }
                let responses = msearch_responses(&advertisers, &st, current);
                for (advertiser, response) in responses {
                    let delay = advertiser.response_delay();
                    if delay.is_zero() {
                        let _ = socket.send_to(response.as_bytes(), peer).await;
                        tracing::debug!(%st, %peer, "SSDP : M-SEARCH répondu");
                    } else {
                        // Respect de MX : réponse différée d'un délai
                        // pseudo-aléatoire ≤ min(delay, MX).
                        let mx = msearch_mx(&msg).unwrap_or(delay);
                        let max = delay.min(mx).as_millis().max(1) as u64;
                        let jitter = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.subsec_millis() as u64 % max)
                            .unwrap_or(0);
                        let socket = Arc::clone(&socket);
                        let st = st.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(jitter)).await;
                            let _ = socket.send_to(response.as_bytes(), peer).await;
                            tracing::debug!(%st, %peer, "SSDP : M-SEARCH répondu (différé)");
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Annonceur de test minimal (label « upnp »).
    struct FakeUpnp {
        id: u64,
    }

    impl Advertiser for FakeUpnp {
        fn id(&self) -> u64 {
            self.id
        }
        fn label(&self) -> &str {
            "upnp-test"
        }
        fn location(&self, ip: Ipv4Addr) -> String {
            format!("http://{ip}:8030/dd.xml")
        }
        fn alive_targets(&self) -> Vec<String> {
            vec![
                String::from("upnp:rootdevice"),
                String::from("urn:schemas-upnp-org:device:MediaRenderer:1"),
            ]
        }
        fn search_targets(&self) -> Vec<String> {
            vec![
                String::from("ssdp:all"),
                String::from("upnp:rootdevice"),
                String::from("urn:schemas-upnp-org:device:MediaRenderer:1"),
            ]
        }
        fn alive_message(&self, target: &str, location: &str) -> String {
            format!("NOTIFY alive {target} @ {location}\r\n")
        }
        fn msearch_response(&self, st: &str, location: &str) -> String {
            format!("200 OK ST: {st} @ {location}\r\n")
        }
        fn byebye_message(&self, target: &str) -> String {
            format!("NOTIFY byebye {target}\r\n")
        }
        fn response_delay(&self) -> Duration {
            Duration::from_millis(100)
        }
        fn alive_interval(&self) -> Duration {
            Duration::from_secs(30)
        }
    }

    fn fsapi_advertiser() -> Arc<dyn Advertiser> {
        Arc::new(crate::ssdp::fsapi::FsapiAdvertiser::new(
            "Salon".into(),
            80,
            "uuid-42".into(),
            "Salon".into(),
            8080,
        ))
    }

    #[test]
    fn extrait_le_header_st_dun_msearch() {
        let msg = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 3\r\nST: urn:schemas-frontier-silicon-com:undok:fsapi:1\r\n\r\n";
        assert_eq!(
            msearch_st(msg).as_deref(),
            Some("urn:schemas-frontier-silicon-com:undok:fsapi:1")
        );
        assert_eq!(msearch_mx(msg), Some(Duration::from_secs(3)));
    }

    #[test]
    fn ignore_les_autres_messages() {
        assert_eq!(msearch_st("NOTIFY * HTTP/1.1\r\nST: x\r\n\r\n"), None);
        assert_eq!(
            msearch_st("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n\r\n"),
            None
        );
    }

    /// U1.1 : un M-SEARCH `ssdp:all` reçoit une réponse **par
    /// annonceur concerné**.
    #[test]
    fn msearch_ssdp_all_une_reponse_par_annonceur() {
        let advertisers: Vec<Arc<dyn Advertiser>> =
            vec![fsapi_advertiser(), Arc::new(FakeUpnp { id: 2 })];
        let responses =
            msearch_responses(&advertisers, "ssdp:all", "192.168.1.38".parse().unwrap());
        assert_eq!(responses.len(), 2, "fsapi + upnp répondent tous deux");
        assert!(responses[0].1.contains("ST: ssdp:all"));
        assert!(responses[0].1.contains("SPEAKER-NAME: Salon"));
        assert!(responses[1].1.contains("ST: ssdp:all"));
        assert!(responses[1].1.contains("@ http://192.168.1.38:8030/dd.xml"));
    }

    /// U1.1 : un M-SEARCH sur l'URN FSAPI ne reçoit QUE la réponse
    /// FSAPI — même avec un second annonceur enregistré.
    #[test]
    fn msearch_urn_fsapi_une_seule_reponse() {
        let advertisers: Vec<Arc<dyn Advertiser>> =
            vec![fsapi_advertiser(), Arc::new(FakeUpnp { id: 2 })];
        let responses = msearch_responses(
            &advertisers,
            "urn:schemas-frontier-silicon-com:undok:fsapi:1",
            "192.168.1.38".parse().unwrap(),
        );
        assert_eq!(responses.len(), 1);
        assert!(responses[0].1.contains("SPEAKER-NAME: Salon"));
    }

    /// U1.1 : un ST inconnu (bruit DIAL) ne reçoit aucune réponse.
    #[test]
    fn msearch_st_inconnu_aucune_reponse() {
        let advertisers: Vec<Arc<dyn Advertiser>> =
            vec![fsapi_advertiser(), Arc::new(FakeUpnp { id: 2 })];
        let responses = msearch_responses(
            &advertisers,
            "urn:dial-multiscreen-org:service:dial:1",
            "192.168.1.38".parse().unwrap(),
        );
        assert!(responses.is_empty());
    }

    /// U1.1 : le retrait d'un annonceur émet un byebye par cible alive.
    #[test]
    fn byebye_par_cible_alive() {
        let upnp = FakeUpnp { id: 2 };
        let messages = byebye_messages(&upnp);
        assert_eq!(messages.len(), 2);
        assert!(messages[0].contains("NOTIFY byebye upnp:rootdevice"));
        assert!(messages[1].contains("NOTIFY byebye urn:schemas-upnp-org:device:MediaRenderer:1"));
    }

    /// U1.1 : les alive couvrent toutes les cibles de tous les
    /// annonceurs, avec la LOCATION de chacun.
    #[test]
    fn alive_couvre_tous_les_annonceurs() {
        let advertisers: Vec<Arc<dyn Advertiser>> =
            vec![fsapi_advertiser(), Arc::new(FakeUpnp { id: 2 })];
        let messages = alive_messages(&advertisers, "192.168.1.38".parse().unwrap());
        assert_eq!(messages.len(), 3, "1 fsapi + 2 upnp");
        assert!(messages[0].starts_with("NOTIFY * HTTP/1.1"));
        assert!(messages[0].contains("NT: urn:schemas-frontier-silicon-com:undok:fsapi:1"));
        assert!(messages[1].contains("upnp:rootdevice"));
        assert!(messages[2].contains("MediaRenderer:1"));
    }
}
