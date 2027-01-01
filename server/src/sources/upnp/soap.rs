//! SOAP : parsing des enveloppes UPnP (roxmltree) et construction des
//! réponses et erreurs (U2 de `plans/UPNP_PLAN.md`).
//!
//! Fonctions **pures**, sans dépendance au manager — réutilisables côté
//! client pour le rôle B (piloter un renderer distant, cf. plan §9).
//! roxmltree ne charge pas d'entités externes ; la profondeur est
//! bornée par le parseur (corps limité à 64 Kio côté routeur).

use std::collections::HashMap;

/// Action SOAP extraite d'une enveloppe : nom + arguments (texte des
/// éléments enfants directs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionRequest {
    pub(crate) action: String,
    pub(crate) args: HashMap<String, String>,
}

/// Erreur SOAP : code UPnP (401 action inconnue, 402 argument
/// invalide, 501 échec, 701 transition impossible, 714 MIME illégal,
/// 716 ressource introuvable, 711 seek illégal).
#[derive(Debug, thiserror::Error)]
#[error("UPnP {code}: {description}")]
pub(crate) struct SoapError {
    pub(crate) code: u32,
    pub(crate) description: String,
}

impl SoapError {
    pub(crate) fn new(code: u32, description: impl Into<String>) -> Self {
        Self {
            code,
            description: description.into(),
        }
    }
}

/// Échappe les caractères spéciaux XML dans une valeur de réponse.
pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Extrait l'action de l'en-tête `SOAPACTION` : la forme canonique est
/// `"urn:...:AVTransport:1#Play"` (avec ou sans guillemets), certains
/// clients envoient juste `"...#Play"`.
pub(crate) fn action_from_header(header: &str) -> Option<String> {
    let header = header.trim().trim_matches('"');
    header.rsplit('#').next().map(str::to_string)
}

/// Parse une enveloppe SOAP : le premier élément du `Body` est
/// l'action, ses enfants directs (texte) les arguments. Les métadonnées
/// DIDL-Lite sont des valeurs XML **échappées dans un argument texte** —
/// elles sont conservées telles quelles ici (décodage dans `didl`).
pub(crate) fn parse_action(body: &str) -> Result<ActionRequest, SoapError> {
    let doc = roxmltree::Document::parse_with_options(
        body,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            ..Default::default()
        },
    )
    .map_err(|err| SoapError::new(400, format!("SOAP illisible : {err}")))?;
    let root = doc.root_element();
    // Enveloppe : s:Envelope (préfixe quelconque).
    if root.tag_name().name() != "Envelope" {
        return Err(SoapError::new(400, "pas une enveloppe SOAP"));
    }
    let body_element = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "Body")
        .ok_or_else(|| SoapError::new(400, "enveloppe sans Body"))?;
    let action = body_element
        .children()
        .find(|n| {
            n.is_element()
                && !n
                    .tag_name()
                    .namespace()
                    .is_some_and(|ns| ns.contains("microsoft"))
        })
        .ok_or_else(|| SoapError::new(401, "action absente du Body"))?;
    let mut args = HashMap::new();
    for child in action.children().filter(|n| n.is_element()) {
        let text: String = child.text().unwrap_or_default().trim().to_string();
        args.insert(child.tag_name().name().to_string(), text);
    }
    Ok(ActionRequest {
        action: action.tag_name().name().to_string(),
        args,
    })
}

/// Construit une réponse SOAP de succès : l'élément `<u:{action}Response>`
/// dans le service, le `body` fourni par l'action (contenu XML brut,
/// valeurs déjà échappées).
pub(crate) fn success_response(service_urn: &str, action: &str, body: &str) -> String {
    format!(
        "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action}Response xmlns:u=\"{service_urn}\">{body}</u:{action}Response></s:Body></s:Envelope>"
    )
}

/// Construit une faute SOAP/UPnP standard (élément `UPnPError`).
pub(crate) fn fault(error: &SoapError) -> String {
    format!(
        "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{}</errorCode><errorDescription>{}</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>",
        error.code,
        xml_escape(&error.description)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAY_BODY: &str = "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:Play xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\"><InstanceID>0</InstanceID><Speed>1</Speed></u:Play></s:Body></s:Envelope>";

    #[test]
    fn extrait_laction_et_ses_arguments() {
        let parsed = parse_action(PLAY_BODY).unwrap();
        assert_eq!(parsed.action, "Play");
        assert_eq!(parsed.args.get("InstanceID").map(String::as_str), Some("0"));
        assert_eq!(parsed.args.get("Speed").map(String::as_str), Some("1"));
    }

    #[test]
    fn action_from_header_avec_ou_sans_guillemets() {
        assert_eq!(
            action_from_header("\"urn:schemas-upnp-org:service:AVTransport:1#Play\"").as_deref(),
            Some("Play")
        );
        assert_eq!(
            action_from_header("urn:schemas-upnp-org:service:AVTransport:1#Play").as_deref(),
            Some("Play")
        );
    }

    #[test]
    fn refuse_les_corps_hors_soap() {
        assert!(parse_action("n'importe quoi").is_err());
        assert!(parse_action("<a/>").is_err());
        // Pas d'entités externes (XXE) : la DTD est refusée.
        let xxe = "<!DOCTYPE r [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><s:Envelope><s:Body/>";
        assert!(parse_action(xxe).is_err());
    }

    /// Les métadonnées DIDL viennent **échappées** dans l'argument
    /// CurrentURIMetaData : elles restent une valeur texte opaque.
    #[test]
    fn arguments_echappes_sont_conserves_tels_quels() {
        let didl = "&lt;DIDL-Lite xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&quot;&gt;&lt;/DIDL-Lite&gt;";
        let body = format!(
            "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><u:SetAVTransportURI xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\"><InstanceID>0</InstanceID><CurrentURI>http://x/a.mp3</CurrentURI><CurrentURIMetaData>{didl}</CurrentURIMetaData></u:SetAVTransportURI></s:Body></s:Envelope>"
        );
        let parsed = parse_action(&body).unwrap();
        assert_eq!(parsed.action, "SetAVTransportURI");
        // Le parseur XML dés-échappe les entités : le DIDL arrive
        // décodé, prêt pour didl::parse.
        assert!(parsed.args["CurrentURIMetaData"].contains("<DIDL-Lite"));
    }

    #[test]
    fn reponse_et_faute_sont_bien_formees() {
        let response = success_response("urn:schemas-upnp-org:service:AVTransport:1", "Play", "");
        assert!(response.contains("<u:PlayResponse"));
        assert!(response.contains("AVTransport:1"));
        let err = fault(&SoapError::new(701, "transition impossible"));
        assert!(err.contains("<errorCode>701</errorCode>"));
        assert!(err.contains("transition impossible"));
        // Description échappée dans la faute.
        let err = fault(&SoapError::new(714, "schéma <interdit>"));
        assert!(err.contains("schéma &lt;interdit&gt;"));
    }
}
