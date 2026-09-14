//! kits.rs — KITS DE BATTERIE personnels (sampler maison, façon « Groove Agent »
//! mais avec TES échantillons) — demande Eric 14/09/2026.
//!
//! Un kit = un dossier `~/samples/drums/kits/<kit>/` contenant :
//!  - `kit.json` : le MAPPING (note MIDI → échantillon + gain/pan/tune/choke) ;
//!  - les fichiers audio importés (wav / mp3 / ogg / flac / m4a / aiff).
//!
//! Le backend STOCKE et SERT les fichiers ; la lecture (Web Audio) se fait
//! côté navigateur en v1 (le rendu WAV/serveur viendra ensuite). Le kit est
//! branché sur la piste drums (canal 9) comme les autres instruments de rendu.
//!
//! ⚠️ Portée v1 : les fichiers sont conservés TELS QUELS (le navigateur
//! décode nativement wav/mp3/ogg/flac/m4a/aiff). La conversion en WAV
//! n'aura lieu que si/quand le serveur devra les mixer dans un rendu.

use std::path::{Path, PathBuf};

/// Taille maximale d'un échantillon importé (25 Mo).
pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// Extensions acceptées à l'import (décodables par le navigateur).
pub const ALLOWED_EXTS: [&str; 6] = ["wav", "mp3", "ogg", "flac", "m4a", "aiff"];

/// Dossier racine des kits : `$KITS_DIR` ou `~/samples/drums/kits`.
pub fn kits_dir() -> String {
    if let Ok(d) = std::env::var("KITS_DIR") {
        if !d.is_empty() {
            return d;
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    format!("{}/samples/drums/kits", home)
}

/// Nom de kit/fichier utilisable comme nom de dossier : lettres/chiffres,
/// espace, `_`, `-` et `.` (une fois). Refuse tout le reste (traversée, etc.).
pub fn sanitize_name(name: &str) -> Option<String> {
    let n = name.trim();
    if n.is_empty() || n.len() > 48 {
        return None;
    }
    if n.contains('/') || n.contains('\\') || n.contains("..") {
        return None;
    }
    if !n
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.' | '(' | ')'))
    {
        return None;
    }
    Some(n.to_string())
}

/// Nom de fichier simple (pas de chemin) — utilisé pour l'upload.
pub fn sanitize_file(file: &str) -> Option<String> {
    let f = file.trim();
    if f.is_empty() || f.len() > 128 {
        return None;
    }
    if f.contains('/') || f.contains('\\') || f.contains("..") {
        return None;
    }
    Some(f.to_string())
}

/// Extension (minuscule) d'un nom de fichier.
pub fn ext_of(file: &str) -> String {
    Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
}

/// Content-Type audio selon l'extension.
pub fn content_type(ext: &str) -> &'static str {
    match ext.to_lowercase().as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aiff" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

/// Dossier d'un kit (créé si `create`).
pub fn kit_dir_in(root: &Path, name: &str, create: bool) -> Option<PathBuf> {
    let n = sanitize_name(name)?;
    let dir = root.join(&n);
    if create {
        std::fs::create_dir_all(&dir).ok()?;
    }
    Some(dir)
}

/// Info d'un kit (liste).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct KitInfo {
    pub name: String,
    pub samples: usize,
}

/// Liste les kits d'un dossier (triés par nom).
pub fn list_in(root: &Path) -> Vec<KitInfo> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()).map(String::from) else {
            continue;
        };
        out.push(KitInfo {
            name,
            samples: count_samples(&path),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Compte les fichiers audio d'un dossier de kit.
fn count_samples(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            let p = e.path();
            p.is_file()
                && ALLOWED_EXTS.contains(&ext_of(&p.to_string_lossy()).as_str())
        })
        .count()
}

/// Liste les kits (racine par défaut).
pub fn list() -> Vec<KitInfo> {
    list_in(Path::new(&kits_dir()))
}

/// Lit le mapping `kit.json` d'un kit. `None` si le kit n'existe pas.
pub fn load_in(root: &Path, name: &str) -> Option<serde_json::Value> {
    let dir = kit_dir_in(root, name, false)?;
    let raw = std::fs::read_to_string(dir.join("kit.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn load(name: &str) -> Option<serde_json::Value> {
    load_in(Path::new(&kits_dir()), name)
}

/// Écrit le mapping `kit.json` (objet JSON). Crée le dossier au besoin.
pub fn save_in(root: &Path, name: &str, mapping: &serde_json::Value) -> Result<(), String> {
    if !mapping.is_object() {
        return Err("mapping invalide (objet JSON attendu)".into());
    }
    let dir = kit_dir_in(root, name, true).ok_or_else(|| "nom de kit invalide".to_string())?;
    let mut v = mapping.clone();
    if let Some(o) = v.as_object_mut() {
        o.insert("name".into(), serde_json::Value::String(name.trim().to_string()));
    }
    let data = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("kit.json"), data).map_err(|e| format!("écriture impossible : {e}"))
}

pub fn save(name: &str, mapping: &serde_json::Value) -> Result<(), String> {
    save_in(Path::new(&kits_dir()), name, mapping)
}

/// Enregistre un échantillon dans un kit : nom stocké unique
/// `smp_<timestamp>_<aléa>.<ext>`. Valide extension + taille + non-vide.
pub fn save_sample_in(root: &Path, kit: &str, orig: &str, data: &[u8]) -> Result<String, String> {
    if data.is_empty() {
        return Err("fichier vide".into());
    }
    if data.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "fichier trop gros (max {} Mo)",
            MAX_UPLOAD_BYTES / 1024 / 1024
        ));
    }
    let file = sanitize_file(orig).ok_or_else(|| "nom de fichier invalide".to_string())?;
    let ext = ext_of(&file);
    if !ALLOWED_EXTS.contains(&ext.as_str()) {
        return Err(format!(
            "extension « {ext} » non supportée (acceptées : {})",
            ALLOWED_EXTS.join(", ")
        ));
    }
    let dir = kit_dir_in(root, kit, true).ok_or_else(|| "nom de kit invalide".to_string())?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let rand: u32 = std::process::id()
        .wrapping_mul(ts as u32)
        .wrapping_add(ts as u32 / 7);
    let name = format!("smp_{}_{}.{}", ts, rand % 10000, ext);
    std::fs::write(dir.join(&name), data).map_err(|e| format!("écriture impossible : {e}"))?;
    Ok(name)
}

pub fn save_sample(kit: &str, orig: &str, data: &[u8]) -> Result<String, String> {
    save_sample_in(Path::new(&kits_dir()), kit, orig, data)
}

/// Chemin sûr d'un échantillon de kit (refuse toute traversée de dossier).
pub fn sample_path_in(root: &Path, kit: &str, file: &str) -> Option<PathBuf> {
    let f = sanitize_file(file)?;
    let dir = kit_dir_in(root, kit, false)?;
    let p = dir.join(&f);
    if !p.is_file() {
        return None;
    }
    Some(p)
}

pub fn sample_path(kit: &str, file: &str) -> Option<PathBuf> {
    sample_path_in(Path::new(&kits_dir()), kit, file)
}

/// Supprime un échantillon d'un kit (nom stocké `smp_…`).
pub fn delete_sample_in(root: &Path, kit: &str, file: &str) -> Result<(), String> {
    let p = sample_path_in(root, kit, file).ok_or_else(|| "échantillon introuvable".to_string())?;
    std::fs::remove_file(p).map_err(|e| format!("suppression impossible : {e}"))
}

pub fn delete_sample(kit: &str, file: &str) -> Result<(), String> {
    delete_sample_in(Path::new(&kits_dir()), kit, file)
}

/// Supprime un kit entier (dossier + échantillons).
pub fn delete_in(root: &Path, name: &str) -> Result<(), String> {
    let dir = kit_dir_in(root, name, false).ok_or_else(|| "nom de kit invalide".to_string())?;
    if !dir.exists() {
        return Err("kit introuvable".into());
    }
    std::fs::remove_dir_all(dir).map_err(|e| format!("suppression impossible : {e}"))
}

pub fn delete(name: &str) -> Result<(), String> {
    delete_in(Path::new(&kits_dir()), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kits_test_{}_{}", tag, std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sanitize_refuse_traversee_et_noms_vides() {
        assert_eq!(sanitize_name("Mon Kit (v2)"), Some("Mon Kit (v2)".into()));
        assert_eq!(sanitize_name("../evil"), None);
        assert_eq!(sanitize_name("a/b"), None);
        assert_eq!(sanitize_name("  "), None);
        assert_eq!(sanitize_name(&"x".repeat(60)), None);
        assert_eq!(sanitize_file("kick.wav"), Some("kick.wav".into()));
        assert_eq!(sanitize_file("a/../b.wav"), None);
    }

    #[test]
    fn save_load_mapping_et_liste() {
        let root = tmp("map");
        let mapping = serde_json::json!({
            "name": "Rock",
            "samples": [{"note": 36, "file": "smp_1_2.wav", "gain": 1.0}]
        });
        save_in(&root, "Rock", &mapping).unwrap();
        let got = load_in(&root, "Rock").unwrap();
        assert_eq!(got["name"], "Rock");
        assert_eq!(got["samples"][0]["note"], 36);
        let l = list_in(&root);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "Rock");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn save_mapping_refuse_non_objet() {
        let root = tmp("badmap");
        assert!(save_in(&root, "K", &serde_json::json!([1, 2])).is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn upload_accepte_wav_mp3_flac_et_refuse_le_reste() {
        let root = tmp("up");
        for (orig, ext) in [
            ("kick.wav", "wav"),
            ("snare.mp3", "mp3"),
            ("cloche.flac", "flac"),
        ] {
            let name = save_sample_in(&root, "MonKit", orig, b"RIFF...").unwrap();
            assert!(name.starts_with("smp_"), "{name}");
            assert!(name.ends_with(&format!(".{ext}")), "{name}");
            let p = sample_path_in(&root, "MonKit", &name).unwrap();
            assert!(p.is_file());
        }
        assert!(save_sample_in(&root, "MonKit", "notes.txt", b"x").is_err());
        assert!(save_sample_in(&root, "MonKit", "vide.wav", b"").is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn taille_max_respectee() {
        let root = tmp("big");
        let big = vec![0u8; MAX_UPLOAD_BYTES + 1];
        assert!(save_sample_in(&root, "K", "gros.wav", &big).is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn delete_sample_et_kit() {
        let root = tmp("del");
        let n = save_sample_in(&root, "K", "k.wav", b"data").unwrap();
        assert_eq!(count_samples(&root.join("K")), 1);
        delete_sample_in(&root, "K", &n).unwrap();
        assert_eq!(count_samples(&root.join("K")), 0);
        assert!(delete_sample_in(&root, "K", &n).is_err());
        delete_in(&root, "K").unwrap();
        assert!(load_in(&root, "K").is_none());
        assert!(delete_in(&root, "K").is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn content_type_par_extension() {
        assert_eq!(content_type("wav"), "audio/wav");
        assert_eq!(content_type("FLAC"), "audio/flac");
        assert_eq!(content_type("xyz"), "application/octet-stream");
    }
}
