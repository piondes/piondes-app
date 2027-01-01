//! Manifest DASH audio seul (§34, option A).
//!
//! Les manifests DASH servis par le pont vibecast exposent en général un
//! adaptation set audio **et** un adaptation set vidéo. mpv (demuxer
//! `dash` de lavf) télécharge les deux : PiOndes lance mpv avec
//! `--no-video`, la vidéo est donc téléchargée, démuxée, puis jetée —
//! et le trafic inutile sature les mini-serveurs HTTP fragiles des
//! apps émettrices (constat §34 : seek GrayJay gelé, l'audio seul
//! tiendrait dans le débit du compte-gouttes).
//!
//! Deux étages (§36, constat terrain) :
//! 1. **Contournement du demuxer DASH** quand le manifest audio seul
//!    se réduit à un fichier unique (cas du DMR/vibecast) : l'URL du
//!    fichier est donnée directement à mpv. Le demuxer DASH de lavf
//!    ouvre le média dans un flux **non cherchable** (trace :
//!    « 1277952 bytes read, 0 seeks ») — tout seek éloigné du début
//!    devient impossible et mpv meurt en « partial file » ; en
//!    fichier direct, mp4-over-http est cherchable nativement.
//! 2. **Manifest réécrit servi par l'API** (`GET
//!    /api/cast/manifest/<token>.mpd`) pour les autres cas (plusieurs
//!    représentations audio, templates de segments) : un fichier
//!    local ne convient pas — lavf blanchiste les protocoles selon le
//!    schéma de l'entrée (`file,crypto,data` pour un fichier local),
//!    et le demuxer DASH ne pourrait plus rapatrier les segments
//!    `http(s)` (§35). En `http://`, l'entrée ouvre les mêmes
//!    protocoles que le manifest de vibecast aujourd'hui.
//!
//! Tout échec (URL pas un MPD, réseau, XML, URLs relatives non
//! résolues) se replie **silencieusement** sur l'URL d'origine —
//! jamais d'erreur au sender pour un correctif de confort (leçon §31).

use std::time::Duration;

/// Résultat de la réécriture : ce que mpv doit jouer à la place du
/// manifest du pont vibecast.
pub(crate) enum Rewritten {
    /// Fichier audio unique : URL jouée directement par mpv
    /// (contournement du demuxer DASH, §36 — ses sous-flux sont non
    /// cherchables, tout seek éloigné y est impossible).
    Direct(String),
    /// Manifest réécrit (audio seul) servi par l'API de PiOndes.
    Manifest {
        /// URL complète à donner à mpv
        /// (`{api_base}/api/cast/manifest/<token>.mpd`).
        url: String,
        /// Nom de fichier servi par l'API (`<token>.mpd`) — sert de
        /// jeton : seul ce nom exact répond.
        name: String,
        /// MPD audio seul (adaptation sets vidéo retirés).
        content: String,
    },
}

/// Manifest DASH audio seul : télécharge, retire les adaptation sets
/// vidéo, et retourne l'URL servie par l'API de PiOndes plus le
/// contenu à servir. `None` = garder l'URL d'origine (rien à
/// réécrire, ou échec — les détails sont journalisés).
///
/// `api_base` : racine de l'API telle que mpv la voit
/// (`http://127.0.0.1:<http_port>`).
pub(crate) async fn audio_only(
    url: &str,
    headers: &[(String, String)],
    api_base: &str,
) -> Option<Rewritten> {
    if !looks_like_mpd(url) {
        return None;
    }
    let body = match fetch(url, headers).await {
        Ok(body) => body,
        Err(err) => {
            tracing::debug!(error = %err, url, "Cast : manifest non réécrit (téléchargement)");
            return None;
        }
    };
    match strip_video(&body) {
        Some(rewritten) => {
            // Un seul fichier audio derrière : le jouer directement —
            // le demuxer DASH n'apporte rien et ses sous-flux non
            // cherchables rendent tout seek éloigné impossible (§36).
            if let Some(direct) = single_audio_file(&rewritten) {
                tracing::info!(
                    url = %direct,
                    "Cast : manifest réduit à un fichier audio — lecture directe (sans demuxer DASH)"
                );
                return Some(Rewritten::Direct(direct));
            }
            let token = token();
            let name = format!("{token}.mpd");
            Some(Rewritten::Manifest {
                url: format!("{api_base}/api/cast/manifest/{name}"),
                name,
                content: rewritten,
            })
        }
        // Rien à réécrire (audio seul d'origine) : le contournement
        // direct reste applicable — le problème des sous-flux non
        // cherchables est indépendant de la présence d'une vidéo.
        None => single_audio_file(&body).map(Rewritten::Direct),
    }
}

/// URL du fichier audio si le MPD s'y réduit exactement : un seul
/// Period, un seul adaptation set, une seule représentation, une
/// `BaseURL` absolue, et aucun template de segments (SegmentBase à
/// plages d'octets ou rien) — la disposition « on-demand » du DMR.
/// Alors le manifest ne sert à rien : mpv joue le fichier directement,
/// cherchable nativement en http.
fn single_audio_file(mpd: &str) -> Option<String> {
    let document = roxmltree::Document::parse(mpd).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "MPD" {
        return None;
    }
    let periods: Vec<_> = root
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "Period")
        .collect();
    if periods.len() != 1 {
        return None;
    }
    let sets: Vec<_> = periods[0]
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "AdaptationSet")
        .collect();
    if sets.len() != 1 {
        return None;
    }
    // Listes explicites uniquement : un template de segments suppose
    // le demuxer DASH pour la construction des URLs.
    if sets[0]
        .descendants()
        .any(|node| matches!(node.tag_name().name(), "SegmentTemplate" | "SegmentList"))
    {
        return None;
    }
    let representations: Vec<_> = sets[0]
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "Representation")
        .collect();
    if representations.len() != 1 {
        return None;
    }
    let base = representations[0]
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "BaseURL")?;
    let url = base.text()?.trim().to_string();
    if !is_absolute_url(&url) {
        return None;
    }
    Some(url)
}

/// Jeton du manifest servi : aléatoire (`/dev/urandom`), repli sur
/// l'horloge. Le manifest contient des URLs signées : un nom
/// devinable ne doit pas suffire.
fn token() -> String {
    let mut bytes = [0u8; 16];
    let from_urandom = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut bytes));
    if from_urandom.is_ok() {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{}{:x}", std::process::id(), nanos)
    }
}

/// L'URL désigne-t-elle un manifest DASH ? Seul le chemin compte (le
/// proxy vibecast sert `…/manifest/<uuid>/m0.mpd?v=N`). Tout autre
/// média (mp3 direct, flux radio, googlevideo) n'est pas touché.
fn looks_like_mpd(url: &str) -> bool {
    reqwest::Url::parse(url)
        .map(|parsed| {
            parsed
                .path()
                .rsplit('.')
                .next()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mpd"))
        })
        .unwrap_or(false)
}

/// Télécharge le manifest avec les mêmes en-têtes que mpv, délais
/// bornés (le lancement ne doit jamais être bloqué par un correctif
/// de confort).
async fn fetch(url: &str, headers: &[(String, String)]) -> Result<String, reqwest::Error> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()?;
    let mut request = client.get(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request.send().await?;
    response.error_for_status()?.text().await
}

/// Retire les adaptation sets **vidéo** d'un MPD statique. Retourne le
/// MPD réécrit, ou `None` quand il n'y a rien à faire ou que le
/// document sort du périmètre sûr :
/// - XML invalide ou racine non MPD ;
/// - MPD `type="dynamic"` (live : structure trop riche, on n'y touche pas) ;
/// - pas d'adaptation set vidéo (rien à réécrire) ;
/// - URLs relatives dans ce qui reste (résolution hors périmètre :
///   repli sur l'URL d'origine, mpv s'en sort tout seul).
///
/// La réécriture retire les plages d'octets des éléments concernés du
/// texte d'origine : tout le reste du document (indentation,
/// attributs, commentaires) est préservé à l'octet près.
fn strip_video(mpd: &str) -> Option<String> {
    let document = roxmltree::Document::parse(mpd).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "MPD" {
        return None;
    }
    // MPD@type vaut « static » par défaut ; ne jamais toucher au live.
    if root.attribute("type") == Some("dynamic") {
        return None;
    }
    let video_ranges: Vec<std::ops::Range<usize>> = root
        .children()
        .filter(|node| node.tag_name().name() == "Period")
        .flat_map(|period| {
            period.children().filter(|node| {
                node.tag_name().name() == "AdaptationSet" && is_video_adaptation_set(*node)
            })
        })
        .map(|node| node.range())
        .collect();
    if video_ranges.is_empty() {
        return None;
    }
    // Les plages sont ordonnées et disjointes : retirer de la fin vers
    // le début préserve les indices.
    let mut rewritten = mpd.to_string();
    for range in video_ranges.iter().rev() {
        let start = range.start.min(rewritten.len());
        let end = range.end.min(rewritten.len());
        rewritten.replace_range(start..end, "");
    }
    if remaining_urls_absolute(&rewritten) {
        Some(rewritten)
    } else {
        None
    }
}

/// Un adaptation set est-il vidéo ? Le type peut être porté par
/// l'attribut `mimeType` ou `contentType` du set, ou à défaut par sa
/// première représentation.
fn is_video_adaptation_set(node: roxmltree::Node) -> bool {
    node.attribute("mimeType")
        .or_else(|| node.attribute("contentType"))
        .map(|mime| mime.starts_with("video/"))
        .unwrap_or_else(|| {
            node.children()
                .find(|child| child.tag_name().name() == "Representation")
                .and_then(|representation| representation.attribute("mimeType"))
                .is_some_and(|mime| mime.starts_with("video/"))
        })
}

/// Toutes les URLs du MPD restant sont-elles absolues ? Les URLs
/// relatives exigeraient une résolution contre le manifest d'origine
/// (héritage `BaseURL`, templates de segments) : hors périmètre —
/// repli sur l'URL d'origine, mpv résout lui-même.
fn remaining_urls_absolute(mpd: &str) -> bool {
    let Ok(document) = roxmltree::Document::parse(mpd) else {
        return false;
    };
    for node in document.descendants() {
        if node.tag_name().name() == "BaseURL" {
            let Some(text) = node.text() else { continue };
            if !is_absolute_url(text.trim()) {
                return false;
            }
        }
        for attribute in ["sourceURL", "media", "initial", "href"] {
            if let Some(value) = node.attribute(attribute) {
                if !is_absolute_url(value.trim()) {
                    return false;
                }
            }
        }
    }
    true
}

/// URL absolue = avec schéma (`http://…`). Tout le reste est relatif.
fn is_absolute_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .is_some_and(|parsed| !parsed.scheme().is_empty())
        && url.contains("://")
}

/// MPD réaliste (capturé sur le Salon, §34) : audio + vidéo. Partagé
/// avec les tests du chemin de `load` (`mod.rs`).
#[cfg(test)]
pub(crate) const FIXTURE_MPD: &str = r##"<MPD xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns="urn:mpeg:dash:schema:mpd:2011" xsi:schemaLocation="urn:mpeg:dash:schema:mpd:2011 DASH-MPD.xsd" type="static" mediaPresentationDuration="PT4901S" minBufferTime="PT2S" profiles="urn:mpeg:dash:profile:isoff-on-demand:2011"><BaseURL>http://media.example/</BaseURL>
   <Period>
      <AdaptationSet mimeType="audio/mp4" codecs="mp4a.40.2" subsegmentAlignment="true" subsegmentStartsWithSAP="1">
         <Representation mimeType="audio/mp4" codecs="mp4a.40.2" startWithSAP="1" bandwidth="100000" id="1">
            <BaseURL>http://media.example/audio-ece1c5e3</BaseURL>
            <SegmentBase indexRange="723-6646">
               <Initialization sourceURL="http://media.example/audio-ece1c5e3" range="0-722"/>
            </SegmentBase>
         </Representation>
      </AdaptationSet>
      <AdaptationSet mimeType="video/mp4" codecs="avc1.64001F" subsegmentAlignment="true" subsegmentStartsWithSAP="1">
         <Representation mimeType="video/mp4" codecs="avc1.64001F" width="1280" height="720" startWithSAP="1" bandwidth="100000" id="2">
            <BaseURL>http://media.example/video-ece1c5e3</BaseURL>
            <SegmentBase indexRange="740-12063">
               <Initialization sourceURL="http://media.example/video-ece1c5e3" range="0-739"/>
            </SegmentBase>
         </Representation>
      </AdaptationSet>
   </Period>
</MPD>"##;

/// MPD à **deux** représentations audio + vidéo (échelle de débits) : le
/// contournement direct ne s'applique pas, le manifest réécrit est
/// servi par l'API.
#[cfg(test)]
pub(crate) const FIXTURE_MPD_TWO_AUDIO: &str = r##"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4901S" minBufferTime="PT2S" profiles="urn:mpeg:dash:profile:isoff-on-demand:2011">
   <Period>
      <AdaptationSet mimeType="audio/mp4" codecs="mp4a.40.2">
         <Representation mimeType="audio/mp4" codecs="mp4a.40.2" bandwidth="64000" id="1">
            <BaseURL>http://media.example/audio-low</BaseURL>
         </Representation>
         <Representation mimeType="audio/mp4" codecs="mp4a.40.2" bandwidth="128000" id="2">
            <BaseURL>http://media.example/audio-high</BaseURL>
         </Representation>
      </AdaptationSet>
      <AdaptationSet mimeType="video/mp4" codecs="avc1.64001F">
         <Representation mimeType="video/mp4" codecs="avc1.64001F" bandwidth="1000000" id="3">
            <BaseURL>http://media.example/video-x</BaseURL>
         </Representation>
      </AdaptationSet>
   </Period>
</MPD>"##;

/// Serveur HTTP minimal sur la boucle locale : sert `body` pour toute
/// requête (tests sans réseau ni dépendance hôte — la CI peut binder
/// sa boucle).
#[cfg(test)]
pub(crate) async fn serve_forever(body: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let address = listener.local_addr().expect("adresse locale");
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{address}/manifest/test/m0.mpd?v=1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_video_retire_le_set_video_et_garde_le_rest() {
        let rewritten = strip_video(FIXTURE_MPD).expect("MPD réécrit");
        assert!(!rewritten.contains("avc1"), "plus de codec vidéo");
        assert!(!rewritten.contains("video-ece1c5e3"), "plus d'URL vidéo");
        assert!(rewritten.contains("audio-ece1c5e3"), "audio intact");
        assert!(rewritten.contains("PT4901S"), "durée intacte");
        assert!(rewritten.contains("<BaseURL>http://media.example/</BaseURL>"));
        // Le document reste un MPD valide et parsable.
        let document = roxmltree::Document::parse(&rewritten).expect("XML valide");
        let sets: Vec<_> = document
            .root_element()
            .descendants()
            .filter(|node| node.tag_name().name() == "AdaptationSet")
            .collect();
        assert_eq!(sets.len(), 1, "un seul adaptation set");
        assert_eq!(sets[0].attribute("mimeType"), Some("audio/mp4"));
    }

    #[test]
    fn strip_video_audio_seul_ne_reecrit_rien() {
        let audio_only = FIXTURE_MPD.replace("video/mp4", "audio/mp42");
        assert!(strip_video(&audio_only).is_none(), "rien à retirer");
    }

    #[test]
    fn strip_video_refuse_xml_invalide_et_racine_etrangere() {
        assert!(strip_video("<pas-mpd/>").is_none());
        assert!(strip_video("pas du XML").is_none());
    }

    #[test]
    fn strip_video_refuse_le_mpd_dynamic() {
        let dynamic = FIXTURE_MPD.replace(r#"type="static""#, r#"type="dynamic""#);
        assert!(strip_video(&dynamic).is_none(), "live : intouchable");
    }

    #[test]
    fn strip_video_refuse_les_urls_relatives_restantes() {
        let relative = FIXTURE_MPD.replace("http://media.example/audio-ece1c5e3", "audio-ece1c5e3");
        assert!(strip_video(&relative).is_none(), "URL relative : repli");
    }

    #[test]
    fn strip_video_detecte_la_video_sans_mimetype_de_set() {
        // Set sans mimeType, type porté par la représentation.
        let implicit = r#"<MPD type="static"><Period>
  <AdaptationSet codecs="avc1.64001F">
    <Representation mimeType="video/mp4" id="2"/>
  </AdaptationSet>
  <AdaptationSet mimeType="audio/mp4">
    <Representation mimeType="audio/mp4" id="1"/>
  </AdaptationSet>
</Period></MPD>"#;
        let rewritten = strip_video(implicit).expect("réécrit via la représentation");
        assert!(rewritten.contains("audio/mp4"));
        assert!(!rewritten.contains("video/mp4"));
    }

    #[test]
    fn looks_like_mpd_ne_touche_que_les_manifests() {
        assert!(looks_like_mpd(
            "http://127.0.0.1:8010/manifest/uuid/m0.mpd?v=2"
        ));
        assert!(looks_like_mpd("https://exemple.fr/stream.MPD"));
        assert!(!looks_like_mpd("https://stream.example/a.mp3"));
        assert!(!looks_like_mpd("https://r1.googlevideo.com/videoplayback"));
        assert!(!looks_like_mpd("pas une url"));
    }

    /// §36 : un seul fichier audio derrière le manifest — mpv reçoit
    /// l'URL directe, pas un manifest (contournement du demuxer DASH).
    #[tokio::test]
    async fn audio_only_fichier_unique_joue_direct() {
        let url = serve_forever(FIXTURE_MPD).await;
        match audio_only(&url, &[], "http://127.0.0.1:8080").await {
            Some(Rewritten::Direct(direct)) => {
                assert_eq!(direct, "http://media.example/audio-ece1c5e3");
            }
            _ => panic!("attendu Rewritten::Direct pour un manifest mono-audio"),
        }
    }

    /// §36 : deux représentations audio — le contournement direct ne
    /// s'applique pas, le manifest réécrit est servi par l'API.
    #[tokio::test]
    async fn audio_only_multi_representations_sert_le_manifest() {
        let url = serve_forever(FIXTURE_MPD_TWO_AUDIO).await;
        match audio_only(&url, &[], "http://127.0.0.1:8080").await {
            Some(Rewritten::Manifest { url, name, content }) => {
                assert!(
                    url.starts_with("http://127.0.0.1:8080/api/cast/manifest/"),
                    "URL servie par l'API : {url}"
                );
                assert!(url.ends_with(".mpd"));
                assert_eq!(url.rsplit('/').next(), Some(name.as_str()));
                assert!(!content.contains("video/mp4"), "vidéo retirée");
                assert!(content.contains("audio-low"));
                assert!(content.contains("audio-high"));
                assert_eq!(name.trim_end_matches(".mpd").len(), 32);
                assert!(name
                    .trim_end_matches(".mpd")
                    .chars()
                    .all(|c| c.is_ascii_hexdigit()));
            }
            _ => panic!("attendu Rewritten::Manifest pour un manifest multi-représentations"),
        }
    }

    /// §36 : MPD déjà audio seul (rien à réécrire) mais mono-fichier —
    /// le contournement direct s'applique aussi : les sous-flux non
    /// cherchables du demuxer DASH sont indépendants de la vidéo.
    #[tokio::test]
    async fn audio_only_mpd_audio_seul_devient_direct() {
        let stripped: &'static str = Box::leak(
            strip_video(FIXTURE_MPD)
                .expect("MPD strippé")
                .into_boxed_str(),
        );
        let url = serve_forever(stripped).await;
        match audio_only(&url, &[], "http://127.0.0.1:8080").await {
            Some(Rewritten::Direct(direct)) => {
                assert_eq!(direct, "http://media.example/audio-ece1c5e3");
            }
            _ => panic!("attendu Rewritten::Direct"),
        }
    }

    #[test]
    fn single_audio_file_exige_une_disposition_simple() {
        // Le contournement s'applique au MPD **audio seul** (strippé).
        let stripped = strip_video(FIXTURE_MPD).expect("MPD strippé");
        assert_eq!(
            single_audio_file(&stripped),
            Some(String::from("http://media.example/audio-ece1c5e3"))
        );
        // Deux représentations audio : pas de contournement.
        assert!(single_audio_file(FIXTURE_MPD_TWO_AUDIO).is_none());
        // Deux sets (audio + vidéo) : pas de contournement non plus.
        assert!(single_audio_file(FIXTURE_MPD).is_none());
    }

    /// Un serveur qui répond 404 : repli silencieux sur l'URL d'origine.
    #[tokio::test]
    async fn audio_only_se_replie_sur_erreur_http() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("adresse");
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buffer = [0u8; 4096];
                    let _ = socket.read(&mut buffer).await;
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        let url = format!("http://{address}/manifest/x.mpd");
        assert!(audio_only(&url, &[], "http://127.0.0.1:8080")
            .await
            .is_none());
    }
}
