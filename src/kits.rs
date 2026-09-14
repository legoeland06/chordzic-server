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

/// DUPLIQUE un kit (mapping `kit.json` + échantillons) sous un NOUVEAU nom.
/// Copie RÉELLE des fichiers (le mapping référence les noms de fichiers du
/// dossier → une simple copie du JSON donnerait un kit cassé). Refuse
/// d'écraser un kit existant.
pub fn duplicate_in(root: &Path, from: &str, to: &str) -> Result<(), String> {
    let src = kit_dir_in(root, from, false)
        .ok_or_else(|| "nom de kit source invalide".to_string())?;
    if !src.is_dir() {
        return Err("kit source introuvable".into());
    }
    let dst = kit_dir_in(root, to, false)
        .ok_or_else(|| "nom de kit cible invalide".to_string())?;
    if dst.exists() {
        return Err("un kit de ce nom existe déjà".into());
    }
    std::fs::create_dir_all(&dst).map_err(|e| format!("création impossible : {e}"))?;
    for entry in std::fs::read_dir(&src).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name() else { continue };
        std::fs::copy(&p, dst.join(fname)).map_err(|e| format!("copie impossible : {e}"))?;
    }
    // Le mapping porte le nom du kit → réécrit pour la copie.
    if let Some(mut map) = load_in(root, to) {
        if let Some(o) = map.as_object_mut() {
            o.insert("name".into(), serde_json::Value::String(to.trim().to_string()));
        }
        let _ = std::fs::write(
            dst.join("kit.json"),
            serde_json::to_string_pretty(&map).unwrap_or_default(),
        );
    }
    Ok(())
}

pub fn duplicate(from: &str, to: &str) -> Result<(), String> {
    duplicate_in(Path::new(&kits_dir()), from, to)
}

// ─── RENDU AUDIO du kit (v1.1) : mixer les échantillons dans un WAV ───────

fn one() -> f32 {
    1.0
}

/// Un pad du kit, tel que sérialisé par le frontend (`kit.json`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct KitPad {
    pub note: u8,
    pub file: String,
    #[serde(default = "one")]
    pub gain: f32,
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub tune: f32,
    #[serde(default, rename = "loop")]
    pub looping: bool,
    #[serde(default)]
    pub choke: Option<String>,
    /// Sensibilité à la vélocité (0..1) — 0 = toujours à plein niveau,
    /// 1 = niveau proportionnel à la vélocité. Défaut 1.
    #[serde(default = "one", rename = "velSens")]
    pub vel_sens: f32,
    /// Départ dans l'échantillon (ms) — saute l'attaque. Défaut 0.
    #[serde(default, rename = "startMs")]
    pub start_ms: f32,
    /// Lecture inversée (reverse). Défaut false.
    #[serde(default)]
    pub reverse: bool,
}

/// Niveau de référence visé pour un échantillon décodé (crête) — les kits
/// personnels sont ramenés à ce niveau : les échantillons « à pleine échelle »
/// ne saturent plus le mix, et le FADER de piste redevient utile.
pub const KIT_PEAK: f32 = 0.6;

/// Ramène la crête d'un PCM stéréo entrelacé à `KIT_PEAK` (no-op si silence).
fn normalize_peak(pcm: &mut [f32]) {
    let mut peak = 0f32;
    for v in pcm.iter() {
        peak = peak.max(v.abs());
    }
    if peak <= 1e-6 {
        return;
    }
    let k = KIT_PEAK / peak;
    for v in pcm.iter_mut() {
        *v *= k;
    }
}

/// Inverse les trames d'un PCM stéréo entrelacé (reverse).
fn reverse_frames(pcm: &mut [f32]) {
    let frames = pcm.len() / 2;
    for i in 0..frames / 2 {
        let j = frames - 1 - i;
        pcm.swap(i * 2, j * 2);
        pcm.swap(i * 2 + 1, j * 2 + 1);
    }
}

/// Note de percussion à rendre (sous-ensemble de `render::CustomNote`).
/// ⚠️ `start_time` est en **TEMPS (beats)**, comme `render::CustomNote` —
/// la conversion en secondes se fait dans `render_kit_track` avec le tempo.
/// (L'oublier = samples joués à `tempo/60` × trop vite : « tempo doublé ».)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KitNote {
    pub start_time: f64,
    pub pitch: u8,
    pub velocity: u8,
}

/// Mapping typé d'un kit (`kit.json` → pads). `None` si le kit n'existe pas.
pub fn load_pads_in(root: &Path, name: &str) -> Option<Vec<KitPad>> {
    let v = load_in(root, name)?;
    let arr = v.get("samples")?.as_array()?.clone();
    let mut pads: Vec<KitPad> = arr
        .iter()
        .filter_map(|x| serde_json::from_value::<KitPad>(x.clone()).ok())
        .filter(|p| !p.file.is_empty())
        .collect();
    pads.sort_by_key(|p| p.note);
    pads.dedup_by_key(|p| p.note);
    Some(pads)
}

/// Décode un échantillon en PCM f32 stéréo (`sr`), avec l'accordage (tune)
/// appliqué par ré-échantillonnage (`asetrate`) — gère TOUS les formats
/// acceptés (wav/mp3/ogg/flac/m4a/aiff) via ffmpeg.
pub fn decode_sample(path: &Path, tune: f32, sr: u32) -> Result<Vec<f32>, String> {
    let ratio = 2f32.powf(tune / 12.0);
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.arg("-v").arg("error").arg("-i").arg(path);
    if (ratio - 1.0).abs() > 1e-4 {
        cmd.arg("-af")
            .arg(format!("asetrate={}*{},aresample={}", sr, ratio, sr));
    }
    cmd.arg("-f")
        .arg("f32le")
        .arg("-acodec")
        .arg("pcm_f32le")
        .arg("-ar")
        .arg(sr.to_string())
        .arg("-ac")
        .arg("2")
        .arg("-");
    let out = cmd
        .output()
        .map_err(|e| format!("ffmpeg introuvable : {e}"))?;
    if !out.status.success() || out.stdout.len() < 8 {
        return Err(format!(
            "décodage impossible : {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out
        .stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect())
}

/// Rend la piste BATTERIE d'un kit perso : mixe les échantillons aux instants
/// des notes (`notes`), avec gain/pan/velocity, accordage, boucle et CHOKES
/// (un pad d'un groupe coupe le précédent du même groupe).
///
/// Retourne un WAV stéréo 16 bits à `sr` (comme `render_wav_raw`) → il passe
/// ensuite dans la chaîne d'effets/mixage habituelle. Les pads dont
/// l'échantillon ne se décode pas sont ignorés (pas d'échec global).
pub fn render_kit_track(
    root: &Path,
    kit: &str,
    notes: &[KitNote],
    tempo: f64,
    duration_sec: f64,
    sr: u32,
) -> Result<Vec<u8>, String> {
    use hound::{SampleFormat, WavSpec, WavWriter};

    // Beats → secondes (⚠️ `start_time` est en TEMPS, pas en secondes).
    let spb = 60.0 / tempo.max(1.0);
    let notes_s: Vec<KitNote> = notes
        .iter()
        .map(|n| KitNote { start_time: n.start_time * spb, ..*n })
        .collect();
    let notes: &[KitNote] = &notes_s;

    let pads = load_pads_in(root, kit).ok_or_else(|| "kit introuvable".to_string())?;
    if pads.is_empty() {
        return Err("kit vide".into());
    }
    let frames = ((duration_sec.max(0.0)) * sr as f64).ceil().max(1.0) as usize;
    let mut buf = vec![0f32; frames * 2]; // stéréo entrelacé

    // Notes triées par instant ; index → (fin naturelle, groupe de choke).
    let mut ns: Vec<KitNote> = notes.to_vec();
    ns.sort_by(|a, b| a.start_time.partial_cmp(&b.start_time).unwrap_or(std::cmp::Ordering::Equal));

    // Cache des échantillons décodés (par note).
    let mut cache: std::collections::HashMap<u8, Vec<f32>> = std::collections::HashMap::new();

    for (i, n) in ns.iter().enumerate() {
        let Some(pad) = pads.iter().find(|p| p.note == n.pitch) else { continue };
        let Some(path) = sample_path_in(root, kit, &pad.file) else { continue };
        if !cache.contains_key(&n.pitch) {
            match decode_sample(&path, pad.tune, sr) {
                Ok(mut pcm) => {
                    // Niveau de référence (crête) : évite la saturation du mix.
                    normalize_peak(&mut pcm);
                    // REVERSE : lecture à l'envers (mêmes trames, ordre inversé).
                    if pad.reverse {
                        reverse_frames(&mut pcm);
                    }
                    cache.insert(n.pitch, pcm);
                }
                Err(_) => continue,
            }
        }
        let pcm = &cache[&n.pitch];
        if pcm.is_empty() {
            continue;
        }
        let start = (n.start_time.max(0.0) * sr as f64).round() as usize;
        if start >= frames {
            continue;
        }
        // CHOKE : le prochain pad du MÊME groupe coupe ce sample.
        let end_limit = pad.choke.as_ref().and_then(|g| {
            ns.iter()
                .skip(i + 1)
                .find(|m| {
                    pads.iter()
                        .find(|p| p.note == m.pitch)
                        .map(|p2| p2.choke.as_deref() == Some(g.as_str()))
                        .unwrap_or(false)
                })
                .map(|m| m.start_time)
        });
        let lim_frames = end_limit
            .map(|t| (t.max(0.0) * sr as f64).round() as usize)
            .unwrap_or(usize::MAX);

        // Vélocité pondérée par la SENSIBILITÉ du pad (velSens) × gain.
        let sens = pad.vel_sens.clamp(0.0, 1.0);
        let vel_frac = (n.velocity as f32 / 127.0).clamp(0.0, 1.0);
        let gain = ((1.0 - sens) + sens * vel_frac) * pad.gain.max(0.0);
        // Pan équilibré (loi constante) : gain_l/gain_r.
        let pan = pad.pan.clamp(-1.0, 1.0);
        let gl = gain * (1.0 - pan).max(0.0).sqrt();
        let gr = gain * (1.0 + pan).max(0.0).sqrt();
        let n_frames = pcm.len() / 2;
        if n_frames == 0 {
            continue;
        }
        let max_pos = frames.min(lim_frames);
        // DÉPART dans l'échantillon (ms) — saute l'attaque.
        let off = ((pad.start_ms.max(0.0) * sr as f32 / 1000.0) as usize).min(n_frames - 1);
        let total = if pad.looping {
            max_pos.saturating_sub(start)
        } else {
            (n_frames - off).min(max_pos.saturating_sub(start))
        };
        // Extinction douce sur 5 ms (anti-clic) en fin de sample tronqué.
        let fade = ((0.005 * sr as f32) as usize).max(1);
        for k in 0..total {
            let pos = start + k;
            if pos >= max_pos {
                break;
            }
            let si = if pad.looping { (off + k) % n_frames } else { off + k };
            if si >= n_frames {
                break;
            }
            let l = pcm[si * 2];
            let r = pcm[si * 2 + 1];
            let ramp = if pos + fade >= max_pos {
                (max_pos.saturating_sub(pos) as f32 / fade as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            buf[pos * 2] += l * gl * ramp;
            buf[pos * 2 + 1] += r * gr * ramp;
        }
    }

    let spec = WavSpec {
        channels: 2,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut out = Vec::new();
    {
        let mut w = WavWriter::new(std::io::Cursor::new(&mut out), spec).map_err(|e| e.to_string())?;
        for i in 0..frames {
            let l = (buf[i * 2].clamp(-1.0, 1.0) * 32767.0) as i16;
            let r = (buf[i * 2 + 1].clamp(-1.0, 1.0) * 32767.0) as i16;
            w.write_sample(l).map_err(|e| e.to_string())?;
            w.write_sample(r).map_err(|e| e.to_string())?;
        }
        let _ = w.finalize();
    }
    Ok(out)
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

    /// Mini WAV mono/44100 (carré 1 kHZ, 100 ms) — vrai fichier décodable.
    fn mini_wav_file(path: &Path) {        use hound::{SampleFormat, WavSpec, WavWriter};
        let spec = WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: SampleFormat::Int };
        let mut w = WavWriter::create(path, spec).unwrap();
        for i in 0..4410 {
            let s = if (i / 22) % 2 == 0 { 8000i16 } else { -8000i16 };
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
    }

    #[test]
    fn duplicate_copie_mapping_et_echantillons() {
        let root = tmp("dup");
        // Kit source : mapping + un échantillon (vrai fichier).
        save_in(&root, "Src", &serde_json::json!({
            "name": "Src",
            "samples": [{ "note": 36, "file": "kick.wav", "gain": 1 }]
        }))
        .unwrap();
        let dir = kit_dir_in(&root, "Src", true).unwrap();
        let bytes: &[u8] = b"RIFFfake-kick";
        std::fs::write(dir.join("kick.wav"), bytes).unwrap();
        // Duplication.
        duplicate_in(&root, "Src", "Copie").unwrap();
        // Le mapping de la copie porte son propre nom (mapping + samples copiés).
        let m = load_in(&root, "Copie").unwrap();
        assert_eq!(m["name"], "Copie");
        assert_eq!(m["samples"][0]["file"], "kick.wav");
        let copied = kit_dir_in(&root, "Copie", false).unwrap().join("kick.wav");
        assert!(copied.is_file(), "échantillon copié");
        assert_eq!(std::fs::read(&copied).unwrap(), bytes);
        // Liste : les deux kits sont présents.
        assert_eq!(list_in(&root).len(), 2);
        // Refuse d'écraser un kit existant, et une source inexistante.
        assert!(duplicate_in(&root, "Src", "Copie").is_err());
        assert!(duplicate_in(&root, "Inexistant", "Autre").is_err());
        std::fs::remove_dir_all(&root).ok();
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

    #[test]
    fn load_pads_decodes_mapping_et_defauts() {
        let root = tmp("pads");
        save_in(&root, "K", &serde_json::json!({
            "samples": [
                {"note": 36, "file": "smp_1.wav"},
                {"note": 42, "file": "smp_2.wav", "gain": 0.5, "pan": -0.5, "tune": 2, "loop": true, "choke": "hh"},
                {"note": 38, "file": ""},
            ]
        }))
        .unwrap();
        let pads = load_pads_in(&root, "K").unwrap();
        assert_eq!(pads.len(), 2, "pad sans fichier ignoré");
        assert_eq!(pads[0].note, 36);
        assert_eq!(pads[0].gain, 1.0, "gain par défaut");
        assert!(!pads[0].looping);
        assert_eq!(pads[1].note, 42);
        assert_eq!(pads[1].gain, 0.5);
        assert!(pads[1].looping);
        assert_eq!(pads[1].choke.as_deref(), Some("hh"));
        std::fs::remove_dir_all(&root).ok();
    }

    /// Rendu du kit : l'échantillon du pad apparaît bien DANS le WAV, au bon
    /// endroit ; un kick absent ne produit rien ; le choke coupe le précédent.
    #[test]
    fn render_kit_track_place_les_samples() {
        let root = tmp("render");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        let fname = "smp_kick.wav";
        mini_wav_file(&dir.join(fname));
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": fname, "gain": 1.0, "pan": 0.0}]
        }))
        .unwrap();

        // Note à 0,2 s (pad 36) + une note SANS pad (49) → seule la 1re sonne.
        let notes = [
            KitNote { start_time: 0.2, pitch: 36, velocity: 127 },
            KitNote { start_time: 0.5, pitch: 49, velocity: 127 },
        ];
        let wav = render_kit_track(&root, "K", &notes, 60.0, 1.0, 44100).unwrap();
        let mut rd = hound::WavReader::new(std::io::Cursor::new(&wav)).unwrap();
        let spec = rd.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 44100);
        let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
        assert_eq!(s.len(), 44100 * 2, "1 seconde stéréo");
        let peak = |from_s: f64, to_s: f64| {
            let a = (from_s * 44100.0) as usize * 2;
            let b = ((to_s * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert!(peak(0.0, 0.19) == 0, "silence avant la note");
        assert!(peak(0.2, 0.3) > 1000, "le sample sonne à 0,2 s");
        assert!(peak(0.5, 0.6) == 0, "pad non mappé → silence");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn render_kit_track_choke_coupe_le_precedent() {
        let root = tmp("choke");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        mini_wav_file(&dir.join("smp_open.wav"));
        mini_wav_file(&dir.join("smp_closed.wav"));
        save_in(&root, "K", &serde_json::json!({
            "samples": [
                {"note": 46, "file": "smp_open.wav", "choke": "hh"},
                {"note": 42, "file": "smp_closed.wav", "choke": "hh"},
            ]
        }))
        .unwrap();
        // Open à 0,0 s ; Closed à 0,2 s → l'open doit être COUPÉ à 0,2 s.
        let notes = [
            KitNote { start_time: 0.0, pitch: 46, velocity: 127 },
            KitNote { start_time: 0.2, pitch: 42, velocity: 127 },
        ];
        let wav = render_kit_track(&root, "K", &notes, 60.0, 1.0, 44100).unwrap();
        let mut rd = hound::WavReader::new(std::io::Cursor::new(&wav)).unwrap();
        let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
        let peak = |from_s: f64, to_s: f64| {
            let a = (from_s * 44100.0) as usize * 2;
            let b = ((to_s * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert!(peak(0.0, 0.15) > 1000, "l'ouvert sonne au début");
        // Après 0,25 s : seul le closed (100 ms) sonne, l'ouvert est coupé.
        assert!(peak(0.35, 0.5) == 0, "l'ouvert a été coupé par le fermé");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn render_kit_track_boucle_repete_le_sample() {
        let root = tmp("loop");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        mini_wav_file(&dir.join("smp_loop.wav")); // 100 ms
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": "smp_loop.wav", "loop": true}]
        }))
        .unwrap();
        let notes = [KitNote { start_time: 0.0, pitch: 36, velocity: 127 }];
        let wav = render_kit_track(&root, "K", &notes, 60.0, 0.5, 44100).unwrap();
        let mut rd = hound::WavReader::new(std::io::Cursor::new(&wav)).unwrap();
        let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
        let peak = |from_s: f64, to_s: f64| {
            let a = (from_s * 44100.0) as usize * 2;
            let b = ((to_s * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert!(peak(0.0, 0.05) > 1000, "début sonore");
        assert!(peak(0.35, 0.45) > 1000, "le sample BOUCLE encore à 0,4 s (pad loop)");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn render_kit_track_rend_aussi_les_notes_de_percus() {
        // La piste Percus du générateur joue des notes hors "batterie"
        // (bongos 60/61, cabasa 69, vibraslap 58…) : le kit doit les rendre
        // aussi (bug « assignations MIDI pas bonnes »).
        let root = tmp("percus");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        mini_wav_file(&dir.join("smp_bongo.wav"));
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 60, "file": "smp_bongo.wav"}]
        }))
        .unwrap();
        let notes = [KitNote { start_time: 0.1, pitch: 60, velocity: 100 }];
        let wav = render_kit_track(&root, "K", &notes, 60.0, 0.5, 44100).unwrap();
        let mut rd = hound::WavReader::new(std::io::Cursor::new(&wav)).unwrap();
        let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
        let peak = |from_s: f64, to_s: f64| {
            let a = (from_s * 44100.0) as usize * 2;
            let b = ((to_s * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert_eq!(peak(0.0, 0.09), 0);
        assert!(peak(0.1, 0.2) > 1000, "le pad bongo (60) sonne");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn render_kit_track_convertit_les_temps_en_secondes() {
        // 🔴 Régression « tempo doublé » : `start_time` est en TEMPS (beats),
        // pas en secondes. À 120 BPM, un temps = 0,5 s → une note au temps 2
        // doit sonner à 1,0 s (et pas à 2,0 s).
        let root = tmp("tempo");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        mini_wav_file(&dir.join("smp_k.wav")); // 100 ms
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": "smp_k.wav"}]
        }))
        .unwrap();
        let notes = [KitNote { start_time: 2.0, pitch: 36, velocity: 127 }]; // temps 2
        let wav = render_kit_track(&root, "K", &notes, 120.0, 2.0, 44100).unwrap();
        let mut rd = hound::WavReader::new(std::io::Cursor::new(&wav)).unwrap();
        let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
        let peak = |from_s: f64, to_s: f64| {
            let a = (from_s * 44100.0) as usize * 2;
            let b = ((to_s * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert!(peak(0.0, 0.9) == 0, "silence avant 1,0 s (pas de tempo doublé)");
        assert!(peak(1.0, 1.1) > 1000, "la note sonne à 1,0 s (temps 2 @ 120 BPM)");
        assert!(peak(1.5, 2.0) == 0, "rien après (sample de 100 ms)");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn reverse_frames_inverse_l_ordre_des_trames() {
        let mut pcm = vec![1.0, 1.5, 2.0, 2.5, 3.0, 3.5]; // 3 trames stéréo
        reverse_frames(&mut pcm);
        assert_eq!(pcm, vec![3.0, 3.5, 2.0, 2.5, 1.0, 1.5]);
    }

    /// WAV mono/44100 : silence 100 ms puis signal fort 100 ms (pour tester
    /// le DÉPART dans l'échantillon).
    fn rampe_wav_file(path: &Path) {
        use hound::{SampleFormat, WavSpec, WavWriter};
        let spec = WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: SampleFormat::Int };
        let mut w = WavWriter::create(path, spec).unwrap();
        for i in 0..8820 {
            let s = if i < 4410 { 0i16 } else { if (i / 22) % 2 == 0 { 9000 } else { -9000 } };
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
    }

    /// velSens = 0 → le niveau ne dépend plus de la vélocité ; velSens = 1 → si.
    #[test]
    fn render_kit_track_vel_sens_module_la_nuance() {
        let root = tmp("velsens");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        mini_wav_file(&dir.join("smp_k.wav"));
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": "smp_k.wav"}]
        }))
        .unwrap();
        let peak_of = |wav: &[u8]| {
            let mut rd = hound::WavReader::new(std::io::Cursor::new(wav)).unwrap();
            rd.samples::<i16>().map(|x| x.unwrap().unsigned_abs()).max().unwrap_or(0)
        };
        // Deux notes : vélocité 20 puis 127.
        let notes = [
            KitNote { start_time: 0.0, pitch: 36, velocity: 20 },
            KitNote { start_time: 0.4, pitch: 36, velocity: 127 },
        ];
        let wav = render_kit_track(&root, "K", &notes, 60.0, 1.0, 44100).unwrap();
        let mut rd = hound::WavReader::new(std::io::Cursor::new(&wav)).unwrap();
        let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
        let seg = |from: f64, to: f64| {
            let a = (from * 44100.0) as usize * 2;
            let b = ((to * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        // velSens par défaut (1) : la note faible est BEAUCOUP plus basse.
        let faible = seg(0.0, 0.1);
        let fort = seg(0.4, 0.5);
        assert!(fort > faible * 3, "nuance respectée ({faible} vs {fort})");
        assert!(peak_of(&wav) > 1000);

        // velSens = 0 : les deux notes au même niveau.
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": "smp_k.wav", "velSens": 0}]
        }))
        .unwrap();
        let wav2 = render_kit_track(&root, "K", &notes, 60.0, 1.0, 44100).unwrap();
        let mut rd2 = hound::WavReader::new(std::io::Cursor::new(&wav2)).unwrap();
        let s2: Vec<i16> = rd2.samples::<i16>().map(|x| x.unwrap()).collect();
        let seg2 = |from: f64, to: f64| {
            let a = (from * 44100.0) as usize * 2;
            let b = ((to * 44100.0) as usize * 2).min(s2.len());
            s2[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert_eq!(seg2(0.0, 0.1), seg2(0.4, 0.5), "velSens 0 → niveau constant");
        std::fs::remove_dir_all(&root).ok();
    }

    /// startMs : le DÉBUT de l'échantillon est sauté (ici 100 ms de silence).
    #[test]
    fn render_kit_track_start_ms_saute_l_attaque() {
        let root = tmp("startms");
        let dir = kit_dir_in(&root, "K", true).unwrap();
        rampe_wav_file(&dir.join("smp_ramp.wav"));
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": "smp_ramp.wav"}]
        }))
        .unwrap();
        let notes = [KitNote { start_time: 0.0, pitch: 36, velocity: 127 }];
        // Sans départ : les 100 premiers ms sont silencieux.
        let wav = render_kit_track(&root, "K", &notes, 60.0, 0.5, 44100).unwrap();
        let peak = |w: &[u8], from: f64, to: f64| {
            let mut rd = hound::WavReader::new(std::io::Cursor::new(w)).unwrap();
            let s: Vec<i16> = rd.samples::<i16>().map(|x| x.unwrap()).collect();
            let a = (from * 44100.0) as usize * 2;
            let b = ((to * 44100.0) as usize * 2).min(s.len());
            s[a..b].iter().map(|v| v.unsigned_abs()).max().unwrap_or(0)
        };
        assert_eq!(peak(&wav, 0.0, 0.09), 0, "début silencieux");
        assert!(peak(&wav, 0.1, 0.2) > 1000, "signal après 100 ms");
        // Avec un départ de 100 ms : le signal démarre immédiatement.
        save_in(&root, "K", &serde_json::json!({
            "samples": [{"note": 36, "file": "smp_ramp.wav", "startMs": 100}]
        }))
        .unwrap();
        let wav2 = render_kit_track(&root, "K", &notes, 60.0, 0.5, 44100).unwrap();
        assert!(peak(&wav2, 0.0, 0.05) > 1000, "l’attaque silencieuse est sautée");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn render_kit_track_refuse_kit_absent_ou_vide() {
        let root = tmp("empty");
        let notes = [KitNote { start_time: 0.0, pitch: 36, velocity: 100 }];
        assert!(render_kit_track(&root, "Inconnu", &notes, 60.0, 1.0, 44100).is_err());
        save_in(&root, "Vide", &serde_json::json!({"samples": []})).unwrap();
        assert!(render_kit_track(&root, "Vide", &notes, 60.0, 1.0, 44100).is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
