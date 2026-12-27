//! Scan de bande FM : `rtl_power` (paquet rtl-sdr) produit un CSV de
//! puissance par bin sur toute la bande ; les pics au-dessus du
//! plancher de bruit deviennent des stations cliquables dans la vue.
//!
//! rtl_power balaie la bande par sauts de ~2,8 MHz (limite du
//! RTL2832U) : chaque ligne du CSV couvre sa propre plage avec son
//! propre gain — la détection de pics est donc faite par ligne, le
//! plancher de bruit étant local à chaque saut.

use serde::{Deserialize, Serialize};

/// Station détectée par le scan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FmScanHit {
    /// Fréquence du pic, arrondie à la grille de 100 kHz.
    pub freq_mhz: f64,
    /// Puissance du pic (dBm, échelle rtl_power).
    pub power_db: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FmScanPhase {
    #[default]
    Idle,
    Running,
    Done,
    Cancelled,
}

/// État du scan (ou du dernier scan réalisé) — pas persisté : un scan
/// FM prend une dizaine de secondes, les presets font office de
/// favoris durables (contrairement au scan DAB+, long).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FmScanStatus {
    pub phase: FmScanPhase,
    pub hits: Vec<FmScanHit>,
    pub error: Option<String>,
}

impl Default for FmScanStatus {
    fn default() -> Self {
        Self {
            phase: FmScanPhase::Idle,
            hits: Vec::new(),
            error: None,
        }
    }
}

/// Parse une ligne CSV de rtl_power :
/// `date, time, Hz low, Hz high, Hz step, samples, dbm, dbm, …`
/// Renvoie (fréquence de départ, pas, puissances).
pub fn parse_power_csv(line: &str) -> Option<(f64, f64, Vec<f32>)> {
    let fields: Vec<&str> = line.split(',').map(str::trim).collect();
    if fields.len() < 7 {
        return None;
    }
    let start_hz: f64 = fields[2].parse().ok()?;
    let step_hz: f64 = fields[4].parse().ok()?;
    if start_hz <= 0.0 || step_hz <= 0.0 {
        return None;
    }
    let mut powers = Vec::with_capacity(fields.len() - 6);
    for field in &fields[6..] {
        powers.push(field.parse::<f32>().unwrap_or(f32::NAN));
    }
    Some((start_hz, step_hz, powers))
}

/// Détecte les stations d'une ligne de puissances : pics au-dessus du
/// plancher de bruit (médiane) avec une marge en dB, groupés en pics
/// contigus, arrondis à la grille de 100 kHz.
pub fn detect_stations(
    powers: &[f32],
    start_hz: f64,
    step_hz: f64,
    margin_db: f32,
) -> Vec<FmScanHit> {
    let clean: Vec<f32> = powers.iter().copied().filter(|p| p.is_finite()).collect();
    if clean.is_empty() {
        return Vec::new();
    }
    // Médiane comme plancher : robuste aux stations puissantes qui
    // tireraient une moyenne vers le haut.
    let mut sorted = clean.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let floor = sorted[sorted.len() / 2];
    let threshold = floor + margin_db;

    let mut hits = Vec::new();
    let mut index = 0;
    while index < powers.len() {
        if !powers[index].is_finite() || powers[index] < threshold {
            index += 1;
            continue;
        }
        // Groupe de bins contigus au-dessus du seuil : un seul pic.
        let mut peak_index = index;
        let mut peak_power = powers[index];
        let mut next = index + 1;
        while next < powers.len() && powers[next].is_finite() && powers[next] >= threshold {
            if powers[next] > peak_power {
                peak_power = powers[next];
                peak_index = next;
            }
            next += 1;
        }
        let freq_hz = start_hz + peak_index as f64 * step_hz;
        // Grille de 100 kHz : les stations FM européennes y vivent.
        let freq_mhz = ((freq_hz / 100_000.0).round() * 100_000.0) / 1e6;
        hits.push(FmScanHit {
            freq_mhz,
            power_db: peak_power,
        });
        index = next;
    }
    hits
}

/// Parse la sortie complète de rtl_power et détecte les stations
/// (ligne par ligne : plancher de bruit local à chaque saut).
pub fn scan_output_to_stations(output: &str, margin_db: f32) -> Vec<FmScanHit> {
    let mut hits = Vec::new();
    for line in output.lines() {
        if let Some((start_hz, step_hz, powers)) = parse_power_csv(line) {
            hits.extend(detect_stations(&powers, start_hz, step_hz, margin_db));
        }
    }
    hits.sort_by(|a, b| {
        a.freq_mhz
            .partial_cmp(&b.freq_mhz)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    // Doublons sur la grille 100 kHz (bordures de sauts) : garde le plus fort.
    let mut deduped: Vec<FmScanHit> = Vec::new();
    for hit in hits {
        match deduped.last_mut() {
            Some(last) if (last.freq_mhz - hit.freq_mhz).abs() < 1e-6 => {
                if hit.power_db > last.power_db {
                    *last = hit;
                }
            }
            _ => deduped.push(hit),
        }
    }
    deduped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une ligne CSV réaliste de rtl_power (un saut de bande).
    fn csv_line(start_mhz: f64, step_hz: f64, powers: &[f32]) -> String {
        let stop_hz = start_mhz * 1e6 + step_hz * (powers.len() - 1) as f64;
        let values: Vec<String> = powers.iter().map(|p| format!("{p:.1}")).collect();
        format!(
            "2026-12-27, 12:00:00, {}, {}, {}, 896, {}",
            (start_mhz * 1e6) as u64,
            stop_hz as u64,
            step_hz as u64,
            values.join(", ")
        )
    }

    #[test]
    fn parses_rtl_power_csv_line() {
        let line = csv_line(87.5, 100_000.0, &[-32.5, -30.0, -12.0, -31.2, -33.0]);
        let (start, step, powers) = parse_power_csv(&line).expect("ligne valide");
        assert_eq!(start, 87_500_000.0);
        assert_eq!(step, 100_000.0);
        assert_eq!(powers.len(), 5);
        assert_eq!(powers[2], -12.0);
    }

    #[test]
    fn rejects_non_csv_lines() {
        assert!(parse_power_csv("No supported devices found").is_none());
        assert!(parse_power_csv("2026-12-27, 12:00:00").is_none());
    }

    #[test]
    fn detects_strong_peak_on_noise_floor() {
        // Plancher à ~-32 dBm, un pic fort à 90.0 MHz, un petit pic
        // (sous la marge) ignoré.
        let mut powers = vec![-32.0f32; 40];
        powers[25] = -10.0;
        let line = csv_line(87.5, 100_000.0, &powers);
        let (start, step, powers) = parse_power_csv(&line).unwrap();
        let hits = detect_stations(&powers, start, step, 12.0);
        assert_eq!(hits.len(), 1, "seul le pic fort doit sortir");
        assert_eq!(hits[0].freq_mhz, 90.0);
        assert_eq!(hits[0].power_db, -10.0);
    }

    #[test]
    fn groups_contiguous_bins_into_one_station() {
        // Un signal fort déborde sur les bins voisins : une seule
        // station au pic, pas trois.
        let mut powers = vec![-35.0f32; 30];
        powers[10] = -20.0;
        powers[11] = -8.0;
        powers[12] = -18.0;
        let line = csv_line(95.0, 100_000.0, &powers);
        let (start, step, powers) = parse_power_csv(&line).unwrap();
        let hits = detect_stations(&powers, start, step, 12.0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].freq_mhz, 96.1);
    }

    #[test]
    fn full_output_merges_hops_and_sorts() {
        // Deux sauts de rtl_power avec chacun un pic : stations triées
        // par fréquence, doublon de bordure fondu.
        let mut hop1 = vec![-31.0f32; 28]; // 87.5 → 90.2
        hop1[10] = -9.0; // pic à 88.5
        let mut hop2 = vec![-30.0f32; 28]; // 90.3 → 93.0
        hop2[0] = -9.0; // 90.3 (bordure)
        hop2[14] = -11.0; // pic à 91.7
        let output = format!(
            "{}\n{}\n",
            csv_line(87.5, 100_000.0, &hop1),
            csv_line(90.3, 100_000.0, &hop2)
        );
        let hits = scan_output_to_stations(&output, 12.0);
        assert_eq!(hits.len(), 3, "88.5, 90.3 et 91.7 attendues");
        assert_eq!(hits[0].freq_mhz, 88.5);
        assert_eq!(hits[1].freq_mhz, 90.3);
        assert_eq!(hits[2].freq_mhz, 91.7);
    }
}
