//! Réveil programmé et minuterie d'endormissement (sleep timer).
//!
//! Un réveil joue une station favorite — DAB+ ou radio internet, jamais
//! Spotify/Bluetooth/AirPlay — à une heure donnée, éventuellement répétée
//! sur des jours de la semaine. Le déclenchement reprend le chemin des
//! vues DAB+/radio : exclusivité des sources, bascule de la source
//! active, volume global. Le fade-in monte doucement le volume pour un
//! réveil en douceur.
//!
//! L'ordonnanceur est une boucle tokio : elle calcule la prochaine
//! échéance (réveil, snooze ou sleep timer), dort jusqu'à elle et se
//! réveille à chaque changement de configuration.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Datelike, Duration, Local, TimeZone};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify, RwLock};

use crate::api::ws::Event;
use crate::audio;
use crate::config::Config;
use crate::sources::coordinator::SourceOp;
use crate::sources::snapcast::MultiroomManager;
use crate::sources::SourceKind;

/// Durée du fade-in d'un réveil (secondes).
const FADE_SECONDS: i64 = 60;
/// Pas du fade-in (applique le volume toutes les 2 s).
const FADE_STEP_MS: u64 = 2_000;
/// Report d'un réveil (bouton « snooze »), en minutes.
const SNOOZE_MINUTES: i64 = 9;
/// Fenêtre de rattrapage (secondes) : si le serveur (re)démarre dans la
/// minute qui suit l'heure du réveil, celui-ci se déclenche quand même.
const FIRE_GRACE_SECONDS: i64 = 60;

/// Source d'un réveil : uniquement les radios (DAB+ ou internet), à
/// choisir parmi les favoris.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AlarmSource {
    /// Radio DAB+ (canal + sid d'un favori).
    Dab,
    /// Radio internet (URL d'une station favorite).
    Radio,
}

/// Réveil persisté en configuration (TOML, `[[alarms]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Alarm {
    /// Identifiant stable (généré à la création).
    pub id: String,
    /// Libellé libre (vide = libellé par défaut de l'UI).
    #[serde(default)]
    pub label: String,
    /// Heure locale du réveil (0-23).
    pub hour: u8,
    /// Minute locale du réveil (0-59).
    pub minute: u8,
    /// Jours de répétition : 0 = dimanche … 6 = samedi.
    /// Vide = réveil ponctuel (désactivé après déclenchement).
    #[serde(default)]
    pub days: Vec<u8>,
    /// Réveil actif.
    pub enabled: bool,
    /// Source à jouer.
    pub source: AlarmSource,
    /// Libellé de la station (favori DAB+ ou nom de station internet).
    pub station_name: String,
    /// Canal DAB du favori (source DAB+), ex. « 12A ».
    #[serde(default)]
    pub dab_channel: Option<String>,
    /// Sid DAB du favori (source DAB+), ex. « 0x1002 ».
    #[serde(default)]
    pub dab_sid: Option<String>,
    /// URL du flux (source radio internet).
    #[serde(default)]
    pub radio_url: Option<String>,
    /// Volume cible au déclenchement (0-100).
    pub volume: u8,
    /// Fade-in du volume (~60 s de 0 vers la cible).
    #[serde(default)]
    pub fade: bool,
    /// Dernier déclenchement (date locale « YYYY-MM-DD ») : anti
    /// double-déclenchement, survit aux redémarrages.
    #[serde(default)]
    pub last_fired: Option<String>,
}

/// État « réveil en cours » exposé à l'UI.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct Ringing {
    /// Réveil déclenché.
    pub alarm: Alarm,
    /// Déclenché à (heure locale, ISO 8601).
    #[schema(value_type = String)]
    pub started_at: DateTime<Local>,
}

/// État de la minuterie d'endormissement.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct SleepState {
    /// Extinction prévue à (heure locale, ISO 8601).
    #[schema(value_type = String)]
    pub deadline: DateTime<Local>,
    /// Secondes restantes (arrondi supérieur, jamais négatif).
    pub remaining_seconds: i64,
}

/// Prochaine occurrence d'un réveil : le premier instant strictement
/// après `now` correspondant à son heure sur un jour autorisé
/// (n'importe quel jour si `days` est vide — réveil ponctuel). None si
/// le réveil est désactivé.
pub fn next_occurrence(alarm: &Alarm, now: DateTime<Local>) -> Option<DateTime<Local>> {
    if !alarm.enabled {
        return None;
    }
    let mut candidate_date = now.date_naive();
    for _ in 0..8 {
        let day = candidate_date.weekday().num_days_from_sunday() as u8;
        let matches_day = alarm.days.is_empty() || alarm.days.contains(&day);
        if matches_day {
            if let Some(instant) = Local
                .from_local_datetime(
                    &candidate_date
                        .and_hms_opt(alarm.hour as u32, alarm.minute as u32, 0)
                        .expect("heure valide"),
                )
                .single()
            {
                if instant > now {
                    return Some(instant);
                }
            }
        }
        candidate_date += Duration::days(1);
    }
    None
}

/// Réveils dus maintenant : heure atteinte dans la fenêtre de
/// rattrapage et pas encore déclenchés aujourd'hui, triés par heure.
fn due_alarms(alarms: &[Alarm], now: DateTime<Local>) -> Vec<Alarm> {
    let today = now.date_naive().format("%Y-%m-%d").to_string();
    let mut due = Vec::new();
    for alarm in alarms {
        if !alarm.enabled || alarm.last_fired.as_deref() == Some(today.as_str()) {
            continue;
        }
        let Some(instant) = Local
            .from_local_datetime(
                &now.date_naive()
                    .and_hms_opt(alarm.hour as u32, alarm.minute as u32, 0)
                    .expect("heure valide"),
            )
            .single()
        else {
            continue;
        };
        let day = now.date_naive().weekday().num_days_from_sunday() as u8;
        let matches_day = alarm.days.is_empty() || alarm.days.contains(&day);
        let elapsed = now.signed_duration_since(instant);
        if matches_day
            && elapsed >= Duration::zero()
            && elapsed < Duration::seconds(FIRE_GRACE_SECONDS)
        {
            due.push(alarm.clone());
        }
    }
    due.sort_by_key(|alarm| (alarm.hour, alarm.minute));
    due
}

/// Réveil en attente après un snooze.
#[derive(Debug, Clone, PartialEq)]
struct Snooze {
    alarm_id: String,
    until: DateTime<Local>,
}

/// État volatile du manager (ni persisté, ni partagé avec l'UI).
#[derive(Default)]
struct Inner {
    ringing: Option<Ringing>,
    snooze: Option<Snooze>,
    sleep: Option<DateTime<Local>>,
    /// Volume avant le réveil : restauré à l'arrêt.
    pre_alarm_volume: Option<u8>,
    /// Génération du fade en cours : incrémentée pour l'annuler.
    fade_generation: u64,
}

pub struct AlarmManager {
    config_path: PathBuf,
    config: Arc<RwLock<Config>>,
    events: tokio::sync::broadcast::Sender<Event>,
    /// Toutes les transitions de lecture (exclusivité, démarrage,
    /// coupes de fin de réveil/sleep) passent par le coordinateur.
    coordinator: Arc<crate::sources::coordinator::SourceCoordinator>,
    multiroom: Arc<MultiroomManager>,
    notify: Notify,
    /// Partagé avec la tâche de fade (d'où l'Arc).
    inner: Arc<Mutex<Inner>>,
}

impl AlarmManager {
    pub fn new(
        config_path: PathBuf,
        config: Arc<RwLock<Config>>,
        events: tokio::sync::broadcast::Sender<Event>,
        coordinator: Arc<crate::sources::coordinator::SourceCoordinator>,
        multiroom: Arc<MultiroomManager>,
    ) -> Self {
        Self {
            config_path,
            config,
            events,
            coordinator,
            multiroom,
            notify: Notify::new(),
            inner: Arc::new(Mutex::new(Inner::default())),
        }
    }

    /// Réveille l'ordonnanceur : à appeler après toute modification des
    /// réveils (l'API REST le fait) pour recalculer la prochaine
    /// échéance sans attendre la suivante.
    pub fn schedule_changed(&self) {
        self.notify.notify_one();
    }

    /// Réveil en cours (affiché par l'UI pour Arrêter/Reporter).
    pub async fn ringing(&self) -> Option<Ringing> {
        self.inner.lock().await.ringing.clone()
    }

    /// État de la minuterie d'endormissement.
    pub async fn sleep_state(&self) -> Option<SleepState> {
        let deadline = self.inner.lock().await.sleep?;
        let remaining = (deadline - Local::now()).num_seconds().max(0);
        if remaining == 0 {
            return None;
        }
        Some(SleepState {
            deadline,
            remaining_seconds: remaining,
        })
    }

    /// Programme la minuterie d'endormissement (minutes à partir de
    /// maintenant ; 0 annule).
    pub async fn set_sleep(&self, minutes: u64) {
        let deadline = Local::now() + Duration::minutes(minutes as i64);
        self.inner.lock().await.sleep = Some(deadline);
        tracing::info!(minutes, "sleep timer programmé");
        let _ = self.events.send(Event::AlarmChanged);
        self.notify.notify_one();
    }

    /// Annule la minuterie d'endormissement. Retourne false si aucune
    /// n'était programmée.
    pub async fn cancel_sleep(&self) -> bool {
        let had = self.inner.lock().await.sleep.take().is_some();
        if had {
            let _ = self.events.send(Event::AlarmChanged);
            self.notify.notify_one();
        }
        had
    }

    /// Joue un réveil immédiatement (bouton « tester » de l'UI) : ni
    /// `last_fired` ni `enabled` ne sont modifiés.
    pub async fn test_alarm(&self, alarm: &Alarm) -> Result<(), String> {
        self.trigger(alarm).await
    }

    /// Arrête le réveil en cours (bouton « Arrêter ») : coupe la lecture
    /// et restaure le volume d'avant-réveil. Retourne false si aucun
    /// réveil n'était en cours.
    pub async fn stop_ringing(&self) -> bool {
        let (had, restore_volume) = {
            let mut inner = self.inner.lock().await;
            inner.snooze = None;
            inner.fade_generation += 1;
            (
                inner.ringing.take().is_some(),
                inner.pre_alarm_volume.take(),
            )
        };
        if !had {
            return false;
        }
        let _ = self
            .coordinator
            .transition(SourceOp::Stop(SourceKind::Dab))
            .await;
        let _ = self
            .coordinator
            .transition(SourceOp::Stop(SourceKind::Radio))
            .await;
        if let Some(volume) = restore_volume {
            self.apply_volume(volume).await;
        }
        tracing::info!("réveil arrêté");
        let _ = self.events.send(Event::SourceChanged);
        let _ = self.events.send(Event::AlarmChanged);
        true
    }

    /// Reporte le réveil en cours de `SNOOZE_MINUTES` minutes : coupe la
    /// lecture, conserve le volume d'avant-réveil.
    pub async fn snooze(&self) -> Result<(), String> {
        let alarm_id = {
            let mut inner = self.inner.lock().await;
            let ringing = inner
                .ringing
                .take()
                .ok_or_else(|| String::from("aucun réveil en cours"))?;
            inner.snooze = Some(Snooze {
                alarm_id: ringing.alarm.id.clone(),
                until: Local::now() + Duration::minutes(SNOOZE_MINUTES),
            });
            inner.fade_generation += 1;
            ringing.alarm.id
        };
        let _ = self
            .coordinator
            .transition(SourceOp::Stop(SourceKind::Dab))
            .await;
        let _ = self
            .coordinator
            .transition(SourceOp::Stop(SourceKind::Radio))
            .await;
        tracing::info!(alarm = %alarm_id, minutes = SNOOZE_MINUTES, "réveil reporté");
        let _ = self.events.send(Event::SourceChanged);
        let _ = self.events.send(Event::AlarmChanged);
        self.notify.notify_one();
        Ok(())
    }

    /// Abandonne un fade en cours (l'UI appelle ceci quand
    /// l'utilisateur reprend la main sur le volume pendant un réveil).
    pub async fn cancel_fade(&self) {
        self.inner.lock().await.fade_generation += 1;
    }

    /// Boucle d'ordonnancement : dort jusqu'à la prochaine échéance
    /// (réveil, snooze ou sleep timer) ou un changement de programme.
    pub async fn watch(&self) {
        loop {
            let now = Local::now();
            match self.next_deadline(now).await {
                None => self.notify.notified().await,
                Some(deadline) => {
                    let wait = (deadline - Local::now())
                        .to_std()
                        .unwrap_or(std::time::Duration::from_millis(200))
                        .max(std::time::Duration::from_millis(200));
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => self.process_due().await,
                        _ = self.notify.notified() => {}
                    }
                }
            }
        }
    }

    /// Prochaine échéance toutes catégories confondues.
    async fn next_deadline(&self, now: DateTime<Local>) -> Option<DateTime<Local>> {
        let mut best: Option<DateTime<Local>> = None;
        {
            let config = self.config.read().await;
            for alarm in &config.alarms {
                if let Some(occurrence) = next_occurrence(alarm, now) {
                    if best.is_none_or(|b| occurrence < b) {
                        best = Some(occurrence);
                    }
                }
            }
        }
        let inner = self.inner.lock().await;
        if let Some(snooze) = &inner.snooze {
            if best.is_none_or(|b| snooze.until < b) {
                best = Some(snooze.until);
            }
        }
        if let Some(sleep) = inner.sleep {
            if best.is_none_or(|b| sleep < b) {
                best = Some(sleep);
            }
        }
        best
    }

    /// Traite les échéances atteintes : sleep timer, snooze, réveils.
    async fn process_due(&self) {
        let now = Local::now();

        // Sleep timer : arrête la source en cours de lecture.
        {
            let fire_sleep = self
                .inner
                .lock()
                .await
                .sleep
                .is_some_and(|deadline| deadline <= now);
            if fire_sleep {
                self.fire_sleep_timer().await;
            }
        }

        // Snooze : rejoue le réveil reporté.
        {
            let snoozed = {
                let mut inner = self.inner.lock().await;
                match &inner.snooze {
                    Some(s) if s.until <= now => inner.snooze.take().map(|s| s.alarm_id),
                    _ => None,
                }
            };
            if let Some(alarm_id) = snoozed {
                let alarm = self
                    .config
                    .read()
                    .await
                    .alarms
                    .iter()
                    .find(|a| a.id == alarm_id)
                    .cloned();
                if let Some(alarm) = alarm {
                    tracing::info!(alarm = %alarm.id, "fin de snooze : réveil rejoué");
                    let _ = self.trigger(&alarm).await;
                } else {
                    let _ = self.events.send(Event::AlarmChanged);
                }
            }
        }

        // Réveils dus : le plus tôt d'abord (les autres suivront à la
        // prochaine itération, dans la fenêtre de grâce).
        let due = {
            let config = self.config.read().await;
            due_alarms(&config.alarms, now)
        };
        if let Some(alarm) = due.first() {
            self.mark_fired(alarm).await;
            tracing::info!(alarm = %alarm.id, "réveil déclenché");
            let _ = self.trigger(alarm).await;
        }
    }

    /// Marque le réveil déclenché aujourd'hui ; un réveil ponctuel
    /// (`days` vide) est désactivé après déclenchement.
    async fn mark_fired(&self, alarm: &Alarm) {
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        {
            let mut config = self.config.write().await;
            let Some(stored) = config.alarms.iter_mut().find(|a| a.id == alarm.id) else {
                return;
            };
            stored.last_fired = Some(today);
            if stored.days.is_empty() {
                stored.enabled = false;
            }
            if let Err(err) = config.save(&self.config_path) {
                tracing::error!(error = %err, "réveil : persistance impossible");
            }
        }
        let _ = self.events.send(Event::ConfigChanged);
        let _ = self.events.send(Event::AlarmChanged);
    }

    /// Déclenche un réveil : exclusivité des sources, lecture de la
    /// station favorite, bascule de la source active, volume (direct ou
    /// fade-in). Ne modifie ni `last_fired` ni `enabled`.
    async fn trigger(&self, alarm: &Alarm) -> Result<(), String> {
        let kind = match alarm.source {
            AlarmSource::Dab => SourceKind::Dab,
            AlarmSource::Radio => SourceKind::Radio,
        };
        // Exclusivité et lecture via le coordinateur des sources : la
        // transition du réveil est sérialisée avec celles des requêtes
        // REST/MCP et des hooks push.
        let played = match alarm.source {
            AlarmSource::Dab => match (&alarm.dab_channel, &alarm.dab_sid) {
                (Some(channel), Some(sid)) => self
                    .coordinator
                    .transition(SourceOp::DabPlay {
                        channel: Some(channel.clone()),
                        sid: sid.clone(),
                    })
                    .await
                    .is_ok(),
                _ => false,
            },
            AlarmSource::Radio => match &alarm.radio_url {
                Some(url) => self
                    .coordinator
                    .transition(SourceOp::RadioPlay { url: url.clone() })
                    .await
                    .is_ok(),
                None => false,
            },
        };
        if !played {
            tracing::warn!(alarm = %alarm.id, "réveil : lecture de la station impossible");
            return Err(String::from("lecture de la station impossible"));
        }
        // Source active + volume d'avant-réveil (restauré à l'arrêt).
        let previous_volume = {
            let mut config = self.config.write().await;
            config.active_source = kind;
            let previous = config.volume;
            if let Err(err) = config.save(&self.config_path) {
                tracing::error!(error = %err, "réveil : persistance impossible");
            }
            previous
        };
        {
            let mut inner = self.inner.lock().await;
            inner.pre_alarm_volume = Some(previous_volume);
            inner.ringing = Some(Ringing {
                alarm: alarm.clone(),
                started_at: Local::now(),
            });
            if alarm.fade {
                inner.fade_generation += 1;
                let generation = inner.fade_generation;
                let handle = Arc::new(AlarmManagerHandle {
                    config_path: self.config_path.clone(),
                    config: self.config.clone(),
                    events: self.events.clone(),
                    multiroom: self.multiroom.clone(),
                    inner: self.inner.clone(),
                });
                tokio::spawn(fade_task(handle, generation, alarm.volume));
            }
        }
        if alarm.fade {
            // Le fade part du silence pour que la montée soit entendue.
            self.apply_volume(0).await;
        } else {
            self.apply_volume(alarm.volume).await;
        }
        let _ = self.events.send(Event::ConfigChanged);
        let _ = self.events.send(Event::SourceChanged);
        let _ = self.events.send(Event::VolumeChanged);
        let _ = self.events.send(Event::AlarmChanged);
        Ok(())
    }

    /// Applique le volume global (config + PipeWire), comme l'API REST.
    async fn apply_volume(&self, volume: u8) {
        {
            let mut config = self.config.write().await;
            config.volume = volume;
            if let Err(err) = config.save(&self.config_path) {
                tracing::warn!(error = %err, "réveil : persistance du volume impossible");
            }
        }
        let sink = self.multiroom.output_sink().await;
        if let Err(err) = audio::set_global_volume(volume, sink.as_deref()).await {
            tracing::warn!(error = %err, "réveil : volume non appliqué à PipeWire");
        }
        let _ = self.events.send(Event::ConfigChanged);
        let _ = self.events.send(Event::VolumeChanged);
    }

    /// Extinction programmée : coupe la source en cours de lecture.
    async fn fire_sleep_timer(&self) {
        self.inner.lock().await.sleep = None;
        let kind = self.config.read().await.active_source;
        tracing::info!(?kind, "sleep timer : source arrêtée");
        match kind {
            SourceKind::Dab => {
                let _ = self
                    .coordinator
                    .transition(SourceOp::Stop(SourceKind::Dab))
                    .await;
            }
            SourceKind::Radio => {
                let _ = self
                    .coordinator
                    .transition(SourceOp::Stop(SourceKind::Radio))
                    .await;
            }
            SourceKind::Spotify => {
                // Pause (reprenable), sans tuer Soloist.
                let _ = self.coordinator.transition(SourceOp::SpotifyPause).await;
            }
            // Bluetooth/AirPlay/multiroom : récepteurs pilotés depuis
            // l'extérieur, rien à couper localement.
            _ => {}
        }
        let _ = self.events.send(Event::SourceChanged);
        let _ = self.events.send(Event::AlarmChanged);
    }
}

/// Poignée allégée pour la tâche de fade (le spawn ne peut pas capturer
/// la référence `&self` du manager).
struct AlarmManagerHandle {
    config_path: PathBuf,
    config: Arc<RwLock<Config>>,
    events: tokio::sync::broadcast::Sender<Event>,
    multiroom: Arc<MultiroomManager>,
    inner: Arc<Mutex<Inner>>,
}

impl AlarmManagerHandle {
    async fn current_generation(&self) -> u64 {
        self.inner.lock().await.fade_generation
    }

    async fn apply_volume(&self, volume: u8) {
        {
            let mut config = self.config.write().await;
            config.volume = volume;
            let _ = config.save(&self.config_path);
        }
        let sink = self.multiroom.output_sink().await;
        if let Err(err) = audio::set_global_volume(volume, sink.as_deref()).await {
            tracing::warn!(error = %err, "fade : volume non appliqué à PipeWire");
        }
        let _ = self.events.send(Event::ConfigChanged);
        let _ = self.events.send(Event::VolumeChanged);
    }
}

/// Monte le volume de 0 vers la cible par pas (fade-in d'un réveil),
/// abandonnée dès que la génération change.
async fn fade_task(handle: Arc<AlarmManagerHandle>, generation: u64, target: u8) {
    let steps = (FADE_SECONDS * 1000 / FADE_STEP_MS as i64).max(1);
    for step in 1..=steps {
        tokio::time::sleep(std::time::Duration::from_millis(FADE_STEP_MS)).await;
        if handle.current_generation().await != generation {
            return;
        }
        let volume = (target as i64 * step / steps).clamp(0, 100) as u8;
        handle.apply_volume(volume).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(y, m, d)
                    .unwrap()
                    .and_hms_opt(h, min, 0)
                    .unwrap(),
            )
            .single()
            .unwrap()
    }

    fn alarm(hour: u8, minute: u8, days: &[u8]) -> Alarm {
        Alarm {
            id: String::from("test"),
            label: String::new(),
            hour,
            minute,
            days: days.to_vec(),
            enabled: true,
            source: AlarmSource::Radio,
            station_name: String::from("FIP"),
            dab_channel: None,
            dab_sid: None,
            radio_url: Some(String::from("http://example.fr/fip")),
            volume: 35,
            fade: false,
            last_fired: None,
        }
    }

    /// 2026-12-23 est un mercredi (3).
    #[test]
    fn occurrence_ulterieure_le_meme_jour() {
        // Réveil à 07:30, il est 06:00 : aujourd'hui.
        let now = at(2026, 12, 23, 6, 0);
        let next = next_occurrence(&alarm(7, 30, &[]), now).unwrap();
        assert_eq!(next, at(2026, 12, 23, 7, 30));
    }

    #[test]
    fn occurrence_passee_renvoie_le_lendemain() {
        // Réveil à 07:30, il est 08:00 : demain.
        let now = at(2026, 12, 23, 8, 0);
        let next = next_occurrence(&alarm(7, 30, &[]), now).unwrap();
        assert_eq!(next, at(2026, 12, 24, 7, 30));
    }

    #[test]
    fn repetition_hebdo_saute_les_mauvais_jours() {
        // Lundi (1) et vendredi (5) uniquement ; mercredi 23/12, il est
        // 14:00 : prochain vendredi 25/12 07:30.
        let now = at(2026, 12, 23, 14, 0);
        let next = next_occurrence(&alarm(7, 30, &[1, 5]), now).unwrap();
        assert_eq!(next, at(2026, 12, 25, 7, 30));
    }

    #[test]
    fn repetition_hebdo_meme_jour_avant_heure() {
        // Mercredi (3) ; il est mercredi 06:00 : aujourd'hui.
        let now = at(2026, 12, 23, 6, 0);
        let next = next_occurrence(&alarm(7, 30, &[3]), now).unwrap();
        assert_eq!(next, at(2026, 12, 23, 7, 30));
    }

    #[test]
    fn repetition_hebdo_meme_jour_apres_heure() {
        // Mercredi (3) ; il est mercredi 08:00 : mercredi suivant.
        let now = at(2026, 12, 23, 8, 0);
        let next = next_occurrence(&alarm(7, 30, &[3]), now).unwrap();
        assert_eq!(next, at(2026, 12, 30, 7, 30));
    }

    #[test]
    fn reveil_desactive_sans_occurrence() {
        let mut a = alarm(7, 30, &[]);
        a.enabled = false;
        assert!(next_occurrence(&a, at(2026, 12, 23, 6, 0)).is_none());
    }

    #[test]
    fn reveils_dus_dans_la_fenetre_de_grace() {
        // Il est 07:30:20 : le réveil de 07:30 est dû (grâce 60 s),
        // celui de 07:31 pas encore, celui d'hier non plus.
        let now = at(2026, 12, 23, 7, 30);
        let now = now + Duration::seconds(20);
        let alarms = vec![alarm(7, 31, &[]), alarm(7, 30, &[])];
        let due = due_alarms(&alarms, now);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].hour, 7);
        assert_eq!(due[0].minute, 30);
    }

    #[test]
    fn reveil_deja_declenche_aujourdhui_non_rejoue() {
        let mut a = alarm(7, 30, &[3]);
        a.last_fired = Some(String::from("2026-12-23"));
        let now = at(2026, 12, 23, 7, 30) + Duration::seconds(30);
        assert!(due_alarms(&[a], now).is_empty());
    }

    #[test]
    fn mauvais_jour_pas_du_meme_heure() {
        // Réveil lundi seulement, il est mercredi 07:30.
        let now = at(2026, 12, 23, 7, 30);
        assert!(due_alarms(&[alarm(7, 30, &[1])], now).is_empty());
    }

    #[test]
    fn hors_fenetre_de_grace_pas_de_rattrapage() {
        // Il est 07:35 : le réveil de 07:30 est perdu (Pi éteint).
        let now = at(2026, 12, 23, 7, 35);
        assert!(due_alarms(&[alarm(7, 30, &[])], now).is_empty());
    }

    #[test]
    fn alarme_se_deserialise_sans_champs_optionnels() {
        // Compatibilité : un [[alarms]] ancien sans fade/last_fired.
        let value = toml::from_str::<Alarm>(
            r#"
id = "a1"
label = "Matin"
hour = 6
minute = 30
days = [1, 2, 3, 4, 5]
enabled = true
source = "dab"
station_name = "FIP"
dab_channel = "12A"
dab_sid = "0x1002"
volume = 35
"#,
        )
        .unwrap();
        assert!(!value.fade);
        assert!(value.last_fired.is_none());
        assert_eq!(value.source, AlarmSource::Dab);
    }
}
