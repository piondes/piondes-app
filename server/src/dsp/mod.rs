//! Égaliseur DSP — deux moteurs au choix (`dsp_engine` de la config) :
//!
//! - « internal » (défaut) : sink `module-filter-chain` PipeWire chargé
//!   par fragment `pipewire.conf.d`, biquads natifs (builtin `bq_peaking`
//!   et variantes). Chaque changement redémarre la session PipeWire.
//! - « camilladsp » : le binaire camillaDSP (backend PipeWire natif,
//!   module `camilla`) — mêmes bandes/préampli/IR, mais changements
//!   **à chaud** par son API WebSocket, sans coupure audio.
//!
//! Chemin validé sur PipeWire 1.4/1.6 : le fragment charge un sink virtuel
//! `piondes_dsp` au démarrage du daemon, l'audio y est filtré puis poussé
//! vers le sink cible (DAC, ou sink multiroom quand le partage est actif).
//! Aucun paramètre ne se change à chaud : chaque application écrit le
//! fragment puis redémarre la session PipeWire (~3 s de coupure audio).
//!
//! Le restart casse les flux en cours ; les remises en route validées en
//! conditions réelles (cf. plans/DSP_PLAN.md, phase 0) sont orchestrées ici :
//! mpv et A2DP se ré-enrégistrent seuls, snapclient est relancé par le
//! manager multiroom, le partage doit être réactivé, et le processus
//! Soloist doit être relancé (stop + start, puis play si lecture en cours).

use std::path::{Path, PathBuf};

pub mod autoeq;
pub mod camilla;
pub mod install;
pub mod spectrum;

pub use camilla::{CamillaError, CamillaManager, CamillaMeters, CamillaStatus};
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

/// Sentinelle de cible camillaDSP : aucun sink matériel résolu (le
/// YAML produit ne doit jamais l'utiliser — cf. `wait_camilla_target`).
pub const CAMILLA_TARGET_AUTO: &str = "auto";
/// Attente du sink matériel au démarrage avant d'activer camillaDSP.
pub const CAMILLA_TARGET_WAIT_SECS: u64 = 30;

/// Rattrapage de l'activation camillaDSP au démarrage quand le DAC
/// n'est pas apparu dans le délai : essais toutes les 30 s (R9/F3.5).
pub const CAMILLA_STARTUP_RETRY_PERIOD_SECS: u64 = 30;
/// Nombre maximal d'essais de rattrapage avant d'abandonner (2,5 min).
pub const CAMILLA_STARTUP_RETRIES: u32 = 5;

/// Boucle d'attente d'une cible camillaDSP (R9/F3.5) : résolution et
/// oubli injectés — testable avec l'horloge virtuelle de tokio
/// (succès au Nième essai, échéance atteinte).
async fn wait_camilla_target_with<R, RFut, G, GFut>(
    mut resolve: R,
    mut forget: G,
    deadline: tokio::time::Instant,
) -> String
where
    R: FnMut() -> RFut,
    RFut: std::future::Future<Output = String>,
    G: FnMut() -> GFut,
    GFut: std::future::Future<Output = ()>,
{
    loop {
        let target = resolve().await;
        if target != CAMILLA_TARGET_AUTO || tokio::time::Instant::now() >= deadline {
            return target;
        }
        // Une cible mémorisée périmée ne doit pas masquer la
        // résolution du vrai DAC à l'essai suivant.
        forget().await;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

/// Type d'une bande d'égaliseur. Les libellés PipeWire correspondants :
/// `bq_peaking` (cloche), `bq_lowshelf`/`bq_highshelf` (rampes),
/// `bq_lowpass`/`bq_highpass` (coupures, Q de pente ; le gain est
/// ignoré par ces filtres).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DspBandKind {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

impl DspBandKind {
    fn pipe_label(self) -> &'static str {
        match self {
            DspBandKind::Peaking => "bq_peaking",
            DspBandKind::LowShelf => "bq_lowshelf",
            DspBandKind::HighShelf => "bq_highshelf",
            DspBandKind::LowPass => "bq_lowpass",
            DspBandKind::HighPass => "bq_highpass",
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
    /// Gain en dB (-24 à +24 ; les rampes utilisent la même plage,
    /// les coupures l'ignorent).
    pub gain: f32,
    /// Facteur de qualité (0.1 à 20).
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

/// Un preset nommé : préampli + bandes, persisté dans la configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(default)]
pub struct DspPreset {
    /// Nom affiché (unique dans la liste).
    pub name: String,
    /// Préampli du preset en dB.
    pub preamp: f32,
    /// Bandes du preset.
    pub bands: Vec<DspBand>,
    /// Preset intégré (livré par le serveur, non supprimable, non
    /// remplaçable par une sauvegarde utilisateur homonyme).
    #[serde(default)]
    pub builtin: bool,
}

impl Default for DspPreset {
    fn default() -> Self {
        Self {
            name: String::new(),
            preamp: 0.0,
            bands: Vec::new(),
            builtin: false,
        }
    }
}

fn band(kind: DspBandKind, frequency: f32, gain: f32, q: f32) -> DspBand {
    DspBand {
        kind,
        frequency,
        gain,
        q,
        enabled: true,
    }
}

fn preset(name: &str, preamp: f32, bands: Vec<DspBand>) -> DspPreset {
    DspPreset {
        name: name.to_string(),
        preamp,
        bands,
        builtin: true,
    }
}

/// Presets intégrés : points de départ par type d'écoute, ajustables
/// après application (l'application copie préampli + bandes dans la
/// configuration courante). La courbe dépend de l'enceinte et de la
/// pièce — ces presets sont des départs raisonnables, pas des vérités.
pub fn builtin_presets() -> &'static [DspPreset] {
    static BUILTIN: std::sync::LazyLock<Vec<DspPreset>> = std::sync::LazyLock::new(|| {
        vec![
            // Référence : aucun traitement, le DSP se coupe à l'application.
            preset("Neutre", 0.0, Vec::new()),
            // Intelligibilité de la parole : coupure de la rumeur, moins
            // de boueux, plus de présence.
            preset(
                "Parole & débats",
                -1.0,
                vec![
                    band(DspBandKind::HighPass, 100.0, 0.0, 0.7),
                    band(DspBandKind::Peaking, 300.0, -2.0, 1.0),
                    band(DspBandKind::Peaking, 2500.0, 2.5, 0.8),
                ],
            ),
            // Fidélité d'abord : quasi neutre, un soupçon d'assise grave
            // et moins de dureté dans les aigus de diffusion.
            preset(
                "Musique classique",
                0.0,
                vec![
                    band(DspBandKind::Peaking, 60.0, 1.5, 0.8),
                    band(DspBandKind::Peaking, 3000.0, -1.0, 1.0),
                ],
            ),
            // Petite courbe « smiley » pour petites enceintes.
            preset(
                "Variété & pop",
                0.0,
                vec![
                    band(DspBandKind::LowShelf, 80.0, 3.0, 1.0),
                    band(DspBandKind::Peaking, 400.0, -1.5, 1.0),
                    band(DspBandKind::HighShelf, 10000.0, 2.0, 1.0),
                ],
            ),
            // Écoute nocturne : aigus en retrait, un peu de corps.
            preset(
                "Nuit",
                0.0,
                vec![
                    band(DspBandKind::LowShelf, 120.0, 2.0, 1.0),
                    band(DspBandKind::HighShelf, 6000.0, -4.0, 1.0),
                ],
            ),
            // Flux fortement compressés (DAB+ commerciale, webradio bas
            // débit) : moins de sibilance dure et de souffle de codage.
            preset(
                "Bas débit",
                -1.0,
                vec![
                    band(DspBandKind::HighPass, 70.0, 0.0, 0.7),
                    band(DspBandKind::Peaking, 3500.0, -2.0, 1.0),
                    band(DspBandKind::HighShelf, 8000.0, -3.0, 1.0),
                ],
            ),
            // Enceintes de bureau/cuisine sans grave : on protège le
            // haut-parleur et on redonne corps et présence.
            preset(
                "Petits haut-parleurs",
                0.0,
                vec![
                    band(DspBandKind::HighPass, 120.0, 0.0, 0.7),
                    band(DspBandKind::LowShelf, 200.0, 2.0, 1.0),
                    band(DspBandKind::Peaking, 3000.0, 1.5, 0.8),
                ],
            ),
            // Écoute festive : assise grave marquée, sans le rumble
            // inaudible qui consomme la tête de modulation.
            preset(
                "Boost basses",
                -1.0,
                vec![
                    band(DspBandKind::HighPass, 30.0, 0.0, 0.7),
                    band(DspBandKind::LowShelf, 90.0, 4.0, 1.0),
                ],
            ),
            // Enregistrements et radios anciennes : rumeur et souffle
            // coupés, médium regagné en présence.
            preset(
                "Archives & vieux flux",
                0.0,
                vec![
                    band(DspBandKind::HighPass, 50.0, 0.0, 0.7),
                    band(DspBandKind::Peaking, 2500.0, 2.0, 0.8),
                    band(DspBandKind::HighShelf, 9000.0, -3.0, 1.0),
                ],
            ),
        ]
    });
    &BUILTIN
}

/// La chaîne résultante ne traite rien (aucune bande active, préampli
/// nul, pas d'impulse) : garder le DSP actif ne servirait qu'à couper
/// le son à chaque restart.
pub fn chain_is_noop(
    bands: &[DspBand],
    preamp: f32,
    ir_enabled: bool,
    ir_path: Option<&str>,
) -> bool {
    preamp == 0.0 && !bands.iter().any(|b| b.enabled) && !(ir_enabled && ir_path.is_some())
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

/// Génère le fragment PipeWire pour la chaîne DSP.
///
/// Trois étages en série par canal : préampli (gain constant, `bq_raw`
/// à coefficients insensibles à la fréquence d'échantillonnage), bandes
/// actives (une node L + une node R par bande, chaînées), puis
/// convolveur IR (builtin, une node par canal, canal IR explicite —
/// un IR mono est réutilisé pour les deux canaux). Sans
/// `inputs`/`outputs` explicites un nœud mono avale silencieusement
/// l'audio (cf. spike).
pub fn fragment(
    bands: &[DspBand],
    preamp: f32,
    ir_path: Option<&str>,
    target: &str,
) -> Result<String, DspError> {
    let active: Vec<&DspBand> = bands.iter().filter(|b| b.enabled).collect();
    let preamp_on = preamp != 0.0;
    let ir_on = ir_path.is_some();
    if active.is_empty() && !preamp_on && !ir_on {
        return Err(DspError::NothingToDo);
    }
    if active.len() > MAX_BANDS {
        return Err(DspError::TooManyBands(active.len()));
    }

    // Premiers et derniers nœuds de chaque canal : préampli → bandes →
    // convolveur. Les entrées du graphe visent les premiers, les
    // sorties les derniers.
    let stage_names = |side: char| -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        if preamp_on {
            names.push(format!("preamp{side}"));
        }
        for index in 0..active.len() {
            names.push(format!("b{index}{side}"));
        }
        if ir_on {
            names.push(format!("conv{side}"));
        }
        names
    };
    let names_l = stage_names('L');
    let names_r = stage_names('R');
    let first_l = names_l.first().map(String::as_str).unwrap_or("convL");
    let first_r = names_r.first().map(String::as_str).unwrap_or("convR");
    let last_l = names_l.last().map(String::as_str).unwrap_or("preampL");
    let last_r = names_r.last().map(String::as_str).unwrap_or("preampR");

    let mut lines: Vec<String> = vec![
        String::from("# Fragment généré par PiOndes (vue Égaliseur DSP) — ne pas éditer."),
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
    for side in ["L", "R"] {
        if preamp_on {
            // Gain constant : b0 = 10^(dB/20), dénominateur unitaire.
            let gain = 10f32.powf(preamp / 20.0);
            lines.push(format!(
                "          {{ type = builtin name = preamp{side} label = bq_raw"
            ));
            lines.push(format!(
                "            config = {{ coefficients = [ {{ rate = 48000 b0 = {gain} b1 = 0.0 b2 = 0.0 a0 = 1.0 a1 = 0.0 a2 = 0.0 }} ] }} }}"
            ));
        }
        for (index, band) in active.iter().enumerate() {
            lines.push(format!(
                "          {{ type = builtin name = b{index}{side} label = {}",
                band.kind.pipe_label()
            ));
            lines.push(format!(
                "            control = {{ \"Freq\" = {:?} \"Q\" = {:?} \"Gain\" = {:?} }} }}",
                band.frequency, band.q, band.gain
            ));
        }
        if let Some(path) = ir_path {
            let channel = if side == "L" { 0 } else { 1 };
            lines.push(format!(
                "          {{ type = builtin name = conv{side} label = convolver"
            ));
            lines.push(format!(
                "            config = {{ filename = \"{path}\" channel = {channel} gain = 1.0 }} }}"
            ));
        }
    }
    lines.push(String::from("        ]"));
    // Liens internes : chaîne préampli → bandes → convolveur, par canal.
    lines.push(String::from("        links = ["));
    for names in [&names_l, &names_r] {
        for pair in names.windows(2) {
            lines.push(format!(
                "          {{ output = \"{}:Out\" input = \"{}:In\" }}",
                pair[0], pair[1]
            ));
        }
    }
    lines.push(String::from("        ]"));
    lines.push(format!(
        "        inputs = [ \"{first_l}:In\" \"{first_r}:In\" ]"
    ));
    lines.push(format!(
        "        outputs = [ \"{last_l}:Out\" \"{last_r}:Out\" ]"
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
    // Lien passif : la chaîne ne maintient pas le DAC en running par
    // elle-même — il ne tourne que lorsqu'un vrai flux la traverse,
    // et peut repasser en idle/suspend quand rien ne joue.
    lines.push(String::from("        node.passive = true"));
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
    #[error("rien à appliquer : aucune bande active, préampli nul, ni impulse")]
    NothingToDo,
    #[error("trop de bandes actives : {0} (maximum {MAX_BANDS})")]
    TooManyBands(usize),
    #[error("{0} est introuvable : installez pulseaudio-utils / pipewire")]
    Missing(String),
    #[error("commande système échouée : {0}")]
    Command(String),
    #[error("le fragment n'a pas pu être écrit ou relu : {0}")]
    Io(String),
    #[error("preset introuvable : {0}")]
    UnknownPreset(String),
    #[error("fichier d'impulse invalide : {0}")]
    InvalidIr(String),
}

/// État du convolveur IR exposé par l'API.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct DspIrStatus {
    /// Convolveur activé dans la configuration.
    pub enabled: bool,
    /// Chemin du WAV d'impulse (présent quand un IR est déposé).
    pub path: Option<String>,
    /// Le fichier d'impulse existe sur le disque.
    pub present: bool,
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
    /// Préampli configuré (dB).
    pub preamp: f32,
    /// Bandes configurées (actives ou non).
    pub bands: Vec<DspBand>,
    /// Presets nommés disponibles.
    pub presets: Vec<String>,
    /// Convolveur IR.
    pub ir: DspIrStatus,
    /// Sink de sortie visé par le filtrage (DAC, ou sink multiroom).
    pub target: Option<String>,
    /// Dernier incident informatif (timeout, sink absent…).
    pub detail: Option<String>,
    /// Moteur actif : « internal » ou « camilladsp ».
    pub engine: String,
    /// Mode avancé camillaDSP : le YAML déposé par l'utilisateur
    /// est appliqué tel quel, l'éditeur de bandes est en lecture
    /// seule tant que la main n'est pas reprise.
    pub advanced: bool,
    /// État du moteur camillaDSP (présence du binaire, processus,
    /// état de traitement) — informatif quand le moteur est interne.
    pub camilla: CamillaStatus,
}

/// Orchestrateur DSP : écrit/retire le fragment, redémarre la session
/// PipeWire, réinstalle l'audio (partage, Soloist) après le restart.
pub struct DspManager {
    config: Arc<RwLock<Config>>,
    events: broadcast::Sender<crate::api::ws::Event>,
    spotify: Arc<SpotifyManager>,
    multiroom: Arc<MultiroomManager>,
    /// Moteur camillaDSP (optionnel) : piloté par `dsp_engine`.
    camilla: Arc<CamillaManager>,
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
    /// Application demandée mais pas encore démarrée par le runtime :
    /// évite qu'un poll voie `applying == false` entre la réponse HTTP
    /// et l'ordonnancement de la tâche spawnée.
    apply_pending: std::sync::atomic::AtomicBool,
}

impl DspManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        events: broadcast::Sender<crate::api::ws::Event>,
        spotify: Arc<SpotifyManager>,
        multiroom: Arc<MultiroomManager>,
        camilla: Arc<CamillaManager>,
    ) -> Self {
        Self {
            config,
            events,
            spotify,
            multiroom,
            camilla,
            fragment_dir: fragment_dir(),
            target: Mutex::new(None),
            active: Mutex::new(false),
            detail: Mutex::new(None),
            applying: Mutex::new(()),
            apply_pending: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn fragment_path(&self) -> PathBuf {
        self.fragment_dir.join(FRAGMENT_NAME)
    }

    /// Répertoire de stockage du WAV d'impulse
    /// (`~/.local/share/piondes/dsp`).
    fn ir_dir(&self) -> PathBuf {
        if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(dir).join("piondes").join("dsp");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("piondes")
                .join("dsp");
        }
        PathBuf::from("piondes-dsp")
    }

    /// État courant : configuration + runtime.
    pub async fn status(&self) -> DspStatus {
        let active = *self.active.lock().await;
        let (enabled, preamp, bands, presets, ir_enabled, ir_path, engine, advanced) = {
            let config = self.config.read().await;
            (
                config.dsp_enabled,
                config.dsp_preamp,
                config.dsp_bands.clone(),
                config.dsp_presets.iter().map(|p| p.name.clone()).collect(),
                config.dsp_ir_enabled,
                config.dsp_ir_path.clone(),
                config.dsp_engine.clone(),
                config.dsp_advanced_mode,
            )
        };
        let ir = DspIrStatus {
            enabled: ir_enabled,
            present: ir_path
                .as_deref()
                .is_some_and(|path| Path::new(path).exists()),
            path: ir_path,
        };
        // Le statut camilla lit la configuration : lock libéré avant.
        // L'état de traitement est rafraîchi depuis camillaDSP (une
        // requête WebSocket locale quand il tourne).
        self.camilla.refresh_state().await;
        let camilla = self.camilla.status().await;
        DspStatus {
            enabled,
            active,
            applying: self.applying.try_lock().is_err()
                || self.apply_pending.load(std::sync::atomic::Ordering::SeqCst),
            preamp,
            bands,
            presets,
            ir,
            target: self.target.lock().await.clone(),
            detail: self.detail.lock().await.clone(),
            engine,
            advanced,
            camilla,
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
        let (enabled, engine) = {
            let config = self.config.read().await;
            (config.dsp_enabled, config.dsp_engine.clone())
        };
        if engine == "camilladsp" {
            if enabled {
                tracing::info!("moteur camillaDSP : activation au démarrage (pas de restart)");
                if let Err(err) = self.resolve_and_activate_camilla().await {
                    tracing::error!(error = %err, "activation de camillaDSP impossible");
                    *self.detail.lock().await = Some(err.to_string());
                    // R9/F3.5 : rattrapage borné — le DAC peut
                    // n'apparaître que bien après le boot (profil
                    // renégocié) ; sans lui camillaDSP resterait
                    // inactif alors que l'IHM le croit activé.
                    let manager = Arc::clone(self);
                    tokio::spawn(async move {
                        for attempt in 1..=CAMILLA_STARTUP_RETRIES {
                            tokio::time::sleep(std::time::Duration::from_secs(
                                CAMILLA_STARTUP_RETRY_PERIOD_SECS,
                            ))
                            .await;
                            let (enabled, engine) = {
                                let config = manager.config.read().await;
                                (config.dsp_enabled, config.dsp_engine.clone())
                            };
                            if !enabled || engine != "camilladsp" {
                                return;
                            }
                            match manager.resolve_and_activate_camilla().await {
                                Ok(()) => {
                                    tracing::info!(attempt, "camillaDSP : rattrapage réussi");
                                    *manager.detail.lock().await = None;
                                    let _ = manager.events.send(crate::api::ws::Event::DspChanged);
                                    return;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        attempt,
                                        error = %err,
                                        "camillaDSP : rattrapage échoué"
                                    );
                                    *manager.detail.lock().await = Some(err.to_string());
                                }
                            }
                        }
                        tracing::error!(
                            "camillaDSP : abandon du rattrapage après {CAMILLA_STARTUP_RETRIES} essais"
                        );
                    });
                }
            } else if self.fragment_path().exists() {
                let _ = std::fs::remove_file(self.fragment_path());
            }
            return;
        }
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
    /// Demande l'application et rend la main immédiatement : la tâche
    /// de fond fait le restart PipeWire. Le drapeau `apply_pending`
    /// couvre l'intervalle entre cet appel et l'ordonnancement de la
    /// tâche — un poll ne doit jamais voir « inactif » pendant ce
    /// temps.
    pub fn request_apply(self: &Arc<Self>) {
        self.apply_pending
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(err) = manager.apply().await {
                tracing::error!(error = %err, "application du DSP impossible");
            }
        });
    }

    pub async fn apply(self: &Arc<Self>) -> Result<DspStatus, DspError> {
        let _guard = self.applying.lock().await;
        // La tâche tourne : le mutex relaie l'état « en cours ».
        self.apply_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let (enabled, engine, bands, preamp, ir_enabled, ir_path, advanced) = {
            let config = self.config.read().await;
            (
                config.dsp_enabled,
                config.dsp_engine.clone(),
                config.dsp_bands.clone(),
                config.dsp_preamp,
                config.dsp_ir_enabled,
                config.dsp_ir_path.clone(),
                config.dsp_advanced_mode,
            )
        };
        if engine == "camilladsp" {
            return self
                .apply_camilla(enabled, advanced, &bands, preamp, ir_path.as_deref())
                .await;
        }
        // Moteur interne : couper camillaDSP s'il tournait (changement
        // de moteur) — son sink disparaît, la voie est libre pour le
        // fragment.
        if self.camilla.is_active().await {
            self.camilla.deactivate().await;
        }
        // Le convolveur ne charge que si l'utilisateur l'a activé ET que
        // le fichier existe : une impulse déposée mais désactivée reste
        // hors de la chaîne, une impulse supprimée à la main ne casse
        // pas la session.
        let ir_path =
            if ir_enabled { ir_path } else { None }.filter(|path| Path::new(path).exists());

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
            let content = fragment(&bands, preamp, ir_path.as_deref(), &target)?;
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
            // manager réinstalle le sink virtuel multiroom. On attend le
            // DAC d'abord : pactl peut renvoyer le marqueur
            // « @DEFAULT_SINK@ » juste après le restart, et un appel
            // trop tôt laisserait le partage muet (sink virtuel recréé
            // mais jamais épinglé par défaut, sources parties sur le
            // DAC).
            if share_was {
                let dac = self.target.lock().await.clone();
                let dac = dac.unwrap_or_else(|| String::from("alsa_output"));
                // Le nom complet si mémorisé, sinon n'importe quel sink
                // matériel : il suffit que la session réponde.
                let ready = wait_for_sink(&dac, Duration::from_secs(15)).await
                    || wait_for_any_sink(Duration::from_secs(15)).await;
                if !ready {
                    tracing::warn!("session PipeWire lente après restart du DSP");
                }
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

        // Le snapclient survit au restart PipeWire mais son flux ne se
        // recrée pas : le contexte PipeWire du processus est mort.
        // Relance s'il tourne (la cible matérielle est recalculée, cf.
        // `hardware_sink`) — sauf en mode partage, où la réactivation du
        // partage relance déjà le client.
        let multiroom_status = self.multiroom.status().await;
        if multiroom_status.running && !multiroom_status.sharing.running {
            tracing::info!("relance du snapclient après restart PipeWire (DSP)");
            if let Err(err) = self.multiroom.start().await {
                tracing::warn!(error = %err, "relance du snapclient impossible");
            }
        }

        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        Ok(self.status().await)
    }

    // --- Moteur camillaDSP ---

    /// Résout la cible de filtrage pour camillaDSP puis active le
    /// moteur (démarrage du serveur : aucune cible mémorisée). En
    /// mode avancé, le YAML déposé est utilisé tel quel.
    async fn resolve_and_activate_camilla(&self) -> Result<(), CamillaError> {
        let (bands, preamp, ir_enabled, ir_path, advanced) = {
            let config = self.config.read().await;
            (
                config.dsp_bands.clone(),
                config.dsp_preamp,
                config.dsp_ir_enabled,
                config.dsp_ir_path.clone(),
                config.dsp_advanced_mode,
            )
        };
        let ir_path = if ir_enabled { ir_path } else { None };
        // Au boot, la session PipeWire peut ne pas exposer le DAC
        // encore (profil renégocié, sink « …stereo-fallback » créé
        // quelques secondes après le service) : la résolution ne doit
        // pas retomber sur « auto » — un YAML avec autoconnect
        // « auto » ne sort nulle part et la chaîne reste muette.
        // On attend le sink matériel (borné), et on refuse l'activation
        // s'il n'arrive pas : le son passe alors non filtré sur le
        // DAC par défaut au lieu d'être avalé par le sink virtuel.
        let target = self.wait_camilla_target().await;
        if target == CAMILLA_TARGET_AUTO {
            return Err(CamillaError::NoHardwareSink(CAMILLA_TARGET_WAIT_SECS));
        }
        self.activate_camilla(&bands, preamp, ir_path.as_deref(), advanced, &target)
            .await?;
        *self.target.lock().await = Some(target);
        *self.active.lock().await = true;
        self.reapply_volume().await;
        Ok(())
    }

    /// Attend la résolution d'un sink réel pour camillaDSP : re-essaie
    /// tant que la cible retombe sur le sentinelle « auto » (aucun DAC
    /// dans la session), en oubliant la cible mémorisée entre les tours.
    async fn wait_camilla_target(&self) -> String {
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(CAMILLA_TARGET_WAIT_SECS);
        wait_camilla_target_with(
            || async { self.resolve_camilla_target().await },
            || async { self.forget_target().await },
            deadline,
        )
        .await
    }

    /// Cible de sortie du filtrage camillaDSP : le sink multiroom en
    /// mode partage, sinon le DAC courant (jamais l'un de nos sinks
    /// virtuels).
    async fn resolve_camilla_target(&self) -> String {
        if self.multiroom.status().await.sharing.running {
            return String::from(MULTIROOM_SINK);
        }
        if let Some(stored) = self.target.lock().await.clone() {
            return stored;
        }
        // Sink matériel (DAC) : le défaut peut être un de nos sinks
        // virtuels — le premier sink matériel de la session est la
        // cible fiable (même résolution que le multiroom).
        match crate::sources::snapcast::hardware_sink(None).await {
            Some(sink) => sink,
            None => String::from(CAMILLA_TARGET_AUTO),
        }
    }

    /// Activation camillaDSP : en mode avancé le YAML existant est
    /// utilisé tel quel (fichier absent : retomber sur la génération
    /// depuis les bandes), sinon génération depuis les bandes.
    async fn activate_camilla(
        &self,
        bands: &[DspBand],
        preamp: f32,
        ir_path: Option<&str>,
        advanced: bool,
        target: &str,
    ) -> Result<(), CamillaError> {
        if !advanced {
            return self.camilla.activate(bands, preamp, ir_path, target).await;
        }
        match self.camilla.activate_existing().await {
            Ok(()) => {
                tracing::info!("camillaDSP : YAML avancé appliqué tel quel");
                Ok(())
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "YAML avancé introuvable : génération depuis les bandes"
                );
                self.camilla.activate(bands, preamp, ir_path, target).await
            }
        }
    }

    /// Application via le moteur camillaDSP. Le chemin est très
    /// différent du moteur interne : **aucun redémarrage PipeWire**
    /// tant que le moteur reste camillaDSP — les changements de
    /// bandes passent par SetConfig (à chaud), l'activation charge
    /// un null-sink à l'exécution et lance le processus. Le restart
    /// n'intervient que pour évacuer un fragment du moteur interne
    /// lors d'un changement de moteur.
    async fn apply_camilla(
        &self,
        enabled: bool,
        advanced: bool,
        bands: &[DspBand],
        preamp: f32,
        ir_path: Option<&str>,
    ) -> Result<DspStatus, DspError> {
        let share_was = self.multiroom.status().await.sharing.running;
        let spotify_state = self.spotify.status().await;
        let spotify_was_playing = spotify_state.status.as_deref() == Some("playing");
        let path = self.fragment_path();
        let mut restarted = false;

        if !enabled {
            if self.camilla.is_active().await {
                self.camilla.deactivate().await;
            }
            // Fragment du moteur interne encore en place (changement de
            // moteur puis désactivation) : même nettoyage que le
            // moteur interne, restart compris.
            if path.exists() {
                if let Err(err) = std::fs::remove_file(&path) {
                    return Err(DspError::Io(err.to_string()));
                }
                restart_pipewire().await?;
                restarted = true;
            }
            *self.target.lock().await = None;
            *self.active.lock().await = false;
            tracing::info!("DSP (camillaDSP) désactivé");
        } else {
            let target = self.resolve_camilla_target().await;
            if self.camilla.is_active().await {
                // À chaud : ni coupure audio, ni relance de source.
                // En mode avancé, le YAML déposé reste en place — les
                // éditions de bandes sont refusées, rien à régénérer.
                if !advanced {
                    self.camilla.update(bands, preamp, ir_path, &target).await?;
                    tracing::info!("DSP (camillaDSP) mis à jour à chaud");
                } else {
                    tracing::info!("DSP (camillaDSP) : mode avancé, YAML conservé");
                }
            } else {
                // Première activation (ou après un changement de
                // moteur) : évacuer un éventuel fragment interne.
                if path.exists() {
                    if let Err(err) = std::fs::remove_file(&path) {
                        return Err(DspError::Io(err.to_string()));
                    }
                    restart_pipewire().await?;
                    restarted = true;
                }
                self.activate_camilla(bands, preamp, ir_path, advanced, &target)
                    .await?;
                *self.active.lock().await = true;
                tracing::info!("DSP (camillaDSP) activé : cible {target}");
            }
            *self.target.lock().await = Some(target);
            *self.detail.lock().await = None;
        }

        if restarted {
            // Le restart a tué le partage et le flux Soloist : remise
            // en route (même orchestration que le moteur interne).
            if share_was {
                let dac = self.target.lock().await.clone();
                let dac = dac.unwrap_or_else(|| String::from("alsa_output"));
                let ready = wait_for_sink(&dac, Duration::from_secs(15)).await
                    || wait_for_any_sink(Duration::from_secs(15)).await;
                if !ready {
                    tracing::warn!("session PipeWire lente après restart du DSP");
                }
                if let Err(err) = self.multiroom.set_sharing(true).await {
                    tracing::warn!(error = %err, "réactivation du partage impossible");
                }
            }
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
            let multiroom_status = self.multiroom.status().await;
            if multiroom_status.running && !multiroom_status.sharing.running {
                tracing::info!("relance du snapclient après restart PipeWire (DSP)");
                if let Err(err) = self.multiroom.start().await {
                    tracing::warn!(error = %err, "relance du snapclient impossible");
                }
            }
        }

        self.reapply_volume().await;
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        let _ = self.events.send(crate::api::ws::Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Le binaire camillaDSP est-il présent sur le système ? Contrôle
    /// d'accès du sélecteur de moteur (`PUT /api/dsp`) : sans binaire,
    /// le moteur camillaDSP n'est pas sélectionnable.
    pub async fn camilla_installed(&self) -> bool {
        self.camilla.status().await.installed
    }

    // --- Onglet « Configuration avancée » (routes /api/dsp/camilla) ---

    /// Le processus camillaDSP tourne (prérequis de la validation de
    /// YAML : ValidateConfigJson passe par son API WebSocket).
    pub async fn camilla_running(&self) -> bool {
        self.camilla.is_running().await
    }

    /// Valide un YAML auprès de camillaDSP (à chaud, sans l'appliquer).
    pub async fn camilla_validate(&self, yaml: &str) -> Result<(), String> {
        self.camilla.validate_config(yaml).await
    }

    /// Lit le fichier de configuration camillaDSP (None s'il
    /// n'existe pas encore).
    pub fn camilla_read_config(&self) -> Option<String> {
        self.camilla.read_config()
    }

    /// Dépose un YAML avancé : écrit le fichier et l'applique à chaud
    /// si le moteur tourne (revérifie le câblage de capture). La
    /// validation est faite par l'appelant AVANT l'écriture.
    pub async fn camilla_put_config(&self, yaml: &str, apply: bool) -> Result<(), DspError> {
        if apply && self.camilla.is_active().await {
            self.camilla.update_yaml(yaml).await?;
        } else {
            self.camilla
                .write_config(yaml)
                .map_err(|err| DspError::Command(err.to_string()))?;
        }
        Ok(())
    }

    /// Reprend la main : régénère le YAML camillaDSP depuis les bandes
    /// (à chaud si le moteur tourne, sinon simple réécriture du
    /// fichier pour la prochaine activation). Sortie du mode avancé
    /// à persister par l'appelant.
    pub async fn camilla_release(&self) -> Result<(), DspError> {
        let (bands, preamp, ir_enabled, ir_path) = {
            let config = self.config.read().await;
            (
                config.dsp_bands.clone(),
                config.dsp_preamp,
                config.dsp_ir_enabled,
                config.dsp_ir_path.clone(),
            )
        };
        let ir_path = if ir_enabled { ir_path } else { None };
        let target = self.resolve_camilla_target().await;
        if self.camilla.is_active().await {
            self.camilla
                .update(&bands, preamp, ir_path.as_deref(), &target)
                .await?;
        } else {
            let yaml = camilla::config_yaml(&bands, preamp, ir_path.as_deref(), &target);
            self.camilla
                .write_config(&yaml)
                .map_err(|err| DspError::Command(err.to_string()))?;
        }
        Ok(())
    }

    /// Remet à zéro le compteur d'échantillons écrêtés camillaDSP.
    pub async fn camilla_reset_clipping(&self) -> Result<(), DspError> {
        self.camilla
            .reset_clipping()
            .await
            .map_err(|err| DspError::Command(err.to_string()))
    }

    /// Arrêt propre du moteur camillaDSP (shutdown du serveur) :
    /// le processus est tué et le sink virtuel déchargé.
    pub async fn shutdown(&self) {
        if self.camilla.is_active().await {
            self.camilla.stop().await;
        }
    }

    /// Réapplique le volume configuré au bon sink après un restart (la
    /// session PipeWire repart avec les volumes restaurés par
    /// WirePlumber, potentiellement différents de la configuration).
    async fn reapply_volume(&self) {
        let percent = self.config.read().await.volume;
        // En mode partage, `volume_sink` rend None : le DAC matériel
        // passe par le manager multiroom. Jamais le défaut — c'est le
        // sink DSP quand l'égaliseur est actif, et le volume y
        // atténera toute la chaîne de filtrage.
        let sink = match self.volume_sink().await {
            Some(sink) => Some(sink),
            None => self.multiroom.output_sink().await,
        };
        if let Err(err) = crate::audio::set_global_volume(percent, sink.as_deref()).await {
            tracing::warn!(error = %err, "volume global non réappliqué après restart");
            // Le DAC mémorisé a pu disparaître : au boot, WirePlumber
            // recrée le sink matériel sous un autre nom (renégociation
            // de profil, ex. « …stereo » → « …stereo-fallback »). On
            // oublie la cible et on retente sur le DAC courant.
            self.forget_target().await;
            let sink = match self.volume_sink().await {
                Some(sink) => Some(sink),
                None => self.multiroom.output_sink().await,
            };
            if let Err(err) = crate::audio::set_global_volume(percent, sink.as_deref()).await {
                tracing::warn!(error = %err, "volume global non réappliqué (DAC courant)");
            }
        }
    }

    /// Oublie le DAC mémorisé : la prochaine résolution du sink de
    /// volume repart du sink matériel réel de la session (utile quand
    /// WirePlumber a recréé le nœud sous un autre nom au boot).
    pub async fn forget_target(&self) {
        *self.target.lock().await = None;
    }

    // --- Presets : sauvegarde, application, suppression ---

    /// Liste des presets disponibles : presets utilisateur persistés,
    /// puis presets intégrés (marqués `builtin`).
    pub async fn presets(&self) -> Vec<DspPreset> {
        let mut presets = self.config.read().await.dsp_presets.clone();
        presets.extend(builtin_presets().iter().cloned());
        presets
    }

    /// Sauvegarde l'état courant (préampli + bandes) sous un nom ;
    /// un preset homonyme est remplacé — sauf un preset intégré,
    /// dont le nom est réservé.
    pub async fn save_preset(&self, name: &str, config_path: &Path) -> Result<(), DspError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(DspError::Io(String::from(
                "le nom du preset ne peut pas être vide",
            )));
        }
        if builtin_presets().iter().any(|preset| preset.name == name) {
            return Err(DspError::Io(format!(
                "« {name} » est un preset intégré : choisissez un autre nom"
            )));
        }
        let preset = {
            let mut config = self.config.write().await;
            let preset = DspPreset {
                name: name.to_string(),
                preamp: config.dsp_preamp,
                bands: config.dsp_bands.clone(),
                builtin: false,
            };
            config
                .dsp_presets
                .retain(|existing| existing.name != preset.name);
            config.dsp_presets.push(preset.clone());
            config
                .save(config_path)
                .map_err(|err| DspError::Io(err.to_string()))?;
            preset
        };
        tracing::info!(preset = %preset.name, "preset DSP sauvegardé");
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        Ok(())
    }

    /// Applique un preset (utilisateur ou intégré) : préampli et bandes
    /// deviennent la configuration courante. Le DSP est ré-appliqué
    /// s'il est actif — et se coupe si le preset ne traite rien
    /// (ex. « Neutre ») : garder le sink n'apporterait que la coupure
    /// de chaque restart.
    pub async fn apply_preset(
        self: &Arc<Self>,
        name: &str,
        config_path: &Path,
    ) -> Result<DspStatus, DspError> {
        let needs_apply = {
            let mut config = self.config.write().await;
            let preset = config
                .dsp_presets
                .iter()
                .find(|preset| preset.name == name)
                .cloned()
                .or_else(|| {
                    builtin_presets()
                        .iter()
                        .find(|preset| preset.name == name)
                        .cloned()
                })
                .ok_or_else(|| DspError::UnknownPreset(name.to_string()))?;
            config.dsp_preamp = preset.preamp;
            config.dsp_bands = preset.bands.clone();
            let was_enabled = config.dsp_enabled;
            if was_enabled
                && chain_is_noop(
                    &config.dsp_bands,
                    config.dsp_preamp,
                    config.dsp_ir_enabled,
                    config.dsp_ir_path.as_deref(),
                )
            {
                tracing::info!(preset = %preset.name, "preset sans traitement : DSP coupé");
                config.dsp_enabled = false;
            }
            config.validate().map_err(DspError::Io)?;
            let needs_apply = config.dsp_enabled || was_enabled;
            config
                .save(config_path)
                .map_err(|err| DspError::Io(err.to_string()))?;
            needs_apply
        };
        if needs_apply {
            self.request_apply();
        } else {
            let _ = self.events.send(crate::api::ws::Event::DspChanged);
        }
        Ok(self.status().await)
    }

    /// Supprime un preset utilisateur (la configuration courante ne
    /// bouge pas). Les presets intégrés ne sont pas supprimables.
    pub async fn delete_preset(&self, name: &str, config_path: &Path) -> Result<(), DspError> {
        if builtin_presets().iter().any(|preset| preset.name == name) {
            return Err(DspError::Io(format!(
                "« {name} » est un preset intégré : il ne peut pas être supprimé"
            )));
        }
        let removed = {
            let mut config = self.config.write().await;
            let before = config.dsp_presets.len();
            config.dsp_presets.retain(|preset| preset.name != name);
            let removed = before != config.dsp_presets.len();
            if removed {
                config
                    .save(config_path)
                    .map_err(|err| DspError::Io(err.to_string()))?;
            }
            removed
        };
        if !removed {
            return Err(DspError::UnknownPreset(name.to_string()));
        }
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        Ok(())
    }

    // --- Convolveur IR : dépôt du WAV, retrait ---

    /// Dépose un WAV d'impulse (contenu binaire) et l'active comme IR
    /// courant. Seule l'en-tête RIFF/WAVE est vérifiée : le format est
    /// relu par le convolveur au chargement.
    pub async fn store_ir(
        self: &Arc<Self>,
        bytes: Vec<u8>,
        config_path: &Path,
    ) -> Result<DspStatus, DspError> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(DspError::InvalidIr(String::from(
                "le fichier doit être un WAV (en-tête RIFF/WAVE)",
            )));
        }
        let dir = self.ir_dir();
        let path = dir.join("ir.wav");
        std::fs::create_dir_all(&dir).map_err(|err| DspError::Io(err.to_string()))?;
        std::fs::write(&path, &bytes).map_err(|err| DspError::Io(err.to_string()))?;
        let stored = path.to_string_lossy().to_string();
        {
            let mut config = self.config.write().await;
            config.dsp_ir_path = Some(stored.clone());
            config
                .save(config_path)
                .map_err(|err| DspError::Io(err.to_string()))?;
        }
        tracing::info!(ir = %stored, "impulse déposée");
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        Ok(self.status().await)
    }

    /// Retire l'impulse (fichier + configuration) ; le DSP est
    /// ré-appliqué s'il est actif, sans l'étage convolveur.
    pub async fn remove_ir(self: &Arc<Self>, config_path: &Path) -> Result<DspStatus, DspError> {
        let path = {
            let mut config = self.config.write().await;
            config.dsp_ir_enabled = false;
            let path = config.dsp_ir_path.take();
            config
                .save(config_path)
                .map_err(|err| DspError::Io(err.to_string()))?;
            path
        };
        if let Some(path) = path {
            let _ = std::fs::remove_file(&path);
        }
        if self.config.read().await.dsp_enabled {
            self.request_apply();
        } else {
            let _ = self.events.send(crate::api::ws::Event::DspChanged);
        }
        Ok(self.status().await)
    }
}

/// Import du format APO / AutoEQ (Equalizer APO « Graphic EQ » /
/// résultats AutoEQ) : `Preamp` + lignes `Filter N: ON TYPE Fc X Hz
/// Gain Y dB Q Z`. Les types gérés : PK/PE (cloche), LS/HS (rampes),
/// LP/HP (coupures) ; les filtres OFF sont importés inactifs, les
/// types exotiques sont ignorés (comptés).
pub fn parse_apo(text: &str) -> Result<(f32, Vec<DspBand>, usize), DspError> {
    let mut preamp = 0.0f32;
    let mut bands: Vec<DspBand> = Vec::new();
    let mut skipped = 0usize;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(value) = lower.strip_prefix("preamp:") {
            preamp = value
                .trim()
                .trim_end_matches("db")
                .trim()
                .parse::<f32>()
                .map_err(|_| DspError::Io(format!("préampli illisible : {line}")))?;
            continue;
        }
        if !lower.starts_with("filter") {
            continue;
        }
        // « Filter 3: ON PK Fc 21 Hz Gain 6.5 dB Q 1.410 »
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (enabled, rest) = match fields
            .iter()
            .position(|f| f.eq_ignore_ascii_case("ON") || f.eq_ignore_ascii_case("OFF"))
        {
            Some(index) => (
                fields[index].eq_ignore_ascii_case("ON"),
                &fields[index + 1..],
            ),
            None => continue,
        };
        let kind_token = rest.first().copied().unwrap_or_default();
        let kind = match kind_token.to_ascii_uppercase().as_str() {
            "PK" | "PE" => DspBandKind::Peaking,
            "LS" => DspBandKind::LowShelf,
            "HS" => DspBandKind::HighShelf,
            "LP" => DspBandKind::LowPass,
            "HP" => DspBandKind::HighPass,
            _ => {
                skipped += 1;
                continue;
            }
        };
        let value_of = |key: &str| -> Option<f32> {
            rest.windows(2)
                .find(|pair| pair[0].eq_ignore_ascii_case(key))
                .and_then(|pair| {
                    pair[1]
                        .trim_end_matches(|c: char| !c.is_ascii_digit())
                        .parse()
                        .ok()
                })
        };
        let Some(frequency) = value_of("Fc") else {
            skipped += 1;
            continue;
        };
        let gain = value_of("Gain").unwrap_or(0.0);
        let q = value_of("Q").unwrap_or(1.0);
        bands.push(DspBand {
            kind,
            frequency,
            gain,
            q,
            enabled,
        });
        if bands.len() > MAX_BANDS {
            return Err(DspError::TooManyBands(bands.len()));
        }
    }
    if bands.is_empty() {
        return Err(DspError::Io(String::from(
            "aucun filtre reconnu dans le texte APO/AutoEQ",
        )));
    }
    Ok((preamp, bands, skipped))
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
pub(crate) async fn pactl(args: &[&str]) -> Result<String, DspError> {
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
/// Attend que n'importe quel sink existe dans la session (DAC, HDMI…)
/// — le nom exact peut être inconnu si aucun n'était mémorisé.
async fn wait_for_any_sink(timeout: std::time::Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(sinks) = pactl(&["list", "short", "sinks"]).await {
            if sinks.lines().any(|line| {
                line.split('\t')
                    .nth(1)
                    .is_some_and(crate::sources::snapcast::is_hardware_sink)
            }) {
                return true;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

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

    /// R9/F3.5 : la cible se résout au 3e essai — la boucle attend
    /// (horloge virtuelle) sans abandonner.
    #[tokio::test(start_paused = true)]
    async fn wait_camilla_target_reussit_au_troisieme_essai() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_hook = std::sync::Arc::clone(&attempts);
        let forgets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let forgets_hook = std::sync::Arc::clone(&forgets);
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(CAMILLA_TARGET_WAIT_SECS);
        let target = wait_camilla_target_with(
            move || {
                let hook = std::sync::Arc::clone(&attempts_hook);
                async move {
                    let n = hook.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    // Deux premiers essais : DAC pas encore exposé.
                    if n < 2 {
                        String::from(CAMILLA_TARGET_AUTO)
                    } else {
                        String::from("alsa_output.usb-dac")
                    }
                }
            },
            move || {
                let hook = std::sync::Arc::clone(&forgets_hook);
                async move {
                    hook.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            },
            deadline,
        )
        .await;
        assert_eq!(target, "alsa_output.usb-dac");
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 3);
        // Deux échecs → deux oublis de la cible périmée.
        assert_eq!(forgets.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    /// R9/F3.5 : le DAC n'arrive jamais — l'échéance borne la boucle
    /// (le retour AUTO devient NoHardwareSink chez l'appelant).
    #[tokio::test(start_paused = true)]
    async fn wait_camilla_target_borne_par_l_echeance() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_hook = std::sync::Arc::clone(&attempts);
        // Échéance courte : la boucle doit s'arrêter d'elle-même.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
        let started = tokio::time::Instant::now();
        let target = wait_camilla_target_with(
            move || {
                let hook = std::sync::Arc::clone(&attempts_hook);
                async move {
                    hook.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    String::from(CAMILLA_TARGET_AUTO)
                }
            },
            || async {},
            deadline,
        )
        .await;
        assert_eq!(target, CAMILLA_TARGET_AUTO);
        // Essais à t=0, 2, 4 puis abandon à l'échéance (t=6).
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 4);
        assert!(started.elapsed() >= std::time::Duration::from_secs(6));
    }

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
    fn fragment_refuses_nothing_to_do() {
        let bands = [DspBand {
            enabled: false,
            ..DspBand::default()
        }];
        assert!(matches!(
            fragment(&bands, 0.0, None, "dac"),
            Err(DspError::NothingToDo)
        ));
    }

    #[test]
    fn fragment_single_band_structure() {
        let bands = [band(DspBandKind::Peaking, 440.0, -20.0, 5.0)];
        let text = fragment(&bands, 0.0, None, "alsa_dac").expect("fragment généré");
        assert!(text.contains("name = libpipewire-module-filter-chain"));
        assert!(text.contains(&format!("node.name = \"{SINK_NAME}\"")));
        assert!(text.contains("node.target = \"alsa_dac\""));
        assert!(text.contains("node.passive = true"));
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
        let text = fragment(&bands, 0.0, None, "dac").expect("fragment généré");
        assert!(text.contains("label = bq_lowshelf"));
        assert!(text.contains("label = bq_highshelf"));
        assert!(text.contains("output = \"b0L:Out\" input = \"b1L:In\""));
        assert!(text.contains("output = \"b1L:Out\" input = \"b2L:In\""));
        assert!(text.contains("output = \"b0R:Out\" input = \"b1R:In\""));
        assert!(text.contains("outputs = [ \"b2L:Out\" \"b2R:Out\" ]"));
    }

    #[test]
    fn fragment_lowpass_and_highpass_labels() {
        let bands = [
            band(DspBandKind::HighPass, 30.0, 0.0, 0.7),
            band(DspBandKind::LowPass, 16000.0, 0.0, 0.7),
        ];
        let text = fragment(&bands, 0.0, None, "dac").expect("fragment généré");
        assert!(text.contains("label = bq_highpass"));
        assert!(text.contains("label = bq_lowpass"));
    }

    #[test]
    fn fragment_preamp_leads_the_chain() {
        let bands = [band(DspBandKind::Peaking, 1000.0, 2.0, 1.0)];
        let text = fragment(&bands, -6.0, None, "dac").expect("fragment généré");
        assert!(text.contains("name = preampL label = bq_raw"));
        assert!(text.contains("b0 = 0.5011872"));
        assert!(text.contains("inputs = [ \"preampL:In\" \"preampR:In\" ]"));
        assert!(text.contains("output = \"preampL:Out\" input = \"b0L:In\""));
        // Sans bandes, le préampli seul suffit.
        let text = fragment(&[], -6.0, None, "dac").expect("fragment généré");
        assert!(text.contains("inputs = [ \"preampL:In\" \"preampR:In\" ]"));
        assert!(text.contains("outputs = [ \"preampL:Out\" \"preampR:Out\" ]"));
    }

    #[test]
    fn fragment_convolver_closes_the_chain() {
        let bands = [band(DspBandKind::Peaking, 1000.0, 2.0, 1.0)];
        let text = fragment(&bands, 0.0, Some("/data/ir.wav"), "dac").expect("fragment");
        assert!(text.contains("name = convL label = convolver"));
        assert!(text.contains("filename = \"/data/ir.wav\" channel = 0"));
        assert!(text.contains("filename = \"/data/ir.wav\" channel = 1"));
        assert!(text.contains("output = \"b0L:Out\" input = \"convL:In\""));
        assert!(text.contains("outputs = [ \"convL:Out\" \"convR:Out\" ]"));
        // Convolveur seul, sans bandes.
        let text = fragment(&[], 0.0, Some("/data/ir.wav"), "dac").expect("fragment");
        assert!(text.contains("inputs = [ \"convL:In\" \"convR:In\" ]"));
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
        let text = fragment(&bands, 0.0, None, "dac").expect("fragment généré");
        assert!(!text.contains("500"));
        assert!(text.contains("output = \"b0L:Out\" input = \"b1L:In\""));
        assert!(text.contains("outputs = [ \"b1L:Out\" \"b1R:Out\" ]"));
    }

    #[test]
    fn fragment_limits_band_count() {
        let bands: Vec<DspBand> = (0..MAX_BANDS + 1)
            .map(|i| band(DspBandKind::Peaking, 100.0 + i as f32, 1.0, 1.0))
            .collect();
        assert!(matches!(
            fragment(&bands, 0.0, None, "dac"),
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

    #[test]
    fn apo_autoeq_import_parses_typical_file() {
        let text = "Preamp: -6.5 dB\n\
                     Filter 1: ON PE Fc 21 Hz Gain 6.5 dB Q 1.4100\n\
                     Filter 2: ON LS Fc 100 Hz Gain 2.0 dB\n\
                     Filter 3: ON HP Fc 30 Hz\n\
                     Filter 4: OFF PK Fc 9000 Hz Gain -1 dB Q 1.0\n\
                     Filter 5: ON AP Fc 500 Hz Q 2.0\n";
        let (preamp, bands, skipped) = parse_apo(text).expect("import APO");
        assert_eq!(preamp, -6.5);
        assert_eq!(bands.len(), 4);
        assert_eq!(bands[0].kind, DspBandKind::Peaking);
        assert_eq!(bands[0].frequency, 21.0);
        assert_eq!(bands[0].gain, 6.5);
        assert_eq!(bands[1].kind, DspBandKind::LowShelf);
        assert_eq!(bands[2].kind, DspBandKind::HighPass);
        assert!(!bands[3].enabled, "les filtres OFF sont importés inactifs");
        assert_eq!(skipped, 1, "le type AP non géré est compté ignoré");
    }

    #[test]
    fn apo_apo_style_pk_and_case_insensitive() {
        // Variante APO classique : « PK », préampli sans espace.
        let text = "Preamp: +3.5 dB\nFilter 1: on pk fc 500 hz gain 1.2 db q 0.8\n";
        let (preamp, bands, skipped) = parse_apo(text).expect("import APO");
        assert_eq!(preamp, 3.5);
        assert_eq!(bands.len(), 1);
        assert_eq!(bands[0].kind, DspBandKind::Peaking);
        assert_eq!(bands[0].frequency, 500.0);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn apo_rejects_unrecognized_text() {
        assert!(parse_apo("bonjour tout le monde").is_err());
        assert!(parse_apo("Filter 1: ON ZZ Fc 100 Hz").is_err());
    }

    #[test]
    fn builtin_presets_cover_listening_contexts() {
        let builtins = builtin_presets();
        let names: Vec<&str> = builtins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Neutre",
                "Parole & débats",
                "Musique classique",
                "Variété & pop",
                "Nuit",
                "Bas débit",
                "Petits haut-parleurs",
                "Boost basses",
                "Archives & vieux flux"
            ]
        );
        // Tous marqués intégrés, aucun persisté.
        assert!(builtins.iter().all(|p| p.builtin));
        // Neutre : référence sans traitement.
        assert!(builtins[0].bands.is_empty());
        assert_eq!(builtins[0].preamp, 0.0);
        // Parole & débats : coupure de rumeur + présence.
        let speech = &builtins[1];
        assert_eq!(speech.bands.len(), 3);
        assert_eq!(speech.bands[0].kind, DspBandKind::HighPass);
        assert_eq!(speech.bands[0].frequency, 100.0);
        assert_eq!(speech.bands[2].frequency, 2500.0);
        assert_eq!(speech.bands[2].gain, 2.5);
        // Toutes les bandes intégrées respectent les bornes de validation.
        for preset in builtins {
            for band in &preset.bands {
                assert!(
                    (10.0..=20_000.0).contains(&band.frequency),
                    "{}",
                    preset.name
                );
                assert!((-24.0..=24.0).contains(&band.gain), "{}", preset.name);
                assert!((0.1..=20.0).contains(&band.q), "{}", preset.name);
            }
        }
    }

    #[test]
    fn chain_noop_detects_empty_processing() {
        let active = [band(DspBandKind::Peaking, 1000.0, 1.0, 1.0)];
        let disabled = [DspBand {
            enabled: false,
            ..band(DspBandKind::Peaking, 1000.0, 1.0, 1.0)
        }];
        assert!(chain_is_noop(&[], 0.0, false, None));
        assert!(chain_is_noop(&disabled, 0.0, true, None));
        assert!(!chain_is_noop(&active, 0.0, false, None));
        assert!(!chain_is_noop(&[], -3.0, false, None));
        assert!(!chain_is_noop(&[], 0.0, true, Some("/ir.wav")));
    }

    #[tokio::test]
    async fn builtin_preset_applies_without_touching_persistence() {
        // DSP désactivé : l'application du preset ne doit déclencher
        // aucun restart (pas de spawn côté système dans un test).
        let (events, _rx) = tokio::sync::broadcast::channel(16);
        let config = Arc::new(RwLock::new(crate::api::tests::test_config()));
        let spotify = Arc::new(crate::sources::spotify::SpotifyManager::new(
            config.clone(),
            std::path::PathBuf::from("/tmp/piondes-test-config.toml"),
            events.clone(),
        ));
        let multiroom = MultiroomManager::new(
            config.clone(),
            std::env::temp_dir().join("piondes-dsp-test.toml"),
            events.clone(),
        );
        let camilla = Arc::new(CamillaManager::new(
            config.clone(),
            std::env::temp_dir(),
            events.clone(),
        ));
        let manager = Arc::new(DspManager::new(config, events, spotify, multiroom, camilla));
        let path =
            std::env::temp_dir().join(format!("piondes-dsp-preset-{}.toml", std::process::id()));

        let status = manager
            .apply_preset("Parole & débats", &path)
            .await
            .expect("preset intégré applicable");
        assert!(!status.enabled);
        assert_eq!(status.bands.len(), 3);
        assert_eq!(status.preamp, -1.0);

        // Le preset intégré n'atterrit pas dans la liste persistée.
        let user_only = manager.config.read().await.dsp_presets.clone();
        assert!(user_only.is_empty());
        assert_eq!(manager.presets().await.len(), builtin_presets().len());

        // Suppression et homonymie refusées pour les intégrés.
        assert!(manager.delete_preset("Nuit", &path).await.is_err());
        assert!(manager.save_preset("Nuit", &path).await.is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn preset_round_trip_default() {
        let preset = DspPreset {
            name: String::from("Salon"),
            ..DspPreset::default()
        };
        let round: DspPreset = toml::from_str("name = \"Salon\"\n").expect("preset lisible");
        assert_eq!(round.name, preset.name);
        assert_eq!(round.preamp, 0.0);
        assert!(round.bands.is_empty());
    }
}
