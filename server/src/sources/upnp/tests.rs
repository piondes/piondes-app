//! Tests U2/U3 (plans/UPNP_PLAN.md §5-6) : machine d'états avec faux
//! lecteur, régressions G1/G2 transposées, sécurité des URI, routeur
//! SOAP, eventing GENA (faux control point HTTP local) et métadonnées
//! ICY. Aucun mpv requis (CI sans lecteur installé).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use super::player::UpnpPlayer;
use super::{TransportState, TransportStatus, UpnpManager};
use crate::config::Config;

/// Faux lecteur injectable : enregistre tout, comportement pilotable
/// par les tests (gate de lancement, erreur de play, position, eof).
pub(crate) struct FakePlayer {
    plays: std::sync::Mutex<Vec<(String, f64)>>,
    pub stops: AtomicUsize,
    pub pauses: AtomicUsize,
    pub seeks: std::sync::Mutex<Vec<f64>>,
    running: AtomicBool,
    pub eof: AtomicBool,
    paused: AtomicBool,
    position: std::sync::Mutex<(Option<f64>, Option<f64>)>,
    /// Err jouée par `play` (None = succès).
    pub play_error: std::sync::Mutex<Option<String>>,
    /// Si posé, `play` attend `true` sur ce canal avant de répondre
    /// (lancement en vol contrôlé par le test).
    pub play_gate: std::sync::Mutex<Option<tokio::sync::watch::Receiver<bool>>>,
    /// Titre ICY simulé du flux (propriété `metadata`).
    pub icy_title: std::sync::Mutex<Option<String>>,
}

impl Default for FakePlayer {
    fn default() -> Self {
        Self {
            plays: std::sync::Mutex::new(Vec::new()),
            stops: AtomicUsize::new(0),
            pauses: AtomicUsize::new(0),
            seeks: std::sync::Mutex::new(Vec::new()),
            running: AtomicBool::new(false),
            eof: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            position: std::sync::Mutex::new((None, None)),
            play_error: std::sync::Mutex::new(None),
            play_gate: std::sync::Mutex::new(None),
            icy_title: std::sync::Mutex::new(None),
        }
    }
}

impl UpnpPlayer for FakePlayer {
    fn play<'a>(
        &'a self,
        uri: String,
        start_at: f64,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            self.plays
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((uri, start_at));
            // Le récepteur est cloné hors du garde : aucun verrou ne
            // vit à travers l'await (future Send).
            let gate = self
                .play_gate
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(mut gate) = gate {
                let _ = gate.wait_for(|release| *release).await;
            }
            if let Some(err) = self
                .play_error
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
            {
                return Err(err);
            }
            self.running.store(true, Ordering::Relaxed);
            Ok(())
        })
    }

    fn pause<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            self.pauses.fetch_add(1, Ordering::Relaxed);
            self.paused.store(true, Ordering::Relaxed);
        })
    }

    fn resume<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            self.paused.store(false, Ordering::Relaxed);
        })
    }

    fn seek<'a>(
        &'a self,
        position: f64,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            self.seeks
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(position);
            Ok(())
        })
    }

    fn stop<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            self.stops.fetch_add(1, Ordering::Relaxed);
            self.running.store(false, Ordering::Relaxed);
            self.paused.store(false, Ordering::Relaxed);
            self.eof.store(false, Ordering::Relaxed);
        })
    }

    fn position<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = (Option<f64>, Option<f64>)> + Send + 'a>> {
        Box::pin(async move { *self.position.lock().unwrap_or_else(|p| p.into_inner()) })
    }

    fn paused<'a>(&'a self) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.paused.load(Ordering::Relaxed) })
    }

    fn eof<'a>(&'a self) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.eof.load(Ordering::Relaxed) })
    }

    fn icy_title<'a>(&'a self) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            self.icy_title
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        })
    }

    fn running<'a>(&'a self) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.running.load(Ordering::Relaxed) })
    }
}

use std::future::Future;
use std::pin::Pin;

/// Config de test : renderer activé (les actions SOAP vérifient la
/// configuration pour le statut, pas pour l'autorisation).
fn upnp_test_config() -> Config {
    Config {
        upnp_enabled: true,
        ..Config::default()
    }
}

/// Manager de test : config en mémoire, faux lecteur, bus d'événements,
/// service SSDP fantôme (les tests ne l'écoutent pas).
fn test_manager(player: FakePlayer) -> (Arc<UpnpManager>, FakePlayerRef) {
    let config = Arc::new(tokio::sync::RwLock::new(upnp_test_config()));
    let (events, _rx) = tokio::sync::broadcast::channel(16);
    let manager = Arc::new(UpnpManager::with_player(
        config,
        std::env::temp_dir().join("piondes-upnp-test.toml"),
        events,
        crate::ssdp::spawn(),
        Box::new(player),
    ));
    // La poignée du faux lecteur (le manager garde la box).
    let r = FakePlayerRef;
    (manager, r)
}

/// Poignée vers le faux lecteur d'un manager de test (les compteurs
/// vivent dans la box du manager ; on y accède par les états observables).
struct FakePlayerRef;

fn set_uri_args(uri: &str) -> HashMap<String, String> {
    HashMap::from([
        (String::from("InstanceID"), String::from("0")),
        (String::from("CurrentURI"), String::from(uri)),
        (
            String::from("CurrentURIMetaData"),
            String::from(
                "&lt;DIDL-Lite xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&quot;&gt;&lt;item&gt;&lt;dc:title xmlns:dc=&quot;http://purl.org/dc/elements/1.1/&quot;&gt;Radio test&lt;/dc:title&gt;&lt;/item&gt;&lt;/DIDL-Lite&gt;",
            ),
        ),
    ])
}

#[tokio::test]
async fn machine_detats_set_play_pause_seek_stop() {
    let (manager, _) = test_manager(FakePlayer::default());
    // Play sans URI : 701.
    let err = manager.avt_play().await.unwrap_err();
    assert_eq!(err.code, 701);
    // Set : mémorise sans lancer (STOPPED).
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/radio.aac"))
        .await
        .unwrap();
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::Stopped
    );
    // Play : PLAYING.
    manager.avt_play().await.unwrap();
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::Playing
    );
    let status = manager.status().await;
    assert_eq!(status.title.as_deref(), Some("Radio test"));
    assert_eq!(status.transport, "PLAYING");
    // Pause : PAUSED_PLAYBACK ; pause depuis pause : idempotent
    // (des control points renvoient Pause avant que l'événement
    // d'état arrive — gupnp-av-cp).
    manager.avt_pause().await.unwrap();
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::PausedPlayback
    );
    manager.avt_pause().await.unwrap();
    // Seek REL_TIME.
    let seek_args = HashMap::from([
        (String::from("Unit"), String::from("REL_TIME")),
        (String::from("Target"), String::from("0:01:30")),
    ]);
    manager.avt_seek(&seek_args).await.unwrap();
    // Seek TRACK_NR : 711.
    let bad_seek = HashMap::from([
        (String::from("Unit"), String::from("TRACK_NR")),
        (String::from("Target"), String::from("2")),
    ]);
    assert_eq!(manager.avt_seek(&bad_seek).await.unwrap_err().code, 711);
    // Stop : STOPPED, lecteur arrêté.
    manager.avt_stop().await.unwrap();
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::Stopped
    );
}

#[tokio::test]
async fn echec_de_lancement_rapporte() {
    let (manager, _) = test_manager(FakePlayer::default());
    // Brancher le faux lecteur du manager pour l'erreur : le faux
    // lecteur est dans la box du manager — on pilote via play_error du
    // lecteur partagé. Pour ce test, un faux dédié suffit : on le
    // recrée avec l'erreur posée.
    drop(manager);
    let player = FakePlayer::default();
    *player.play_error.lock().unwrap_or_else(|p| p.into_inner()) = Some("mpv introuvable".into());
    let config = Arc::new(tokio::sync::RwLock::new(upnp_test_config()));
    let (events, _rx) = tokio::sync::broadcast::channel(16);
    let manager = UpnpManager::with_player(
        config,
        std::env::temp_dir().join("piondes-upnp-test.toml"),
        events,
        crate::ssdp::spawn(),
        Box::new(player),
    );
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/x.mp3"))
        .await
        .unwrap();
    let err = manager.avt_play().await.unwrap_err();
    assert_eq!(err.code, 501, "échec de lancement = 501 rapporté");
    let inner = manager.inner.lock().await;
    assert_eq!(inner.transport, TransportState::Stopped);
    assert_eq!(inner.status, TransportStatus::ErrorOccurred);
    assert!(inner.error.is_some());
}

/// G1 transposé : `stop_playback` (exclusivité des sources) pendant un
/// lancement en vol — la tâche réveillée ne lance rien, le hook
/// d'exclusivité n'est jamais appelé.
#[tokio::test]
async fn stop_playback_pendant_lancement_ne_lance_rien() {
    let player = FakePlayer::default();
    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    *player.play_gate.lock().unwrap_or_else(|p| p.into_inner()) = Some(gate_rx);
    let config = Arc::new(tokio::sync::RwLock::new(upnp_test_config()));
    let (events, _rx) = tokio::sync::broadcast::channel(16);
    let manager = Arc::new(UpnpManager::with_player(
        config,
        std::env::temp_dir().join("piondes-upnp-test.toml"),
        events,
        crate::ssdp::spawn(),
        Box::new(player),
    ));
    let manager_for_play = Arc::clone(&manager);
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/live.aac"))
        .await
        .unwrap();
    manager
        .set_streaming_started_hook(Arc::new(move || {
            // Fire-and-forget : marque via un compteur statique (les
            // hooks sont `Fn`, pas `FnMut`).
            HOOK_COUNT.fetch_add(1, Ordering::Relaxed);
        }))
        .await;
    // Play en vol (bloqué sur la gate).
    let play_task = tokio::spawn(async move { manager_for_play.avt_play().await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // L'utilisateur lance DAB+ : exclusivité → stop_playback.
    HOOK_COUNT.store(0, Ordering::Relaxed);
    manager.stop_playback().await;
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::Stopped
    );
    // La porte s'ouvre : la tâche reprend, sa génération est périmée.
    let _ = gate_tx.send(true);
    let _ = play_task.await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        HOOK_COUNT.load(Ordering::Relaxed),
        0,
        "le hook d'exclusivité ne doit jamais être appelé par une tâche périmée"
    );
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::Stopped
    );
}

/// Compteur global de hook (les hooks sont `Fn`, pas `FnMut`).
static HOOK_COUNT: AtomicUsize = AtomicUsize::new(0);

/// G2 transposé : deux Set+Play rapprochés — le second l'emporte, le
/// lecteur du premier est arrêté, l'état n'est jamais effacé par la
/// tâche périmée.
#[tokio::test]
async fn deux_play_rapproches_le_second_gagne() {
    let player = FakePlayer::default();
    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    *player.play_gate.lock().unwrap_or_else(|p| p.into_inner()) = Some(gate_rx);
    let config = Arc::new(tokio::sync::RwLock::new(upnp_test_config()));
    let (events, _rx) = tokio::sync::broadcast::channel(16);
    let manager = Arc::new(UpnpManager::with_player(
        config,
        std::env::temp_dir().join("piondes-upnp-test.toml"),
        events,
        crate::ssdp::spawn(),
        Box::new(player),
    ));
    HOOK_COUNT.store(0, Ordering::Relaxed);
    manager
        .set_streaming_started_hook(Arc::new(|| {
            HOOK_COUNT.fetch_add(1, Ordering::Relaxed);
        }))
        .await;
    // Premier média : play en vol (gate fermée).
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/a.mp3"))
        .await
        .unwrap();
    let manager_a = Arc::clone(&manager);
    let first = tokio::spawn(async move { manager_a.avt_play().await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    // Zap : second média, play immédiat (gate ouverte).
    let _ = gate_tx.send(true);
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/b.mp3"))
        .await
        .unwrap();
    let second = manager.avt_play().await;
    // Le premier se réveille périmé : son lecteur éventuel est arrêté,
    // l'état du second reste PLAYING.
    let _ = first.await;
    assert!(second.is_ok(), "le second Play réussit : {second:?}");
    let inner = manager.inner.lock().await;
    assert_eq!(inner.transport, TransportState::Playing);
    assert_eq!(
        inner.media.as_ref().unwrap().uri,
        "http://192.168.1.50/b.mp3",
        "le média du second Play survit"
    );
    assert_eq!(
        HOOK_COUNT.load(Ordering::Relaxed),
        1,
        "un seul passage à PLAYING"
    );
}

/// Sécurité (D6) : seules les URI http/https vers des hôtes non
/// locaux passent — le renderer n'est pas un relais vers l'API locale.
#[test]
fn validation_des_uri() {
    for refused in [
        "file:///etc/passwd",
        "ftp://192.168.1.50/x",
        "rtsp://192.168.1.50/x",
        "data:text/plain,x",
        "http://127.0.0.1:8080/fsapi",
        "http://localhost/x",
        "http://Pi.LOCAlHOst/x",
        "http://[::1]/x",
        "http://169.254.1.1/x",
        "http://[fe80::1]/x",
        "http:///",
        "chaîne sans schéma",
    ] {
        let err = super::validate_uri(refused).unwrap_err();
        assert!(
            err.code == 714 || err.code == 716,
            "{refused} : code {} inattendu",
            err.code
        );
    }
    for accepted in [
        "http://192.168.1.50/radio.aac",
        "https://stream.example.com/x",
        "http://[2001:db8::1]/x",
        "http://192.168.1.50:8000/x",
    ] {
        super::validate_uri(accepted).unwrap_or_else(|err| panic!("{accepted} refusé : {err}"));
    }
}

/// Routeur : description, SCPD, contrôle SOAP complet (une requête
/// réelle par action clé), erreurs, eventing 501, corps borné.
#[tokio::test]
async fn routeur_soap_de_bout_en_bout() {
    use http_body_util::BodyExt;
    use tower::util::ServiceExt;

    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());

    // Description : 200, MediaRenderer, UDN.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/upnp/desc.xml")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("MediaRenderer:1"));
    assert!(body.contains("<UDN>uuid:"));

    // SCPD.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/upnp/avt/scpd.xml")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);

    // Contrôle : SetAVTransportURI + Play (séquence BubbleUPnP).
    let set_uri = r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:SetAVTransportURI xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><InstanceID>0</InstanceID><CurrentURI>http://192.168.1.50/radio.aac</CurrentURI><CurrentURIMetaData></CurrentURIMetaData></u:SetAVTransportURI></s:Body></s:Envelope>"#;
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/upnp/avt/control")
                .header(
                    "SOAPACTION",
                    "\"urn:schemas-upnp-org:service:AVTransport:1#SetAVTransportURI\"",
                )
                .header("content-type", "text/xml")
                .body(axum::body::Body::from(set_uri))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("<u:SetAVTransportURIResponse"), "{body}");

    // URI interdite : faute 714.
    let evil = set_uri.replace("http://192.168.1.50/radio.aac", "file:///etc/passwd");
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/upnp/avt/control")
                .header(
                    "SOAPACTION",
                    "\"urn:schemas-upnp-org:service:AVTransport:1#SetAVTransportURI\"",
                )
                .body(axum::body::Body::from(evil))
                .unwrap(),
        )
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("<errorCode>714</errorCode>"), "{body}");

    // Action inconnue : 401.
    let unknown = set_uri.replace("SetAVTransportURI", "Frobnicate");
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/upnp/avt/control")
                .header(
                    "SOAPACTION",
                    "\"urn:schemas-upnp-org:service:AVTransport:1#Frobnicate\"",
                )
                .body(axum::body::Body::from(unknown))
                .unwrap(),
        )
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&body).contains("<errorCode>401</errorCode>"));

    // Eventing GENA (U3) : SUBSCRIBE sans NT/CALLBACK → 400.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("SUBSCRIBE")
                .uri("/upnp/avt/event")
                .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    "127.0.0.1:54321".parse().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    // Corps > 64 Kio : rejeté (413), jamais parsé.
    let huge = format!("<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><u:Play xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\"><X>{}</X></u:Play></s:Body></s:Envelope>", "x".repeat(100_000));
    let response = app
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/upnp/avt/control")
                .header(
                    "SOAPACTION",
                    "\"urn:schemas-upnp-org:service:AVTransport:1#Play\"",
                )
                .body(axum::body::Body::from(huge))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 413, "corps SOAP borné à 64 Kio");
}

/// La machine d'états ne ment jamais : PLAYING sans lecteur vivant
/// est corrigé par GetTransportInfo (l'état se lit sur le lecteur).
#[tokio::test]
async fn jamais_playing_sans_lecteur_vivant() {
    let (manager, _) = test_manager(FakePlayer::default());
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/x.mp3"))
        .await
        .unwrap();
    manager.avt_play().await.unwrap();
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::Playing
    );
    // Le lecteur meurt (crash simulé par l'arrêt direct du faux).
    manager.player.read().await.stop().await;
    // GetTransportInfo corrige : STOPPED + ERROR_OCCURRED.
    let body = manager.avt_get_transport_info().await.unwrap();
    assert!(body.contains("STOPPED"), "{body}");
    assert!(body.contains("ERROR_OCCURRED"), "{body}");
}

// ---------------------------------------------------------------------------
// U3 : eventing GENA (abonnements, sécurité du callback, regroupement,
// SEQ) et métadonnées ICY. Un faux control point HTTP local reçoit les
// NOTIFY (aucun réseau externe).

/// Notifications enregistrées par le récepteur : (SEQ, corps).
type RecordedNotify = Vec<(Option<u64>, String)>;

/// Récepteur NOTIFY local (faux control point) : sert l'URL de
/// callback sur un port éphémère et enregistre (SEQ, corps).
/// `pub(crate)` : le module `eventing` l'utilise pour ses tests.
pub(crate) async fn notify_sink() -> (std::net::SocketAddr, Arc<std::sync::Mutex<RecordedNotify>>) {
    let received: Arc<std::sync::Mutex<RecordedNotify>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let received_for_handler = Arc::clone(&received);
    let app = axum::Router::new().fallback(move |req: axum::http::Request<axum::body::Body>| {
        let received = Arc::clone(&received_for_handler);
        async move {
            let seq = req
                .headers()
                .get("SEQ")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            let body = req.into_parts().1;
            let bytes = axum::body::to_bytes(body, 64 * 1024)
                .await
                .unwrap_or_default();
            received
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((seq, String::from_utf8_lossy(&bytes).to_string()));
            axum::http::StatusCode::OK
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, received)
}

/// Attend que le récepteur ait collecté `n` notifications (2 s max).
async fn attendre_notify(received: &Arc<std::sync::Mutex<RecordedNotify>>, n: usize) {
    for _ in 0..40 {
        if received.lock().unwrap_or_else(|p| p.into_inner()).len() >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Requête SUBSCRIBE vers le routeur (l'adresse du pair est
/// l'extension ConnectInfo — 127.0.0.1 en test).
async fn subscribe_request(
    app: &axum::Router,
    service: &str,
    callback: &str,
    extra_headers: &[(&str, &str)],
) -> axum::http::Response<axum::body::Body> {
    use tower::util::ServiceExt;
    let mut builder = axum::http::Request::builder()
        .method("SUBSCRIBE")
        .uri(format!("/upnp/{service}/event"))
        .header("NT", "upnp:event")
        .header("CALLBACK", format!("<{callback}>"))
        .header("TIMEOUT", "Second-1800")
        .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
            "127.0.0.1:54321".parse().unwrap(),
        ));
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    app.clone()
        .oneshot(builder.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap()
}

/// Abonnement complet : SUBSCRIBE → SID de la réponse.
async fn souscrire(app: &axum::Router, service: &str, callback: &str) -> String {
    let response = subscribe_request(app, service, callback, &[]).await;
    assert_eq!(response.status(), 200, "SUBSCRIBE attendu en 200");
    let sid = response
        .headers()
        .get("SID")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let timeout = response
        .headers()
        .get("TIMEOUT")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    assert!(
        sid.as_deref().is_some_and(|s| s.starts_with("uuid:")),
        "SID renvoyé"
    );
    assert_eq!(timeout.as_deref(), Some("Second-1800"), "TIMEOUT renvoyé");
    sid.unwrap_or_default()
}

/// GENA : abonnement AVT, réponse SID + TIMEOUT, événement initial
/// complet livré **après** la réponse (SEQ 0, `LastChange`).
#[tokio::test]
async fn abonnement_gen_a_et_evenement_initial() {
    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());
    let (addr, received) = notify_sink().await;
    let sid = souscrire(&app, "avt", &format!("http://{addr}/cb")).await;
    assert!(sid.starts_with("uuid:"));
    attendre_notify(&received, 1).await;
    let notify = received.lock().unwrap_or_else(|p| p.into_inner())[0].clone();
    assert_eq!(notify.0, Some(0), "l'événement initial part à SEQ 0");
    assert!(
        notify.1.contains("<LastChange>"),
        "corps NOTIFY : {notify:?}"
    );
    assert!(
        notify.1.contains("NO_MEDIA_PRESENT"),
        "instantané complet : {notify:?}"
    );
    // Statut public : l'abonné est compté.
    assert_eq!(manager.status().await.subscribers, 1);
}

/// Sécurité (plan §6) : le callback est refusé s'il n'est pas http ou
/// si son hôte n'est pas l'adresse du pair (pas de relais de
/// requêtes). En-têtes incompatibles et NT invalide aussi.
#[tokio::test]
async fn abonnement_refuse_les_callbacks_interdits() {
    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());
    let (addr, _) = notify_sink().await;
    // Hôte d'un tiers (le pair est 127.0.0.1).
    let response = subscribe_request(&app, "avt", "http://192.168.1.99:8192/cb", &[]).await;
    assert_eq!(response.status(), 400, "callback d'un autre hôte refusé");
    // https interdit (GENA du renderer : http uniquement).
    let response = subscribe_request(&app, "avt", &format!("https://{addr}/cb"), &[]).await;
    assert_eq!(response.status(), 400, "callback https refusé");
    // CALLBACK absent.
    use tower::util::ServiceExt;
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("SUBSCRIBE")
                .uri("/upnp/avt/event")
                .header("NT", "upnp:event")
                .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    "127.0.0.1:54321".parse().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 400, "CALLBACK manquant refusé");
    // NT invalide (en-tête unique : deux NT cumulés ne sont pas
    // représentatifs, HeaderMap rend le premier).
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("SUBSCRIBE")
                .uri("/upnp/avt/event")
                .header("NT", "autre")
                .header("CALLBACK", format!("<http://{addr}/cb>"))
                .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    "127.0.0.1:54321".parse().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 400, "NT invalide refusé");
    // Renouvellement avec NT/CALLBACK en plus : incompatibles.
    let sid = souscrire(&app, "avt", &format!("http://{addr}/cb")).await;
    let response =
        subscribe_request(&app, "avt", &format!("http://{addr}/cb"), &[("SID", &sid)]).await;
    assert_eq!(response.status(), 400, "SID + NT/CALLBACK incompatibles");
}

/// GENA : renouvellement (SID seul, nouveau bail), désabonnement,
/// SID inconnu → 412.
#[tokio::test]
async fn renouvellement_desabonnement_sid_inconnu() {
    use tower::util::ServiceExt;
    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());
    let (addr, _) = notify_sink().await;
    let sid = souscrire(&app, "avt", &format!("http://{addr}/cb")).await;
    attendre_notify_manager(&manager).await;

    // Renouvellement : 200, TIMEOUT renvoyé.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("SUBSCRIBE")
                .uri("/upnp/avt/event")
                .header("SID", &sid)
                .header("TIMEOUT", "Second-900")
                .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    "127.0.0.1:54321".parse().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "renouvellement accepté");
    assert_eq!(
        response
            .headers()
            .get("TIMEOUT")
            .and_then(|v| v.to_str().ok()),
        Some("Second-900")
    );

    // SID inconnu : 412.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("SUBSCRIBE")
                .uri("/upnp/avt/event")
                .header("SID", "uuid:inconnu")
                .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    "127.0.0.1:54321".parse().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 412, "SID inconnu → 412");

    // Désabonnement : 200 puis l'abonné disparaît du statut.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("UNSUBSCRIBE")
                .uri("/upnp/avt/event")
                .header("SID", &sid)
                .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    "127.0.0.1:54321".parse().unwrap(),
                ))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(manager.status().await.subscribers, 0);
}

/// Laisse filer les notifications en vol (délivrées en tâches
/// détachées) pour que les comptages suivants soient exacts.
async fn attendre_notify_manager(_manager: &Arc<UpnpManager>) {
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
}

/// 16 abonnés par service, pas un de plus (503).
#[tokio::test]
async fn dix_septieme_abonne_refuse() {
    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());
    let (addr, _) = notify_sink().await;
    for _ in 0..16 {
        souscrire(&app, "avt", &format!("http://{addr}/cb")).await;
    }
    assert_eq!(manager.status().await.subscribers, 16);
    let response = subscribe_request(&app, "avt", &format!("http://{addr}/cb"), &[]).await;
    assert_eq!(response.status(), 503, "17ᵉ abonné refusé");
}

/// Regroupement (fenêtre 200 ms) : un Set+Play dans la même seconde ne
/// produit **qu'un** événement, avec le dernier état (PLAYING), et le
/// SEQ croît d'un seul cran par notification.
#[tokio::test]
async fn set_plus_play_groupes_en_un_seul_evenement() {
    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());
    let (addr, received) = notify_sink().await;
    souscrire(&app, "avt", &format!("http://{addr}/cb")).await;
    attendre_notify(&received, 1).await;
    {
        let mut sink = received.lock().unwrap_or_else(|p| p.into_inner());
        sink.clear();
    }
    // Set puis Play immédiats (séquence BubbleUPnP d'après le spike).
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/radio.aac"))
        .await
        .unwrap();
    manager.avt_play().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let sink = received.lock().unwrap_or_else(|p| p.into_inner());
    assert_eq!(
        sink.len(),
        1,
        "un seul NOTIFY pour Set+Play groupés : {sink:?}"
    );
    assert_eq!(sink[0].0, Some(1), "SEQ croît d'un cran par notification");
    assert!(
        sink[0].1.starts_with("<?xml"),
        "corps NOTIFY bien formé : {sink:?}"
    );
    assert!(
        sink[0].1.contains("<LastChange>"),
        "enveloppe propertyset : {sink:?}"
    );
    assert!(
        sink[0].1.contains("PLAYING"),
        "le dernier état gagne : {sink:?}"
    );
    assert!(sink[0].1.contains("Radio test"), "les métadonnées suivent");
}

/// Volume réglé ailleurs (IHM, FSAPI, slider Cast) : l'abonné du
/// RenderingControl voit le `LastChange` RCS (volume global, D9).
#[tokio::test]
async fn volume_global_publie_lastchange_rc() {
    let (manager, _) = test_manager(FakePlayer::default());
    let app = super::router(manager.clone());
    let (addr, received) = notify_sink().await;
    souscrire(&app, "rc", &format!("http://{addr}/cb")).await;
    attendre_notify(&received, 1).await;
    {
        let mut sink = received.lock().unwrap_or_else(|p| p.into_inner());
        assert!(sink[0].1.contains("urn:schemas-upnp-org:metadata-1-0/RCS/"));
        sink.clear();
    }
    // Le bus interne annonce un volume changé ailleurs.
    manager.config.write().await.volume = 42;
    manager
        .on_bus_event(&crate::api::ws::Event::VolumeChanged)
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    {
        // Garde borné au bloc : le clear ci-dessous re-verrouille —
        // un std Mutex n'est pas réentrant.
        let sink = received.lock().unwrap_or_else(|p| p.into_inner());
        assert_eq!(sink.len(), 1, "un NOTIFY par changement de volume");
        assert!(
            sink[0]
                .1
                .contains("Volume channel=&quot;Master&quot; val=&quot;42&quot;"),
            "le nouveau volume est publié : {sink:?}"
        );
    }
    // SetVolume (control point) publie aussi — même chemin.
    {
        let mut sink = received.lock().unwrap_or_else(|p| p.into_inner());
        sink.clear();
    }
    let mut args = HashMap::new();
    args.insert(String::from("Channel"), String::from("Master"));
    args.insert(String::from("DesiredVolume"), String::from("7"));
    super::rendering::dispatch(
        &manager,
        super::soap::ActionRequest {
            action: String::from("SetVolume"),
            args,
        },
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let sink = received.lock().unwrap_or_else(|p| p.into_inner());
    assert!(
        sink.iter()
            .any(|(_, body)| body.contains("val=&quot;7&quot;")),
        "SetVolume publié : {sink:?}"
    );
}

/// Titre ICY du flux radio : `refresh_icy` décode « Artiste - Titre »,
/// met à jour le statut et les `TrackMetaData` de GetPositionInfo.
#[tokio::test]
async fn icy_met_a_jour_les_metadonnees() {
    let player = FakePlayer::default();
    *player.icy_title.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(String::from("FIP - Rock en Seine"));
    let config = Arc::new(tokio::sync::RwLock::new(upnp_test_config()));
    let (events, _rx) = tokio::sync::broadcast::channel(16);
    let manager = Arc::new(UpnpManager::with_player(
        config,
        std::env::temp_dir().join("piondes-upnp-test.toml"),
        events,
        crate::ssdp::spawn(),
        Box::new(player),
    ));
    manager
        .avt_set_uri(&set_uri_args("http://192.168.1.50/live.aac"))
        .await
        .unwrap();
    manager.avt_play().await.unwrap();
    manager.refresh_icy().await;
    let status = manager.status().await;
    assert_eq!(status.title.as_deref(), Some("Rock en Seine"));
    assert_eq!(status.artist.as_deref(), Some("FIP"));
    // GetPositionInfo suit (métadonnées DIDL de réponse).
    let position = manager.avt_get_position_info().await.unwrap();
    assert!(position.contains("Rock en Seine"), "{position}");
    // Un second tour avec le même titre ne republie pas (anti-rafale
    // du `LastChange`) : le statut est inchangé.
    manager.refresh_icy().await;
    let status = manager.status().await;
    assert_eq!(status.title.as_deref(), Some("Rock en Seine"));
}

/// Convention « Artiste - Titre » : sans champ artiste dans le DIDL
/// (senders minimalistes, partage Android), le titre est découpé —
/// même convention que l'ICY.
#[test]
fn split_title_fallback_decode_seulement_sans_artiste() {
    let mut meta = super::TrackMeta {
        title: Some(String::from("La bagarre - La chanson de GiedRé")),
        ..Default::default()
    };
    super::avtransport::split_title_fallback(&mut meta);
    assert_eq!(meta.artist.as_deref(), Some("La bagarre"));
    assert_eq!(meta.title.as_deref(), Some("La chanson de GiedRé"));
    // Un artiste explicite : jamais découpé.
    let mut meta = super::TrackMeta {
        title: Some(String::from("Titre - Remastered")),
        artist: Some(String::from("Groupe")),
        ..Default::default()
    };
    super::avtransport::split_title_fallback(&mut meta);
    assert_eq!(meta.title.as_deref(), Some("Titre - Remastered"));
    assert_eq!(meta.artist.as_deref(), Some("Groupe"));
    // Pas de séparateur (ou moitié vide) : titre entier.
    let mut meta = super::TrackMeta {
        title: Some(String::from("Oublie-moi")),
        ..Default::default()
    };
    super::avtransport::split_title_fallback(&mut meta);
    assert_eq!(meta.title.as_deref(), Some("Oublie-moi"));
    assert_eq!(meta.artist, None);
    let mut meta = super::TrackMeta {
        title: Some(String::from(" - Titre")),
        ..Default::default()
    };
    super::avtransport::split_title_fallback(&mut meta);
    assert_eq!(meta.title.as_deref(), Some(" - Titre"));
}

/// `SetAVTransportURI` avec un DIDL titre seul « Artiste - Titre » :
/// le statut public expose l'artiste découpé.
#[tokio::test]
async fn set_uri_didl_sans_artiste_decode_le_titre() {
    let (manager, _) = test_manager(FakePlayer::default());
    let didl = "&lt;DIDL-Lite xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&quot; xmlns:dc=&quot;http://purl.org/dc/elements/1.1/&quot;&gt;&lt;item&gt;&lt;dc:title&gt;La bagarre - La chanson de Giedré dans La dernière&lt;/dc:title&gt;&lt;/item&gt;&lt;/DIDL-Lite&gt;";
    let args = HashMap::from([
        (String::from("InstanceID"), String::from("0")),
        (
            String::from("CurrentURI"),
            String::from("http://192.168.1.50/a.mp3"),
        ),
        (String::from("CurrentURIMetaData"), String::from(didl)),
    ]);
    manager.avt_set_uri(&args).await.unwrap();
    let status = manager.status().await;
    assert_eq!(status.artist.as_deref(), Some("La bagarre"));
    assert_eq!(
        status.title.as_deref(),
        Some("La chanson de Giedré dans La dernière")
    );
    // GetPositionInfo suit (CurrentTrackMetaData DIDL de réponse).
    let position = manager.avt_get_position_info().await.unwrap();
    assert!(position.contains("La bagarre"), "{position}");
}

// ---------------------------------------------------------------------------
// U5 : intégration avec un vrai mpv (ignoré proprement s'il est absent
// du PATH — la CI n'en a pas). Le flux est servi par le test en HTTP
// local ; la sortie audio est détournée (--ao=null) pour ne rien jouer.

/// Premier `mpv` du PATH, s'il existe.
fn mpv_binary() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("mpv"))
        .find(|candidate| candidate.is_file())
}

/// WAV silencieux PCM 16 bits stéréo 44,1 kHz de `seconds` secondes.
fn wav_bytes(seconds: u32) -> Vec<u8> {
    let sample_rate = 44_100u32;
    let channels = 2u16;
    let data_len = seconds * sample_rate * channels as u32 * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(44 + data_len as usize, 0);
    out
}

/// Serveur HTTP local : sert `content` à chaque connexion (mpv peut
/// se reconnecter, ré-émettre des requêtes de progression…).
async fn serve_locally(content: Vec<u8>) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let content = content.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(1), stream.read(&mut buf))
                        .await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    content.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&content).await;
            });
        }
    });
    addr
}

/// mpv réel : Play sur un flux HTTP local → position observée qui
/// avance, Seek absolu qui répond, durée observée du WAV, Stop.
#[tokio::test]
async fn mpv_reel_lecture_seek_arret_sur_flux_http() {
    let Some(mpv) = mpv_binary() else {
        eprintln!("mpv absent du PATH : test d'intégration ignoré");
        return;
    };
    let addr = serve_locally(wav_bytes(4)).await;
    let socket = crate::sources::mpv_ipc::test_support::temp_socket("upnp-reel");
    let _ = std::fs::remove_file(&socket);
    let mut args = super::player::mpv_args(&socket, &format!("http://{addr}/tone.wav"), 0.0);
    args.push("--ao=null".into());
    args.push("--vo=null".into());
    let mut child = std::process::Command::new(&mpv)
        .args(&args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let channel = wait_for_channel(&socket).await;
    channel
        .observe_properties_list(&crate::sources::mpv_ipc::UPNP_OBSERVED)
        .await;
    // La position avance (mpv décode le WAV servi en local).
    let mut position = None;
    for _ in 0..80 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        position = channel.observed(|state| state.position);
        if position.is_some_and(|p| p > 0.3) {
            break;
        }
    }
    assert!(position.is_some_and(|p| p > 0.3), "la lecture démarre");
    // Durée observée : celle du WAV.
    for _ in 0..40 {
        if channel.observed(|state| state.duration).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(channel.observed(|state| state.duration), Some(4.0));
    // Seek absolu : commande acceptée, position recentrée.
    channel
        .command(vec!["seek".into(), 1.0.into(), "absolute".into()])
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let after = channel.observed(|state| state.position).unwrap_or(0.0);
    assert!(
        (0.8..=1.6).contains(&after),
        "seek absolu respecté (position {after})"
    );
    // Arrêt : mpv meurt, la socket disparaît avec lui (le lecteur
    // retire le fichier à l'arrêt — vérifié via le retrait du test).
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&socket);
}

/// mpv réel, barrière de sécurité (U2, vérification E2E U5) : une
/// playlist **distante** (HTTP) qui vise un fichier local
/// `file:///…` n'est PAS suivie — mpv refuse les entrées locales
/// d'une playlist réseau (unsafe playlist). Le piège est un vrai
/// WAV : s'il était joué, la durée observée serait 2 s.
#[tokio::test]
async fn mpv_reel_refuse_une_playlist_distante_vers_file() {
    let Some(mpv) = mpv_binary() else {
        eprintln!("mpv absent du PATH : test d'intégration ignoré");
        return;
    };
    // Le piège : un WAV local bien réel, référencé par la playlist.
    let trap_dir = std::env::temp_dir().join(format!("piondes-upnp-trap-{}", std::process::id()));
    std::fs::create_dir_all(&trap_dir).unwrap();
    let trap = trap_dir.join("piege.wav");
    std::fs::write(&trap, wav_bytes(2)).unwrap();
    let playlist = format!("#EXTM3U\nfile://{}\n", trap.display());
    let addr = serve_locally(playlist.into_bytes()).await;

    let socket = crate::sources::mpv_ipc::test_support::temp_socket("upnp-piege");
    let _ = std::fs::remove_file(&socket);
    let mut args = super::player::mpv_args(&socket, &format!("http://{addr}/liste.m3u"), 0.0);
    args.push("--ao=null".into());
    args.push("--vo=null".into());
    let mut child = std::process::Command::new(&mpv)
        .args(&args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // Deux issues prouvent que le piège n'est pas joué :
    // - mpv sort vite : aucune entrée valide n'a été chargée (un
    //   piège joué tiendrait 2 s avec --keep-open, la lecture
    //   visible sur le canal IPC) ;
    // - mpv vit mais le canal IPC n'observe ni durée ni position.
    let mut refused = false;
    for _ in 0..70 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if matches!(child.try_wait(), Ok(Some(_))) {
            refused = true;
            break;
        }
    }
    if !refused {
        // mpv vit : s'il avait joué le piège (2 s), la lecture serait
        // observable — position/durée non nulles.
        if let Ok(channel) = crate::sources::mpv_ipc::PlayerChannel::open(&socket).await {
            channel
                .observe_properties_list(&crate::sources::mpv_ipc::UPNP_OBSERVED)
                .await;
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let duration = channel.observed(|state| state.duration);
            assert_ne!(
                duration,
                Some(2.0),
                "la playlist distante a suivi file:/// — le piège a été joué !"
            );
            let position = channel.observed(|state| state.position);
            assert!(
                position.is_none(),
                "aucun média local ne démarre via la playlist piégée"
            );
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_dir_all(&trap_dir);
}

/// Attend la socket IPC de mpv (borné à 5 s) et ouvre le canal.
async fn wait_for_channel(socket: &std::path::Path) -> crate::sources::mpv_ipc::PlayerChannel {
    for _ in 0..50 {
        if socket.exists() {
            if let Ok(channel) = crate::sources::mpv_ipc::PlayerChannel::open(socket).await {
                return channel;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("mpv n'a pas ouvert sa socket IPC");
}
