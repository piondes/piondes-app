//! Téléchargement et analyse des flux RSS 2.0 / Atom (POD-02).
//!
//! Parseur générique — rien de spécifique à France Inter : les flux
//! Radio France (`radiofrance-podcast.net/...rss_*.xml`) sont du RSS
//! 2.0 avec extensions iTunes, couverts par le traitement standard.
//!
//! Règles de robustesse :
//! - namespaces : lecture par nom **local** d'élément (`duration` pour
//!   `itunes:duration`, etc.) — les extensions iTunes sont tolérées,
//!   jamais exigées ;
//! - identité d'épisode : `guid` s'il existe, sinon l'URL de
//!   l'enclosure (stratégie de secours documentée) ;
//! - durées aux formats « H:MM:SS », « MM:SS » ou secondes brutes ;
//! - dates RFC 2822 (RSS) ou RFC 3339 (Atom), au premier format qui
//!   s'analyse ;
//! - épisodes sans enclosure ignorés (aucun audio à jouer), épisode
//!   sans durée/date accepté ;
//! - schémas : uniquement http/https — `file://` ou autre refusé.

use std::time::Duration;

use chrono::{DateTime, Utc};
use roxmltree::Node;

use super::models::Episode;

/// Taille maximum d'un flux XML téléchargé (le reste est refusé) : un
/// flux honnête fait quelques centaines de Ko ; 10 Mo couvre les flux
/// de replique avec toutes leurs entrées.
pub const MAX_FEED_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FeedError {
    #[error("impossible de télécharger le flux : {0}")]
    Fetch(String),
    #[error("le flux dépasse la taille maximum ({0} octets)")]
    TooLarge(u64),
    #[error("XML mal formé : {0}")]
    Malformed(String),
    #[error("ceci n'est pas un flux RSS ou Atom compatible (élément racine « {0} »)")]
    NotAFeed(String),
    #[error("le flux ne contient ni titre de balise <channel> ni titre <feed>")]
    MissingTitle,
    #[error("seuls les flux http(s) sont acceptés : {0}")]
    BadScheme(String),
}

/// Métadonnées d'un podcast extraites du flux.
#[derive(Debug, Clone)]
pub struct ParsedFeed {
    pub title: String,
    pub description: Option<String>,
    pub link: Option<String>,
    pub image_url: Option<String>,
    pub author: Option<String>,
    pub language: Option<String>,
    pub episodes: Vec<ParsedEpisode>,
}

/// Épisode extrait d'un flux (avant insertion en bibliothèque).
#[derive(Debug, Clone)]
pub struct ParsedEpisode {
    pub guid: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub audio_url: String,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
    pub duration: Option<u64>,
    pub image_url: Option<String>,
    pub pub_date: Option<DateTime<Utc>>,
}

/// Télécharge un flux et l'analyse. Seules les URL http(s) sont
/// acceptées ; les redirections suivent les valeurs par défaut de
/// reqwest (bornées par la bibliothèque).
pub async fn fetch_and_parse(http: &reqwest::Client, url: &str) -> Result<ParsedFeed, FeedError> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(FeedError::BadScheme(url.to_string()));
    }
    let response = http
        .get(url)
        // Le flux XML est petit : délai total propre à la requête —
        // le client n'a plus que des délais de connexion/lecture
        // depuis que les téléchargements d'épisodes peuvent être longs.
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|err| FeedError::Fetch(err.to_string()))?;
    if !response.status().is_success() {
        return Err(FeedError::Fetch(format!(
            "le serveur a répondu {}",
            response.status()
        )));
    }
    if let Some(length) = response.content_length() {
        if length > MAX_FEED_BYTES {
            return Err(FeedError::TooLarge(length));
        }
    }
    // Les flux malveillants peuvent mentir sur Content-Length : borne
    // aussi la lecture réelle.
    let body = response
        .text()
        .await
        .map_err(|err| FeedError::Fetch(err.to_string()))?;
    if body.len() as u64 > MAX_FEED_BYTES {
        return Err(FeedError::TooLarge(body.len() as u64));
    }
    parse_feed(&body)
}

/// Analyse un document RSS 2.0 ou Atom déjà téléchargé.
pub fn parse_feed(xml: &str) -> Result<ParsedFeed, FeedError> {
    let document =
        roxmltree::Document::parse(xml).map_err(|err| FeedError::Malformed(err.to_string()))?;
    let root = document.root_element();
    match root.tag_name().name() {
        "rss" => parse_rss(root),
        "feed" => parse_atom(root),
        other => Err(FeedError::NotAFeed(other.to_string())),
    }
}

// --- Utilitaires communs ---

/// Texte d'un enfant direct par nom local (indépendant du namespace :
/// `image` de `itunes:image` comme celui de RSS).
fn child_text<'a>(parent: Node<'a, 'a>, local: &str) -> Option<String> {
    parent
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == local)
        .find_map(|child| child.text())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// Première valeur d'un attribut par nom, tous namespaces confondus
/// (ex. `href` d'`itunes:image`).
fn child_attr<'a>(parent: Node<'a, 'a>, local: &str, attr: &str) -> Option<String> {
    parent
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == local)
        .find_map(|child| child.attribute(attr))
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// Jaquette d'un podcast/épisode : `itunes:image` porte l'URL en
/// attribut `href`, le `image` RSS 2.0 en élément enfant `<url>`.
fn image_of(parent: Node<'_, '_>) -> Option<String> {
    child_attr(parent, "image", "href")
        .or_else(|| {
            parent
                .children()
                .filter(|child| child.is_element() && child.tag_name().name() == "image")
                .find_map(|image| child_text(image, "url"))
        })
        .filter(|text| !text.is_empty())
}

/// Analyse une date : RFC 2822 (RSS), RFC 3339 (Atom), ISO sans
/// fuseau (interprété UTC).
fn parse_date(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    DateTime::parse_from_rfc2822(raw)
        .or_else(|_| DateTime::parse_from_rfc3339(raw))
        .map(|date| date.with_timezone(&Utc))
        .ok()
}

/// Analyse une durée iTunes : « H:MM:SS », « H:MM:SS.mmm », « MM:SS »
/// ou secondes brutes.
pub fn parse_duration(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(seconds);
    }
    let pieces: Vec<&str> = raw.split(':').collect();
    let numbers: Option<Vec<u64>> = pieces
        .iter()
        .map(|piece| {
            piece
                .split('.')
                .next()
                .unwrap_or("0")
                .trim()
                .parse::<u64>()
                .ok()
        })
        .collect();
    let numbers = numbers?;
    match numbers.len() {
        3 => Some(numbers[0] * 3600 + numbers[1] * 60 + numbers[2]),
        2 => Some(numbers[0] * 60 + numbers[1]),
        _ => None,
    }
}

// --- RSS 2.0 ---

fn parse_rss(root: Node<'_, '_>) -> Result<ParsedFeed, FeedError> {
    let channel = root
        .children()
        .find(|child| child.is_element() && child.tag_name().name() == "channel")
        .ok_or_else(|| FeedError::Malformed("pas de <channel>".to_string()))?;
    let title = child_text(channel, "title").ok_or(FeedError::MissingTitle)?;
    let description = child_text(channel, "description").or_else(|| child_text(channel, "summary"));
    let link = child_text(channel, "link");
    let image_url = image_of(channel);
    let author = child_text(channel, "author");
    let language = child_text(channel, "language");

    let mut episodes = Vec::new();
    for item in channel
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "item")
    {
        if let Some(episode) = parse_rss_item(&item, &image_url) {
            episodes.push(episode);
        }
    }
    Ok(ParsedFeed {
        title,
        description,
        link,
        image_url,
        author,
        language,
        episodes,
    })
}

fn parse_rss_item(item: &Node<'_, '_>, channel_image: &Option<String>) -> Option<ParsedEpisode> {
    let title = child_text(*item, "title").unwrap_or_else(|| "Épisode sans titre".to_string());
    let guid = child_text(*item, "guid");
    let description = child_text(*item, "description").or_else(|| child_text(*item, "summary"));
    // Enclosure : URL du fichier audio. Absente ou sans URL : l'épisode
    // n'est pas jouable, on l'ignore (documenté POD-02).
    let (audio_url, mime_type, file_size) = item
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "enclosure")
        .find_map(|enclosure| {
            let url = enclosure.attribute("url")?.trim().to_string();
            if url.is_empty() {
                return None;
            }
            let mime = enclosure.attribute("type").map(|t| t.trim().to_string());
            let size = enclosure
                .attribute("length")
                .and_then(|len| len.trim().parse::<u64>().ok());
            Some((url, mime, size))
        })?;
    let duration = child_text(*item, "duration").and_then(|raw| parse_duration(&raw));
    let image_url = image_of(*item).or_else(|| channel_image.clone());
    let pub_date = child_text(*item, "pubDate")
        .or_else(|| child_text(*item, "date"))
        .and_then(|raw| parse_date(&raw));
    Some(ParsedEpisode {
        guid,
        title,
        description,
        audio_url,
        mime_type,
        file_size,
        duration,
        image_url,
        pub_date,
    })
}

// --- Atom ---

fn parse_atom(root: Node<'_, '_>) -> Result<ParsedFeed, FeedError> {
    let title = child_text(root, "title").ok_or(FeedError::MissingTitle)?;
    let description = child_text(root, "subtitle");
    let link = root
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "link")
        .find_map(|child| child.attribute("href"))
        .map(|href| href.trim().to_string())
        .filter(|href| !href.is_empty());
    let image_url = child_attr(root, "logo", "href").or_else(|| child_attr(root, "image", "href"));
    let author = child_text(root, "author");
    let language = child_text(root, "language");

    let mut episodes = Vec::new();
    for entry in root
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "entry")
    {
        if let Some(episode) = parse_atom_entry(&entry, &image_url) {
            episodes.push(episode);
        }
    }
    Ok(ParsedFeed {
        title,
        description,
        link,
        image_url,
        author,
        language,
        episodes,
    })
}

fn parse_atom_entry(entry: &Node<'_, '_>, feed_image: &Option<String>) -> Option<ParsedEpisode> {
    let title = child_text(*entry, "title").unwrap_or_else(|| "Épisode sans titre".to_string());
    let guid = entry.attribute("id").map(|id| id.trim().to_string());
    let description = child_text(*entry, "summary").or_else(|| child_text(*entry, "content"));
    // Atom : lien de relation « enclosure » avec type audio.
    let (audio_url, mime_type, file_size) = entry
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "link")
        .find_map(|link| {
            let rel = link.attribute("rel").unwrap_or("");
            let mime = link.attribute("type").unwrap_or("");
            if rel == "enclosure" && mime.starts_with("audio") {
                let url = link.attribute("href")?.trim().to_string();
                if url.is_empty() {
                    return None;
                }
                return Some((
                    url,
                    Some(mime.trim().to_string()),
                    link.attribute("length")
                        .and_then(|len| len.trim().parse::<u64>().ok()),
                ));
            }
            None
        })?;
    let duration = child_text(*entry, "duration").and_then(|raw| parse_duration(&raw));
    let image_url = image_of(*entry).or_else(|| feed_image.clone());
    let pub_date = child_text(*entry, "published")
        .or_else(|| child_text(*entry, "updated"))
        .and_then(|raw| parse_date(&raw));
    Some(ParsedEpisode {
        guid,
        title,
        description,
        audio_url,
        mime_type,
        file_size,
        duration,
        image_url,
        pub_date,
    })
}

/// Client HTTP avec les délais attendus par les flux **et** les
/// téléchargements d'épisodes.
///
/// Pas de délai global : l'ancien `timeout(30 s)` couvrait aussi le
/// corps des réponses, et tout épisode mettant plus de 30 s à se
/// télécharger échouait. Le client est désormais borné par phase :
///
/// - `connect_timeout` : 10 s pour établir la connexion ;
/// - `read_timeout` : 30 s **entre deux lectures réseau** — un
///   téléchargement lent mais progressif aboutit, un serveur mort
///   échoue vite ;
/// - les petits téléchargements bornés (flux XML) posent leur propre
///   délai total sur la requête (cf. `fetch_and_parse`).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .expect("client HTTP toujours constructible")
}

/// Convertit un épisode analysé en épisode de bibliothèque.
pub fn to_episode(podcast_id: &str, parsed: &ParsedEpisode) -> Episode {
    let guid = parsed.guid.clone();
    let identity_key = format!(
        "{podcast_id}\n{}",
        guid.as_deref().unwrap_or(parsed.audio_url.as_str())
    );
    Episode {
        id: super::models::short_id(&identity_key),
        podcast_id: podcast_id.to_string(),
        guid: parsed.guid.clone(),
        title: parsed.title.clone(),
        description: parsed.description.clone(),
        audio_url: parsed.audio_url.clone(),
        mime_type: parsed.mime_type.clone(),
        file_size: parsed.file_size,
        duration: parsed.duration,
        image_url: parsed.image_url.clone(),
        pub_date: parsed.pub_date,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDARD_RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"
     xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"
     xmlns:atom="http://www.w3.org/2005/Atom">
  <channel>
    <title>Le Code a changé</title>
    <description>Le podcast tech d'Octo</description>
    <link>https://example.com</link>
    <language>fr</language>
    <itunes:author>OCTO Technology</itunes:author>
    <itunes:image href="https://example.com/cover.jpg"/>
    <item>
      <title>Épisode 1 — Les débuts</title>
      <description><![CDATA[<p>Une description en <b>HTML</b>.</p>]]></description>
      <guid isPermaLink="false">episode-001</guid>
      <pubDate>Tue, 03 Dec 2024 06:00:00 +0100</pubDate>
      <enclosure url="https://cdn.example.com/ep1.mp3" type="audio/mpeg" length="52428800"/>
      <itunes:duration>1:02:03</itunes:duration>
    </item>
    <item>
      <title>Épisode 2 — Sans GUID</title>
      <enclosure url="https://cdn.example.com/ep2.m4a" type="audio/x-m4a"/>
      <itunes:duration>62:05</itunes:duration>
      <pubDate>2024-12-10T06:00:00Z</pubDate>
    </item>
    <item>
      <title>Épisode sans enclosure (ignoré)</title>
      <guid>no-audio</guid>
    </item>
  </channel>
</rss>"#;

    #[test]
    fn parses_standard_rss_with_itunes() {
        let feed = parse_feed(STANDARD_RSS).expect("flux standard");
        assert_eq!(feed.title, "Le Code a changé");
        assert_eq!(feed.description.as_deref(), Some("Le podcast tech d'Octo"));
        assert_eq!(feed.language.as_deref(), Some("fr"));
        assert_eq!(feed.author.as_deref(), Some("OCTO Technology"));
        assert_eq!(
            feed.image_url.as_deref(),
            Some("https://example.com/cover.jpg")
        );
        assert_eq!(
            feed.episodes.len(),
            2,
            "l'épisode sans enclosure est ignoré"
        );
        let first = &feed.episodes[0];
        assert_eq!(first.guid.as_deref(), Some("episode-001"));
        assert_eq!(first.audio_url, "https://cdn.example.com/ep1.mp3");
        assert_eq!(first.mime_type.as_deref(), Some("audio/mpeg"));
        assert_eq!(first.file_size, Some(52_428_800));
        assert_eq!(first.duration, Some(3723));
        assert!(first.pub_date.is_some());
        let second = &feed.episodes[1];
        assert_eq!(second.duration, Some(3725));
        assert!(second.guid.is_none(), "repli : identité par l'enclosure");
    }

    #[test]
    fn parses_feed_without_itunes_namespace() {
        let xml = r#"<rss version="2.0"><channel>
            <title>Minimal</title>
            <description>Desc</description>
            <item><title>Ep</title><guid>g1</guid>
              <enclosure url="https://a/b.mp3" type="audio/mpeg"/>
              <pubDate>Mon, 02 Jan 2006 15:04:05 GMT</pubDate>
            </item>
        </channel></rss>"#;
        let feed = parse_feed(xml).expect("flux minimal");
        assert_eq!(feed.title, "Minimal");
        assert_eq!(feed.episodes.len(), 1);
        assert!(feed.episodes[0].duration.is_none());
        assert!(feed.episodes[0].image_url.is_none());
    }

    #[test]
    fn radio_france_style_url_scheme_is_just_rss() {
        // Le « format Radio France » est du RSS 2.0 standard
        // (radiofrance-podcast.net/podcast09/rss_10467.xml) : rien de
        // spécifique à gérer, le parseur standard le lit.
        let xml = r#"<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"><channel>
            <title>Le jeu des 1000 €</title>
            <itunes:author>France Inter</itunes:author>
            <item><guid>rf-001</guid><title>Édition du lundi</title>
              <enclosure url="https://radiofrance-podcast.net/podcast09/a.mp3" type="audio/mpeg"/>
              <itunes:duration>25:30</itunes:duration>
            </item>
        </channel></rss>"#;
        let feed = parse_feed(xml).expect("flux France Inter");
        assert_eq!(feed.title, "Le jeu des 1000 €");
        assert_eq!(feed.author.as_deref(), Some("France Inter"));
        assert_eq!(feed.episodes[0].duration, Some(1530));
    }

    #[test]
    fn malformed_xml_is_rejected() {
        let err = parse_feed("<rss><channel><title>Cassé").unwrap_err();
        assert!(matches!(err, FeedError::Malformed(_)), "{err}");
    }

    #[test]
    fn not_a_feed_is_rejected() {
        let err = parse_feed("<html><body>Bonjour</body></html>").unwrap_err();
        assert!(matches!(err, FeedError::NotAFeed(_)), "{err}");
    }

    #[test]
    fn empty_feed_is_valid_but_has_no_episodes() {
        let feed = parse_feed("<rss version=\"2.0\"><channel><title>Vide</title></channel></rss>")
            .expect("flux vide valide");
        assert_eq!(feed.title, "Vide");
        assert!(feed.episodes.is_empty());
    }

    #[test]
    fn durations_in_all_itunes_formats() {
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("62:05"), Some(3725));
        assert_eq!(parse_duration("3723"), Some(3723));
        assert_eq!(parse_duration("1:02:03.500"), Some(3723));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("abc"), None);
    }

    #[test]
    fn atom_feed_is_supported() {
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom">
            <title>Podcast Atom</title>
            <subtitle>Sous-titre</subtitle>
            <link rel="alternate" href="https://example.com/"/>
            <entry>
              <id>atom-1</id>
              <title>Épisode Atom</title>
              <published>2025-01-15T08:00:00Z</published>
              <link rel="enclosure" type="audio/ogg" href="https://example.com/e1.ogg" length="1048576"/>
            </entry>
        </feed>"#;
        let feed = parse_feed(xml).expect("flux atom");
        assert_eq!(feed.title, "Podcast Atom");
        assert_eq!(feed.episodes.len(), 1);
        assert_eq!(feed.episodes[0].audio_url, "https://example.com/e1.ogg");
        assert_eq!(feed.episodes[0].mime_type.as_deref(), Some("audio/ogg"));
    }

    #[test]
    fn identity_falls_back_to_enclosure_url() {
        let parsed = ParsedEpisode {
            guid: None,
            title: "T".into(),
            description: None,
            audio_url: "https://a/x.mp3".into(),
            mime_type: None,
            file_size: None,
            duration: None,
            image_url: None,
            pub_date: None,
        };
        let episode = to_episode("pod-1", &parsed);
        assert_eq!(episode.identity(), "https://a/x.mp3");
        // Identité stable : le même épisode redonne le même identifiant.
        let again = to_episode("pod-1", &parsed);
        assert_eq!(episode.id, again.id);
    }
}
