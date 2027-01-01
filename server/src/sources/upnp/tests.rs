//! Tests U2 (plans/UPNP_PLAN.md §5) : machine d'états avec faux
//! lecteur, régressions G1/G2 transposées, sécurité des URI, routeur
//! SOAP. Aucun mpv requis (CI sans lecteur installé).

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
    // Pause : PAUSED_PLAYBACK ; pause depuis pause : 701.
    manager.avt_pause().await.unwrap();
    assert_eq!(
        manager.inner.lock().await.transport,
        TransportState::PausedPlayback
    );
    assert_eq!(manager.avt_pause().await.unwrap_err().code, 701);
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

    // Eventing : 501 propre en U2.
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("SUBSCRIBE")
                .uri("/upnp/avt/event")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 501);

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
