mod alarm;
mod api;
mod audio;
mod boot_config;
mod config;
mod discovery;
mod dsp;
mod fsapi;
mod process;
mod sources;
mod ssdp;
mod stale;

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use tokio::sync::{broadcast, RwLock};
use tracing_subscriber::EnvFilter;

use crate::api::AppState;
use crate::sources::SourceKind;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config_path = std::env::var_os("PIONDES_CONFIG_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(default_config_path);

    if let Err(err) = run(config_path).await {
        tracing::error!(error = %err, "arrêt du serveur sur erreur");
        std::process::exit(1);
    }
}

/// Chemin de configuration par défaut : stable quel que soit le répertoire
/// de lancement, pour que les réglages survivent aux redémarrages.
fn default_config_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join("piondes").join("config.toml");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("piondes")
            .join("config.toml");
    }
    PathBuf::from("config.toml")
}

async fn run(config_path: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let config = config::Config::load_or_default(&config_path);
    let port = config.http_port;

    let (event_tx, _event_rx) = broadcast::channel(64);
    let config = Arc::new(RwLock::new(config));
    let dab = Arc::new(sources::dab::DabManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    // Radio FM (RTL-SDR) : même dongle que le DAB+, exclusivité via le
    // coordinateur.
    let fm = Arc::new(sources::fm::FmManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    let spotify = Arc::new(sources::spotify::SpotifyManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    let radio = Arc::new(sources::radio::RadioManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    let bluetooth = sources::bluetooth::BluetoothManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    );
    let multiroom = sources::snapcast::MultiroomManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    );
    let airplay = Arc::new(sources::airplay::AirplayManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    let cast = Arc::new(sources::cast::CastManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    // Service SSDP partagé (U1.1, socket unique 1900) : créé si le FSAPI
    // ou le renderer UPnP en a besoin ; les annonceurs s'y enregistrent.
    let mut ssdp_handle: Option<ssdp::SsdpHandle> = None;
    {
        let (fsapi_enabled, upnp_enabled) = {
            let config = config.read().await;
            (config.fsapi_enabled, config.upnp_enabled)
        };
        if fsapi_enabled || upnp_enabled {
            ssdp_handle = Some(ssdp::spawn());
        }
    }
    // Source UPnP/DLNA (renderer MediaRenderer:1) : serveur HTTP + SOAP
    // + mpv, découvrable par les control points du LAN.
    let upnp = sources::upnp::UpnpManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
        ssdp_handle.clone().unwrap_or_else(ssdp::spawn),
    );
    let camilla = Arc::new(dsp::camilla::CamillaManager::new(
        config.clone(),
        config_path
            .parent()
            .map(Path::new)
            .unwrap_or(Path::new("."))
            .to_path_buf(),
        event_tx.clone(),
    ));
    let dsp = Arc::new(dsp::DspManager::new(
        config.clone(),
        event_tx.clone(),
        spotify.clone(),
        multiroom.clone(),
        camilla.clone(),
    ));
    // Mesures camillaDSP (RMS/crête, écrêtage, charge) : scrutation en
    // tâche de fond — l'API sert la dernière valeur, un GET /api/dsp
    // n'émet aucune requête WebSocket.
    camilla.spawn_meters_task();
    // Bibliothèque de podcasts : abonnements RSS/Atom persistés dans le
    // répertoire de configuration (podcasts.json + progression + file).
    let podcasts = Arc::new(sources::podcast::PodcastManager::new(
        config.clone(),
        config_path.clone(),
        event_tx.clone(),
    ));
    // Actualisation périodique des flux actifs (0 = désactivée). Un
    // démarrage à froid attend un peu : le réseau du Pi peut arriver
    // après le service.
    {
        let podcasts = podcasts.clone();
        let config = config.clone();
        tokio::spawn(async move {
            let mut first = true;
            loop {
                let minutes = config.read().await.podcast_refresh_minutes;
                if minutes == 0 {
                    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                    continue;
                }
                let wait =
                    std::time::Duration::from_secs(if first { 120 } else { minutes as u64 * 60 });
                tokio::time::sleep(wait).await;
                first = false;
                podcasts.refresh_all().await;
            }
        });
    }

    // Réveils et sleep timer : l'ordonnanceur vit dans le manager.
    // Orchestrateur des sources : sérialise tous les changements de
    // source (REST, MCP, réveils, hooks push Bluetooth/AirPlay/Spotify/
    // multiroom) et applique l'exclusivité en un seul endroit.
    let coordinator = sources::coordinator::SourceCoordinator::new(
        dab.clone(),
        fm.clone(),
        spotify.clone(),
        radio.clone(),
        bluetooth.clone(),
        airplay.clone(),
        multiroom.clone(),
        podcasts.clone(),
        cast.clone(),
        upnp.clone(),
        event_tx.clone(),
    );
    let alarm = Arc::new(alarm::AlarmManager::new(
        config_path.clone(),
        config.clone(),
        event_tx.clone(),
        coordinator.clone(),
        multiroom.clone(),
    ));
    // Les stations trouvées par le dernier scan sont conservées entre deux
    // démarrages du serveur.
    dab.restore_last_scan().await;

    // Le volume configuré s'applique à PipeWire (avec retry : la session
    // peut ne pas être prête au démarrage, et WirePlumber peut restaurer
    // son propre volume de carte juste après — le serveur surveille et
    // réapplique au besoin).
    audio::apply_configured_volume_at_startup(config.clone(), dsp.clone(), multiroom.clone()).await;
    // DSP : le fragment persiste dans pipewire.conf.d et PipeWire le
    // charge au boot ; on attend le sink, on le prend par défaut et on
    // réapplique le volume. Tâche détachée : la session PipeWire d'un
    // Pi froid peut mettre plusieurs secondes à être prête.
    {
        let dsp = dsp.clone();
        tokio::spawn(async move {
            dsp.reconcile_at_startup().await;
        });
    }
    // Analyseur de spectre : démarre seulement si activé dans la
    // configuration (défaut : off — aucun processus ni cycle CPU).
    let spectrum = std::sync::Arc::new(dsp::spectrum::SpectrumManager::new(
        config.clone(),
        event_tx.clone(),
    ));
    if config.read().await.dsp_spectrum_enabled {
        spectrum.enable().await;
    }
    let state = AppState {
        config_path,
        config,
        events: event_tx,
        dab,
        fm,
        spotify,
        radio,
        bluetooth,
        multiroom,
        dsp,
        discovery: std::sync::Arc::new(discovery::DiscoveryCache::new()),
        airplay,
        cast,
        upnp,
        alarm,
        coordinator,
        podcasts,
        spectrum,
    };

    // Exclusivité des sources, côté Bluetooth : quand un téléphone démarre
    // un streaming A2DP (transport « active »), les autres sources sont
    // coupées — via le coordinateur (ordre sérialisé avec le reste).
    {
        let coordinator = state.coordinator.clone();
        state
            .bluetooth
            .set_streaming_started_hook(Arc::new(move || {
                coordinator.notify_active(SourceKind::Bluetooth);
            }))
            .await;
    }

    // AirPlay : le watcher maintient shairport-sync vivant tant que la
    // source est activée (relance sur crash) et détecte les sessions
    // (sink-input PipeWire) pour l'exclusivité et l'état affiché.
    {
        let airplay = state.airplay.clone();
        tokio::spawn(async move {
            airplay.watch().await;
        });
    }

    // Cast : le watcher maintient vibecast vivant tant que la source
    // est activée (relance sur crash) et connecte le pont joueur
    // (enregistrement audio-only, commandes, rapports d'état).
    {
        let cast = state.cast.clone();
        tokio::spawn(async move {
            cast.watch().await;
        });
    }

    // UPnP : application des réglages (serveur HTTP + annonce SSDP) et
    // boucle de surveillance (fin de fichier => STOPPED, jamais
    // PLAYING sans lecteur vivant).
    {
        let upnp = state.upnp.clone();
        upnp.apply().await;
        tokio::spawn(async move {
            upnp.watch().await;
        });
    }

    // Exclusivité des sources, côté UPnP : quand un control point lance
    // la lecture, les autres sources sont coupées — via le coordinateur.
    {
        let coordinator = state.coordinator.clone();
        state
            .upnp
            .set_streaming_started_hook(Arc::new(move || {
                coordinator.notify_active(SourceKind::Upnp);
            }))
            .await;
    }

    // Réveils et sleep timer : l'ordonnanceur dort jusqu'à la prochaine
    // échéance ou un changement de programmation.
    {
        let alarm = state.alarm.clone();
        tokio::spawn(async move {
            alarm.watch().await;
        });
    }

    // Mise à jour récente (UPDATE-02) : marque la nouvelle version
    // « vérifiée » après 45 s de survie sans crash.
    api::update::startup_verification().await;

    // Réconciliation souhaité/réel (CONF-03) : recoud périodiquement les
    // phases du coordinateur avec l'état réel des sources (kill externe,
    // flux démarré hors orchestration). Purement observationnelle —
    // ne redémarre jamais ce qui joue.
    {
        let coordinator = state.coordinator.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(10));
            loop {
                interval.tick().await;
                coordinator.reconcile();
            }
        });
    }

    // Exclusivité des sources, côté AirPlay : quand un appareil streame
    // (session shairport active détectée par le watcher), les autres
    // sources sont coupées — via le coordinateur.
    {
        let coordinator = state.coordinator.clone();
        state
            .airplay
            .set_streaming_started_hook(Arc::new(move || {
                coordinator.notify_active(SourceKind::Airplay);
            }))
            .await;
    }

    // Exclusivité des sources, côté Cast : quand un sender charge un
    // média (load sur le pont vibecast), les autres sources sont
    // coupées — via le coordinateur.
    {
        let coordinator = state.coordinator.clone();
        state
            .cast
            .set_streaming_started_hook(Arc::new(move || {
                coordinator.notify_active(SourceKind::Cast);
            }))
            .await;
    }

    // Volume Cast → volume global PiOndes (décision CAST_HARDENING
    // S2.5) : le slider du sender pilote le même volume que l'IHM et
    // FSAPI — config persistée + sink PipeWire (DAC, multiroom/DSP
    // résolu comme partout ailleurs), jamais le volume interne de
    // mpv. Le pont vibecast ne remonte pas le volume au sender
    // (PlayerReport = State/Error seulement) : un volume changé
    // depuis l'IHM n'apparaît dans l'app sender qu'au prochain
    // réglage — limite consignée dans CAST_PLAN.
    {
        let config = state.config.clone();
        let config_path = state.config_path.clone();
        let dsp = state.dsp.clone();
        let multiroom = state.multiroom.clone();
        let events = state.events.clone();
        // Worker unique et séquentiel (R11/F3.3) : chaque valeur du
        // slider est appliquée immédiatement et dans l'ordre, mais la
        // persistance de la config sur la carte SD est regroupée
        // (2 s après la dernière valeur d'une rafale) — l'ancien
        // `tokio::spawn` par valeur écrivait config.toml + .bak
        // jusqu'à 10×/s pendant un glissement, sans garantie d'ordre.
        let (volume_tx, volume_rx) = tokio::sync::mpsc::unbounded_channel::<(u8, bool)>();
        // Clone pour le hook UPnP (le sender est clonable, le worker
        // est unique : même file, même persistance différée).
        let volume_tx_upnp = volume_tx.clone();
        {
            let config = config.clone();
            let config_path = config_path.clone();
            let dsp = dsp.clone();
            let multiroom = multiroom.clone();
            let events_apply = events.clone();
            let events_persist = events.clone();
            let config_apply = config.clone();
            tokio::spawn(crate::audio::debounced_volume_worker(
                volume_rx,
                std::time::Duration::from_secs(2),
                move |percent, muted| {
                    let dsp = dsp.clone();
                    let multiroom = multiroom.clone();
                    let config = config_apply.clone();
                    let events = events_apply.clone();
                    async move {
                        // Cible = DAC : même résolution que FSAPI/MCP (le
                        // sink par défaut peut être virtuel en mode partage
                        // ou le sink DSP si actif).
                        let sink = dsp.volume_sink().await.or(multiroom.output_sink().await);
                        if let Err(err) =
                            crate::audio::set_global_volume(percent, sink.as_deref()).await
                        {
                            tracing::warn!(error = %err, "Cast : volume non appliqué (pactl ?)");
                        }
                        if let Err(err) = crate::audio::set_mute(muted, sink.as_deref()).await {
                            tracing::warn!(error = %err, "Cast : muet non appliqué");
                        }
                        // G7/F6.2.5 : config.volume en mémoire et
                        // ConfigChanged IMMÉDIATEMENT — la persistance
                        // seule reste regroupée (2 s). Sans cela, la
                        // boucle apply_configured_volume_at_startup
                        // (24 tours × 5 s au boot) et l'IHM comparaient
                        // au volume périmé pendant la fenêtre et
                        // « corrigeaient » vers l'ancienne valeur.
                        {
                            config.write().await.volume = percent;
                        }
                        let _ = events.send(crate::api::ws::Event::ConfigChanged);
                        let _ = events.send(crate::api::ws::Event::VolumeChanged);
                    }
                },
                move |percent| {
                    let config = config.clone();
                    let config_path = config_path.clone();
                    let events = events_persist.clone();
                    async move {
                        {
                            let mut config = config.write().await;
                            config.volume = percent;
                            if let Err(err) = config.save(&config_path) {
                                tracing::warn!(error = %err, "Cast : volume non sauvegardé");
                            }
                        }
                        let _ = events.send(crate::api::ws::Event::ConfigChanged);
                    }
                },
            ));
        }
        state
            .cast
            .set_volume_hook(Arc::new(move |percent, muted| {
                // Ordre garanti par le canal ; la rafale est déjà
                // regroupée à 10 Hz côté pont, le worker la regroupe
                // encore côté persistance.
                let _ = volume_tx.send((percent, muted));
            }))
            .await;
        // Volume UPnP (SetVolume/SetMute du RenderingControl, décision
        // D9) : même worker que le volume Cast — volume global, cible
        // DAC, persistance différée. Le slider de BubbleUPnP pilote le
        // même volume que l'IHM et FSAPI.
        state
            .upnp
            .set_volume_hook(Arc::new(move |percent, muted| {
                let _ = volume_tx_upnp.send((percent, muted));
            }))
            .await;
    }

    // Exclusivité des sources, côté Spotify : quand Soloist passe en lecture
    // — le plus souvent depuis l'application Spotify (Connect), pas depuis
    // notre API — les radios (DAB+ et internet) sont coupées. À enregistrer
    // avant l'autostart : le listener d'événements l'appelle.
    {
        let coordinator = state.coordinator.clone();
        state
            .spotify
            .set_playback_started_hook(Arc::new(move || {
                coordinator.notify_active(SourceKind::Spotify);
            }))
            .await;
    }

    // Exclusivité des sources, côté multiroom : quand le snapclient reçoit
    // un flux du snapserver (quelqu'un diffuse dans une autre pièce), les
    // sources locales sont coupées — Spotify en pause, radios et Bluetooth
    // arrêtés. Symétrique des hooks Spotify/Bluetooth. À enregistrer avant
    // l'autostart : le watcher de logs l'appelle.
    {
        let coordinator = state.coordinator.clone();
        state
            .multiroom
            .set_stream_started_hook(Arc::new(move || {
                coordinator.notify_active(SourceKind::Multiroom);
            }))
            .await;
    }

    let app = api::router(state.clone());
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "serveur HTTP en écoute");

    // Serveur FSAPI (app UNDOK) : port dédié (80 par défaut — l'app ne
    // permet de configurer que l'IP) et découverte SSDP. Le reste du
    // serveur ne doit pas tomber si le port est indisponible (ex. le
    // sysctl d'install.sh pas encore appliqué) : l'UI web reste active.
    //
    // Poignée du service SSDP partagé (socket unique sur 1900) : créée
    // avant les managers si nécessaire (FSAPI ou UPnP activé) — le bloc
    // FSAPI réutilise la même poignée.
    {
        let (fsapi_enabled, fsapi_port, room, web_port) = {
            let config = state.config.read().await;
            (
                config.fsapi_enabled,
                config.fsapi_port,
                config.device_location.clone(),
                config.http_port,
            )
        };
        if fsapi_enabled {
            let fsapi_state = fsapi::FsapiState {
                app: state.clone(),
                shared: Arc::new(fsapi::FsapiShared::default()),
                port: fsapi_port,
            };
            fsapi::spawn_event_pump(&fsapi_state);
            match tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], fsapi_port))).await
            {
                Ok(fsapi_listener) => {
                    let name = fsapi::hostname();
                    // dmruuid unique par installation (sinon UNDOK
                    // fusionne plusieurs piondes en une SmartRadio).
                    let dmruuid = fsapi::ensure_unique_dmruuid(&state).await;
                    // Annonceur FSAPI du service SSDP partagé : messages
                    // identiques à l'octet près à l'ancien `fsapi/ssdp.rs`.
                    let ssdp = ssdp_handle.get_or_insert_with(ssdp::spawn);
                    ssdp.register(Arc::new(ssdp::fsapi::FsapiAdvertiser::new(
                        name.clone(),
                        fsapi_port,
                        dmruuid,
                        room,
                        web_port,
                    )))
                    .await;
                    // Découverte UNDOK >= 3.3.36 : service mDNS `_undok._tcp`
                    // (le SSDP seul ne suffit plus à l'app récente, cf.
                    // `fsapi::spawn_undok_mdns`).
                    fsapi::spawn_undok_mdns(name, fsapi_port);
                    let fsapi_router = fsapi::router(fsapi_state);
                    tracing::info!(port = fsapi_port, "serveur FSAPI (UNDOK) en écoute");
                    tokio::spawn(async move {
                        if let Err(err) =
                            axum::serve(fsapi_listener, fsapi_router.into_make_service())
                                .with_graceful_shutdown(shutdown_signal())
                                .await
                        {
                            tracing::warn!(error = %err, "serveur FSAPI arrêté sur erreur");
                        }
                    });
                }
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        port = fsapi_port,
                        "FSAPI : port indisponible — l'app UNDOK ne verra pas piondes \
                         (port privilégié ? relancez install/install.sh, sysctl \
                         ip_unprivileged_port_start)"
                    );
                }
            }
        }
    }

    // Arrêt brutal précédent (SIGKILL) : les enfants survivent et bloqueraient
    // le démarrage (data dir Soloist, dongle RTL-SDR, flux audio). On les tue
    // maintenant, APRÈS le bind : si une autre instance tient déjà le port,
    // on s'arrête avant d'avoir tué ses processus.
    stale::kill_stale_processes(
        &state.config.read().await.clone(),
        state
            .config_path
            .parent()
            .unwrap_or(std::path::Path::new("")),
    );

    // Soloist démarre automatiquement s'il est installé : la configuration
    // (nom d'appareil, clé d'API...) est persistée, l'appareil doit donc
    // apparaître dans Spotify Connect dès le boot, sans passer par l'UI.
    // Après le bind : si le port est déjà pris (autre instance), le serveur
    // s'arrête AVANT d'avoir spawné quoi que ce soit — pas d'orphelin.
    // Tâche détachée : l'écoute HTTP ne bloque pas sur la connexion WebSocket.
    let soloist_path = state.config.read().await.soloist_path.clone();
    if std::path::Path::new(&soloist_path).exists() {
        let spotify = state.spotify.clone();
        tokio::spawn(async move {
            match spotify.start().await {
                Ok(_) => tracing::info!(path = %soloist_path, "Soloist démarré automatiquement"),
                Err(err) => {
                    tracing::warn!(error = %err, "démarrage automatique de Soloist échoué")
                }
            }
        });
    } else {
        tracing::info!(path = %soloist_path, "Soloist absent : pas de démarrage automatique");
    }

    // Démarrage automatique du multiroom selon la configuration persistée :
    // « host » rejoint le snapserver configuré, « mdns » cherche un snapserver
    // sur le réseau (service « _snapcast._tcp ») jusqu'à en trouver un.
    // Tâche détachée : la recherche ne bloque pas l'écoute HTTP.
    {
        let multiroom = state.multiroom.clone();
        tokio::spawn(async move {
            multiroom.autostart().await;
        });
    }

    let server = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal());
    let result = server.await;

    // Arrêt propre : libère le dongle RTL-SDR et le lecteur, sinon les
    // processus enfants survivent en orphelins (welle-cli garderait le dongle).
    tracing::info!("arrêt : libération des processus enfants");
    state.dab.stop().await;
    state.spotify.stop().await;
    // camillaDSP (moteur DSP avancé) : processus + sink virtuel.
    state.dsp.shutdown().await;
    // Analyseur de spectre : tap pw-record.
    state.spectrum.shutdown().await;
    state.radio.stop_playback().await;
    // Le partage coupe AVANT le client : le sink virtuel est déchargé et
    // le sink matériel restauré.
    state.multiroom.disable_sharing().await;
    state.multiroom.stop().await;
    state.multiroom.stop_server().await;

    result?;
    Ok(())
}

/// Attend SIGINT (Ctrl-C) ou SIGTERM pour déclencher l'arrêt gracieux.
async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("gestionnaire SIGTERM installable");
        tokio::select! {
            _ = ctrl_c => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = ctrl_c.await;
    }
}
