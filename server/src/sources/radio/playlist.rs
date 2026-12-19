//! Parsing des playlists de radios internet : XSPF (format « VLC playlist »,
//! XML) et M3U/M3U8. Les playlists exportées par VLC sont en XSPF.

use serde::{Deserialize, Serialize};

/// Station de radio internet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioStation {
    pub name: String,
    /// URL du flux audio (http/https).
    pub url: String,
    #[serde(default)]
    pub favorite: bool,
}

/// Détecte le format et parse la playlist.
pub(crate) fn parse_playlist(content: &str) -> Vec<RadioStation> {
    let trimmed = content.trim_start();
    if trimmed.starts_with('<') {
        parse_xspf(content)
    } else {
        parse_m3u(content)
    }
}

/// Parse une playlist XSPF (http://xspf.org/ns/0/), le format d'export VLC.
/// Les tags sont namespacés : on compare les noms locaux.
fn parse_xspf(content: &str) -> Vec<RadioStation> {
    let Ok(document) = roxmltree::Document::parse(content) else {
        return Vec::new();
    };
    let mut stations = Vec::new();
    for track in document
        .descendants()
        .filter(|node| node.tag_name().name() == "track")
    {
        let mut location = None;
        let mut title = None;
        for child in track.children().filter(|node| node.is_element()) {
            match child.tag_name().name() {
                "location" => location = child.text(),
                "title" => title = child.text(),
                _ => {}
            }
        }
        // Les URLs des playlists VLC sont parfois percent-encodées.
        if let Some(url) = location.map(percent_decode) {
            if url.is_empty() {
                continue;
            }
            let name = title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| url.clone());
            stations.push(RadioStation {
                name,
                url,
                favorite: false,
            });
        }
    }
    stations
}

/// Parse une playlist M3U/M3U8 : `#EXTINF:durée,Nom` suivi de l'URL.
fn parse_m3u(content: &str) -> Vec<RadioStation> {
    let mut stations = Vec::new();
    let mut pending_name: Option<String> = None;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            // Format : durée[,Nom]
            let name = rest
                .split_once(',')
                .map(|(_, name)| name.trim())
                .filter(|name| !name.is_empty())
                .map(str::to_string);
            pending_name = name;
        } else if line.starts_with('#') {
            // Autres directives (#EXTM3U, #EXTVLCOPT...) : ignorées.
        } else if line.starts_with("http://") || line.starts_with("https://") {
            let name = pending_name.take().unwrap_or_else(|| line.to_string());
            stations.push(RadioStation {
                name,
                url: line.to_string(),
                favorite: false,
            });
        }
        // Les lignes qui ne sont ni directives ni URLs http(s) sont ignorées.
    }
    stations
}

/// Décode le percent-encoding des URLs de playlists XSPF
/// (VLC encode parfois les caractères spéciaux).
fn percent_decode(input: &str) -> String {
    // Décodage minimal : %XX hexadécimal.
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(value) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                output.push(value);
                i += 3;
                continue;
            }
        }
        output.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&output).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const XSPF_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<playlist version="1" xmlns="http://xspf.org/ns/0/" xmlns:vlc="http://www.videolan.org/vlc/playlist/ns/0/">
  <title>Playlist Belgique</title>
  <trackList>
    <track>
      <location>http://stream.radioplayers.be/%23/mp3-128</location>
      <title>Radio 1</title>
      <extension application="http://www.videolan.org/vlc/playlist/0">
        <vlc:id>0</vlc:id>
      </extension>
    </track>
    <track>
      <location>https://icecast.vrt.be/vrt-radio2.aac</location>
      <title>VRT Radio 2</title>
    </track>
    <track>
      <location></location>
      <title>Piste sans URL</title>
    </track>
  </trackList>
</playlist>"#;

    #[test]
    fn parses_xspf_playlist() {
        let stations = parse_playlist(XSPF_SAMPLE);
        assert_eq!(stations.len(), 2, "la piste sans URL est ignorée");
        assert_eq!(stations[0].name, "Radio 1");
        assert_eq!(stations[0].url, "http://stream.radioplayers.be/#/mp3-128");
        assert_eq!(stations[1].name, "VRT Radio 2");
        assert!(stations[1].url.starts_with("https://"));
        assert!(!stations[0].favorite);
    }

    #[test]
    fn parses_m3u_playlist() {
        let content = "#EXTM3U\n#EXTINF:-1,Radio Nome\nhttp://example.com/stream.mp3\nhttps://direct.org/aac\n#EXTINF:-1,Seconde Radio\nhttps://autre.fr/flux\n";
        let stations = parse_playlist(content);
        assert_eq!(stations.len(), 3);
        assert_eq!(stations[0].name, "Radio Nome");
        assert_eq!(stations[0].url, "http://example.com/stream.mp3");
        assert_eq!(
            stations[1].name, "https://direct.org/aac",
            "nom par défaut = URL"
        );
        assert_eq!(stations[2].name, "Seconde Radio");
    }

    #[test]
    fn tolerates_garbage() {
        assert!(parse_playlist("").is_empty());
        assert!(parse_playlist("n'importe quoi").is_empty());
        assert!(parse_playlist("<incomplet").is_empty());
    }
}
