//! RDS FM : consolidation des lignes JSON de `redesa`.
//!
//! redesa (windytan) consomme le MPX brut (`--input mpx -r 171k`, s16
//! LE — exactement ce que sort rtl_fm) et émet du JSON Lines : une
//! ligne par groupe RDS décodé. Ce module en extrait les champs utiles
//! à l'interface (PI, PS, RadioText, PTY) et consolide l'état : chaque
//! groupe n'apporte qu'un fragment, l'état garde le dernier connu.

use serde::Serialize;

/// État RDS consolidé, exposé par `GET /api/fm`.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct FmRds {
    /// Code d'identification du programme (ex. « 0xD3C2 »).
    pub pi: Option<String>,
    /// Nom du programme (PS, 8 caractères max).
    pub ps: Option<String>,
    /// Texte dynamique (RadioText).
    pub radiotext: Option<String>,
    /// Type de programme (PTY, ex. « Pop music »).
    pub prog_type: Option<String>,
}

/// Applique une ligne JSON de redesa à l'état RDS.
/// Renvoie `true` si l'état a changé (le front rafraîchit alors).
pub fn apply_line(rds: &mut FmRds, line: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let mut changed = false;
    let mut keep = |field: &str, slot: &mut Option<String>| {
        if let Some(text) = value.get(field).and_then(serde_json::Value::as_str) {
            if slot.as_deref() != Some(text) {
                *slot = Some(text.to_string());
                changed = true;
            }
        }
    };
    keep("pi", &mut rds.pi);
    keep("ps", &mut rds.ps);
    keep("radiotext", &mut rds.radiotext);
    keep("prog_type", &mut rds.prog_type);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_redsea_sample_lines() {
        // Lignes tirées du README de redsea : PS puis RadioText.
        let mut rds = FmRds::default();
        assert!(apply_line(
            &mut rds,
            r#"{"pi":"0xD3C2","group":"0A","ps":"MDR JUMP","di":{"dynamic_pty":true},"is_music":true,"prog_type":"Pop music","ta":false,"tp":false}"#,
        ));
        assert_eq!(rds.pi.as_deref(), Some("0xD3C2"));
        assert_eq!(rds.ps.as_deref(), Some("MDR JUMP"));
        assert_eq!(rds.prog_type.as_deref(), Some("Pop music"));
        assert!(rds.radiotext.is_none());

        assert!(apply_line(
            &mut rds,
            r#"{"pi":"0xD3C2","group":"2A","prog_type":"Pop music","tp":false,"radiotext":"Das Leichteste der Welt von Silbermond"}"#,
        ));
        assert_eq!(
            rds.radiotext.as_deref(),
            Some("Das Leichteste der Welt von Silbermond")
        );
    }

    #[test]
    fn unchanged_line_reports_no_change() {
        let mut rds = FmRds::default();
        let line = r#"{"pi":"0xD3C2"}"#;
        assert!(apply_line(&mut rds, line));
        assert!(!apply_line(&mut rds, line), "identique : pas de changement");
    }

    #[test]
    fn garbage_and_partial_lines_are_ignored() {
        let mut rds = FmRds::default();
        assert!(!apply_line(&mut rds, "pas du JSON"));
        assert!(!apply_line(&mut rds, r#"{"group":"3A"}"#));
        assert_eq!(rds, FmRds::default());
    }
}
