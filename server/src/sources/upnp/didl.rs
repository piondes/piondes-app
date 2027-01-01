//! Parsing DIDL-Lite (U2) : métadonnées du média envoyées par le
//! control point dans `SetAVTransportURI/CurrentURIMetaData` — titre,
//! artiste, album, pochette, durée.
//!
//! Fonction pure, réutilisable côté client (rôle B, cf. plan §9). Le
//! DIDL arrive **échappé** dans l'argument SOAP (valeur texte) :
//! `parse` tente le document direct, puis le dés-échappement (certains
//! clients échappent deux fois, cf. `plans/UPNP_SPIKE.md`).

/// Métadonnées de piste extraites du DIDL-Lite.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TrackMeta {
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) album: Option<String>,
    pub(crate) album_art: Option<String>,
    /// Durée en secondes (`res@duration`, format `H:MM:SS[.f]`).
    pub(crate) duration_secs: Option<f64>,
}

/// Parse un document DIDL-Lite (échappé ou non). `None` si rien
/// d'exploitable (la lecture continue sans métadonnées).
pub(crate) fn parse(raw: &str) -> Option<TrackMeta> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "NOT_IMPLEMENTED" {
        return None;
    }
    // Dés-échapper jusqu'à trouver du DIDL exploitable (au plus deux
    // passes : les clients qui échappent deux fois restent couverts).
    let mut candidate = trimmed.to_string();
    for _ in 0..2 {
        if let Some(meta) = parse_document(&candidate) {
            return Some(meta);
        }
        // Boucle de sécurité : rien à dés-échapper.
        if !candidate.contains("&lt;") && !candidate.contains("&quot;") {
            return None;
        }
        candidate = html_unescape(&candidate);
    }
    None
}

/// Extrait les métadonnées d'un document DILD déjà dés-échappé.
fn parse_document(doc: &str) -> Option<TrackMeta> {
    let parsed = roxmltree::Document::parse_with_options(
        doc,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            ..Default::default()
        },
    )
    .ok()?;
    let root = parsed.root_element();
    if !root.tag_name().name().contains("DIDL") && root.tag_name().name() != "item" {
        return None;
    }
    let mut meta = TrackMeta::default();
    // L'item est le root (DIDL-Lite) ou le premier enfant item.
    let item = if root.tag_name().name() == "item" {
        Some(root)
    } else {
        root.children()
            .find(|n| n.is_element() && n.tag_name().name() == "item")
    }?;
    for child in item.children().filter(|n| n.is_element()) {
        let name = child.tag_name();
        match name.name() {
            "title" => meta.title = non_empty(child.text().unwrap_or_default()),
            "artist" => meta.artist = non_empty(child.text().unwrap_or_default()),
            "album" => meta.album = non_empty(child.text().unwrap_or_default()),
            "albumArtURI" => meta.album_art = non_empty(child.text().unwrap_or_default()),
            // Les deux espaces de noms coexistent dans la nature
            // (avec et sans slash final). `duration` est un attribut
            // sans préfixe sur <res> (spec DIDL-Lite), mais certains
            // clients le préfixent : les deux formes sont lues.
            "res" if meta.duration_secs.is_none() => {
                meta.duration_secs = child
                    .attribute("duration")
                    .or(child.attribute(("urn:schemas-upnp-org:metadata-1-0/upnp/", "duration")))
                    .and_then(parse_duration);
            }
            _ => {}
        }
    }
    Some(meta)
}

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Dés-échappe les entités HTML/XML courantes.
fn html_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Parse une durée UPnP `H:MM:SS` ou `H:MM:SS.fraction` en secondes.
pub(crate) fn parse_duration(raw: &str) -> Option<f64> {
    let mut parts = raw.trim().split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    if !(0.0..60.0).contains(&minutes) || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    Some(hours * 3600.0 + minutes * 60.0 + seconds)
}

/// Formate des secondes en durée UPnP `H:MM:SS`.
pub(crate) fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIDL: &str = "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"1\"><dc:title>Ma chanson</dc:title><upnp:artist>Artiste</upnp:artist><upnp:album>Album</upnp:album><upnp:albumArtURI>http://x/art.jpg</upnp:albumArtURI><res duration=\"0:03:21.500\">http://x/a.mp3</res></item></DIDL-Lite>";

    #[test]
    fn parse_les_metadonnees_d_un_didl_direct() {
        let meta = parse(DIDL).unwrap();
        assert_eq!(meta.title.as_deref(), Some("Ma chanson"));
        assert_eq!(meta.artist.as_deref(), Some("Artiste"));
        assert_eq!(meta.album.as_deref(), Some("Album"));
        assert_eq!(meta.album_art.as_deref(), Some("http://x/art.jpg"));
        assert_eq!(meta.duration_secs, Some(201.5));
    }

    #[test]
    fn parse_un_didl_echappe() {
        let escaped = DIDL
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;");
        let meta = parse(&escaped).unwrap();
        assert_eq!(meta.title.as_deref(), Some("Ma chanson"));
    }

    #[test]
    fn tolere_les_corps_vides_et_sentinelle() {
        assert!(parse("").is_none());
        assert!(parse("NOT_IMPLEMENTED").is_none());
        assert!(parse("n'est pas du DIDL").is_none());
    }

    #[test]
    fn durees_upnp() {
        assert_eq!(parse_duration("0:03:21.500"), Some(201.5));
        assert_eq!(parse_duration("1:00:00"), Some(3600.0));
        assert!(parse_duration("0:99:00").is_none());
        assert!(parse_duration("abc").is_none());
        assert_eq!(format_duration(201.5), "00:03:21");
        assert_eq!(format_duration(3600.0), "01:00:00");
    }
}
