//! Modèles de données des podcasts et persistance associée.
//!
//! La bibliothèque peut devenir volumineuse (des dizaines d'abonnements,
//! des milliers d'épisodes) : elle vit dans des fichiers JSON dédiés au
//! répertoire de configuration — jamais dans le TOML de configuration
//! générale. Trois fichiers, à faible friction d'écriture différenciée :
//!
//! - `podcasts.json` : catalogue (abonnements + épisodes). Écrit aux
//!   ajouts/suppressions/actualisations seulement, jamais pendant la
//!   lecture ;
//! - `podcast_progress.json` : progression par épisode (position, état,
//!   dates) — petit, réécrit pendant la lecture (throttlé) ;
//! - `podcast_queue.json` : la file de lecture ordonnée.
//!
//! Tous en écriture atomique (temporaire + rename + fsync) et 0600,
//! comme la configuration générale.

use std::collections::BTreeMap;

use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};

/// Identifiants courts et stables (hash SHA-256 tronqué de l'URL du
/// flux, du GUID d'épisode) : jamais de nom de fichier fourni par le
/// flux dans un chemin — l'affichage utilise le titre.
pub fn short_id(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(input.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// État de lecture d'un épisode (POD-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    /// Jamais écouté.
    #[default]
    Unread,
    /// Écouté en partie — reprise possible à la position sauvegardée.
    InProgress,
    /// Terminé.
    Finished,
}

/// Progression de lecture d'un épisode (POD-07).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeProgress {
    /// Position dans le fichier audio, en secondes.
    pub position: f64,
    /// Durée totale vue par mpv (peut être inconnue avant lecture).
    pub duration: Option<f64>,
    pub state: PlaybackState,
    /// Dernière écoute.
    pub last_played_at: Option<DateTime<Utc>>,
    /// Fin de lecture détectée.
    pub finished_at: Option<DateTime<Utc>>,
}

impl Default for EpisodeProgress {
    fn default() -> Self {
        Self {
            position: 0.0,
            duration: None,
            state: PlaybackState::Unread,
            last_played_at: None,
            finished_at: None,
        }
    }
}

/// Progression de tous les épisodes, clé = identifiant d'épisode.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ProgressBook {
    pub episodes: BTreeMap<String, EpisodeProgress>,
}

/// Abonnement à un podcast (POD-01).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Podcast {
    /// Identifiant stable (hash de l'URL du flux).
    pub id: String,
    /// URL du flux RSS/Atom (jamais modifiée après l'ajout).
    pub feed_url: String,
    /// Titre du podcast (du flux, ou le renommage de l'utilisateur).
    pub title: String,
    /// Renommage utilisateur (None = titre du flux utilisé).
    #[serde(default)]
    pub title_override: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Site du podcast.
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    /// Abonnement actif (false = suspendu : ni actualisation, ni file
    /// automatique).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Nouveaux épisodes ajoutés automatiquement à la file (POD-04).
    #[serde(default)]
    pub auto_queue: bool,
    /// Nouveaux épisodes téléchargés automatiquement (POD-06).
    #[serde(default)]
    pub auto_download: bool,
    pub added_at: DateTime<Utc>,
    #[serde(default)]
    pub last_update: Option<DateTime<Utc>>,
    /// Dernière erreur d'actualisation (None = saine).
    #[serde(default)]
    pub last_error: Option<String>,
}

impl Podcast {
    /// Titre affiché : renommage de l'utilisateur prioritaire.
    pub fn display_title(&self) -> &str {
        self.title_override.as_deref().unwrap_or(&self.title)
    }
}

fn default_true() -> bool {
    true
}

/// Épisode d'un podcast (POD-02).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    /// Identifiant stable : hash (podcast + GUID, ou URL d'enclosure en
    /// repli quand le GUID est absent — stratégie documentée).
    pub id: String,
    pub podcast_id: String,
    #[serde(default)]
    pub guid: Option<String>,
    pub title: String,
    /// Description (souvent du HTML : rendue telle quelle côté front).
    #[serde(default)]
    pub description: Option<String>,
    /// URL du fichier audio (`enclosure` RSS ; l'extension `atom:link`
    /// de type audio sert de repli pour Atom).
    pub audio_url: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    /// Taille annoncée par l'enclosure (octets) — indicative.
    #[serde(default)]
    pub file_size: Option<u64>,
    /// Durée annoncée (secondes ; formats iTunes « H:MM:SS », « MM:SS »
    /// ou secondes brutes).
    #[serde(default)]
    pub duration: Option<u64>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub pub_date: Option<DateTime<Utc>>,
}

impl Episode {
    /// Clé d'identité : le GUID s'il existe, sinon l'URL de l'enclosure.
    /// C'est elle qui déduplique les actualisations (POD-02).
    pub fn identity(&self) -> &str {
        self.guid.as_deref().unwrap_or(&self.audio_url)
    }
}

/// Catalogue complet des podcasts.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Library {
    pub podcasts: Vec<Podcast>,
    pub episodes: Vec<Episode>,
}

/// Abonnement tel qu'affiché par l'API (dénombré, daté).
#[derive(Debug, Serialize)]
pub struct PodcastSummary {
    #[serde(flatten)]
    pub podcast: Podcast,
    /// Titre effectif (renommage prioritaire).
    pub display_title: String,
    pub episode_count: usize,
    /// Épisodes jamais écoutés.
    pub unread_count: usize,
    /// Dernier épisode publié.
    pub latest_episode: Option<DateTime<Utc>>,
}

/// Épisode tel qu'affiché par l'API : métadonnées + progression + état
/// de téléchargement.
#[derive(Debug, Serialize)]
pub struct EpisodeView {
    #[serde(flatten)]
    pub episode: Episode,
    pub podcast_title: String,
    /// État de lecture (non_lu / en_cours / terminé).
    pub playback_state: PlaybackState,
    pub position: f64,
    pub duration: Option<f64>,
    /// Un fichier local complet existe-t-il (téléchargé).
    pub downloaded: bool,
}

/// Préférence de lecture des épisodes (POD-05) : streaming ou fichier
/// local téléchargé.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackPreference {
    /// Fichier local s'il existe et est valide, sinon le flux distant.
    #[default]
    Auto,
    /// Toujours le flux distant (sauf hors ligne).
    StreamingFirst,
    /// Exiger le fichier local (erreur claire s'il est absent).
    LocalOnly,
}

/// Horodatage local lisible (diagnostic).
pub fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

/// Convertit un instant en heure locale pour l'affichage.
#[allow(dead_code)]
pub fn to_local(time: DateTime<Utc>) -> DateTime<Local> {
    time.with_timezone(&Local)
}
