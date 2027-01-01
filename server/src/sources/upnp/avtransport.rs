//! Actions AVTransport (U2 de `plans/UPNP_PLAN.md`) : machine d'états
//! `TransportState`/`TransportStatus`, lancements gardés par
//! génération et verrou (leçons G1/G2 du chantier Cast).

use super::soap::{xml_escape, ActionRequest, SoapError};
use super::{TransportState, TransportStatus, UpnpManager};

/// Dispatch d'une action AVTransport.
pub(crate) async fn dispatch(
    manager: &UpnpManager,
    request: ActionRequest,
) -> Result<String, SoapError> {
    match request.action.as_str() {
        "SetAVTransportURI" => manager.avt_set_uri(&request.args).await,
        "Play" => manager.avt_play().await,
        "Pause" => manager.avt_pause().await,
        "Stop" => manager.avt_stop().await,
        "Seek" => manager.avt_seek(&request.args).await,
        "GetTransportInfo" => manager.avt_get_transport_info().await,
        "GetPositionInfo" => manager.avt_get_position_info().await,
        "GetMediaInfo" => manager.avt_get_media_info().await,
        "GetTransportSettings" => Ok(String::from(
            "<PlayMode>NORMAL</PlayMode><RecQualityMode>NOT_IMPLEMENTED</RecQualityMode>",
        )),
        "GetCurrentTransportActions" => manager.avt_get_current_actions().await,
        // Pas de file de lecture côté renderer (pas d'invention) :
        // l'erreur standard du protocole pour un seek non supporté.
        "Next" | "Previous" => Err(SoapError::new(
            711,
            "seek non supporté : le renderer ne gère pas de file de lecture",
        )),
        other => Err(SoapError::new(
            401,
            format!("action AVTransport inconnue « {other} »"),
        )),
    }
}

impl UpnpManager {
    /// `SetAVTransportURI` : mémorise l'URI (validée) et ses
    /// métadonnées, **sans lancer** la lecture (comportement
    /// standard). Le média précédent est coupé ; tout lancement en
    /// vol est invalidé (G1).
    pub(crate) async fn avt_set_uri(
        &self,
        args: &std::collections::HashMap<String, String>,
    ) -> Result<String, SoapError> {
        let uri = args
            .get("CurrentURI")
            .ok_or_else(|| SoapError::new(402, "CurrentURI manquant"))?;
        super::validate_uri(uri)?;
        let mut meta = args
            .get("CurrentURIMetaData")
            .map(String::as_str)
            .and_then(super::didl::parse)
            .unwrap_or_default();
        // Convention « Artiste - Titre » : les senders minimalistes
        // (partage Android, proxies) mettent tout dans `dc:title`
        // sans champ `upnp:artist` — quand l'artiste manque, le
        // premier séparateur est décodé (même convention que l'ICY).
        split_title_fallback(&mut meta);
        self.invalidate();
        self.player.read().await.stop().await;
        let mut inner = self.inner.lock().await;
        inner.media = Some(super::Media {
            uri: uri.trim().to_string(),
            meta,
        });
        inner.transport = TransportState::Stopped;
        inner.status = TransportStatus::Ok;
        inner.error = None;
        inner.last_icy = None;
        drop(inner);
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        self.publish_avt().await;
        tracing::info!(uri = uri.trim(), "UPnP : URI enregistrée (STOPPED)");
        Ok(String::new())
    }

    /// `Play` : lance la lecture. Sérialisé par le verrou de
    /// lancement, génération re-testée après le verrou **et** avant le
    /// hook d'exclusivité (G1/G2). L'échec de mpv est rapporté : faute
    /// SOAP 501 et `TransportStatus = ERROR_OCCURRED` — jamais un
    /// « PLAYING » de mensonge.
    pub(crate) async fn avt_play(&self) -> Result<String, SoapError> {
        // Reprise depuis PAUSED_PLAYBACK : Play reprend le média en
        // place, il ne le relance pas (le lecteur vit toujours).
        if self.inner.lock().await.transport == TransportState::PausedPlayback {
            self.player.read().await.resume().await;
            self.inner.lock().await.transport = TransportState::Playing;
            let _ = self.events.send(crate::api::ws::Event::SourceChanged);
            self.publish_avt().await;
            return Ok(String::new());
        }
        let uri = {
            let inner = self.inner.lock().await;
            match inner.media.as_ref() {
                Some(media) if !media.uri.is_empty() => media.uri.clone(),
                _ => return Err(SoapError::new(
                    701,
                    "transition impossible : aucune URI enregistrée (SetAVTransportURI d'abord)",
                )),
            }
        };
        // Une génération par tentative : une tentative plus ancienne
        // ne peut ni lancer ni effacer l'état d'une plus récente.
        let generation = self
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        {
            let mut inner = self.inner.lock().await;
            inner.transport = TransportState::Transitioning;
            inner.status = TransportStatus::Ok;
            inner.error = None;
        }
        let _guard = self.launch_lock.lock().await;
        if self.generation.load(std::sync::atomic::Ordering::Relaxed) != generation {
            // Une Set/Stop/Play plus récente a gagné : rien à faire.
            return Ok(String::new());
        }
        let result = self.player.read().await.play(uri, 0.0).await;
        if self.generation.load(std::sync::atomic::Ordering::Relaxed) != generation {
            // Le lancement a été invalidé pendant qu'il durait : le
            // lecteur éventuellement parti est arrêté, l'état appartient
            // à la tâche plus récente.
            self.player.read().await.stop().await;
            return Ok(String::new());
        }
        match result {
            Ok(()) => {
                {
                    let mut inner = self.inner.lock().await;
                    inner.transport = TransportState::Playing;
                    inner.status = TransportStatus::Ok;
                }
                self.notify_streaming_started().await;
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                self.publish_avt().await;
                tracing::info!("UPnP : lecture démarrée (PLAYING)");
            }
            Err(err) => {
                let mut inner = self.inner.lock().await;
                inner.transport = TransportState::Stopped;
                inner.status = TransportStatus::ErrorOccurred;
                inner.error = Some(err.clone());
                drop(inner);
                let _ = self.events.send(crate::api::ws::Event::SourceChanged);
                self.publish_avt().await;
                tracing::warn!(error = %err, "UPnP : échec du lancement");
                return Err(SoapError::new(
                    501,
                    format!("échec du lancement du lecteur : {err}"),
                ));
            }
        }
        Ok(String::new())
    }

    /// `Pause` : depuis PLAYING ; **idempotent** depuis
    /// PAUSED_PLAYBACK (des control points renvoient Pause quand
    /// l'événement d'état n'est pas encore arrivé — gupnp-av-cp).
    /// 701 depuis les autres états.
    pub(crate) async fn avt_pause(&self) -> Result<String, SoapError> {
        let transport = self.inner.lock().await.transport;
        if transport == TransportState::PausedPlayback {
            return Ok(String::new());
        }
        if transport != TransportState::Playing {
            return Err(SoapError::new(
                701,
                format!("pause impossible depuis {}", transport.upnp_label()),
            ));
        }
        self.player.read().await.pause().await;
        self.inner.lock().await.transport = TransportState::PausedPlayback;
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        self.publish_avt().await;
        Ok(String::new())
    }

    /// `Stop` : coupe la lecture (le renderer reste découvrable).
    pub(crate) async fn avt_stop(&self) -> Result<String, SoapError> {
        self.invalidate();
        self.player.read().await.stop().await;
        {
            let mut inner = self.inner.lock().await;
            inner.transport = TransportState::Stopped;
            inner.status = TransportStatus::Ok;
            inner.error = None;
            inner.last_icy = None;
        }
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        self.publish_avt().await;
        Ok(String::new())
    }

    /// `Seek` : `REL_TIME`/`ABS_TIME` en `H:MM:SS`, uniquement en
    /// lecture (701 sinon, 402 si cible illisible).
    pub(crate) async fn avt_seek(
        &self,
        args: &std::collections::HashMap<String, String>,
    ) -> Result<String, SoapError> {
        let unit = args
            .get("Unit")
            .ok_or_else(|| SoapError::new(402, "Unit manquant"))?;
        if !matches!(unit.as_str(), "REL_TIME" | "ABS_TIME") {
            return Err(SoapError::new(
                711,
                format!("unité de seek non supportée « {unit} » (REL_TIME/ABS_TIME)"),
            ));
        }
        let target = args
            .get("Target")
            .ok_or_else(|| SoapError::new(402, "Target manquant"))?;
        let position = super::didl::parse_duration(target)
            .ok_or_else(|| SoapError::new(402, format!("cible de seek illisible « {target} »")))?;
        let transport = self.inner.lock().await.transport;
        if transport != TransportState::Playing && transport != TransportState::PausedPlayback {
            return Err(SoapError::new(
                701,
                format!("seek impossible depuis {}", transport.upnp_label()),
            ));
        }
        self.player
            .read()
            .await
            .seek(position)
            .await
            .map_err(|err| SoapError::new(501, format!("seek échoué : {err}")))?;
        Ok(String::new())
    }

    /// `GetTransportInfo` : état **lu sur le lecteur vivant** — un
    /// PLAYING sans mpv vivant est corrigé ici même (le watch le
    /// rattrape en une seconde).
    pub(crate) async fn avt_get_transport_info(&self) -> Result<String, SoapError> {
        let mut inner = self.inner.lock().await;
        if inner.transport == TransportState::Playing && !self.player.read().await.running().await {
            inner.transport = TransportState::Stopped;
            inner.status = TransportStatus::ErrorOccurred;
            inner.error = Some(String::from("lecteur arrêté inopinément"));
        }
        Ok(format!(
            "<CurrentTransportState>{}</CurrentTransportState><CurrentTransportStatus>{}</CurrentTransportStatus><CurrentSpeed>1</CurrentSpeed>",
            inner.transport.upnp_label(),
            inner.status.upnp_label(),
        ))
    }

    /// `GetPositionInfo` : position/durée **observées du lecteur**,
    /// métadonnées DIDL échappées en retour, `00:00:00` pour un flux
    /// sans durée (convention radio).
    pub(crate) async fn avt_get_position_info(&self) -> Result<String, SoapError> {
        let inner = self.inner.lock().await;
        let (position, duration) = self.player.read().await.position().await;
        let playing = inner.transport == TransportState::Playing
            || inner.transport == TransportState::PausedPlayback;
        let position = if playing { position } else { Some(0.0) };
        let duration = duration.or(inner
            .media
            .as_ref()
            .and_then(|media| media.meta.duration_secs));
        let rel = super::didl::format_duration(position.unwrap_or(0.0));
        let track_duration = duration
            .map(super::didl::format_duration)
            .unwrap_or_else(|| "00:00:00".into());
        let (uri, didl) = inner
            .media
            .as_ref()
            .map(|media| (media.uri.as_str(), didl_response(&media.meta)))
            .unwrap_or(("", "NOT_IMPLEMENTED".to_string()));
        Ok(format!(
            "<Track>1</Track><TrackDuration>{track_duration}</TrackDuration><TrackMetaData>{didl}</TrackMetaData><TrackURI>{}</TrackURI><RelTime>{rel}</RelTime><AbsTime>{rel}</AbsTime>",
            xml_escape(uri),
        ))
    }

    /// `GetMediaInfo` : URI et durée du média courant.
    pub(crate) async fn avt_get_media_info(&self) -> Result<String, SoapError> {
        let inner = self.inner.lock().await;
        let duration = self.player.read().await.position().await.1.or(inner
            .media
            .as_ref()
            .and_then(|media| media.meta.duration_secs));
        let duration = duration
            .map(super::didl::format_duration)
            .unwrap_or_else(|| "00:00:00".into());
        let uri = inner
            .media
            .as_ref()
            .map(|media| media.uri.as_str())
            .unwrap_or("");
        Ok(format!(
            "<NrTracks>1</NrTracks><MediaDuration>{duration}</MediaDuration><CurrentURI>{}</CurrentURI><CurrentURIMetaData>NOT_IMPLEMENTED</CurrentURIMetaData>",
            xml_escape(uri),
        ))
    }

    /// `GetCurrentTransportActions` : actions possibles selon l'état.
    pub(crate) async fn avt_get_current_actions(&self) -> Result<String, SoapError> {
        let transport = self.inner.lock().await.transport;
        let actions = match transport {
            TransportState::Playing => "Pause,Stop,Seek,Next,Previous",
            TransportState::PausedPlayback => "Play,Stop,Seek",
            TransportState::Stopped => "Play",
            TransportState::Transitioning => "Stop",
            TransportState::NoMediaPresent => "",
        };
        Ok(format!("<Actions>{actions}</Actions>"))
    }
}

/// Découpe « Artiste - Titre » dans le titre DIDL quand aucun champ
/// artiste n'est fourni (fonction pure, testée) : les deux moitiés
/// doivent être non vides, sinon le titre reste entier (un morceau
/// nommé « … - Remastered » sans artiste ne se coupe que si le
/// sender a oublié l'artiste — compromis assumé pour les radios).
pub(crate) fn split_title_fallback(meta: &mut super::TrackMeta) {
    if meta.artist.is_some() {
        return;
    }
    let Some(title) = meta.title.clone() else {
        return;
    };
    if let Some((artist, rest)) = title.split_once(" - ") {
        let artist = artist.trim();
        let rest = rest.trim();
        if !artist.is_empty() && !rest.is_empty() {
            meta.artist = Some(artist.to_string());
            meta.title = Some(rest.to_string());
        }
    }
}

/// Re-sérialise les métadonnées en DIDL-Lite de réponse (échappé pour
/// la valeur texte de `TrackMetaData` ; le `LastChange` GENA
/// ré-échappe ce document pour son attribut).
pub(crate) fn didl_response(meta: &super::TrackMeta) -> String {
    let title = xml_escape(meta.title.as_deref().unwrap_or(""));
    let artist = xml_escape(meta.artist.as_deref().unwrap_or(""));
    let album = xml_escape(meta.album.as_deref().unwrap_or(""));
    let art = xml_escape(meta.album_art.as_deref().unwrap_or(""));
    let duration = meta
        .duration_secs
        .map(super::didl::format_duration)
        .unwrap_or_default();
    let didl = format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\"><dc:title>{title}</dc:title><upnp:artist>{artist}</upnp:artist><upnp:album>{album}</upnp:album><upnp:albumArtURI>{art}</upnp:albumArtURI><res duration=\"{duration}\">urn:piondes:track</res></item></DIDL-Lite>"
    );
    xml_escape(&didl)
}
