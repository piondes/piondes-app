//! Routes REST des réveils et de la minuterie d'endormissement.
//!
//! Un réveil joue une station favorite (DAB+ ou radio internet) à une
//! heure donnée. La programmation vit dans la configuration (persistée) ;
//! l'ordonnanceur du module `alarm` la surveille. La minuterie
//! d'endormissement (sleep timer) est volatile : elle coupe la source
//! en lecture après un délai.

use std::collections::HashMap;

use axum::{
    extract::{Path, State},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::alarm::{self, Alarm, AlarmSource, Ringing, SleepState};

use super::{ApiError, AppState};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/alarms", get(alarms_list).post(alarms_create))
        .route("/api/alarms/{id}", put(alarms_update).delete(alarms_delete))
        .route("/api/alarms/{id}/test", post(alarms_test))
        .route("/api/alarms/stop", post(alarms_stop))
        .route("/api/alarms/snooze", post(alarms_snooze))
        .route(
            "/api/sleep",
            get(sleep_state).post(sleep_set).delete(sleep_cancel),
        )
}

/// État complet de la vue « réveil » : programmation, réveil en cours
/// et minuterie d'endormissement.
#[derive(Serialize, ToSchema)]
pub struct AlarmsResponse {
    /// Réveils programmés (persistés).
    pub alarms: Vec<Alarm>,
    /// Prochain déclenchement par identifiant (heure locale, ISO 8601).
    #[schema(value_type = Object)]
    pub next_trigger: HashMap<String, chrono::DateTime<chrono::Local>>,
    /// Réveil en cours (le cas échéant).
    pub ringing: Option<Ringing>,
    /// Minuterie d'endormissement (le cas échéant).
    pub sleep: Option<SleepState>,
    /// Heure actuelle du serveur (heure locale du Pi, ISO 8601) : permet
    /// de vérifier que son horloge est à l'heure (réveils fiables).
    #[schema(value_type = String)]
    pub now: chrono::DateTime<chrono::Local>,
}

#[utoipa::path(
    get,
    path = "/api/alarms",
    tag = "alarmes",
    responses((status = 200, description = "Réveils programmés, réveil en cours, sleep timer", body = AlarmsResponse))
)]
pub(crate) async fn alarms_list(State(state): State<AppState>) -> Json<AlarmsResponse> {
    let (alarms, ringing, sleep) = {
        let config = state.config.read().await;
        let alarms = config.alarms.clone();
        drop(config);
        let ringing = state.alarm.ringing().await;
        let sleep = state.alarm.sleep_state().await;
        (alarms, ringing, sleep)
    };
    let now = chrono::Local::now();
    let next_trigger = alarms
        .iter()
        .filter_map(|alarm| {
            alarm::next_occurrence(alarm, now).map(|occurrence| (alarm.id.clone(), occurrence))
        })
        .collect();
    Json(AlarmsResponse {
        alarms,
        next_trigger,
        ringing,
        sleep,
        now: chrono::Local::now(),
    })
}

/// Corps de création/modification d'un réveil.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct AlarmUpsertRequest {
    /// Libellé libre (optionnel).
    #[serde(default)]
    pub label: String,
    /// Heure locale (0-23).
    pub hour: u8,
    /// Minute locale (0-59).
    pub minute: u8,
    /// Jours de répétition (0 = dimanche … 6 = samedi ; vide = ponctuel).
    #[serde(default)]
    pub days: Vec<u8>,
    /// Réveil actif.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Source : dab (favori DAB+) ou radio (station favorite internet).
    pub source: AlarmSource,
    /// Libellé de la station.
    pub station_name: String,
    /// Canal DAB du favori (source dab).
    #[serde(default)]
    pub dab_channel: Option<String>,
    /// Sid DAB du favori (source dab).
    #[serde(default)]
    pub dab_sid: Option<String>,
    /// URL de la station favorite (source radio).
    #[serde(default)]
    pub radio_url: Option<String>,
    /// Volume cible au déclenchement (0-100).
    pub volume: u8,
    /// Fade-in du volume (~60 s).
    #[serde(default)]
    pub fade: bool,
}

fn default_true() -> bool {
    true
}

/// Identifiant court d'un nouveau réveil : horodatage nanosecondes en
/// hexadécimal (stable par machine, collision improbable).
fn new_alarm_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("a{nanos:x}")
}

/// Valide la requête contre les favoris : un réveil DAB+ référence un
/// favori DAB+ existant, un réveil radio une station favorite.
fn validate_alarm(
    config: &crate::config::Config,
    request: &AlarmUpsertRequest,
) -> Result<(), ApiError> {
    if request.hour > 23 || request.minute > 59 {
        return Err(ApiError::Invalid(String::from(
            "heure invalide (hh 0-23, mm 0-59)",
        )));
    }
    if request.volume > 100 {
        return Err(ApiError::Invalid(String::from("volume 0-100")));
    }
    let mut days = request.days.clone();
    days.sort_unstable();
    days.dedup();
    if days.iter().any(|d| *d > 6) {
        return Err(ApiError::Invalid(String::from(
            "jours invalides (0 = dimanche … 6 = samedi)",
        )));
    }
    match request.source {
        AlarmSource::Dab => {
            let (Some(channel), Some(sid)) = (&request.dab_channel, &request.dab_sid) else {
                return Err(ApiError::Invalid(String::from(
                    "source dab : canal et sid du favori requis",
                )));
            };
            if !config
                .dab_favorites
                .iter()
                .any(|f| &f.channel == channel && &f.sid == sid)
            {
                return Err(ApiError::Invalid(format!(
                    "favori DAB+ introuvable : {channel}/{sid}"
                )));
            }
        }
        AlarmSource::Radio => {
            let Some(url) = &request.radio_url else {
                return Err(ApiError::Invalid(String::from(
                    "source radio : URL de la station requise",
                )));
            };
            if !config
                .radio_stations
                .iter()
                .any(|s| s.favorite && &s.url == url)
            {
                return Err(ApiError::Invalid(String::from(
                    "station internet favorite introuvable (favoris uniquement)",
                )));
            }
        }
    }
    Ok(())
}

fn alarm_from_request(id: String, request: &AlarmUpsertRequest) -> Alarm {
    let mut days = request.days.clone();
    days.sort_unstable();
    days.dedup();
    Alarm {
        id,
        label: request.label.trim().to_string(),
        hour: request.hour,
        minute: request.minute,
        days,
        enabled: request.enabled,
        source: request.source,
        station_name: request.station_name.trim().to_string(),
        dab_channel: request.dab_channel.clone(),
        dab_sid: request.dab_sid.clone(),
        radio_url: request.radio_url.clone(),
        volume: request.volume,
        fade: request.fade,
        last_fired: None,
    }
}

#[utoipa::path(
    post,
    path = "/api/alarms",
    tag = "alarmes",
    request_body = AlarmUpsertRequest,
    responses(
        (status = 200, description = "Réveil créé", body = Alarm),
        (status = 400, description = "Requête invalide (heure, jours, station hors favoris)"),
        (status = 500, description = "Persistance de la configuration impossible")
    )
)]
pub(crate) async fn alarms_create(
    State(state): State<AppState>,
    Json(request): Json<AlarmUpsertRequest>,
) -> Result<Json<Alarm>, ApiError> {
    let alarm = {
        let mut config = state.config.write().await;
        validate_alarm(&config, &request)?;
        let alarm = alarm_from_request(new_alarm_id(), &request);
        config.alarms.push(alarm.clone());
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
        alarm
    };
    state.alarm.schedule_changed();
    let _ = state.events.send(super::ws::Event::ConfigChanged);
    let _ = state.events.send(super::ws::Event::AlarmChanged);
    Ok(Json(alarm))
}

#[utoipa::path(
    put,
    path = "/api/alarms/{id}",
    tag = "alarmes",
    request_body = AlarmUpsertRequest,
    params(("id" = String, Path, description = "Identifiant du réveil")),
    responses(
        (status = 200, description = "Réveil modifié", body = Alarm),
        (status = 404, description = "Réveil introuvable"),
        (status = 400, description = "Requête invalide"),
        (status = 500, description = "Persistance de la configuration impossible")
    )
)]
pub(crate) async fn alarms_update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<AlarmUpsertRequest>,
) -> Result<Json<Alarm>, ApiError> {
    let alarm = {
        let mut config = state.config.write().await;
        validate_alarm(&config, &request)?;
        let Some(stored) = config.alarms.iter_mut().find(|a| a.id == id) else {
            return Err(ApiError::Conflict(String::from("réveil introuvable")));
        };
        let last_fired = stored.last_fired.clone();
        *stored = alarm_from_request(id.clone(), &request);
        stored.last_fired = last_fired;
        let alarm = stored.clone();
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
        alarm
    };
    state.alarm.schedule_changed();
    let _ = state.events.send(super::ws::Event::ConfigChanged);
    let _ = state.events.send(super::ws::Event::AlarmChanged);
    Ok(Json(alarm))
}

#[utoipa::path(
    delete,
    path = "/api/alarms/{id}",
    tag = "alarmes",
    params(("id" = String, Path, description = "Identifiant du réveil")),
    responses(
        (status = 200, description = "Réveil supprimé"),
        (status = 404, description = "Réveil introuvable")
    )
)]
pub(crate) async fn alarms_delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    {
        let mut config = state.config.write().await;
        let before = config.alarms.len();
        config.alarms.retain(|a| a.id != id);
        if config.alarms.len() == before {
            return Err(ApiError::Conflict(String::from("réveil introuvable")));
        }
        config
            .save(&state.config_path)
            .map_err(|err| ApiError::Persist(err.to_string()))?;
    }
    state.alarm.schedule_changed();
    let _ = state.events.send(super::ws::Event::ConfigChanged);
    let _ = state.events.send(super::ws::Event::AlarmChanged);
    Ok(Json(serde_json::json!({ "deleted": id })))
}

#[utoipa::path(
    post,
    path = "/api/alarms/{id}/test",
    tag = "alarmes",
    params(("id" = String, Path, description = "Identifiant du réveil")),
    description = "Déclenche le réveil immédiatement (exclusivité des sources, volume) — pour tester la programmation.",
    responses(
        (status = 200, description = "Réveil joué"),
        (status = 404, description = "Réveil introuvable"),
        (status = 503, description = "Lecture de la station impossible")
    )
)]
pub(crate) async fn alarms_test(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let alarm = state
        .config
        .read()
        .await
        .alarms
        .iter()
        .find(|a| a.id == id)
        .cloned();
    let Some(alarm) = alarm else {
        return Err(ApiError::Conflict(String::from("réveil introuvable")));
    };
    state
        .alarm
        .test_alarm(&alarm)
        .await
        .map_err(ApiError::Unavailable)?;
    Ok(Json(serde_json::json!({ "playing": true })))
}

#[utoipa::path(
    post,
    path = "/api/alarms/stop",
    tag = "alarmes",
    description = "Arrête le réveil en cours (coupe la lecture, restaure le volume d'avant-réveil).",
    responses((status = 200, description = "Réveil arrêté (ou aucun en cours)", body = Object))
)]
pub(crate) async fn alarms_stop(State(state): State<AppState>) -> Json<serde_json::Value> {
    let stopped = state.alarm.stop_ringing().await;
    Json(serde_json::json!({ "stopped": stopped }))
}

#[utoipa::path(
    post,
    path = "/api/alarms/snooze",
    tag = "alarmes",
    description = "Reporte le réveil en cours de 9 minutes.",
    responses(
        (status = 200, description = "Réveil reporté"),
        (status = 409, description = "Aucun réveil en cours")
    )
)]
pub(crate) async fn alarms_snooze(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.alarm.snooze().await.map_err(ApiError::Conflict)?;
    Ok(Json(serde_json::json!({ "snoozed": true })))
}

#[utoipa::path(
    get,
    path = "/api/sleep",
    tag = "alarmes",
    responses((status = 200, description = "Minuterie d'endormissement (null si aucune)", body = Object))
)]
pub(crate) async fn sleep_state(State(state): State<AppState>) -> Json<Option<SleepState>> {
    Json(state.alarm.sleep_state().await)
}

#[derive(Deserialize, ToSchema)]
pub struct SleepSetRequest {
    /// Minutes avant l'extinction (0 annule ; max 1440 = 24 h).
    pub minutes: u32,
}

#[utoipa::path(
    post,
    path = "/api/sleep",
    tag = "alarmes",
    request_body = SleepSetRequest,
    description = "Programme l'arrêt de la source en lecture après un délai (sleep timer).",
    responses(
        (status = 200, description = "Minuterie programmée", body = SleepState),
        (status = 400, description = "Minutes invalides (0-1440)")
    )
)]
pub(crate) async fn sleep_set(
    State(state): State<AppState>,
    Json(request): Json<SleepSetRequest>,
) -> Result<Json<Option<SleepState>>, ApiError> {
    if request.minutes > 1440 {
        return Err(ApiError::Invalid(String::from("minutes 0-1440")));
    }
    state.alarm.set_sleep(request.minutes as u64).await;
    Ok(Json(state.alarm.sleep_state().await))
}

#[utoipa::path(
    delete,
    path = "/api/sleep",
    tag = "alarmes",
    responses((status = 200, description = "Minuterie annulée (ou aucune en cours)", body = Object))
)]
pub(crate) async fn sleep_cancel(State(state): State<AppState>) -> Json<serde_json::Value> {
    let cancelled = state.alarm.cancel_sleep().await;
    Json(serde_json::json!({ "cancelled": cancelled }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{test_state, OneShotExt};
    use crate::sources::dab::DabFavorite;
    use crate::sources::radio::RadioStation;

    async fn body(response: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        serde_json::from_slice(&bytes).expect("réponse JSON")
    }

    /// Une station internet favorite et un favori DAB+ dans la config.
    async fn seeded_state() -> AppState {
        let state = test_state();
        let mut config = state.config.write().await;
        config.radio_stations.push(RadioStation {
            name: String::from("FIP"),
            url: String::from("http://example.fr/fip"),
            favorite: true,
        });
        config.radio_stations.push(RadioStation {
            name: String::from("France Inter"),
            url: String::from("http://example.fr/inter"),
            favorite: false,
        });
        config.dab_favorites.push(DabFavorite {
            channel: String::from("12A"),
            sid: String::from("0x1002"),
            label: String::from("FIP"),
        });
        drop(config);
        state
    }

    fn radio_request() -> AlarmUpsertRequest {
        AlarmUpsertRequest {
            label: String::from("Matin"),
            hour: 6,
            minute: 30,
            days: vec![1, 2, 3, 4, 5],
            enabled: true,
            source: AlarmSource::Radio,
            station_name: String::from("FIP"),
            dab_channel: None,
            dab_sid: None,
            radio_url: Some(String::from("http://example.fr/fip")),
            volume: 35,
            fade: true,
        }
    }

    #[tokio::test]
    async fn creation_refusee_hors_favoris() {
        let state = seeded_state().await;
        let mut request = radio_request();
        request.radio_url = Some(String::from("http://example.fr/inconnue"));
        let response = crate::api::router(state)
            .oneshot_post_json("/api/alarms", &request)
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn creation_refusee_station_non_favorite() {
        let state = seeded_state().await;
        let mut request = radio_request();
        // La station existe mais n'est pas favorite.
        request.radio_url = Some(String::from("http://example.fr/inter"));
        let response = crate::api::router(state)
            .oneshot_post_json("/api/alarms", &request)
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn creation_refusee_heure_invalide() {
        let state = seeded_state().await;
        let mut request = radio_request();
        request.hour = 24;
        let response = crate::api::router(state)
            .oneshot_post_json("/api/alarms", &request)
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn creation_dab_exige_favori_complet() {
        let state = seeded_state().await;
        let mut request = radio_request();
        request.source = AlarmSource::Dab;
        request.dab_channel = Some(String::from("12A"));
        request.dab_sid = None;
        let response = crate::api::router(state)
            .oneshot_post_json("/api/alarms", &request)
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);

        let state = seeded_state().await;
        let mut request = radio_request();
        request.source = AlarmSource::Dab;
        request.dab_channel = Some(String::from("12A"));
        request.dab_sid = Some(String::from("0xFFFF"));
        let response = crate::api::router(state)
            .oneshot_post_json("/api/alarms", &request)
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn creation_liste_modification_suppression() {
        let state = seeded_state().await;
        let app = crate::api::router(state.clone());

        // Création.
        let response = app
            .clone()
            .oneshot_post_json("/api/alarms", &radio_request())
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let alarm: Alarm = serde_json::from_value(body(response).await).expect("Alarm");
        assert!(alarm.id.starts_with('a'));
        assert_eq!(alarm.days, vec![1, 2, 3, 4, 5]);

        // Liste : le réveil y est, avec son prochain déclenchement.
        let response = app.clone().oneshot_get("/api/alarms").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let listed = body(response).await;
        assert_eq!(listed["alarms"].as_array().map(Vec::len), Some(1));
        assert!(listed["next_trigger"]
            .as_object()
            .expect("next_trigger")
            .contains_key(&alarm.id));

        // Modification : passage en ponctuel.
        let mut request = radio_request();
        request.days = Vec::new();
        let uri = format!("/api/alarms/{}", alarm.id);
        let response = app.clone().oneshot_put_json(&uri, &request).await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let updated: Alarm = serde_json::from_value(body(response).await).expect("Alarm");
        assert_eq!(updated.id, alarm.id);
        assert!(updated.days.is_empty());

        // La config persistée reflète la modification (le garde est
        // libéré avant le DELETE : le handler veut le verrou d'écriture).
        {
            let config = state.config.read().await;
            assert_eq!(config.alarms.len(), 1);
            assert!(config.alarms[0].days.is_empty());
        }

        // Suppression.
        let response = app.oneshot_delete_json(&uri, &serde_json::json!({})).await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert!(state.config.read().await.alarms.is_empty());
    }

    #[tokio::test]
    async fn modification_reveil_inconnu() {
        let state = seeded_state().await;
        let response = crate::api::router(state)
            .oneshot_put_json("/api/alarms/inconnu", &radio_request())
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn snooze_sans_reveil_en_cours() {
        let state = seeded_state().await;
        let response = crate::api::router(state)
            .oneshot_post_json("/api/alarms/snooze", &serde_json::json!({}))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn sleep_timer_cycle() {
        let state = seeded_state().await;
        let app = crate::api::router(state);

        // Programmation.
        let response = app
            .clone()
            .oneshot_post_json("/api/sleep", &serde_json::json!({ "minutes": 30 }))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let sleep = body(response).await;
        assert!(
            sleep["remaining_seconds"].as_i64().unwrap_or(0) > 0,
            "il reste du temps"
        );

        // Lecture.
        let response = app.clone().oneshot_get("/api/sleep").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert!(body(response).await.is_object());

        // Annulation.
        let response = app
            .clone()
            .oneshot_delete_json("/api/sleep", &serde_json::json!({}))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(body(response).await["cancelled"], true);

        let response = app.oneshot_get("/api/sleep").await;
        assert!(body(response).await.is_null());
    }

    #[tokio::test]
    async fn sleep_timer_refuse_duree_excessive() {
        let state = seeded_state().await;
        let response = crate::api::router(state)
            .oneshot_post_json("/api/sleep", &serde_json::json!({ "minutes": 1441 }))
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }
}
