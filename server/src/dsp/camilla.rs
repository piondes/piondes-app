//! Moteur DSP camillaDSP (backend PipeWire natif) — option avancée.
//!
//! Alternative au moteur interne (`module-filter-chain`, cf. le
//! module parent) : le binaire [camillaDSP](https://github.com/HEnquist/camilladsp)
//! est lancé comme processus enfant avec son backend PipeWire. Il
//! crée deux nœuds dans le graphe (`camilladsp-capture` /
//! `camilladsp-playback`) que PiOndes route ainsi :
//!
//! ```text
//! sources ──▶ piondes_camilla_in (null-sink, défaut)
//!                 └─ monitor ──▶ camilladsp-capture
//!                                    └─ [filtres] ──▶ camilladsp-playback
//!                                                          └─▶ DAC (ou sink multiroom)
//! ```
//!
//! Le sink virtuel d'entrée est chargé **à l'exécution** (`pactl
//! load-module module-null-sink`, comme le partage multiroom) : aucun
//! redémarrage de session. L'intérêt majeur : la configuration passe
//! par l'API WebSocket de camillaDSP (`SetConfig`) et s'applique **à
//! chaud** — changer une bande d'égaliseur ne coupe plus l'audio ni
//! ne relance Soloist/snapclient.
//!
//! Les limitations connues du backend PipeWire (jeune : stable depuis
//! camillaDSP v4.0, mars 2025) ne nous concernent pas : PiOndes
//! travaille à 48 kHz fixe en stéréo (2 canaux).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, Mutex, RwLock};

use super::{pactl, DspBand, DspBandKind, DspError};
use crate::config::Config;

/// Sink virtuel d'entrée du moteur camillaDSP (null-sink chargé à
/// l'exécution, il devient le sink par défaut des sources).
pub const SINK_NAME: &str = "piondes_camilla_in";
/// Nom du fichier de configuration camillaDSP dans le répertoire de
/// configuration de PiOndes (`~/.config/piondes/camilladsp/`).
pub const CONFIG_NAME: &str = "camilladsp.yml";
/// Fréquence de travail du graphe (celle de la session PipeWire) —
/// la configuration camillaDSP est figée dessus, PipeWire rééchantillonne.
pub const SAMPLE_RATE: u32 = 48000;
/// Taille de chunk : 1024 échantillons ≈ 21 ms de latence à 48 kHz ;
/// un bon compromis CPU/latence pour un biquad EQ + IR.
pub const CHUNK_SIZE: u32 = 1024;

#[derive(Debug, thiserror::Error)]
pub enum CamillaError {
    #[error("camillaDSP est introuvable : {0} (installez-le ou choisissez le moteur interne)")]
    Missing(String),
    #[error("impossible de lancer camillaDSP : {0}")]
    Spawn(String),
    #[error("l'API WebSocket de camillaDSP ne répond pas")]
    WsTimeout,
    #[error("commande rejetée par camillaDSP : {0}")]
    Rejected(String),
    #[error("échec du routage PipeWire : {0}")]
    Routing(String),
    #[error("erreur d'entrée/sortie : {0}")]
    Io(String),
}

impl From<CamillaError> for DspError {
    fn from(err: CamillaError) -> Self {
        DspError::Command(err.to_string())
    }
}

/// État du moteur camillaDSP exposé par l'API.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CamillaStatus {
    /// Le binaire est présent sur le système.
    pub installed: bool,
    /// Le processus camillaDSP est lancé.
    pub running: bool,
    /// État de traitement camillaDSP : Running, Paused (silence en
    /// entrée) ou Inactive (en attente de configuration).
    pub state: Option<String>,
    /// Version rapportée par le binaire, si récupérable.
    pub version: Option<String>,
    /// Dernier incident informatif.
    pub detail: Option<String>,
}

/// Gestionnaire du moteur camillaDSP : processus enfant, sink virtuel
/// d'entrée et dialogue WebSocket.
pub struct CamillaManager {
    config: Arc<RwLock<Config>>,
    /// Répertoire de la configuration PiOndes : la configuration
    /// camillaDSP vit à côté (`<dir>/camilladsp/camilladsp.yml`),
    /// y compris sous PIONDES_CONFIG_PATH.
    config_dir: PathBuf,
    events: broadcast::Sender<crate::api::ws::Event>,
    child: Mutex<Option<Child>>,
    /// Index du module null-sink chargé par pactl (à décharger à
    /// la désactivation).
    module: Mutex<Option<String>>,
    /// Dernier état de traitement connu de camillaDSP.
    state: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
    detail: Mutex<Option<String>>,
    /// Sérialise les activations (spawn + routage) : deux requêtes
    /// concurrentes ne doivent pas doubler le null-sink ni le spawn.
    starting: Mutex<()>,
}

impl CamillaManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_dir: PathBuf,
        events: broadcast::Sender<crate::api::ws::Event>,
    ) -> Self {
        Self {
            config,
            config_dir,
            events,
            child: Mutex::new(None),
            module: Mutex::new(None),
            state: Mutex::new(None),
            version: Mutex::new(None),
            detail: Mutex::new(None),
            starting: Mutex::new(()),
        }
    }

    /// Chemin du fichier de configuration camillaDSP, dans le
    /// répertoire de configuration de PiOndes.
    fn config_path(&self) -> PathBuf {
        let dir = self.config_dir.join("camilladsp");
        std::fs::create_dir_all(&dir).ok();
        dir.join(CONFIG_NAME)
    }

    async fn binary(&self) -> String {
        self.config.read().await.camilladsp_path.clone()
    }

    async fn ws_port(&self) -> u16 {
        self.config.read().await.camilladsp_ws_port
    }

    async fn is_running(&self) -> bool {
        let mut guard = self.child.lock().await;
        match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) | Err(_) => {
                    guard.take();
                    false
                }
            },
            None => false,
        }
    }

    /// État courant du moteur.
    pub async fn status(&self) -> CamillaStatus {
        let path = self.binary().await;
        CamillaStatus {
            installed: crate::sources::binary_available(&path),
            running: self.is_running().await,
            state: self.state.lock().await.clone(),
            version: self.version.lock().await.clone(),
            detail: self.detail.lock().await.clone(),
        }
    }

    // --- Dialogue WebSocket ---

    /// Envoie une commande JSON à l'API WebSocket de camillaDSP et
    /// attend la réponse (une requête, une réponse : camillaDSP garde
    /// une connexion par client).
    async fn ws_command(
        &self,
        command: serde_json::Value,
    ) -> Result<serde_json::Value, CamillaError> {
        use tokio_tungstenite::tungstenite::Message;
        let port = self.ws_port().await;
        let url = format!("ws://127.0.0.1:{port}");
        let (mut stream, _) = tokio_tungstenite::connect_async(&url)
            .await
            .map_err(|_err| CamillaError::WsTimeout)?;
        stream
            .send(Message::text(command.to_string()))
            .await
            .map_err(|_| CamillaError::WsTimeout)?;
        let response = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match stream.next().await {
                    Some(Ok(Message::Text(text))) => {
                        return serde_json::from_str::<serde_json::Value>(&text).ok();
                    }
                    Some(Ok(Message::Close(_))) | None => return None,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => return None,
                }
            }
        })
        .await
        .map_err(|_| CamillaError::WsTimeout)?
        .ok_or(CamillaError::WsTimeout)?;
        Ok(response)
    }

    /// Attend que l'API WebSocket accepte les connexions (camillaDSP
    /// vient d'être lancé).
    async fn wait_ws(&self, timeout: Duration) -> Result<(), CamillaError> {
        let port = self.ws_port().await;
        let url = format!("ws://127.0.0.1:{port}");
        let connected = tokio::time::timeout(timeout, async {
            loop {
                if tokio_tungstenite::connect_async(&url).await.is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await;
        connected.map_err(|_| CamillaError::WsTimeout)
    }

    /// Applique une configuration à chaud (SetConfig) — sans coupure
    /// audio ni relance de source.
    pub async fn set_config(&self, yaml: &str) -> Result<(), CamillaError> {
        let response = self
            .ws_command(serde_json::json!({ "SetConfig": yaml }))
            .await?;
        let body = response.get("SetConfig").cloned().unwrap_or_default();
        let result = body
            .get("result")
            .and_then(|v| v.as_str())
            .unwrap_or("error");
        if result != "Ok" {
            let detail = body
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("configuration rejetée");
            return Err(CamillaError::Rejected(detail.to_string()));
        }
        self.state.lock().await.replace(String::from("Running"));
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        Ok(())
    }

    /// Interroge l'état de traitement camillaDSP (Running / Paused /
    /// Inactive) et le mémorise.
    pub async fn refresh_state(&self) {
        if !self.is_running().await {
            self.state.lock().await.take();
            return;
        }
        if let Ok(response) = self.ws_command(serde_json::json!("GetState")).await {
            if let Some(state) = response
                .get("GetState")
                .and_then(|v| v.get("value"))
                .and_then(|v| v.as_str())
            {
                self.state.lock().await.replace(state.to_string());
            }
        }
    }

    // --- Cycle de vie ---

    /// Charge le sink virtuel d'entrée et lance camillaDSP. Le sink
    /// devient le sink par défaut : toutes les sources locales y
    /// sont routées, filtrées par camillaDSP puis poussées vers la
    /// cible (DAC ou sink multiroom). **Aucun redémarrage de session.**
    pub async fn activate(
        &self,
        bands: &[DspBand],
        preamp: f32,
        ir_path: Option<&str>,
        target: &str,
    ) -> Result<(), CamillaError> {
        let _guard = self.starting.lock().await;
        if self.is_running().await && self.module.lock().await.is_some() {
            // Déjà en place : simple mise à jour à chaud.
            return self.update(bands, preamp, ir_path, target).await;
        }

        let binary = self.binary().await;
        let config_path = self.config_path();

        // 1. Sink virtuel d'entrée (null-sink chargé à l'exécution,
        //    même mécanisme que le partage multiroom). Un module
        //    résiduel d'une exécution précédente est d'abord déchargé.
        self.unload_module().await;
        let module = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={SINK_NAME}"),
            "sink_properties=node.description=PiOndes DSP",
        ])
        .await
        .map_err(|err| CamillaError::Routing(err.to_string()))?;
        *self.module.lock().await = Some(module);

        // 2. Processus camillaDSP : la capture est câblée explicitement
        //    par `pw-link` (cf. wire_capture), la lecture vise la
        //    cible par nom (accepté côté lecture).
        // Le fichier de configuration est un argument POSITIONNEL de
        // camillaDSP (`-c` est le flag « check and exit »).
        let yaml = config_yaml(bands, preamp, ir_path, target);
        if let Err(err) = std::fs::write(&config_path, &yaml) {
            return Err(CamillaError::Io(err.to_string()));
        }
        let child = Command::new(&binary)
            .arg(&config_path)
            .arg("-a")
            .arg("127.0.0.1")
            .arg("-p")
            .arg(self.ws_port().await.to_string())
            .arg("-l")
            .arg("warn")
            .spawn()
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => CamillaError::Missing(binary.clone()),
                _ => CamillaError::Spawn(err.to_string()),
            })?;
        *self.child.lock().await = Some(child);

        // 3. API WebSocket prête → version et état.
        if let Err(err) = self.wait_ws(Duration::from_secs(10)).await {
            *self.detail.lock().await =
                Some(String::from("API WebSocket de camillaDSP injoignable"));
            self.deactivate().await;
            return Err(err);
        }
        if let Ok(response) = self.ws_command(serde_json::json!("GetVersion")).await {
            let version = response
                .get("GetVersion")
                .and_then(|v| v.get("value"))
                .and_then(|v| v.as_str())
                .map(String::from);
            *self.version.lock().await = version;
        }
        // 3.5 Câblage monitor → capture (l'autoconnect ne le fait pas).
        self.wire_capture().await;
        self.refresh_state().await;

        // 4. Toutes les sources locales passent par le sink virtuel.
        //    Volume du sink neutre : le volume global vise la cible
        //    (après filtrage), comme pour le moteur interne.
        pactl(&["set-default-sink", SINK_NAME])
            .await
            .map_err(|err| CamillaError::Routing(err.to_string()))?;
        let _ = pactl(&["set-sink-volume", SINK_NAME, "100%"]).await;
        let _ = pactl(&["set-sink-mute", SINK_NAME, "0"]).await;

        *self.detail.lock().await = None;
        tracing::info!(
            target,
            "moteur camillaDSP activé : sources routées par {SINK_NAME}"
        );
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
        Ok(())
    }

    /// Câble le monitor du sink virtuel vers la capture camillaDSP.
    /// L'autoconnexion ne fonctionne pas pour la capture (cf. config) :
    /// les liens sont posés explicitement, et ceux posés par
    /// WirePlumber vers la source par défaut (micro) sont retirés —
    /// sinon la capture mélangerait micro et sink.
    async fn wire_capture(&self) {
        // Les ports apparaissent avec le nœud : quelques essais.
        for _ in 0..20 {
            let fl = pw_link(
                &format!("{SINK_NAME}:monitor_FL"),
                "camilladsp-capture:input_FL",
            )
            .await;
            let fr = pw_link(
                &format!("{SINK_NAME}:monitor_FR"),
                "camilladsp-capture:input_FR",
            )
            .await;
            if fl && fr {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        // Retirer les liens par défaut (micro ou autre source) : ne
        // garder que ceux venant de notre sink.
        if let Ok(output) = Command::new("pw-link")
            .arg("--links")
            .arg("camilladsp-capture")
            .output()
            .await
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let mut port: Option<String> = None;
            for line in text.lines() {
                let line = line.trim();
                if let Some(source) = line.strip_prefix("|<- ") {
                    if !source.starts_with(SINK_NAME) {
                        if let Some(input) = port.clone() {
                            let _ = Command::new("pw-link")
                                .arg("-d")
                                .arg(source)
                                .arg(&input)
                                .output()
                                .await;
                        }
                    }
                } else if line.starts_with("camilladsp-capture:") {
                    port = Some(line.to_string());
                }
            }
        }
    }

    /// Changement de bandes/préampli/IR/cible pendant que le moteur
    /// tourne : réécriture du YAML + SetConfig à chaud. Aucune coupure.
    pub async fn update(
        &self,
        bands: &[DspBand],
        preamp: f32,
        ir_path: Option<&str>,
        target: &str,
    ) -> Result<(), CamillaError> {
        let yaml = config_yaml(bands, preamp, ir_path, target);
        let config_path = self.config_path();
        if let Err(err) = std::fs::write(&config_path, &yaml) {
            return Err(CamillaError::Io(err.to_string()));
        }
        self.set_config(&yaml).await?;
        // SetConfig peut recréer les flux : le câblage est revérifié.
        self.wire_capture().await;
        Ok(())
    }

    /// Arrête camillaDSP et décharge le sink virtuel : PipeWire
    /// re-sélectionne un sink matériel par défaut.
    pub async fn deactivate(&self) {
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        self.state.lock().await.take();
        self.unload_module().await;
        tracing::info!("moteur camillaDSP désactivé");
        let _ = self.events.send(crate::api::ws::Event::DspChanged);
    }

    /// Le moteur est-il en place (processus + sink virtuel) ?
    pub async fn is_active(&self) -> bool {
        self.is_running().await && self.module.lock().await.is_some()
    }

    /// Décharge le module null-sink s'il est chargé, **et** tout
    /// module résiduel d'une exécution précédente (crash, arrêt
    /// brutal) — même mécanisme que le sink multiroom : PipeWire
    /// re-sélectionne un sink matériel par défaut quand il disparaît.
    async fn unload_module(&self) {
        let module = self.module.lock().await.take();
        if let Some(module) = module {
            let _ = pactl(&["unload-module", &module]).await;
        }
        let Ok(modules) = pactl(&["list", "short", "modules"]).await else {
            return;
        };
        for line in modules.lines() {
            let mut columns = line.split('\t');
            let (Some(index), argument) = (columns.next(), line.split('\t').nth(2)) else {
                continue;
            };
            if argument.is_some_and(|argument| argument.contains(SINK_NAME)) {
                let _ = pactl(&["unload-module", index]).await;
                tracing::info!("sink virtuel « {SINK_NAME} » résiduel déchargé");
            }
        }
    }

    /// Arrêt propre au shutdown du serveur : processus + sink virtuel.
    pub async fn stop(&self) {
        self.deactivate().await;
    }
}

/// Pose un lien entre deux ports (`pw-link OUT IN`). Rend true si la
/// commande réussit — le lien existe peut-être déjà : c'est une
/// seconde pose sans effet, l'échec signifie surtout « port absent ».
async fn pw_link(output: &str, input: &str) -> bool {
    Command::new("pw-link")
        .arg(output)
        .arg(input)
        .output()
        .await
        .is_ok_and(|out| out.status.success())
}

/// Traduit un type de bande en type Biquad camillaDSP.
fn biquad_kind(kind: DspBandKind) -> &'static str {
    match kind {
        DspBandKind::Peaking => "Peaking",
        DspBandKind::LowShelf => "Lowshelf",
        DspBandKind::HighShelf => "Highshelf",
        DspBandKind::LowPass => "Lowpass",
        DspBandKind::HighPass => "Highpass",
    }
}

/// Échappe une chaîne pour YAML (guillemets doubles).
fn yaml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Génère la configuration camillaDSP complète pour la chaîne DSP :
/// préampli (Gain), bandes actives (Biquad) et convolveur IR (Conv,
/// canal 0 à gauche, 1 à droite — un IR mono est réutilisé pour les
/// deux canaux comme avec le moteur interne).
///
/// Le pipeline applique préampli + bandes aux deux canaux, puis
/// l'IR par canal. Fonction pure (testée).
pub fn config_yaml(bands: &[DspBand], preamp: f32, ir_path: Option<&str>, target: &str) -> String {
    let active: Vec<&DspBand> = bands.iter().filter(|b| b.enabled).collect();
    let preamp_on = preamp != 0.0;
    let ir_on = ir_path.is_some();

    let mut names: Vec<String> = Vec::new();
    if preamp_on {
        names.push(String::from("preamp"));
    }
    let mut filters = String::new();
    if preamp_on {
        filters.push_str(&format!(
            "  preamp:\n    type: Gain\n    parameters:\n      gain: {preamp}\n"
        ));
    }
    for (index, band) in active.iter().enumerate() {
        let name = format!("band{index}");
        filters.push_str(&format!(
            "  {name}:\n    type: Biquad\n    parameters:\n      type: {}\n      freq: {}\n",
            biquad_kind(band.kind),
            band.frequency
        ));
        // Les coupures ignorent le gain ; les rampes et cloches l'utilisent.
        match band.kind {
            DspBandKind::LowPass | DspBandKind::HighPass => {}
            _ => filters.push_str(&format!("      gain: {}\n", band.gain)),
        }
        filters.push_str(&format!("      q: {}\n", band.q));
        names.push(name);
    }
    if ir_on {
        let path = ir_path.unwrap_or_default();
        filters.push_str(&format!(
            "  conv_l:\n    type: Conv\n    parameters:\n      type: Wav\n      filename: {}\n      channel: 0\n",
            yaml_quote(path)
        ));
        filters.push_str(&format!(
            "  conv_r:\n    type: Conv\n    parameters:\n      type: Wav\n      filename: {}\n      channel: 1\n",
            yaml_quote(path)
        ));
    }

    // La capture vise le nœud du sink virtuel par son **serial**
    // PipeWire : l'autoconnexion de la capture ne résout pas le nom
    // de nœud (issue camilladsp #520 — seule la lecture accepte un
    // nom), et le nom pactl « xxx.monitor » n'existe pas dans le
    // graphe. Le serial est résolu à l'activation après le
    // chargement du module, puis réutilisé à chaud.
    let mut yaml = String::new();
    yaml.push_str("# Généré par PiOndes (moteur camillaDSP) — ne pas éditer.\n");
    yaml.push_str(&format!("# piondes dsp target: {target}\n"));
    yaml.push_str("devices:\n");
    yaml.push_str(&format!("  samplerate: {SAMPLE_RATE}\n"));
    yaml.push_str(&format!("  chunksize: {CHUNK_SIZE}\n"));
    // Capture SANS autoconnect : l'autoconnexion de la capture ne
    // résout ni le nom ni le serial du nœud du sink (issue camilladsp
    // #520) — le câblage monitor → capture est fait explicitement
    // par `pw-link` après le lancement (cf. wire_capture).
    yaml.push_str("  capture:\n    type: PipeWire\n    channels: 2\n");
    yaml.push_str("  playback:\n    type: PipeWire\n    channels: 2\n");
    yaml.push_str(&format!("    autoconnect_to: {}\n", yaml_quote(target)));
    yaml.push_str("filters:\n");
    yaml.push_str(&filters);
    yaml.push_str("pipeline:\n");
    if ir_on {
        yaml.push_str("  - type: Filter\n    channels: [0]\n    names: [");
        yaml.push_str(&names.join(", "));
        yaml.push_str(", conv_l]\n");
        yaml.push_str("  - type: Filter\n    channels: [1]\n    names: [");
        yaml.push_str(&names.join(", "));
        yaml.push_str(", conv_r]\n");
    } else if !names.is_empty() {
        yaml.push_str("  - type: Filter\n    channels: [0, 1]\n    names: [");
        yaml.push_str(&names.join(", "));
        yaml.push_str("]\n");
    } else {
        // Rien à filtrer : l'identité (gain unitaire implicite).
        yaml.push_str("  - type: Filter\n    channels: [0, 1]\n    names: []\n");
    }
    yaml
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
    fn yaml_contient_les_etages_de_base() {
        let yaml = config_yaml(
            &[band(DspBandKind::Peaking, 1000.0, 3.0, 1.5)],
            -2.0,
            None,
            "alsa_output.dac",
        );
        assert!(yaml.contains("samplerate: 48000"));
        assert!(yaml.contains("chunksize: 1024"));
        assert!(yaml.contains("type: PipeWire"));
        assert!(yaml.contains("autoconnect_to: \"alsa_output.dac\""));
        assert!(yaml.contains("type: Gain"));
        assert!(yaml.contains("gain: -2"));
        assert!(yaml.contains("type: Peaking"));
        assert!(yaml.contains("freq: 1000"));
        assert!(yaml.contains("gain: 3"));
        assert!(yaml.contains("q: 1.5"));
        assert!(yaml.contains("channels: [0, 1]"));
        assert!(yaml.contains("names: [preamp, band0]"));
    }

    #[test]
    fn yaml_coupeures_sans_gain() {
        // Lowpass/Highpass : le gain n'est pas matérialisé.
        let yaml = config_yaml(
            &[
                band(DspBandKind::LowPass, 200.0, 6.0, 0.7),
                band(DspBandKind::HighShelf, 8000.0, 2.0, 1.0),
            ],
            0.0,
            None,
            "target",
        );
        assert!(!yaml.contains("gain: 6"));
        assert!(yaml.contains("type: Lowpass"));
        assert!(yaml.contains("gain: 2"));
        assert!(yaml.contains("names: [band0, band1]"));
    }

    #[test]
    fn yaml_ir_par_canal() {
        let yaml = config_yaml(
            &[band(DspBandKind::Peaking, 500.0, 1.0, 1.0)],
            0.0,
            Some("/home/x/.local/share/piondes/dsp/ir.wav"),
            "dac",
        );
        assert!(yaml.contains("type: Conv"));
        assert!(yaml.contains("filename: \"/home/x/.local/share/piondes/dsp/ir.wav\""));
        assert!(yaml.contains("channel: 0"));
        assert!(yaml.contains("channel: 1"));
        assert!(yaml.contains("channels: [0]"));
        assert!(yaml.contains("conv_l]"));
        assert!(yaml.contains("conv_r]"));
    }

    #[test]
    fn yaml_bandes_inactives_ignorees() {
        let mut inactive = band(DspBandKind::Peaking, 100.0, 5.0, 1.0);
        inactive.enabled = false;
        let yaml = config_yaml(&[inactive], 0.0, None, "dac");
        assert!(!yaml.contains("band0"));
    }

    #[test]
    fn yaml_echappe_les_guillemets() {
        let yaml = config_yaml(&[], 0.0, Some("/tmp/a\"b.wav"), "dac");
        assert!(yaml.contains("\"/tmp/a\\\"b.wav\""));
    }
}
