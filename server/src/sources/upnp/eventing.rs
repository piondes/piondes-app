//! Eventing GENA (U3 de `plans/UPNP_PLAN.md`) : abonnements
//! `SUBSCRIBE`/`UNSUBSCRIBE`/renouvellement, notifications `NOTIFY`
//! `upnp:propchange`, variable évènementielle `LastChange` (AVTransport
//! et RenderingControl ; le ConnectionManager publie son événement
//! initial seul).
//!
//! Sécurité (plan §6) : l'URL de callback est **http** et son hôte est
//! **l'adresse du pair** qui s'abonne (le renderer n'est pas un relais
//! de requêtes) ; au plus 16 abonnés par service ; un abonné qui
//! échoue 3 livraisons de suite est retiré ; les abonnements expirés
//! sont purgés. Les changements sont regroupés (fenêtre de 200 ms :
//! le dernier instantané gagne — un `LastChange` est toujours complet).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use super::soap::xml_escape;

/// Fenêtre de regroupement des changements (ne pas inonder un
/// control point qui zappe).
const COALESCE_WINDOW: Duration = Duration::from_millis(200);
/// Délai de livraison d'un NOTIFY (3 s, plan §6).
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(3);
/// Abonnés maximum par service.
const MAX_SUBSCRIBERS: usize = 16;
/// Durée d'abonnement par défaut et maximum (UPnP recommande 1800 s).
const DEFAULT_TIMEOUT_SECS: u64 = 1800;
/// Basse plancher : les clients de test peuvent demander moins.
const MIN_TIMEOUT_SECS: u64 = 30;
/// Échecs de livraison consécutifs avant retrait de l'abonné.
const MAX_CONSECUTIVE_FAILURES: u32 = 3;

/// Service porteur d'événements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Service {
    AvTransport,
    RenderingControl,
    ConnectionManager,
}

/// Service d'un chemin d'eventing (`/upnp/<name>/event`).
pub(crate) fn service_from_path(path: &str) -> Option<Service> {
    match path {
        "avt" => Some(Service::AvTransport),
        "rc" => Some(Service::RenderingControl),
        "cm" => Some(Service::ConnectionManager),
        _ => None,
    }
}

/// Rejet d'un abonnement (statut HTTP + message au pair).
#[derive(Debug)]
pub(crate) struct SubscribeError {
    pub(crate) status: u16,
    pub(crate) message: String,
}

/// Abonné GENA d'un service.
struct Subscriber {
    callback: String,
    seq: u64,
    expires: Instant,
    consecutive_failures: u32,
}

/// Changement en attente de livraison (fenêtre de regroupement) :
/// le dernier instantané gagne, une seule livraison par fenêtre.
struct Pending {
    lastchange: Option<String>,
    flush_scheduled: bool,
}

/// Partage interne (la tâche de regroupement est détachée).
struct EventingInner {
    subscribers: Mutex<HashMap<Service, HashMap<String, Subscriber>>>,
    pending: Mutex<HashMap<Service, Pending>>,
    client: reqwest::Client,
}

/// Registre d'abonnés + livraison NOTIFY. Le manager construit les
/// instantanés `LastChange` (état complet) et les publie ici ; la
/// livraison (sérialisation SEQ, échecs, expiration) est locale à ce
/// module.
pub(crate) struct Eventing {
    inner: Arc<EventingInner>,
}

impl Eventing {
    pub(crate) fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(NOTIFY_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            inner: Arc::new(EventingInner {
                subscribers: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                client,
            }),
        }
    }

    /// Nouvel abonnement : SID généré, SEQ initial 0.
    pub(crate) async fn subscribe(
        &self,
        service: Service,
        callback: String,
        timeout_secs: u64,
    ) -> Result<String, SubscribeError> {
        let mut all = self.inner.subscribers.lock().await;
        let subs = all.entry(service).or_default();
        if subs.len() >= MAX_SUBSCRIBERS {
            return Err(SubscribeError {
                status: 503,
                message: format!("trop d'abonnés ({MAX_SUBSCRIBERS} max)"),
            });
        }
        let sid = format!("uuid:{}", crate::fsapi::generate_dmr_uuid());
        subs.insert(
            sid.clone(),
            Subscriber {
                callback,
                seq: 0,
                expires: Instant::now() + Duration::from_secs(timeout_secs),
                consecutive_failures: 0,
            },
        );
        Ok(sid)
    }

    /// Renouvellement : nouveau bail pour le SID (412 s'il est inconnu).
    pub(crate) async fn renew(
        &self,
        service: Service,
        sid: &str,
        timeout_secs: u64,
    ) -> Result<(), SubscribeError> {
        let mut all = self.inner.subscribers.lock().await;
        let Some(sub) = all.get_mut(&service).and_then(|subs| subs.get_mut(sid)) else {
            return Err(SubscribeError {
                status: 412,
                message: String::from("SID inconnu"),
            });
        };
        sub.expires = Instant::now() + Duration::from_secs(timeout_secs);
        sub.consecutive_failures = 0;
        Ok(())
    }

    /// Désabonnement (silencieux : un SID déjà parti n'est pas une erreur).
    pub(crate) async fn unsubscribe(&self, service: Service, sid: &str) {
        if let Some(subs) = self.inner.subscribers.lock().await.get_mut(&service) {
            subs.remove(sid);
        }
    }

    /// Abonnés vivants (tous services) — statut public.
    pub(crate) async fn subscriber_count(&self) -> usize {
        let all = self.inner.subscribers.lock().await;
        all.values().map(HashMap::len).sum()
    }

    /// Événement initial : livré **après** la réponse de SUBSCRIBE, à
    /// l'abonné seul, SEQ 0 (GENA : l'abonné part de l'état complet).
    pub(crate) fn deliver_initial(&self, service: Service, sid: String, body: String) {
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            inner.deliver_to(service, &sid, &body).await;
        });
    }

    /// Publication : la valeur est un `LastChange` (événement
    /// échappé) — le corps NOTIFY (`<e:propertyset>` complet, ce que
    /// le pair parse) est construit ici ; livraison groupée
    /// `COALESCE_WINDOW` après la première, le dernier gagne.
    pub(crate) async fn publish(&self, service: Service, lastchange: String) {
        let mut pending = self.inner.pending.lock().await;
        let entry = pending.entry(service).or_insert(Pending {
            lastchange: None,
            flush_scheduled: false,
        });
        entry.lastchange = Some(propertyset(&lastchange));
        if !entry.flush_scheduled {
            entry.flush_scheduled = true;
            let inner = Arc::clone(&self.inner);
            tokio::spawn(async move {
                tokio::time::sleep(COALESCE_WINDOW).await;
                let body = {
                    let mut pending = inner.pending.lock().await;
                    pending.get_mut(&service).and_then(|entry| {
                        entry.flush_scheduled = false;
                        entry.lastchange.take()
                    })
                };
                if let Some(body) = body {
                    inner.deliver_all(service, &body).await;
                }
            });
        }
    }
}

impl EventingInner {
    /// Livraison à tous les abonnés vivants du service (SEQ propre à
    /// chaque abonné) ; purge des expirés, retrait après 3 échecs de
    /// suite.
    async fn deliver_all(&self, service: Service, body: &str) {
        let now = Instant::now();
        let mut all = self.subscribers.lock().await;
        let Some(subs) = all.get_mut(&service) else {
            return;
        };
        subs.retain(|_, sub| sub.expires > now);
        let mut owned = Some(body.to_string());
        let mut dead: Vec<String> = Vec::new();
        for (sid, sub) in subs.iter_mut() {
            let body = owned.get_or_insert_with(|| body.to_string());
            let seq = sub.seq;
            if notify_one(&self.client, &sub.callback, sid, seq, body).await {
                sub.consecutive_failures = 0;
            } else {
                sub.consecutive_failures += 1;
                if sub.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    dead.push(sid.clone());
                }
            }
            sub.seq = seq.wrapping_add(1);
        }
        for sid in dead {
            tracing::debug!(%sid, "UPnP : abonné silencieux retiré");
            subs.remove(&sid);
        }
    }

    /// Livraison à un abonné seul (événement initial).
    async fn deliver_to(&self, service: Service, sid: &str, body: &str) {
        let now = Instant::now();
        let mut all = self.subscribers.lock().await;
        let Some(subs) = all.get_mut(&service) else {
            return;
        };
        subs.retain(|_, sub| sub.expires > now);
        let Some(sub) = subs.get_mut(sid) else {
            return;
        };
        let seq = sub.seq;
        let ok = notify_one(&self.client, &sub.callback, sid, seq, body).await;
        sub.seq = seq.wrapping_add(1);
        if ok {
            sub.consecutive_failures = 0;
        } else {
            sub.consecutive_failures += 1;
            if sub.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                subs.remove(sid);
            }
        }
    }
}

/// Un NOTIFY `upnp:propchange` : vrai si le pair a acquitté en 2xx.
async fn notify_one(
    client: &reqwest::Client,
    callback: &str,
    sid: &str,
    seq: u64,
    body: &str,
) -> bool {
    let method = reqwest::Method::from_bytes(b"NOTIFY").unwrap_or(reqwest::Method::POST);
    let request = client
        .request(method, callback)
        .header("NT", "upnp:event")
        .header("NTS", "upnp:propchange")
        .header("SID", sid)
        .header("SEQ", seq.to_string())
        .header("CONTENT-TYPE", "text/xml; charset=\"utf-8\"")
        .body(body.to_string());
    match request.send().await {
        Ok(response) => response.status().is_success(),
        Err(err) => {
            tracing::debug!(error = %err, callback, "UPnP : NOTIFY non livré");
            false
        }
    }
}

/// Extrait l'URL de callback de l'en-tête `CALLBACK` (`<http://…/>`).
pub(crate) fn parse_callback(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Sécurité (plan §6) : l'URL de callback est **http** et son hôte
/// est **l'adresse du pair** — le renderer ne devient pas un relais de
/// requêtes vers un tiers (SSRF).
pub(crate) fn callback_allowed(callback: &str, peer: IpAddr) -> bool {
    let Some(rest) = callback.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    host == peer.to_string()
}

/// En-tête `TIMEOUT` : `Second-<n>` borné, défaut 1800 s
/// (`Second-infinite` n'existe pas pour un renderer).
pub(crate) fn parse_timeout(raw: Option<&str>) -> u64 {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_TIMEOUT_SECS;
    };
    let secs = raw
        .strip_prefix("Second-")
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(DEFAULT_TIMEOUT_SECS);
    secs.clamp(MIN_TIMEOUT_SECS, DEFAULT_TIMEOUT_SECS)
}

/// `LastChange` AVTransport : instantané complet de l'état du
/// transport. La valeur est un document XML **échappé** pour la
/// propriété texte `LastChange`. `didl` arrive déjà échappé **une
/// fois** (attribut du document interne — `didl_response`) : il est
/// inséré tel quel, pas ré-échappé.
pub(crate) fn lastchange_avt(
    transport: &str,
    status: &str,
    uri: &str,
    didl: &str,
    duration: &str,
) -> String {
    let event = format!(
        "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/AVT/\"><InstanceID val=\"0\"><TransportState val=\"{transport}\"/><TransportStatus val=\"{status}\"/><CurrentTrackURI val=\"{}\"/><CurrentTrackMetaData val=\"{didl}\"/><CurrentTrackDuration val=\"{duration}\"/></InstanceID></Event>",
        xml_escape(uri),
    );
    xml_escape(&event)
}

/// `LastChange` RenderingControl : volume et muet du canal Master.
pub(crate) fn lastchange_rc(volume: u8, muted: bool) -> String {
    let event = format!(
        "<Event xmlns=\"urn:schemas-upnp-org:metadata-1-0/RCS/\"><InstanceID val=\"0\"><Volume channel=\"Master\" val=\"{volume}\"/><Mute channel=\"Master\" val=\"{}\"/></InstanceID></Event>",
        u8::from(muted)
    );
    xml_escape(&event)
}

/// Corps NOTIFY : une propriété `LastChange` (valeur déjà échappée).
pub(crate) fn propertyset(lastchange: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\"><e:property><LastChange>{lastchange}</LastChange></e:property></e:propertyset>"
    )
}

/// Corps NOTIFY du ConnectionManager : variables évènementielles
/// simples (pas de `LastChange` dans ce service).
pub(crate) fn propertyset_cm(sink_protocol_info: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\"><e:property><SourceProtocolInfo></SourceProtocolInfo></e:property><e:property><SinkProtocolInfo>{}</SinkProtocolInfo></e:property><e:property><CurrentConnectionIDs>0</CurrentConnectionIDs></e:property></e:propertyset>",
        xml_escape(sink_protocol_info)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_est_extrait_de_ses_chevrons() {
        assert_eq!(
            parse_callback("<http://192.168.1.23:8192/dev/callback>"),
            Some(String::from("http://192.168.1.23:8192/dev/callback"))
        );
        assert_eq!(
            parse_callback("  http://192.168.1.23:8192/cb "),
            Some(String::from("http://192.168.1.23:8192/cb"))
        );
        assert_eq!(parse_callback("<>"), None);
        assert_eq!(parse_callback(""), None);
    }

    #[test]
    fn callback_http_et_hote_du_pair_uniquement() {
        let peer: IpAddr = "192.168.1.23".parse().unwrap();
        // http, hôte du pair (avec ou sans port) : accepté.
        assert!(callback_allowed("http://192.168.1.23:8192/cb", peer));
        assert!(callback_allowed("http://192.168.1.23/cb", peer));
        // https, autre hôte, localhost, fichier : refusés.
        assert!(!callback_allowed("https://192.168.1.23/cb", peer));
        assert!(!callback_allowed("http://192.168.1.99:8192/cb", peer));
        assert!(!callback_allowed("http://localhost:8192/cb", peer));
        assert!(!callback_allowed("http:///cb", peer));
    }

    #[test]
    fn timeout_est_borne() {
        assert_eq!(parse_timeout(Some("Second-1800")), 1800);
        assert_eq!(parse_timeout(Some("Second-60")), 60);
        assert_eq!(parse_timeout(Some("Second-5")), MIN_TIMEOUT_SECS);
        assert_eq!(parse_timeout(Some("Second-9999")), 1800);
        assert_eq!(parse_timeout(Some("Second-infinite")), 1800);
        assert_eq!(parse_timeout(Some("n'importe quoi")), 1800);
        assert_eq!(parse_timeout(None), 1800);
    }

    #[test]
    fn lastchange_avt_est_un_document_echappe_complet() {
        // `didl` arrive déjà échappé une fois pour l'attribut (sortie
        // de `didl_response`) : inséré tel quel dans le document.
        let xml = lastchange_avt(
            "PLAYING",
            "OK",
            "http://192.168.1.50/a.mp3",
            "&lt;DIDL-Lite/&gt;",
            "0:03:21",
        );
        assert!(xml.contains("urn:schemas-upnp-org:metadata-1-0/AVT/"));
        assert!(xml.contains("TransportState val=&quot;PLAYING&quot;"));
        assert!(xml.contains("CurrentTrackURI val=&quot;http://192.168.1.50/a.mp3&quot;"));
        // Le DIDL vit dans un attribut du document interne, puis le
        // document entier est échappé pour le texte LastChange.
        assert!(xml.contains("CurrentTrackMetaData val=&quot;&amp;lt;DIDL-Lite/&amp;gt;&quot;"));
        let body = propertyset(&xml);
        assert!(body.starts_with("<?xml"));
        assert!(body.contains("<LastChange>&lt;Event"));
        assert!(body.ends_with("</LastChange></e:property></e:propertyset>"));
    }

    #[test]
    fn lastchange_rc_porte_volume_et_muet() {
        let xml = lastchange_rc(42, true);
        assert!(xml.contains("urn:schemas-upnp-org:metadata-1-0/RCS/"));
        assert!(xml.contains("Volume channel=&quot;Master&quot; val=&quot;42&quot;"));
        assert!(xml.contains("Mute channel=&quot;Master&quot; val=&quot;1&quot;"));
        assert!(lastchange_rc(0, false).contains("val=&quot;0&quot;"));
    }

    #[tokio::test]
    async fn abonnes_expires_et_morts_sont_purges() {
        let eventing = Eventing::new();
        // Un abonné expiré : purgé à la livraison suivante.
        let sid = eventing
            .subscribe(
                Service::AvTransport,
                String::from("http://127.0.0.1:1/cb"),
                MIN_TIMEOUT_SECS,
            )
            .await
            .unwrap();
        {
            let mut all = eventing.inner.subscribers.lock().await;
            let sub = all
                .get_mut(&Service::AvTransport)
                .unwrap()
                .get_mut(&sid)
                .unwrap();
            sub.expires = Instant::now() - Duration::from_secs(1);
        }
        eventing
            .inner
            .deliver_all(Service::AvTransport, &propertyset("x"))
            .await;
        assert_eq!(eventing.subscriber_count().await, 0, "l'expiré est purgé");

        // Un abonné vivant mais injoignable (port fermé) : trois
        // échecs de suite le retirent.
        eventing
            .subscribe(
                Service::AvTransport,
                String::from("http://127.0.0.1:1/cb"),
                MIN_TIMEOUT_SECS,
            )
            .await
            .unwrap();
        for _ in 0..3 {
            eventing
                .inner
                .deliver_all(Service::AvTransport, &propertyset("x"))
                .await;
        }
        assert_eq!(
            eventing.subscriber_count().await,
            0,
            "trois échecs de suite retirent l'abonné"
        );
    }

    /// `publish` enveloppe le `LastChange` dans un corps NOTIFY
    /// complet — régression gupnp-av-cp : le corps partait sans
    /// enveloppe `propertyset` (« Start tag expected, '<' not found »).
    #[tokio::test]
    async fn publish_livre_un_corps_propertyset_complet() {
        let eventing = Eventing::new();
        let (addr, received) = crate::sources::upnp::tests::notify_sink().await;
        eventing
            .subscribe(
                Service::AvTransport,
                format!("http://{addr}/cb"),
                MIN_TIMEOUT_SECS,
            )
            .await
            .unwrap();
        eventing
            .publish(
                Service::AvTransport,
                String::from("&lt;Event test=&quot;1&quot;/&gt;"),
            )
            .await;
        tokio::time::sleep(COALESCE_WINDOW + Duration::from_millis(300)).await;
        let received = received
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(received.len(), 1);
        let body = received[0].1.clone();
        assert!(
            body.starts_with("<?xml"),
            "corps NOTIFY bien formé : {body:?}"
        );
        assert!(
            body.contains("<LastChange>&lt;Event test=&quot;1&quot;/&gt;</LastChange>"),
            "le LastChange est enveloppé : {body:?}"
        );
    }

    #[tokio::test]
    async fn trop_dabonnes_est_refuse() {
        let eventing = Eventing::new();
        for _ in 0..MAX_SUBSCRIBERS {
            eventing
                .subscribe(
                    Service::AvTransport,
                    String::from("http://127.0.0.1:1/cb"),
                    MIN_TIMEOUT_SECS,
                )
                .await
                .unwrap();
        }
        let err = eventing
            .subscribe(
                Service::AvTransport,
                String::from("http://127.0.0.1:1/cb"),
                MIN_TIMEOUT_SECS,
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 503);
    }
}
