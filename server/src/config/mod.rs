//! Configuration persistée du serveur (TOML).
//!
//! Le Pi doit retrouver son état après redémarrage : la configuration vit côté
//! serveur, jamais dans le localStorage du navigateur.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::alarm::Alarm;
use crate::dsp::{DspBand, DspPreset};
use crate::sources::{
    dab::DabFavorite, dab::DabScanResult, fm::FmPreset, radio::RadioStation,
    snapcast::MultiroomAutostart, SourceKind,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Port HTTP d'écoute du serveur.
    pub http_port: u16,
    /// Source active dans l'UI.
    pub active_source: SourceKind,
    /// Volume global (0-100).
    pub volume: u8,
    /// Canal DAB+ par défaut (ex. « 12A », bande III en France).
    pub dab_channel: String,
    /// Hôte du snapserver distant pour le multiroom.
    pub snapserver_host: Option<String>,
    /// Port du snapserver distant (contrôle et flux, défaut 1704).
    pub snapserver_port: u16,
    /// Chemin du binaire snapclient (multiroom, mode « client »).
    /// Le lecteur est toujours PipeWire : cf. sources/snapcast.
    pub snapclient_path: String,
    /// Latence du périphérique de sortie snapclient (0 = défaut serveur).
    pub snapclient_latency: u16,
    /// Port de la source TCP du snapserver (mode partage, défaut 4953).
    pub snapserver_share_port: u16,
    /// Chemin du binaire snapserver (multiroom, serveur local).
    pub snapserver_path: String,
    /// Démarrage du snapclient au lancement de piondes : aucun, hôte
    /// configuré, ou découverte d'un snapserver sur le réseau (mDNS).
    pub multiroom_autostart: MultiroomAutostart,
    /// Port de l'API WebSocket locale de Soloist (cf. sa documentation).
    pub soloist_ws_port: u16,
    /// Chemin du binaire Soloist (téléchargé depuis Spotify for Developers).
    pub soloist_path: String,
    /// Nom de l'appareil visible dans Spotify Connect (requis par Soloist).
    pub soloist_device_name: String,
    /// Clé d'API Soloist (credential d'appareil, secret : masquée par l'API).
    pub soloist_api_key: Option<String>,
    /// Répertoire de données persistantes de Soloist (None = défaut Soloist).
    pub soloist_data_dir: Option<String>,
    /// Répertoire de cache de Soloist (None = défaut Soloist).
    pub soloist_cache_dir: Option<String>,
    /// Taille max du cache en Mo (None = illimité ; 100 minimum selon Soloist).
    pub soloist_cache_size_mb: Option<u32>,
    /// Nœud PipeWire de sortie audio (None = sink par défaut).
    pub soloist_audio_device: Option<String>,
    /// Volume initial de Soloist (0-100).
    pub soloist_initial_volume: u8,
    /// Nom Bluetooth visible des téléphones.
    pub bluetooth_name: String,
    /// Adaptateur visible par les téléphones (appairage possible).
    pub bluetooth_discoverable: bool,
    /// Appairage accepté sans confirmation (agent NoInputNoOutput).
    pub bluetooth_pairable: bool,
    /// Chemin du binaire welle-cli (welle.io).
    pub welle_cli_path: String,
    /// Port du serveur HTTP embarqué de welle-cli (mux.json, flux mp3).
    pub welle_http_port: u16,
    /// Lecteur audio externe (mpv) : flux MP3 de welle-cli et radios internet.
    pub media_player_path: String,
    /// Stations de radio internet importées (playlists XSPF/M3U).
    #[serde(default)]
    pub radio_stations: Vec<RadioStation>,
    /// Radios DAB+ favorites (persistées).
    #[serde(default)]
    pub dab_favorites: Vec<DabFavorite>,
    /// Dernier scan des canaux DAB+ (persisté : survit aux redémarrages).
    #[serde(default)]
    pub dab_last_scan: Option<DabScanResult>,
    /// Dernière fréquence FM accordée (MHz) — persistée à chaque accord.
    pub fm_freq_mhz: f64,
    /// Presets FM persistés (nom + fréquence en MHz).
    #[serde(default)]
    pub fm_presets: Vec<FmPreset>,
    /// Constante de temps de désaccentuation FM (µs) : 50 (Europe)
    /// ou 75 (USA/Japon).
    pub fm_deemphasis_us: u32,
    /// Borne basse de la bande FM (MHz) — Europe : 87,5.
    pub fm_min_freq_mhz: f64,
    /// Borne haute de la bande FM (MHz) — Europe : 108.
    pub fm_max_freq_mhz: f64,
    /// Chemin du binaire rtl_fm (radio FM, paquet rtl-sdr).
    pub fm_rtl_fm_path: String,
    /// Chemin du binaire redsea (RDS FM — optionnel : sans lui, la FM
    /// fonctionne sans métadonnées).
    pub fm_redsea_path: String,
    /// Lecteur du flux FM brut (pw-play lit le PCM s16 sur stdin).
    pub fm_player_path: String,
    /// Forcer le décodage mono de la FM (diagnostic : ignore le
    /// pilote stéréo, L = R = M/2).
    pub fm_force_mono: bool,
    /// Serveur FSAPI actif (app UNDOK / Frontier Silicon, port dédié).
    pub fsapi_enabled: bool,
    /// Port du serveur FSAPI : UNDOK ne permet de configurer que l'IP,
    /// pas le port — les radios Frontier servent le FSAPI sur 80.
    /// (Service utilisateur : installer le sysctl d'install.sh pour
    /// binder le port 80 sans privilège.)
    pub fsapi_port: u16,
    /// PIN FSAPI (secret : masqué par l'API HTTP de piondes).
    pub fsapi_pin: String,
    /// UUID du MediaRenderer UPnP annoncé à UNDOK (identification du
    /// device, cf. netRemote.sys.info.dmruuid) : stable par installation.
    pub fsapi_dmruuid: String,
    /// Serveur MCP (Model Context Protocol) : pilotage par un assistant
    /// IA sur POST /mcp. Désactivé par défaut, activé dans Réglages.
    pub mcp_enabled: bool,
    /// Emplacement du Pi dans la maison (ex. « Cuisine ») : identifie
    /// l'instance pour un assistant IA (« augmente le volume dans la
    /// cuisine »). Vide = non renseigné.
    pub device_location: String,
    /// Source AirPlay (shairport-sync, backend PipeWire). Désactivée
    /// par défaut, activée dans l'UI ; l'annonce mDNS passe par avahi.
    pub airplay_enabled: bool,
    /// Nom annoncé sur le réseau AirPlay (vide = hostname du Pi).
    pub airplay_device_name: String,
    /// Chemin du binaire shairport-sync (nu = cherché dans le PATH).
    pub airplay_binary: String,
    /// Source Cast (vibecast : récepteur Google Cast audio). Désactivée
    /// par défaut ; nécessite un certificat de device fourni par
    /// l'utilisateur (certs.json, cf. plans/CAST_CERTS.md).
    pub cast_enabled: bool,
    /// Nom annoncé sur le réseau Cast (vide = hostname du Pi).
    pub cast_device_name: String,
    /// Chemin du binaire vibecast (nu = cherché dans le PATH).
    pub vibecast_path: String,
    /// Port du pont joueur de vibecast (WebSocket localhost).
    pub cast_player_port: u16,
    /// Grâce de reconnexion Cast (secondes) pour un sender disparu
    /// sans CLOSE ; vibecast arrête la session à l'expiration.
    #[serde(default = "default_cast_sender_grace_secs")]
    pub cast_sender_grace_secs: f64,
    /// Grâce étendue (secondes) pour les apps média (podcasts,
    /// radios) : le téléphone revient souvent longtemps après.
    #[serde(default = "default_cast_media_grace_secs")]
    pub cast_media_grace_secs: f64,
    /// Ids d'apps Cast supplémentaires servis par le Default Media
    /// Receiver (8 hex majuscules), pour les senders inconnus de
    /// vibecast.
    #[serde(default)]
    pub cast_dmr_app_ids: Vec<String>,
    /// Annoncer aussi l'alias « {nom} speaker » (profil complet) en
    /// plus du profil principal — visible des apps qui filtrent les
    /// enceintes.
    #[serde(default = "default_true_fn")]
    pub cast_alias_enabled: bool,
    /// Source UPnP/DLNA (renderer MediaRenderer:1 — control points du
    /// LAN : BubbleUPnP, Windows, gupnp-av-cp). Désactivée par défaut.
    #[serde(default)]
    pub upnp_enabled: bool,
    /// Nom annoncé du renderer (vide = hostname du Pi).
    #[serde(default)]
    pub upnp_device_name: String,
    /// Port HTTP du renderer (description, contrôle SOAP).
    #[serde(default = "default_upnp_port")]
    pub upnp_port: u16,
    /// UUID de l'appareil UPnP, généré au premier lancement et
    /// persisté (distinct du dmruuid FSAPI — même principe).
    #[serde(default)]
    pub upnp_uuid: String,
    /// Égaliseur DSP (module-filter-chain PipeWire, biquads natifs).
    /// Désactivé par défaut : l'activation redémarre la session PipeWire
    /// (~3 s de coupure audio) et route les sources par un sink virtuel.
    pub dsp_enabled: bool,
    /// Préampli du DSP en dB (-24 à +24) : gain constant avant les
    /// bandes (les fichiers AutoEQ/APO l'utilisent pour éviter la
    /// saturation quand l'égalisation ajoute du niveau).
    pub dsp_preamp: f32,
    /// Bandes de l'égaliseur (persistées ; le fragment PipeWire est
    /// régénérable à partir de cette liste).
    #[serde(default)]
    pub dsp_bands: Vec<DspBand>,
    /// Presets nommés (bandes + préampli), persistés dans la config.
    #[serde(default)]
    pub dsp_presets: Vec<DspPreset>,
    /// Convolveur IR (builtin PipeWire) : le WAV d'impulse est stocké
    /// côté serveur et appliqué après l'égaliseur. Désactivé par défaut.
    pub dsp_ir_enabled: bool,
    /// Chemin du WAV d'impulse (None = aucun IR déposé).
    pub dsp_ir_path: Option<String>,
    /// Moteur DSP : « internal » (module-filter-chain PipeWire, par
    /// défaut) ou « camilladsp » (binaire camillaDSP, backend
    /// PipeWire — changements à chaud, pas de coupure audio).
    #[serde(default = "default_dsp_engine")]
    pub dsp_engine: String,
    /// Chemin du binaire camillaDSP (moteur « camilladsp »).
    #[serde(default = "default_camilladsp_path")]
    pub camilladsp_path: String,
    /// Port de l'API WebSocket de camillaDSP (localhost uniquement).
    #[serde(default = "default_camilladsp_ws_port")]
    pub camilladsp_ws_port: u16,
    /// Mode avancé camillaDSP : l'utilisateur a déposé son propre
    /// YAML (onglet « Configuration avancée ») — le fichier n'est
    /// plus régénéré depuis les bandes et les éditions de bandes
    /// sont refusées tant que la main n'est pas reprise.
    #[serde(default)]
    pub dsp_advanced_mode: bool,
    /// Analyseur de spectre (FFT maison, monitor du sink par
    /// défaut) : désactivé par défaut — aucun processus ni cycle
    /// CPU tant que l'utilisateur ne l'active pas dans la vue DSP.
    #[serde(default)]
    pub dsp_spectrum_enabled: bool,
    /// Réveils programmés (cf. module `alarm`).
    #[serde(default)]
    pub alarms: Vec<Alarm>,
    /// Podcasts : actualisation automatique des flux actifs, en
    /// minutes (défaut 360 = 6 h ; 0 = désactivée).
    #[serde(default = "default_podcast_refresh_minutes")]
    pub podcast_refresh_minutes: u32,
    /// Podcasts : répertoire des épisodes téléchargés (None = défaut
    /// ~/.local/share/piondes/podcasts).
    #[serde(default)]
    pub podcast_storage_dir: Option<String>,
    /// Podcasts : taille maximum du stockage en Mo (0 = illimité).
    #[serde(default)]
    pub podcast_storage_limit_mb: u64,
    /// Podcasts : nombre maximum d'épisodes téléchargés conservés
    /// (0 = illimité).
    #[serde(default)]
    pub podcast_storage_max_episodes: u32,
    /// Podcasts : préférence de lecture — fichier local s'il existe
    /// (auto), flux distant prioritaire, ou local uniquement.
    #[serde(default)]
    pub podcast_playback_mode: crate::sources::podcast::models::PlaybackPreference,
    /// Podcasts : vitesse de lecture des épisodes (POD-08).
    #[serde(default = "default_podcast_speed")]
    pub podcast_speed: f32,
    /// Podcasts : durée du saut avant/arrière, en secondes (POD-08).
    #[serde(default = "default_podcast_skip_seconds")]
    pub podcast_skip_seconds: u32,
    /// Podcasts : à la fin d'un épisode, enchaîner sur le prochain de
    /// la file (POD-08).
    #[serde(default = "default_true_fn")]
    pub podcast_auto_advance: bool,
    /// Podcasts : ordre d'entrée en file des nouveaux épisodes en
    /// mode automatique (POD-04).
    #[serde(default)]
    pub podcast_auto_queue_order: crate::sources::podcast::queue::AutoQueueOrder,
}

/// Défaut serde de `podcast_speed` (1x).
/// Port HTTP par défaut du renderer UPnP.
fn default_upnp_port() -> u16 {
    8030
}

fn default_podcast_speed() -> f32 {
    1.0
}

/// Défaut serde de `podcast_skip_seconds`.
fn default_podcast_skip_seconds() -> u32 {
    15
}

/// Défaut serde booléen vrai.
fn default_cast_sender_grace_secs() -> f64 {
    10.0
}

fn default_cast_media_grace_secs() -> f64 {
    120.0
}

fn default_true_fn() -> bool {
    true
}

/// Défaut serde de `podcast_refresh_minutes` (6 h).
fn default_podcast_refresh_minutes() -> u32 {
    360
}

impl Default for Config {
    fn default() -> Self {
        Self {
            http_port: 8080,
            active_source: SourceKind::Dab,
            volume: 50,
            dab_channel: String::from("12A"),
            snapserver_host: None,
            snapserver_port: 1704,
            snapclient_path: String::from("snapclient"),
            snapclient_latency: 0,
            snapserver_share_port: 4953,
            snapserver_path: String::from("snapserver"),
            multiroom_autostart: MultiroomAutostart::default(),
            soloist_ws_port: 8300,
            soloist_path: String::from("/usr/local/bin/soloist"),
            soloist_device_name: String::from("PiOndes"),
            soloist_api_key: None,
            soloist_data_dir: None,
            soloist_cache_dir: None,
            soloist_cache_size_mb: None,
            soloist_audio_device: None,
            soloist_initial_volume: 40,
            bluetooth_name: String::from("PiOndes"),
            bluetooth_discoverable: true,
            bluetooth_pairable: true,
            welle_cli_path: String::from("welle-cli"),
            welle_http_port: 7979,
            media_player_path: String::from("mpv"),
            radio_stations: Vec::new(),
            dab_favorites: Vec::new(),
            dab_last_scan: None,
            fm_freq_mhz: 98.5,
            fm_presets: Vec::new(),
            fm_deemphasis_us: 50,
            fm_min_freq_mhz: 87.5,
            fm_max_freq_mhz: 108.0,
            fm_rtl_fm_path: String::from("rtl_fm"),
            fm_redsea_path: String::from("redsea"),
            fm_player_path: String::from("pw-play"),
            fm_force_mono: false,
            fsapi_enabled: true,
            fsapi_port: 80,
            fsapi_pin: String::from("1234"),
            fsapi_dmruuid: String::from(DEFAULT_DMR_UUID),
            mcp_enabled: false,
            device_location: String::new(),
            airplay_enabled: false,
            airplay_device_name: String::new(),
            airplay_binary: String::from("shairport-sync"),
            cast_enabled: false,
            cast_device_name: String::new(),
            vibecast_path: String::from("vibecast"),
            cast_player_port: 8010,
            cast_sender_grace_secs: default_cast_sender_grace_secs(),
            cast_media_grace_secs: default_cast_media_grace_secs(),
            cast_dmr_app_ids: Vec::new(),
            cast_alias_enabled: true,
            upnp_enabled: false,
            upnp_device_name: String::new(),
            upnp_port: 8030,
            upnp_uuid: String::new(),
            dsp_enabled: false,
            dsp_preamp: 0.0,
            dsp_bands: Vec::new(),
            dsp_presets: Vec::new(),
            dsp_ir_enabled: false,
            dsp_ir_path: None,
            dsp_engine: default_dsp_engine(),
            camilladsp_path: default_camilladsp_path(),
            camilladsp_ws_port: default_camilladsp_ws_port(),
            dsp_advanced_mode: false,
            dsp_spectrum_enabled: false,
            alarms: Vec::new(),
            podcast_refresh_minutes: 360,
            podcast_storage_dir: None,
            podcast_storage_limit_mb: 0,
            podcast_storage_max_episodes: 0,
            podcast_playback_mode: crate::sources::podcast::models::PlaybackPreference::Auto,
            podcast_speed: 1.0,
            podcast_skip_seconds: 15,
            podcast_auto_advance: true,
            podcast_auto_queue_order: crate::sources::podcast::queue::AutoQueueOrder::NewestFirst,
        }
    }
}

/// dmruuid FSAPI posé à l'installation : identique sur toutes les
/// machines. Le serveur le remplace par un UUID unique au premier
/// démarrage (cf. `fsapi::ensure_unique_dmruuid`) pour que plusieurs
/// piondes sur un même réseau soient des appareils distincts pour
/// UNDOK, qui déduplique les radios par USN/dmruuid.
pub const DEFAULT_DMR_UUID: &str = "0d3b1e64-9b5a-4b7c-8f2a-1e5d4c9b0a7f";

/// Écrit un fichier de façon durable : permissions propriétaire seul
/// (0600), contenu synchronisé sur le disque avant tout rename.
#[cfg(unix)]
fn write_durable(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let mut file = std::fs::File::create(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn write_durable(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

fn default_dsp_engine() -> String {
    String::from("internal")
}

fn default_camilladsp_path() -> String {
    String::from("/usr/local/bin/camilladsp")
}

fn default_camilladsp_ws_port() -> u16 {
    8078
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    /// Charge la configuration ; en cas d'absence, retourne la valeur par
    /// défaut (premier démarrage). En cas d'erreur, tente d'abord la copie
    /// `.bak` (dernière version saine, une sauvegarde en retard) : une
    /// corruption du fichier principal ne doit repartir ni de zéro, ni
    /// détruire la seule copie récupérable.
    pub fn load_or_default(path: &Path) -> Self {
        match Self::load(path) {
            Ok(mut config) => {
                // R5 : une config existante invalide ne doit pas
                // empêcher le démarrage — corriger en avertissant.
                config.sanitize_cast_settings();
                if config.upnp_port == 0 {
                    tracing::warn!("config : upnp_port nul — défaut restauré à la lecture");
                    config.upnp_port = 8030;
                }
                config
            }
            Err(err) => {
                if path.exists() {
                    let backup = Self::backup_path(path);
                    match Self::load(&backup) {
                        Ok(restored) => {
                            tracing::error!(
                                path = %path.display(),
                                backup = %backup.display(),
                                error = %err,
                                "fichier de configuration illisible : restauration \
                                 de la copie .bak (une sauvegarde en retard)"
                            );
                            return restored;
                        }
                        Err(backup_err) => {
                            tracing::error!(
                                path = %path.display(),
                                backup = %backup.display(),
                                error = %err,
                                backup_error = %backup_err,
                                "fichier de configuration illisible et .bak \
                                 indisponible : valeurs par défaut chargées"
                            );
                        }
                    }
                } else {
                    tracing::info!(path = %path.display(), "aucune configuration : premier démarrage");
                }
                Self::default()
            }
        }
    }

    /// Validation des réglages Cast (R5/F3.1) : grâces finies dans
    /// [0, 3600], ids d'apps DMR strictement formés (8 hex
    /// majuscules), sans doublon, au plus 16, port joueur non nul.
    /// Refusée par `validate()` (écriture via l'API) et par
    /// `POST /api/cast/settings` ; à la **lecture** d'un fichier
    /// existant, `sanitize_cast_settings` corrige en silence au
    /// lieu d'empêcher le démarrage.
    pub fn validate_cast_settings(&self) -> Result<(), String> {
        for (label, value) in [
            ("cast_sender_grace_secs", self.cast_sender_grace_secs),
            ("cast_media_grace_secs", self.cast_media_grace_secs),
        ] {
            if !value.is_finite() || !(0.0..=3600.0).contains(&value) {
                return Err(format!("{label} doit être entre 0 et 3600 secondes"));
            }
        }
        if self.cast_player_port == 0 {
            return Err(String::from("cast_player_port doit être différent de zéro"));
        }
        if self.cast_dmr_app_ids.len() > 16 {
            return Err(String::from(
                "cast_dmr_app_ids ne peut pas dépasser 16 identifiants",
            ));
        }
        for id in &self.cast_dmr_app_ids {
            let id = id.trim();
            if id.len() != 8
                || !id
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
            {
                return Err(format!(
                    "id d'app Cast invalide : {id:?} (8 caractères hexadécimaux majuscules attendus)"
                ));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for id in &self.cast_dmr_app_ids {
            if !seen.insert(id.trim()) {
                return Err(format!("id d'app Cast en double : {id:?}"));
            }
        }
        Ok(())
    }

    /// Réglages du renderer UPnP : port non nul et distinct des
    /// autres serveurs du process (http/fsapi/cast). Le nom peut être
    /// vide (défaut = hostname). Refusée par `validate()` (écriture
    /// via l'API) ; à la lecture, `sanitize` restaure le défaut.
    pub fn validate_upnp_settings(&self) -> Result<(), String> {
        if self.upnp_port == 0 {
            return Err(String::from("upnp_port doit être différent de zéro"));
        }
        for (label, port) in [
            ("http_port", self.http_port),
            ("fsapi_port", self.fsapi_port),
            ("cast_player_port", self.cast_player_port),
        ] {
            if self.upnp_port == port {
                return Err(format!("upnp_port doit être différent de {label}"));
            }
        }
        Ok(())
    }

    /// Normalise les grâces Cast en **entiers** (R13/F3.4) : les
    /// options CLI de vibecast sont des secondes entières, une
    /// décimale ferait échouer son lancement. L'API arrondit, l'UI
    /// affiche donc sans perte (plus de `Math.round` silencieux qui
    /// modifiait la valeur enregistrée).
    pub fn normalize_cast_graces(&mut self) {
        self.cast_sender_grace_secs = self.cast_sender_grace_secs.round();
        self.cast_media_grace_secs = self.cast_media_grace_secs.round();
    }

    /// Normalise les réglages Cast **à l'écriture** (G6/F6.2.4) :
    /// grâces en entiers (R13/F3.4) et ids d'apps DMR trimés.
    /// `validate_cast_settings` contrôlait sur la valeur trimée
    /// mais `PUT /api/config` persistait la valeur brute — vibecast
    /// refusait ensuite un `--dmr-app-ids` avec espaces.
    pub fn normalize_cast_settings(&mut self) {
        self.cast_dmr_app_ids = self
            .cast_dmr_app_ids
            .iter()
            .map(|id| id.trim().to_string())
            .collect();
        self.normalize_cast_graces();
    }

    /// Correction à la lecture (R5/F3.1) : une config existante
    /// invalide ne doit pas empêcher le démarrage — les valeurs
    /// hors bornes repartent sur leurs défauts, les ids mal formés
    /// sont filtrés (dédupliqués), avec un avertissement par
    /// correction. Seule l'écriture via l'API refuse.
    pub fn sanitize_cast_settings(&mut self) {
        // Ids trimés d'abord (G6/F6.2.4) : le filtre contrôle et
        // conserve la valeur trimmée, pas l'élément brut.
        self.cast_dmr_app_ids = self
            .cast_dmr_app_ids
            .iter()
            .map(|id| id.trim().to_string())
            .collect();
        for (label, value, default) in [
            (
                "cast_sender_grace_secs",
                &mut self.cast_sender_grace_secs,
                default_cast_sender_grace_secs(),
            ),
            (
                "cast_media_grace_secs",
                &mut self.cast_media_grace_secs,
                default_cast_media_grace_secs(),
            ),
        ] {
            if !value.is_finite() || !(0.0..=3600.0).contains(value) {
                tracing::warn!(value = %value, "config : {label} hors bornes — valeur par défaut restaurée à la lecture");
                *value = default;
            }
        }
        if self.cast_player_port == 0 {
            tracing::warn!("config : cast_player_port nul — défaut restauré à la lecture");
            self.cast_player_port = 8010;
        }
        let before = self.cast_dmr_app_ids.len();
        let mut seen = std::collections::HashSet::new();
        self.cast_dmr_app_ids.retain(|id| {
            let id = id.trim();
            seen.insert(id.to_string())
                && id.len() == 8
                && id
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
        });
        if self.cast_dmr_app_ids.len() > 16 {
            tracing::warn!("config : cast_dmr_app_ids tronqué à 16 identifiants à la lecture");
            self.cast_dmr_app_ids.truncate(16);
        }
        if self.cast_dmr_app_ids.len() != before {
            tracing::warn!(
                "config : cast_dmr_app_ids contient des identifiants invalides — filtrés à la lecture"
            );
        }
    }

    /// Chemin de la sauvegarde de la génération précédente.
    fn backup_path(path: &Path) -> std::path::PathBuf {
        let mut name = path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| std::ffi::OsString::from("config.toml"));
        name.push(".bak");
        path.with_file_name(name)
    }

    /// Persiste la configuration :
    /// 1. recopie le fichier existant en `<chemin>.bak` (récupération : un
    ///    binaire ancien qui ignore des champs récents, ou une corruption,
    ///    ne détruit plus définitivement les données) — sauf si le fichier
    ///    courant est illisible : le .bak sain est alors conservé ;
    /// 2. écrit dans un fichier temporaire puis renomme (écriture atomique :
    ///    jamais de fichier tronqué si le processus meurt au milieu) ;
    /// 3. le temporaire est créé en 0600 (config privée du propriétaire)
    ///    et **synchronisé sur le disque avant le rename**, le répertoire
    ///    après — une coupure secteur ne laisse ni fichier tronqué, ni
    ///    rename perdu.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        if path.exists() {
            let backup = Self::backup_path(path);
            // Ne recouvre le .bak qu'avec un fichier sain : si le fichier
            // courant est corrompu, le .bak existant (dernière version
            // lisible) est plus précieux que lui — on le conserve et le
            // rename ci-dessous remplace le fichier corrompu.
            let current_is_readable = std::fs::read_to_string(path)
                .ok()
                .and_then(|raw| toml::from_str::<Self>(&raw).ok())
                .is_some();
            if current_is_readable {
                if let Err(err) = std::fs::copy(path, &backup) {
                    tracing::warn!(
                        backup = %backup.display(),
                        error = %err,
                        "impossible de recopier la configuration en .bak"
                    );
                } else {
                    // Le .bak contient les mêmes données privées (clé
                    // Soloist, PIN FSAPI) que le principal : 0600 aussi,
                    // même si le fichier d'origine avait un mode plus laxe.
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(
                            &backup,
                            std::fs::Permissions::from_mode(0o600),
                        );
                    }
                }
            } else {
                tracing::warn!(
                    backup = %backup.display(),
                    "fichier de configuration courant illisible : .bak conservé"
                );
            }
        }
        // Nom temporaire unique : deux save concurrents (tests parallèles
        // partageant un chemin, multi-writers) ne s'écrasent pas la
        // transition.
        static SAVE_COUNTER: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let unique = SAVE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("toml.{unique}.tmp"));
        let data = toml::to_string_pretty(self)?;
        // Écriture + permissions + fsync : en cas d'échec à quelque
        // étape que ce soit, le temporaire est retiré (pas de .tmp
        // traînant) et l'ancienne configuration reste intacte.
        if let Err(err) = write_durable(&tmp, data.as_bytes()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        std::fs::rename(&tmp, path)?;
        // Synchroniser le répertoire rend le rename lui-même durable
        // (best effort : quelques systèmes de fichiers le refusent).
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Ok(dir) = std::fs::File::open(parent) {
                    let _ = dir.sync_all();
                }
            }
        }
        Ok(())
    }

    /// Validation métier avant application d'une configuration soumise par l'API.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_cast_settings()?;
        self.validate_upnp_settings()?;
        if self.http_port == 0 {
            return Err(String::from("http_port doit être différent de zéro"));
        }
        if self.welle_http_port == 0 {
            return Err(String::from("welle_http_port doit être différent de zéro"));
        }
        if self.fsapi_port == 0 {
            return Err(String::from("fsapi_port doit être différent de zéro"));
        }
        if self.fsapi_pin.trim().is_empty() {
            return Err(String::from("fsapi_pin ne peut pas être vide"));
        }
        if self.snapserver_port == 0 {
            return Err(String::from("snapserver_port doit être différent de zéro"));
        }
        if self.welle_cli_path.trim().is_empty() || self.media_player_path.trim().is_empty() {
            return Err(String::from(
                "les chemins welle_cli_path et media_player_path ne peuvent pas être vides",
            ));
        }
        for station in &self.radio_stations {
            if station.name.trim().is_empty() || station.url.trim().is_empty() {
                return Err(String::from(
                    "les stations de radio internet doivent avoir un nom et une URL non vides",
                ));
            }
        }
        for favorite in &self.dab_favorites {
            if favorite.channel.trim().is_empty() || favorite.sid.trim().is_empty() {
                return Err(String::from(
                    "les favoris DAB+ doivent avoir un canal et un sid non vides",
                ));
            }
        }
        if self.volume > 100 {
            return Err(String::from("volume doit être entre 0 et 100"));
        }
        if self.soloist_initial_volume > 100 {
            return Err(String::from(
                "soloist_initial_volume doit être entre 0 et 100",
            ));
        }
        if self.soloist_device_name.trim().is_empty() {
            return Err(String::from(
                "soloist_device_name est requis par Soloist (-n)",
            ));
        }
        if let Some(size) = self.soloist_cache_size_mb {
            if size != 0 && size < 100 {
                return Err(String::from(
                    "soloist_cache_size_mb doit valoir 0 (illimité) ou au moins 100",
                ));
            }
        }
        if self.dab_channel.trim().is_empty() {
            return Err(String::from("dab_channel ne peut pas être vide"));
        }
        if self.fm_rtl_fm_path.trim().is_empty() || self.fm_player_path.trim().is_empty() {
            return Err(String::from(
                "les chemins fm_rtl_fm_path et fm_player_path ne peuvent pas être vides",
            ));
        }
        if self.fm_deemphasis_us != 50 && self.fm_deemphasis_us != 75 {
            return Err(String::from(
                "fm_deemphasis_us doit valoir 50 (Europe) ou 75 (USA/Japon)",
            ));
        }
        if self.fm_min_freq_mhz <= 0.0 || self.fm_min_freq_mhz >= self.fm_max_freq_mhz {
            return Err(String::from(
                "la bande FM est invalide : fm_min_freq_mhz doit être positif et strictement inférieur à fm_max_freq_mhz",
            ));
        }
        if self.fm_freq_mhz < self.fm_min_freq_mhz || self.fm_freq_mhz > self.fm_max_freq_mhz {
            return Err(String::from(
                "fm_freq_mhz doit être dans la bande FM configurée",
            ));
        }
        for preset in &self.fm_presets {
            if preset.name.trim().is_empty() {
                return Err(String::from("les presets FM doivent avoir un nom non vide"));
            }
            if preset.freq_mhz < self.fm_min_freq_mhz || preset.freq_mhz > self.fm_max_freq_mhz {
                return Err(String::from(
                    "les presets FM doivent être dans la bande FM configurée",
                ));
            }
        }
        if self.dsp_enabled
            && self.dsp_bands.iter().filter(|b| b.enabled).count() == 0
            && self.dsp_preamp == 0.0
            && !(self.dsp_ir_enabled && self.dsp_ir_path.is_some())
        {
            return Err(String::from(
                "le DSP ne peut pas être activé sans au moins une bande active, un préampli non nul ou une impulse",
            ));
        }
        if self.dsp_preamp < -24.0 || self.dsp_preamp > 24.0 {
            return Err(String::from("dsp_preamp doit être entre -24 et +24 dB"));
        }
        if self.dsp_ir_enabled && self.dsp_ir_path.is_none() {
            return Err(String::from(
                "dsp_ir_enabled exige un fichier d'impulse (dsp_ir_path)",
            ));
        }
        if self.dsp_engine != "internal" && self.dsp_engine != "camilladsp" {
            return Err(String::from(
                "dsp_engine doit être « internal » ou « camilladsp »",
            ));
        }
        for (index, band) in self.dsp_bands.iter().enumerate() {
            let prefix = format!("dsp_bands[{index}]");
            if band.frequency < 10.0 || band.frequency > 20_000.0 {
                return Err(format!(
                    "{prefix} : la fréquence doit être entre 10 et 20000 Hz"
                ));
            }
            if band.gain < -24.0 || band.gain > 24.0 {
                return Err(format!("{prefix} : le gain doit être entre -24 et +24 dB"));
            }
            if band.q < 0.1 || band.q > 20.0 {
                return Err(format!("{prefix} : Q doit être entre 0.1 et 20"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("lecture du fichier de configuration impossible : {0}")]
    Io(#[from] std::io::Error),
    #[error("configuration invalide : {0}")]
    Parse(#[from] toml::de::Error),
    #[error("sérialisation impossible : {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config_path(name: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("piondes-test-{name}-{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn default_config_is_valid() {
        assert!(Config::default().validate().is_ok());
    }

    #[test]
    fn config_round_trip() {
        let path = temp_config_path("roundtrip");
        let config = Config {
            active_source: SourceKind::Spotify,
            volume: 80,
            snapserver_host: Some(String::from("192.168.1.10")),
            snapclient_latency: 120,
            ..Config::default()
        };
        config.save(&path).expect("sauvegarde");
        let reloaded = Config::load(&path).expect("rechargement");
        assert_eq!(reloaded.active_source, SourceKind::Spotify);
        assert_eq!(reloaded.volume, 80);
        assert_eq!(reloaded.snapserver_host.as_deref(), Some("192.168.1.10"));
        assert_eq!(reloaded.snapclient_latency, 120);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn config_tolerates_unknown_fields() {
        // Un champ inconnu (autre version du serveur) ne doit pas réinitialiser
        // toute la configuration : les champs connus sont chargés.
        let config: Config = toml::from_str(
            "http_port = 1234\nsoloist_device_name = \"Salon\"\nchamp_inconnu = 42\n",
        )
        .expect("champs inconnus tolérés");
        assert_eq!(config.http_port, 1234);
        assert_eq!(config.soloist_device_name, "Salon");
    }

    #[test]
    fn old_schema_load_preserves_dab_favorites() {
        // Fichier écrit par une version antérieure : champ renommé depuis
        // (dab_player_path), champs récents absents, favoris DAB présents.
        // Le chargement doit réussir et conserver les favoris.
        let config: Config = toml::from_str(
            "http_port = 8080\n\
             volume = 53\n\
             dab_player_path = \"mpv\"\n\
             dab_favorites = [{ channel = \"12A\", sid = \"1\", label = \"France Info\" }]\n",
        )
        .expect("schéma ancien chargé");
        assert_eq!(config.media_player_path, "mpv");
        assert!(config.radio_stations.is_empty());
        assert_eq!(config.dab_favorites.len(), 1);
        assert_eq!(config.dab_favorites[0].label, "France Info");
    }

    #[test]
    fn corrupted_main_falls_back_to_backup_on_load() {
        // Restauration après corruption (CONF-01) : le fichier principal
        // est illisible, le .bak contient l'avant-dernière version saine —
        // on la restaure au lieu de repartir des valeurs par défaut.
        let path = temp_config_path("corrupt-load");
        let backup = Config::backup_path(&path);
        let first = Config {
            volume: 42,
            ..Config::default()
        };
        first.save(&path).expect("première sauvegarde");
        let second = Config {
            volume: 50,
            ..Config::default()
        };
        second.save(&path).expect("seconde sauvegarde");
        // .bak = volume 42, principal = volume 50. On corrompt le principal.
        std::fs::write(&path, "ceci n'est pas du toml {{{").expect("corruption");

        let restored = Config::load_or_default(&path);
        assert_eq!(restored.volume, 42, "le .bak sain doit être restauré");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&backup);
    }

    #[test]
    fn save_with_corrupted_main_preserves_backup() {
        // Sans la garde : la sauvegarde recopiait le fichier corrompu
        // dans le .bak et détruisait la seule copie récupérable (CONF-01).
        let path = temp_config_path("corrupt-save");
        let backup = Config::backup_path(&path);
        let first = Config {
            volume: 42,
            ..Config::default()
        };
        first.save(&path).expect("première sauvegarde");
        let second = Config {
            volume: 50,
            ..Config::default()
        };
        second.save(&path).expect("seconde sauvegarde");
        std::fs::write(&path, "pas du toml du tout").expect("corruption");

        let third = Config {
            volume: 60,
            ..Config::default()
        };
        third.save(&path).expect("sauvegarde après corruption");
        // Le .bak garde l'avant-dernière version saine (pas le fichier
        // corrompu) et le principal repart de la nouvelle génération.
        let previous = Config::load(&backup).expect(".bak intact");
        assert_eq!(previous.volume, 42);
        let current = Config::load(&path).expect("principal réparé");
        assert_eq!(current.volume, 60);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&backup);
    }

    #[test]
    fn concurrent_saves_leave_valid_file_and_no_tmp() {
        // Écritures concurrentes sur un même chemin (CONF-01) : le nom
        // temporaire unique évite la collision, le dernier rename gagne,
        // le fichier final est toujours complet et lisible, aucun .tmp
        // ne traîne.
        let path = temp_config_path("concurrent");
        let mut joins = Vec::new();
        for worker in 0..8u32 {
            let path = path.clone();
            joins.push(std::thread::spawn(move || {
                for round in 0..20u32 {
                    let config = Config {
                        volume: ((worker * 100 + round) % 101) as u8,
                        ..Config::default()
                    };
                    config.save(&path).expect("sauvegarde concurrente");
                }
            }));
        }
        for join in joins {
            join.join().expect("travailleur");
        }
        let final_config = Config::load(&path).expect("fichier final complet et lisible");
        assert!(final_config.volume <= 100);
        let dir = path.parent().expect("répertoire");
        let leftovers: Vec<_> = std::fs::read_dir(dir)
            .expect("lecture du répertoire")
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                name.to_string_lossy().contains("concurrent")
                    && name.to_string_lossy().ends_with(".tmp")
            })
            .collect();
        assert!(leftovers.is_empty(), "pas de .tmp résiduel");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(Config::backup_path(&path));
    }

    #[test]
    fn save_keeps_previous_generation_as_backup() {
        let path = temp_config_path("backup");
        let backup = Config::backup_path(&path);

        let old = Config {
            volume: 42,
            ..Config::default()
        };
        old.save(&path).expect("première sauvegarde");
        let new = Config {
            volume: 50,
            ..Config::default()
        };
        new.save(&path).expect("seconde sauvegarde");

        // Le fichier courant contient la nouvelle génération...
        let current = Config::load(&path).expect("rechargement");
        assert_eq!(current.volume, 50);
        // ...et le .bak la précédente : récupérable après écrasement accidentel.
        let previous = Config::load(&backup).expect("rechargement du .bak");
        assert_eq!(previous.volume, 42);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&backup);
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_owner_only_file_and_leaves_no_tmp() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp_config_path("permissions");
        let config = Config {
            volume: 7,
            ..Config::default()
        };
        config.save(&path).expect("sauvegarde");
        // Fichier privé de son propriétaire (persistance CONF-02).
        let mode = std::fs::metadata(&path)
            .expect("métadonnées")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "la configuration doit être en 0600");
        // Le .bak contient les mêmes données privées : 0600 aussi, même
        // si le fichier d'origine avait un mode plus laxe (CONF-01).
        config
            .save(&path)
            .expect("seconde sauvegarde (crée le .bak)");
        let backup = Config::backup_path(&path);
        let backup_mode = std::fs::metadata(&backup)
            .expect("métadonnées du .bak")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(backup_mode, 0o600, "le .bak doit être en 0600");
        let _ = std::fs::remove_file(&backup);
        // Aucun temporaire traînant dans le répertoire.
        let dir = path.parent().expect("répertoire");
        let leftovers: Vec<_> = std::fs::read_dir(dir)
            .expect("lecture du répertoire")
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                name.to_string_lossy().contains("permissions")
                    && name.to_string_lossy().ends_with(".tmp")
            })
            .collect();
        assert!(leftovers.is_empty(), "pas de .tmp résiduel");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unknown_fields_are_tolerated_for_forward_compatibility() {
        // Un binaire plus ancien qui lit une config écrite par un binaire
        // plus récent (champs inconnus) doit charger sans erreur (CONF-01).
        let path = temp_config_path("forward");
        let raw = "volume = 33\nhttp_port = 8080\nunknown_future_field = 42\n";
        std::fs::write(&path, raw).expect("écriture");
        let config = Config::load(&path).expect("chargement tolérant");
        assert_eq!(config.volume, 33);
        assert_eq!(config.http_port, 8080);
        let _ = std::fs::remove_file(&path);
    }

    /// U2.1 : un fichier antérieur au renderer UPnP (sans `upnp_*`) se
    /// relit avec les défauts ; le port 8030 ne heurte aucun autre
    /// serveur ; la validation refuse les collisions.
    #[test]
    fn upnp_settings_default_and_validation() {
        let path = temp_config_path("upnp-defaults");
        std::fs::write(&path, "http_port = 8080\nfsapi_port = 80\n").expect("écriture");
        let config = Config::load(&path).expect("config sans upnp_*");
        assert!(!config.upnp_enabled);
        assert_eq!(config.upnp_device_name, "");
        assert_eq!(config.upnp_port, 8030);
        assert_eq!(config.upnp_uuid, "");
        config.validate().expect("défauts valides");
        let _ = std::fs::remove_file(&path);

        let mut config = Config {
            upnp_port: 8080,
            ..Config::default()
        };
        assert!(
            config.validate_upnp_settings().is_err(),
            "collision http_port"
        );
        config.upnp_port = 80;
        assert!(
            config.validate_upnp_settings().is_err(),
            "collision fsapi_port"
        );
        config.upnp_port = 8010;
        assert!(
            config.validate_upnp_settings().is_err(),
            "collision cast_player_port"
        );
        config.upnp_port = 0;
        assert!(config.validate_upnp_settings().is_err(), "port nul");
        config.upnp_port = 8030;
        config.validate_upnp_settings().expect("8030 valide");
        // Port nul : restauré silencieusement à la lecture (jamais un
        // démarrage bloqué par une config écrite à la main).
        let path = temp_config_path("upnp-port-nul");
        std::fs::write(&path, "http_port = 8080\nupnp_port = 0\n").expect("écriture");
        let config = Config::load_or_default(&path);
        assert_eq!(config.upnp_port, 8030);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_missing_file_falls_back_to_default() {
        let path = temp_config_path("missing");
        assert_eq!(Config::load_or_default(&path), Config::default());
    }

    #[test]
    fn validation_rejects_bad_values() {
        let config = Config {
            volume: 101,
            ..Config::default()
        };
        assert!(config.validate().is_err());

        let config = Config {
            snapserver_port: 0,
            ..Config::default()
        };
        assert!(config.validate().is_err());
    }
}
