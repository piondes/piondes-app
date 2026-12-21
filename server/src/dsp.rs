//! Égaliseur DSP : sink `module-filter-chain` PipeWire chargé par fragment
//! `pipewire.conf.d`, biquads natifs (builtin `bq_peaking` et variantes).
//!
//! Chemin validé sur PipeWire 1.4/1.6 : le fragment charge un sink virtuel
//! `piondes_dsp` au démarrage du daemon, l'audio y est filtré puis poussé
//! vers le sink cible (DAC, ou sink multiroom quand le partage est actif).
//! Aucun paramètre ne se change à chaud : chaque application écrit le
//! fragment puis redémarre la session PipeWire (~3 s de coupure audio).
//!
//! Le restart casse les flux en cours ; les remises en route validées en
//! conditions réelles (cf. DSP_PLAN.md, phase 0) sont orchestrées ici :
//! mpv et A2DP se ré-enrégistrent seuls, snapclient est relancé par le
//! manager multiroom, le partage doit être réactivé, et le processus
//! Soloist doit être relancé (stop + start, puis play si lecture en cours).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::config::Config;
use crate::sources::snapcast::{MultiroomManager, SINK_NAME as MULTIROOM_SINK};
use crate::sources::spotify::SpotifyManager;

/// Nom du sink DSP (sink virtuel créé par le fragment).
pub const SINK_NAME: &str = "piondes_dsp";
/// Nom du fichier fragment dans `~/.config/pipewire/pipewire.conf.d/`.
pub const FRAGMENT_NAME: &str = "99-piondes-dsp.conf";
/// Limite de bandes matérialisées dans le fragment (2 nœuds par bande).
pub const MAX_BANDS: usize = 16;

/// Type d'une bande d'égaliseur. Les libellés PipeWire correspondants :
/// `bq_peaking` (cloche), `bq_lowshelf`/`bq_highshelf` (rampes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DspBandKind {
    Peaking,
    LowShelf,
    HighShelf,
}

impl DspBandKind {
    fn pipe_label(self) -> &'static str {
        match self {
            DspBandKind::Peaking => "bq_peaking",
            DspBandKind::LowShelf => "bq_lowshelf",
            DspBandKind::HighShelf => "bq_highshelf",
        }
    }
}

/// Une bande de l'égaliseur.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(default)]
pub struct DspBand {
    /// Type de filtre.
    pub kind: DspBandKind,
    /// Fréquence centrale en Hz (10 à 20000).
    pub frequency: f32,
    /// Gain en dB (-24 à +24 ; les rampes utilisent la même plage).
    pub gain: f32,
    /// Facteur de qualité (0.1 à 20 ; sans effet sur les rampes).
    pub q: f32,
    /// Bande active : les bandes inactives ne sont pas matérialisées.
    pub enabled: bool,
}

impl Default for DspBand {
    fn default() -> Self {
        Self {
            kind: DspBandKind::Peaking,
            frequency: 1000.0,
            gain: 0.0,
            q: 1.0,
            enabled: true,
        }
    }
}

/// Chemin du fragment : `~/.config/pipewire/pipewire.conf.d`.
fn fragment_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join("pipewire").join("pipewire.conf.d");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("pipewire")
            .join("pipewire.conf.d");
    }
    PathBuf::from("pipewire.conf.d")
}

/// Génère le fragment PipeWire pour les bandes actives.
///
/// Chaque bande devient deux nœuds (L et R, plugins mono) chaînés par
/// canal ; sans `inputs`/`outputs` explicites un nœud mono avale
/// silencieusement l'audio (cf. spike).
pub fn fragment(bands: &[DspBand], target: &str) -> Result<String, DspError> {
    let active: Vec<&DspBand> = bands.iter().filter(|b| b.enabled).collect();
    if active.is_empty() {
        return Err(DspError::NoBands);
    }
    if active.len() > MAX_BANDS {
        return Err(DspError::TooManyBands(active.len()));
    }

    let mut lines: Vec<String> = vec![
        String::from("# Fragment généré par PiOndes (Réglages > DSP) — ne pas éditer."),
        format!("# piondes dsp target: {target}"),
        String::from("context.modules = ["),
        String::from("  { name = libpipewire-module-filter-chain"),
        String::from("    args = {"),
        String::from("      node.name = \"piondes_dsp_module\""),
        String::from("      node.description = \"PiOndes DSP\""),
        String::from("      media.name = \"PiOndes DSP\""),
        String::from("      filter.graph = {"),
        String::from("        nodes = ["),
    ];
    for (index, band) in active.iter().enumerate() {
        for side in ["L", "R"] {
            lines.push(format!(
                "          {{ type = builtin name = b{index}{side} label = {}",
                band.kind.pipe_label()
            ));
            lines.push(format!(
                "            control = {{ \"Freq\" = {:?} \"Q\" = {:?} \"Gain\" = {:?} }} }}",
                band.frequency, band.q, band.gain
            ));
        }
    }
    lines.push(String::from("        ]"));
    lines.push(String::from("        links = ["));
    for index in 0..active.len() - 1 {
        lines.push(format!(
            "          {{ output = \"b{index}L:Out\" input = \"b{}L:In\" }}",
            index + 1
        ));
        lines.push(format!(
            "          {{ output = \"b{index}R:Out\" input = \"b{}R:In\" }}",
            index + 1
        ));
    }
    lines.push(String::from("        ]"));
    lines.push(String::from("        inputs = [ \"b0L:In\" \"b0R:In\" ]"));
    let last = active.len() - 1;
    lines.push(format!(
        "        outputs = [ \"b{last}L:Out\" \"b{last}R:Out\" ]"
    ));
    lines.push(String::from("      }"));
    lines.push(String::from("      capture.props = {"));
    lines.push(format!("        node.name = \"{SINK_NAME}\""));
    lines.push(String::from("        node.description = \"PiOndes DSP\""));
    lines.push(String::from("        media.class = \"Audio/Sink\""));
    lines.push(String::from("        audio.channels = 2"));
    lines.push(String::from("        audio.position = [ FL FR ]"));
    lines.push(String::from("      }"));
    lines.push(String::from("      playback.props = {"));
    lines.push(String::from("        node.name = \"piondes_dsp_out\""));
    lines.push(format!("        node.target = \"{target}\""));
    lines.push(String::from("        stream.dont-remix = true"));
    lines.push(String::from("      }"));
    lines.push(String::from("    }"));
    lines.push(String::from("  }"));
    lines.push(String::from("]"));

    Ok(lines.join("\n") + "\n")
}

/// Extrait le sink cible encodé dans un fragment existant (ligne
/// `# piondes dsp target: <nom>`), pour réconcilier l'état au démarrage
/// sans relire la configuration.
fn fragment_target(content: &str) -> Option<&str> {
    content
        .lines()
        .find_map(|line| line.strip_prefix("# piondes dsp target: "))
        .map(str::trim)
        .filter(|target| !target.is_empty())
}

#[derive(Debug, thiserror::Error)]
pub enum DspError {
    #[error("aucune bande d'égaliseur active")]
    NoBands,
    #[error("trop de bandes actives : {0} (maximum {MAX_BANDS})")]
    TooManyBands(usize),
    #[error("{0} est introuvable : installez pulseaudio-utils / pipewire")]
    Missing(String),
    #[error("commande système échouée : {0}")]
    Command(String),
    #[error("le fragment n'a pas pu être écrit ou relu : {0}")]
    Io(String),
}

/// État du DSP exposé par l'API.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct DspStatus {
    /// DSP activé dans la configuration.
    pub enabled: bool,
    /// Sink DSP actif (fragment chargé et appliqué).
    pub active: bool,
    /// Application en cours (restart PipeWire et remise en route).
    pub applying: bool,
    /// Bandes configurées (actives ou non).
    pub bands: Vec<DspBand>,
    /// Sink de sortie visé par le filtrage (DAC, ou sink multiroom).
    pub target: Option<String>,
    /// Dernier incident informatif (timeout, sink absent…).
    pub detail: Option<String>,
}

/// Orchestrateur DSP : écrit/retire le fragment, redémarre la session
/// PipeWire, réinstalle l'audio (partage, Soloist) après le restart.
pub struct DspManager {
    config: Arc<RwLock<Config>>,
    events: broadcast::Sender<crate::api::ws::Event>,
    spotify: Arc<SpotifyManager>,
    multiroom: Arc<MultiroomManager>,
    /// Répertoire des fragments (surchargeable pour les tests).
    fragment_dir: PathBuf,
    /// Sink cible du filtrage (DAC résolu à l'activation), pour le volume.
    target: Mutex<Option<String>>,
    /// Vrai quand le fragment est appliqué et le sink présent.
    active: Mutex<bool>,
    /// Dernier incident.
    detail: Mutex<Option<String>>,
    /// Sérialise les applications concurrentes (PUT /api/dsp en rafale).
    applying: Mutex<()>,
}

impl DspManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        events: broadcast::Sender<crate::api::ws::Event>,
        spotify: Arc<SpotifyManager>,
        multiroom: Arc<MultiroomManager>,
    ) -> Self {
        Self {
            config,
            events,
            spotify,
            multiroom,
            fragment_dir: fragment_dir(),
            target: Mutex::new(None),
            active: Mutex::new(false),
            detail: Mutex::new(None),
            applying: Mutex::new(()),
        }
    }

    fn fragment_path(&self) -> PathBuf {
        self.fragment_dir.join(FRAGMENT_NAME)
    }

    /// État courant : configuration + runtime.
    pub async fn status(&self) -> DspStatus {
        let config = self.config.read().await;
        let active = *self.active.lock().await;
        DspStatus {
            enabled: config.dsp_enabled,
            active,
            applying: self.applying.try_lock().is_err(),
            bands: config.dsp_bands.clone(),
            target: self.target.lock().await.clone(),
            detail: self.detail.lock().await.clone(),
        }
    }

    /// Sink que le volume global doit viser quand le DSP est actif :
    /// le DAC mémorisé à l'activation (le volume s'applique alors
    /// après filtrage, comme sans DSP). En mode partage, `None` :
    /// le multiroom résout déjà le DAC (share_prev_sink).
    pub async fn volume_sink(&self) -> Option<String> {
        let active = *self.active.lock().await;
        if !active {
            return None;
        }
        if self.multiroom.status().await.sharing.running {
            return None;
        }
        self.target.lock().await.clone()
    }

    /// Réconcilie l'état au démarrage du serveur : le fragment persiste
    /// dans `pipewire.conf.d`, PipeWire le charge déjà au boot — il
    /// suffit d'attendre le sink, de le prendre par défaut et de
    /// réappliquer le volume. Aucun restart supplémentaire.
    pub async fn reconcile_at_startup(self: &Arc<Self>) {
        let enabled = self.config.read().await.dsp_enabled;
        let path = self.fragment_path();
        let Ok(content) = std::fs::read_to_string(&path) else {
            if enabled {
                tracing::warn!(
                    fragment = %path.display(),
                    "DSP activé mais fragment absent : application complète"
                );
                if let Err(err) = self.apply().await {
                    tracing::error!(error = %err, "application du DSP impossible");
                }
            }
            return;
        };
        if !enabled {
            // Config désactivée mais fragment restant (crash avant
            // retrait) : on nettoie sans restart — PipeWire chargera la
            // session suivante sans le sink.
            tracing::info!("fragment DSP restant retiré (DSP désactivé)");
            let _ = std::fs::remove_file(&path);
            return;
        }
        let target = fragment_target(&content).map(String::from);
        *self.target.lock().await = target.clone();
        if wait_for_sink(SINK_NAME, Duration::from_secs(20)).await {
            pin_default_sink().await;
            *self.active.lock().await = true;
            tracing::info!("DSP réconcilié au démarrage : sink {SINK_NAME} par défaut");
            self.reapply_volume().await;
        } else {
            *self.detail.lock().await =
                Some(String::from("sink DSP absent de la session PipeWire"));
            tracing::error!("sink {SINK_NAME} introuvable au démarrage : DSP inactif");
        }
    }

    /// Applique l'état de la configuration : active (fragment + restart)
    /// ou désactive (retrait + restart). Orchestre la remise en route.
    pub async fn apply(self: &Arc<Self>) -> Result<DspStatus, DspError> {
        let _guard = self.applying.lock().await;
        let (enabled, bands) = {
            let config = self.config.read().await;
            (config.dsp_enabled, config.dsp_bands.clone())
        };

        // État à restaurer après le restart (validé en phase 0) :
        // le partage meurt avec le daemon, le flux Soloist ne revient
        // pas seul, mpv/A2DP/snapclient se rétablissent d'eux-mêmes.
        let share_was = self.multiroom.status().await.sharing.running;
        let spotify_state = self.spotify.status().await;
        let spotify_was_playing = spotify_state.status.as_deref() == Some("playing");

        let path = self.fragment_path();
        if enabled {
            // Cible du filtrage : en mode partage, les sources doivent
            // aboutir dans le sink virtuel multiroom (le PCM poussé aux
            // pièces est alors filtré) ; sinon le DAC. Pendant que le
            // DSP tourne, le sink par défaut EST le sink DSP : la cible
            // mémorisée à l'activation (le DAC) prime sur la lecture du
            // sink par défaut.
            let target = if share_was {
                String::from(MULTIROOM_SINK)
            } else {
                let stored = self.target.lock().await.clone();
                match stored {
                    Some(target) => target,
                    None => pactl(&["get-default-sink"])
                        .await
                        .ok()
                        .filter(|sink| sink != SINK_NAME)
                        .unwrap_or_else(|| String::from("auto")),
                }
            };
            let content = fragment(&bands, &target)?;
            if let Err(err) = write_fragment(&path, &content) {
                return Err(DspError::Io(err.to_string()));
            }
            restart_pipewire().await?;
            if !wait_for_sink(SINK_NAME, Duration::from_secs(20)).await {
                *self.detail.lock().await = Some(String::from(
                    "sink DSP absent après redémarrage de PipeWire",
                ));
                return Err(DspError::Command(String::from(
                    "le sink DSP n'est pas apparu après redémarrage",
                )));
            }
            *self.target.lock().await = Some(target);
            if share_was {
                if let Err(err) = self.multiroom.set_sharing(true).await {
                    tracing::warn!(error = %err, "réactivation du partage impossible");
                }
            }
            pin_default_sink().await;
            *self.active.lock().await = true;
            *self.detail.lock().await = None;
            tracing::info!("DSP activé : sources routées par le sink {SINK_NAME}");
        } else {
            if path.exists() && std::fs::remove_file(&path).is_err() {
                return Err(DspError::Io(format!(
                    "impossible de retirer {}",
                    path.display()
                )));
            }
            restart_pipewire().await?;
            // Le sink disparaît avec le daemon : PipeWire re-sélectionne
            // un sink matériel par défaut, sauf en mode partage où le
            // manager réinstalle le sink virtuel multiroom.
            if share_was {
                if let Err(err) = self.multiroom.set_sharing(true).await {
                    tracing::warn!(error = %err, "réactivation du partage impossible");
                }
            }
            *self.target.lock().await = None;
            *self.active.lock().await = false;
            tracing::info!("DSP désactivé");
        }

        // Soloist : son flux ne re-enregistre pas auprès du nouveau
        // daemon ; la relance du processus (puis play) est la seule
        // reprise validée. Spotify reprend ensuite seul si l'app rejoue.
        if spotify_state.running {
            tracing::info!("relance de Soloist après redémarrage PipeWire");
            self.spotify.stop().await;
            if self.spotify.start().await.is_err() {
                tracing::warn!("Soloist n'a pas pu être relancé");
            } else if spotify_was_playing {
                if let Err(err) = self.spotify.command("play", None).await {
                    tracing::warn!(error = %err, "reprise de lecture Spotify impossible");
                }
            }
        }

        self.reapply_volume().await;
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Réapplique le volume configuré au bon sink après un restart (la
    /// session PipeWire repart avec les volumes restaurés par
    /// WirePlumber, potentiellement différents de la configuration).
    async fn reapply_volume(&self) {
        let percent = self.config.read().await.volume;
        let sink = self.volume_sink().await;
        if let Err(err) = crate::audio::set_global_volume(percent, sink.as_deref()).await {
            tracing::warn!(error = %err, "volume global non réappliqué après restart");
        }
    }
}

/// Écrit le fragment de manière atomique (répertoire créé au besoin).
fn write_fragment(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("conf.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

/// `pactl` : exécute et retourne la sortie standard trimée.
async fn pactl(args: &[&str]) -> Result<String, DspError> {
    let output = Command::new("pactl")
        .args(args)
        .output()
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => DspError::Missing(String::from("pactl")),
            _ => DspError::Command(format!("pactl : {err}")),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(DspError::Command(stderr.trim().to_string()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Redémarre la session PipeWire (fragment repris au démarrage).
async fn restart_pipewire() -> Result<(), DspError> {
    let output = Command::new("systemctl")
        .args(["--user", "restart", "pipewire", "pipewire-pulse"])
        .output()
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => DspError::Missing(String::from("systemctl")),
            _ => DspError::Command(format!("systemctl : {err}")),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(DspError::Command(stderr.trim().to_string()));
    }
    Ok(())
}

/// Prend le sink DSP par défaut, en réessayant : juste après un
/// restart, WirePlumber restaure son propre sink par défaut — potentiel
/// re-jeu concurrent de notre sélection. Le sink DSP est aussi remis à
/// un volume unitaire : WirePlumber peut lui restaurer un ancien volume
/// (atténuation avant filtrage), alors que le volume global se règle
/// sur le DAC cible.
async fn pin_default_sink() {
    for attempt in 1..=6 {
        if pactl(&["set-default-sink", SINK_NAME]).await.is_ok() {
            let _ = pactl(&["set-sink-volume", SINK_NAME, "100%"]).await;
            let _ = pactl(&["set-sink-mute", SINK_NAME, "0"]).await;
            tokio::time::sleep(Duration::from_millis(600)).await;
            if let Ok(current) = pactl(&["get-default-sink"]).await {
                if current == SINK_NAME {
                    return;
                }
            }
        }
        tracing::debug!(attempt, "sink par défaut re-sélectionné, nouvel essai");
    }
    tracing::warn!("le sink {SINK_NAME} n'a pas pu être fixé par défaut");
}

/// Attend qu'un sink apparaisse (poll `pactl`, session en cours de
/// démarrage après restart).
async fn wait_for_sink(sink: &str, timeout: std::time::Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(sinks) = pactl(&["list", "short", "sinks"]).await {
            if sinks
                .lines()
                .any(|line| line.split('\t').nth(1).is_some_and(|name| name == sink))
            {
                return true;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(kind: DspBandKind, frequency: f32, gain: f32, q: f32) -> DspBand {
        DspBand {
            kind,
            frequency,
            gain,
            q,
            enabled: true,
        }
    }

    #[test]
    fn fragment_refuses_no_active_band() {
        let bands = [DspBand {
            enabled: false,
            ..DspBand::default()
        }];
        assert!(matches!(fragment(&bands, "dac"), Err(DspError::NoBands)));
    }

    #[test]
    fn fragment_single_band_structure() {
        let bands = [band(DspBandKind::Peaking, 440.0, -20.0, 5.0)];
        let text = fragment(&bands, "alsa_dac").expect("fragment généré");
        // Sink virtuel, cible et contrôles de la bande validés en spike.
        assert!(text.contains("name = libpipewire-module-filter-chain"));
        assert!(text.contains(&format!("node.name = \"{SINK_NAME}\"")));
        assert!(text.contains("node.target = \"alsa_dac\""));
        assert!(text.contains("label = bq_peaking"));
        assert!(text.contains("\"Freq\" = 440"));
        assert!(text.contains("\"Gain\" = -20"));
        assert!(text.contains("inputs = [ \"b0L:In\" \"b0R:In\" ]"));
        assert!(text.contains("outputs = [ \"b0L:Out\" \"b0R:Out\" ]"));
        // Une seule bande : aucun lien interne.
        assert!(!text.contains("links = [\n          {"));
        assert_eq!(fragment_target(&text), Some("alsa_dac"));
    }

    #[test]
    fn fragment_chains_multiple_bands_per_channel() {
        let bands = [
            band(DspBandKind::LowShelf, 80.0, 3.0, 0.9),
            band(DspBandKind::Peaking, 1000.0, -2.0, 1.4),
            band(DspBandKind::HighShelf, 8000.0, -1.5, 0.9),
        ];
        let text = fragment(&bands, "dac").expect("fragment généré");
        assert!(text.contains("label = bq_lowshelf"));
        assert!(text.contains("label = bq_highshelf"));
        // Chaînage L : b0 → b1 → b2, idem R ; sorties sur la dernière.
        assert!(text.contains("output = \"b0L:Out\" input = \"b1L:In\""));
        assert!(text.contains("output = \"b1L:Out\" input = \"b2L:In\""));
        assert!(text.contains("output = \"b0R:Out\" input = \"b1R:In\""));
        assert!(text.contains("outputs = [ \"b2L:Out\" \"b2R:Out\" ]"));
    }

    #[test]
    fn fragment_skips_disabled_bands() {
        let bands = [
            band(DspBandKind::Peaking, 100.0, 1.0, 1.0),
            DspBand {
                enabled: false,
                ..band(DspBandKind::Peaking, 500.0, 2.0, 1.0)
            },
            band(DspBandKind::Peaking, 9000.0, -3.0, 1.0),
        ];
        let text = fragment(&bands, "dac").expect("fragment généré");
        assert!(!text.contains("500"));
        // Les indices se compactent : b0 → b1.
        assert!(text.contains("output = \"b0L:Out\" input = \"b1L:In\""));
        assert!(text.contains("outputs = [ \"b1L:Out\" \"b1R:Out\" ]"));
    }

    #[test]
    fn fragment_limits_band_count() {
        let bands: Vec<DspBand> = (0..MAX_BANDS + 1)
            .map(|i| band(DspBandKind::Peaking, 100.0 + i as f32, 1.0, 1.0))
            .collect();
        assert!(matches!(
            fragment(&bands, "dac"),
            Err(DspError::TooManyBands(_))
        ));
    }

    #[test]
    fn fragment_target_round_trip() {
        let text = "# Fragment généré par PiOndes — ne pas éditer.\n\
                    # piondes dsp target: alsa_output.dac\n\
                    context.modules = []\n";
        assert_eq!(fragment_target(text), Some("alsa_output.dac"));
        assert_eq!(fragment_target("# rien\n"), None);
    }

    #[test]
    fn band_deserializes_tolerant_schema() {
        // Schéma ancien ou partiel : les champs manquants prennent les
        // valeurs par défaut, le type est en minuscules.
        let band: DspBand = toml::from_str(
            "kind = \"lowshelf\"\nfrequency = 120\ngain = 2\nq = 0.7\nenabled = true\n",
        )
        .expect("bande lisible");
        assert_eq!(band.kind, DspBandKind::LowShelf);
        assert_eq!(band.frequency, 120.0);
        let partial: DspBand = toml::from_str("kind = \"peaking\"\n").expect("champs par défaut");
        assert_eq!(partial.frequency, 1000.0);
        assert!(partial.enabled);
    }
}
