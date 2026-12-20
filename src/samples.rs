//! Inventaire des samples drums (~/samples/drums/).
//!
//! Depuis v2.6.1, la LECTURE des boucles se fait UNIQUEMENT en mode Navig
//! (côté navigateur, Web Audio) — le backend ne fait que :
//!  - lister les samples disponibles (GET /samples-list)
//!  - servir les fichiers (GET /sample-file)
//! La convention de nommage est stricte : `<nom>_<tempo>.wav` (ex. snap5_160.wav).

use std::collections::HashMap;
use std::path::Path;

/// Dossier des samples drums : `$SAMPLES_DIR` ou `~/samples/drums/`.
pub fn drum_dir() -> String {
    if let Ok(d) = std::env::var("SAMPLES_DIR") {
        if !d.is_empty() {
            return d;
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    format!("{}/samples/drums", home)
}

/// Liste les samples disponibles groupés par tempo :
/// `{ "160": ["snap5", "snap6"], ... }` — clés = nom sans `_<tempo>.wav`.
/// Appelé par GET /samples-list (le frontend reconstruit le nom complet
/// `<clé>_<tempo>.wav` pour GET /sample-file).
pub fn get_available() -> serde_json::Value {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let dir_str = drum_dir();
    let dir = Path::new(&dir_str);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("wav") {
                continue;
            }
            let Some(fname) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            // <nom>_<tempo> — le suffixe après le dernier '_' doit être un BPM
            let Some(us) = fname.rfind('_') else { continue };
            let Ok(bpm) = fname[us + 1..].parse::<f64>() else { continue };
            if !bpm.is_finite() || bpm <= 0.0 { continue; }
            // Normalise à 2 décimales : « 160 » reste « 160 », « 172.65 » reste « 172.65 ».
            let bpm = (bpm * 100.0).round() / 100.0;
            map.entry(bpm.to_string()).or_default().push(fname[..us].to_string());
        }
    }

    let mut tempos: Vec<String> = map.keys().cloned().collect();
    tempos.sort_by(|a, b| {
        let fa = a.parse::<f64>().unwrap_or(0.0);
        let fb = b.parse::<f64>().unwrap_or(0.0);
        fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out = serde_json::Map::new();
    for t in tempos {
        let mut names = map.remove(&t).unwrap_or_default();
        names.sort();
        out.insert(
            t,
            serde_json::Value::Array(
                names
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }
    serde_json::Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drum_dir_respecte_sammples_dir_ou_home() {
        std::env::set_var("SAMPLES_DIR", "/tmp/samples-test");
        assert_eq!(drum_dir(), "/tmp/samples-test");
        std::env::remove_var("SAMPLES_DIR");
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        assert_eq!(drum_dir(), format!("{home}/samples/drums"));
    }

    #[test]
    fn get_available_groupe_par_tempo_et_trie() {
        let dir = std::env::temp_dir().join(format!("samples_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["snap5_160.wav", "snap6_160.wav", "kick_90.wav", "snap7_172.65.wav", "ignore.txt", "sans_tempo.wav"] {
            std::fs::write(dir.join(f), b"data").unwrap();
        }
        std::env::set_var("SAMPLES_DIR", &dir);
        let v = get_available();
        // Trié par tempo, puis par nom ; seuls les <nom>_<bpm>.wav comptent
        assert_eq!(v["90"][0], "kick");
        assert_eq!(v["160"][0], "snap5");
        assert_eq!(v["160"][1], "snap6");
        assert_eq!(v["172.65"][0], "snap7");
        assert!(v.get("120").is_none());
        std::env::remove_var("SAMPLES_DIR");
        std::fs::remove_dir_all(&dir).ok();
    }
}
