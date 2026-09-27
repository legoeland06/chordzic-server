//! Module learn — APPRENTISSAGE des règles de génération depuis un CORPUS
//! de fichiers exemples (demande Eric 27/09/2026).
//!
//! Principe (validé par Eric le 27/09 — 4 décisions) :
//!  1. le corpus vit dans `~/ChordZIC/corpus/` (dossier géré par le serveur,
//!     à côté de `grilles/` — même logique : visible, backupable, injectable) ;
//!  2. les notes MANUELLES (`id` ≠ `seed-*`) sont la VÉRITÉ TERRAIN, les notes
//!     `seed-*` sont la sortie de l'algorithme lui-même (boucle de rétroaction)
//!     → les deux taux sont calculés séparément, le terrain fait foi ;
//!  3. premier axe appris : les PATTERNS DE DRUMS/PERCUSSIONS (positions,
//!     densités, vélocités, durées) — extension ultérieure aux hauteurs/basse ;
//!  4. RÉSILIENCE : un fichier illisible est IGNORÉ et listé (jamais de
//!     panic), un corpus vide rend un profil vide, un profil corrompu retombe
//!     sur les défauts historiques.
//!
//! Le profil appris est un JSON dans `~/ChordZIC/corpus/.rules.json` (fichier
//! caché, jamais listé ni réingéré) — chargé au démarrage du serveur.
//!
//! ⚠️ PHASE 1 (ce module) : le profil est PRODUIT et STOCKÉ. Son branchement
//! dans le moteur de génération (`patterns.rs`) est la PHASE 3 — les règles en
//! dur restent donc le comportement de rendu tant que ce branchement n'existe
//! pas. Aucun risque de régression : le moteur ne lit pas encore le profil.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path as FsPath, PathBuf};
use std::time::UNIX_EPOCH;

/// Nom du fichier de règles dans le dossier corpus (caché).
pub const RULES_FILE: &str = ".rules.json";

/// Version du format de profil (à incrémenter en cas de changement de schéma).
pub const PROFILE_VERSION: u32 = 1;

/// Garde-fou : au-delà de ce seuil, un motif (note, position) est considéré
/// comme du BRUIT et écarté du profil (taux < 2 % d'une mesure).
const MIN_RATE_KEPT: f64 = 0.02;
/// Garde-fou : nombre maximal de motifs conservés par canal (les plus denses).
const MAX_HITS_PER_CHANNEL: usize = 200;

// ─────────────────────────────────────────────────────────────────────────
// CHEMINS
// ─────────────────────────────────────────────────────────────────────────

/// Dossier du corpus : `~/ChordZIC/corpus/`.
pub fn corpus_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("ChordZIC").join("corpus")
}

/// Chemin du fichier de règles apprises.
pub fn rules_path() -> PathBuf {
    corpus_dir().join(RULES_FILE)
}

fn ensure_dir() -> std::io::Result<()> {
    fs::create_dir_all(corpus_dir())
}

// ─────────────────────────────────────────────────────────────────────────
// MODÈLE DE PROFIL (sérialisable — robuste aux champs manquants)
// ─────────────────────────────────────────────────────────────────────────

/// Un motif appris : (instrument, position dans la mesure) → statistiques.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HitStat {
    /// Numéro MIDI de la percussion (« pitch »).
    pub note: u8,
    /// Position dans la mesure, EN TEMPS (noires), quantifiée à la grille
    /// (1/3 de temps en ternaire, 1/2 en binaire).
    pub pos: f64,
    /// Occurrences totales (notes `seed-*` incluses).
    pub count: u32,
    /// Occurrences de notes MANUELLES (vérité terrain).
    pub manual: u32,
    /// Occurrences de notes générées par l'algo (`id: seed-*`).
    pub auto: u32,
    /// Occupation observée : `count / mesures` (bornée à 1).
    pub rate: f64,
    /// Occupation TERRAIN : `manual / mesures_terrain` (bornée à 1, 0 si aucune).
    pub rate_manual: f64,
    /// Vélocité médiane observée.
    pub vel: u8,
    /// Durée médiane observée (en temps).
    pub dur: f64,
}

/// Modèle d'un canal percussif dans un style.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChannelModel {
    pub total_notes: u32,
    pub manual_notes: u32,
    pub auto_notes: u32,
    /// Mesures des fichiers du style pour ce canal (toutes sources).
    pub measures: u32,
    /// Mesures des fichiers où ce canal contient au moins une note manuelle.
    pub measures_terrain: u32,
    pub hits: Vec<HitStat>,
}

/// Modèle d'un couple (pattern, groove).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StyleModel {
    pub pattern: String,
    pub groove: String,
    /// Nombre de temps (noires) par mesure de la signature dominante.
    pub beats_per_measure: f64,
    /// Signatures rencontrées (diagnostic).
    pub signatures: Vec<String>,
    pub files: u32,
    pub measures: u32,
    /// Canal → modèle (clés en texte : sérialisation JSON oblige).
    pub channels: BTreeMap<String, ChannelModel>,
}

/// Fichier écarté de l'apprentissage (jamais une erreur fatale).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkippedFile {
    pub file: String,
    pub reason: String,
}

/// Profil appris à partir du corpus.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LearnedProfile {
    pub version: u32,
    pub generated_at: String,
    /// Empreinte du corpus au moment de l'apprentissage (noms+tailles+dates).
    pub corpus_hash: String,
    pub files_analyzed: u32,
    pub files_skipped: Vec<SkippedFile>,
    pub styles: BTreeMap<String, StyleModel>,
}

/// Conteneur persistant : le profil + l'état d'activation.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RulesFile {
    pub version: u32,
    /// Le profil appris est-il ACTIF ? (défaut `false` : tant qu'Eric n'a pas
    /// explicitement activé, le moteur garde ses règles historiques.)
    pub enabled: bool,
    pub profile: LearnedProfile,
}

// ─────────────────────────────────────────────────────────────────────────
// CHARGEMENT / SAUVEGARDE RÉSILIENTS
// ─────────────────────────────────────────────────────────────────────────

/// Charge le fichier de règles. JAMAIS d'erreur fatale :
/// absent → défauts ; illisible/corrompu → défauts (avec log).
pub fn load_rules() -> RulesFile {
    let path = rules_path();
    match fs::read_to_string(&path) {
        Ok(content) => match serde_json::from_str::<RulesFile>(&content) {
            Ok(mut r) => {
                if r.version == 0 {
                    r.version = PROFILE_VERSION;
                }
                r
            }
            Err(e) => {
                eprintln!("[learn] ⚠️ {} corrompu ({e}) → règles par défaut", path.display());
                RulesFile { version: PROFILE_VERSION, ..Default::default() }
            }
        },
        Err(_) => RulesFile { version: PROFILE_VERSION, ..Default::default() },
    }
}

/// Écrit le fichier de règles (création du dossier au besoin).
pub fn save_rules(rules: &RulesFile) -> Result<(), String> {
    ensure_dir().map_err(|e| format!("dossier corpus : {e}"))?;
    let path = rules_path();
    let content = serde_json::to_string_pretty(rules).map_err(|e| format!("sérialisation : {e}"))?;
    // Écriture atomique : fichier temporaire puis renommage (jamais de
    // fichier à moitié écrit si le process meurt en cours de route).
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content).map_err(|e| format!("écriture : {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("renommage : {e}"))?;
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// EXTRACTION (axe 1 : drums / percussions)
// ─────────────────────────────────────────────────────────────────────────

/// Nombre de temps (noires) par mesure d'une signature « N/D » (défaut 4.0).
fn beats_per_measure(sig: &str) -> f64 {
    let mut it = sig.split('/');
    if let (Some(n), Some(d)) = (it.next(), it.next()) {
        if let (Ok(n), Ok(d)) = (n.trim().parse::<f64>(), d.trim().parse::<f64>()) {
            if n > 0.0 && d > 0.0 {
                return n * 4.0 / d;
            }
        }
    }
    4.0
}

/// Clé d'un style : « pattern|groove » (pattern vide → « inconnu »).
pub fn style_key(pattern: &str, groove: &str) -> String {
    let p = if pattern.trim().is_empty() { "inconnu" } else { pattern.trim() };
    let g = if groove.trim().is_empty() { "ternaire" } else { groove.trim() };
    format!("{p}|{g}")
}

/// Nombre de divisions du temps selon le groove (3 = triolets, 2 = croches).
fn grid_sub(groove: &str) -> f64 {
    if groove.trim() == "binaire" {
        2.0
    } else {
        3.0
    }
}

fn median_u8(v: &[u8]) -> u8 {
    if v.is_empty() {
        return 0;
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    s[s.len() / 2]
}

fn median_f64(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    s[s.len() / 2]
}

// accumulateurs internes (non sérialisés)
#[derive(Default)]
struct HitAcc {
    count: u32,
    manual: u32,
    auto: u32,
    vels: Vec<u8>,
    durs: Vec<f64>,
}

#[derive(Default)]
struct ChanAcc {
    total: u32,
    manual: u32,
    auto: u32,
    measures_terrain: u32,
    hits: BTreeMap<(u8, i32), HitAcc>,
}

#[derive(Default)]
struct StyleAcc {
    pattern: String,
    groove: String,
    bpm_beats: f64,
    signatures: Vec<String>,
    files: u32,
    measures: u32,
    channels: BTreeMap<u8, ChanAcc>,
}

/// Résultat d'analyse d'UN document : rien en cas de succès, la raison de
/// l'écartement sinon (le document alimente directement l'accumulateur).
fn percussive_channels(doc: &serde_json::Value) -> Vec<u8> {
    let mut chans: Vec<u8> = vec![9];
    if let Some(tracks) = doc.get("tracks").and_then(|t| t.as_array()) {
        for t in tracks {
            let is_drum = t.get("drums").and_then(|v| v.as_bool()).unwrap_or(false);
            if is_drum {
                if let Some(c) = t.get("channel").and_then(|v| v.as_u64()) {
                    if c <= 15 {
                        chans.push(c as u8);
                    }
                }
            }
        }
    }
    chans.sort_unstable();
    chans.dedup();
    chans
}

/// Analyse un document déjà désérialisé. `None` si rien d'exploitable
/// (pas de notes percussives) — le fichier sera alors ÉCARTÉ avec sa raison.
fn analyze_doc(doc: &serde_json::Value, acc: &mut StyleAcc) -> Result<(), String> {
    let pattern = doc.get("pattern").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let groove = doc.get("groove").and_then(|v| v.as_str()).unwrap_or("ternaire").to_string();
    let sig = doc.get("sig").and_then(|v| v.as_str()).unwrap_or("4/4").to_string();
    let beats = beats_per_measure(&sig);
    let sub = grid_sub(&groove);

    let Some(pn) = doc.get("pianoNotes").and_then(|v| v.as_object()) else {
        return Err("aucune note (pianoNotes absent)".into());
    };

    let perc = percussive_channels(doc);

    // 1) repérer les canaux percussifs effectivement présents
    let mut present: Vec<u8> = Vec::new();
    for &c in &perc {
        if let Some(arr) = pn.get(&c.to_string()).and_then(|v| v.as_array()) {
            if !arr.is_empty() {
                present.push(c);
            }
        }
    }
    if present.is_empty() {
        return Err("aucune note de percussion".into());
    }

    // 2) borne haute de la mesure (startTime + duration) pour le dénominateur
    let mut beats_total = 0.0f64;
    for &c in &present {
        if let Some(arr) = pn.get(&c.to_string()).and_then(|v| v.as_array()) {
            for nt in arr {
                let st = nt.get("startTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let d = nt.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if st + d > beats_total {
                    beats_total = st + d;
                }
            }
        }
    }
    let measures = if beats > 0.0 {
        (beats_total / beats).ceil() as u32
    } else {
        0
    };
    if measures == 0 {
        return Err("durée nulle".into());
    }

    // 3) le style de CE document (pattern/groove déclarés)
    //    On fusionne dans l'accumulateur du style déjà en place côté appelant
    //    (même clé) : ici on remplit `acc`.
    if acc.signatures.is_empty() {
        acc.pattern = pattern.clone();
        acc.groove = groove.clone();
    }
    if !acc.signatures.contains(&sig) {
        acc.signatures.push(sig.clone());
    }
    acc.bpm_beats = beats; // dernière signature vue (le style est homogène en pratique)
    acc.files += 1;
    acc.measures += measures;

    for &c in &present {
        let arr = pn.get(&c.to_string()).and_then(|v| v.as_array()).unwrap();
        let mut manual = 0u32;
        let chan = acc.channels.entry(c).or_default();
        for nt in arr {
            let st = nt.get("startTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let note = nt.get("pitch").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
            let vel = nt.get("velocity").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
            let dur = nt.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let id = nt.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let is_auto = id.starts_with("seed-");

            // position dans la mesure, quantifiée sur la grille du groove
            let pos_in_measure = st.rem_euclid(beats);
            let idx = (pos_in_measure * sub).round() as i32;

            let h = chan.hits.entry((note, idx)).or_default();
            h.count += 1;
            h.vels.push(vel);
            h.durs.push(dur);
            if is_auto {
                h.auto += 1;
                chan.auto += 1;
            } else {
                h.manual += 1;
                chan.manual += 1;
                manual += 1;
            }
            chan.total += 1;
        }
        // mesures « terrain » : le document ne les compte que si AU MOINS une
        // note manuelle existe sur ce canal (les notes manuelles = vérité).
        if manual > 0 {
            chan.measures_terrain += measures;
        }
    }

    Ok(())
}

/// Scanne le dossier corpus et construit le profil. **Ne panique jamais** :
/// tout fichier illisible est écarté avec sa raison.
pub fn learn_from_dir(dir: &FsPath) -> LearnedProfile {
    let mut styles: BTreeMap<String, StyleAcc> = BTreeMap::new();
    let mut skipped: Vec<SkippedFile> = Vec::new();
    let mut analyzed = 0u32;
    let mut hash_parts: Vec<String> = Vec::new();

    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[learn] dossier corpus inaccessible ({}): {e}", dir.display());
            return LearnedProfile { version: PROFILE_VERSION, ..Default::default() };
        }
    };

    // Ordre déterministe (nom de fichier) pour un profil reproductible.
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().and_then(|e| e.to_str()) == Some("json")
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with('.'))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();

    for path in files {
        let file = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
            .to_string();

        // empreinte : nom + taille + mtime (indépendante du contenu lourd)
        if let Ok(md) = fs::metadata(&path) {
            let mt = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            hash_parts.push(format!("{file}:{}:{mt}", md.len()));
        }

        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                skipped.push(SkippedFile { file, reason: format!("lecture : {e}") });
                continue;
            }
        };
        let doc: serde_json::Value = match serde_json::from_str(&content) {
            Ok(v) => v,
            Err(e) => {
                skipped.push(SkippedFile { file, reason: format!("JSON invalide : {e}") });
                continue;
            }
        };
        if !doc.is_object() {
            skipped.push(SkippedFile { file, reason: "objet JSON attendu".into() });
            continue;
        }

        let pattern = doc.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
        let groove = doc.get("groove").and_then(|v| v.as_str()).unwrap_or("ternaire");
        let key = style_key(pattern, groove);
        let acc = styles.entry(key).or_default();

        match analyze_doc(&doc, acc) {
            Ok(()) => analyzed += 1,
            Err(reason) => skipped.push(SkippedFile { file, reason }),
        }
    }

    // ── conversion accumulateurs → profil sérialisable ──────────────────
    let mut out_styles: BTreeMap<String, StyleModel> = BTreeMap::new();
    for (key, a) in styles {
        let mut model = StyleModel {
            pattern: a.pattern,
            groove: a.groove,
            beats_per_measure: a.bpm_beats,
            signatures: a.signatures,
            files: a.files,
            measures: a.measures,
            channels: BTreeMap::new(),
        };
        for (c, ch) in a.channels {
            let m_all = ch.measures_terrain.max(1) as f64;
            let mut hits: Vec<HitStat> = Vec::with_capacity(ch.hits.len());
            for ((note, idx), h) in &ch.hits {
                let rate_all = (h.count as f64 / a.measures.max(1) as f64).min(1.0);
                let rate_manual = (h.manual as f64 / m_all).min(1.0);
                if rate_all < MIN_RATE_KEPT && rate_manual < MIN_RATE_KEPT {
                    continue;
                }
                hits.push(HitStat {
                    note: *note,
                    pos: *idx as f64 / grid_sub(&model.groove),
                    count: h.count,
                    manual: h.manual,
                    auto: h.auto,
                    rate: rate_all,
                    rate_manual,
                    vel: median_u8(&h.vels),
                    dur: median_f64(&h.durs),
                });
            }
            // les plus denses d'abord, puis tri par position (lisibilité)
            hits.sort_by(|x, y| {
                y.rate_manual
                    .partial_cmp(&x.rate_manual)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(y.rate.partial_cmp(&x.rate).unwrap_or(std::cmp::Ordering::Equal))
            });
            hits.truncate(MAX_HITS_PER_CHANNEL);
            hits.sort_by(|x, y| {
                x.note
                    .cmp(&y.note)
                    .then(x.pos.partial_cmp(&y.pos).unwrap_or(std::cmp::Ordering::Equal))
            });
            model.channels.insert(
                c.to_string(),
                ChannelModel {
                    total_notes: ch.total,
                    manual_notes: ch.manual,
                    auto_notes: ch.auto,
                    measures: a.measures,
                    measures_terrain: ch.measures_terrain,
                    hits,
                },
            );
        }
        out_styles.insert(key, model);
    }

    // empreinte FNV-1a 64 bits (rapide, déterministe, suffisante ici)
    let joined = hash_parts.join("|");
    let mut h: u64 = 0xcbf29ce484222325;
    for b in joined.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }

    LearnedProfile {
        version: PROFILE_VERSION,
        generated_at: crate::grilles::iso_now(),
        corpus_hash: format!("{h:016x}"),
        files_analyzed: analyzed,
        files_skipped: skipped,
        styles: out_styles,
    }
}

/// Apprend depuis le dossier corpus par défaut et renvoie le profil.
pub fn learn() -> LearnedProfile {
    learn_from_dir(&corpus_dir())
}

/// Liste les fichiers du corpus (métadonnées légères, valides ou non).
pub fn list_corpus() -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(corpus_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let file = match entry.file_name().to_str() {
                Some(f) if !f.starts_with('.') => f.to_string(),
                _ => continue,
            };
            let md = entry.metadata().ok();
            let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
            let date = md
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            // lecture légère du document pour les métadonnées
            let doc: Option<serde_json::Value> = fs::read_to_string(&path)
                .ok()
                .and_then(|c| serde_json::from_str(&c).ok());
            let (valid, pattern, groove, tempo, sig, measures, perc_channels) = match &doc {
                Some(d) if d.is_object() => {
                    let p = d.get("pattern").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let g = d.get("groove").and_then(|v| v.as_str()).unwrap_or("ternaire").to_string();
                    let t = d.get("tempo").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
                    let s = d.get("sig").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let mut perc: Vec<u8> = percussive_channels(d);
                    perc.retain(|c| {
                        d.get("pianoNotes")
                            .and_then(|v| v.as_object())
                            .and_then(|o| o.get(&c.to_string()))
                            .and_then(|v| v.as_array())
                            .map(|a| !a.is_empty())
                            .unwrap_or(false)
                    });
                    let mut m = 0u32;
                    if let Some(o) = d.get("pianoNotes").and_then(|v| v.as_object()) {
                        let beats = beats_per_measure(&s);
                        let mut bt = 0.0f64;
                        for (_, arr) in o {
                            if let Some(arr) = arr.as_array() {
                                for nt in arr {
                                    let st = nt.get("startTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                    let du = nt.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                    if st + du > bt {
                                        bt = st + du;
                                    }
                                }
                            }
                        }
                        if beats > 0.0 {
                            m = (bt / beats).ceil() as u32;
                        }
                    }
                    (true, p, g, t, s, m, perc)
                }
                _ => (false, String::new(), String::new(), 0, String::new(), 0, Vec::new()),
            };
            out.push(serde_json::json!({
                "file": file,
                "size": size,
                "date": date,
                "valid": valid,
                "pattern": pattern,
                "groove": groove,
                "tempo": tempo,
                "sig": sig,
                "measures": measures,
                "percussiveChannels": perc_channels,
            }));
        }
    }
    out.sort_by(|a, b| b["date"].as_i64().unwrap_or(0).cmp(&a["date"].as_i64().unwrap_or(0)));
    out
}

/// Sécurise un nom de fichier du corpus (même logique que grilles/presets).
pub fn secure_name(name: &str) -> Option<String> {
    crate::util::secure_path_name_or(name, "exemple")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("chordzic_learn_test_{}_{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn doc(pattern: &str, groove: &str, notes: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "pattern": pattern,
            "groove": groove,
            "sig": "4/4",
            "tempo": 120,
            "tracks": [
                {"channel": 9, "drums": false},
                {"channel": 1, "drums": true, "label": "Percus"}
            ],
            "pianoNotes": notes,
        })
    }

    #[test]
    fn beats_per_measure_signatures() {
        assert_eq!(beats_per_measure("4/4"), 4.0);
        assert_eq!(beats_per_measure("3/4"), 3.0);
        assert_eq!(beats_per_measure("6/8"), 3.0);
        assert_eq!(beats_per_measure("garbage"), 4.0);
    }

    #[test]
    fn style_key_normalise() {
        assert_eq!(style_key("reggae", "binaire"), "reggae|binaire");
        assert_eq!(style_key("", ""), "inconnu|ternaire");
    }

    #[test]
    fn repertoire_inexistant_ne_panique_pas() {
        let p = std::env::temp_dir().join("chordzic_learn_absent_xyz");
        let prof = learn_from_dir(&p);
        assert_eq!(prof.files_analyzed, 0);
        assert!(prof.styles.is_empty());
    }

    #[test]
    fn fichier_corrompu_est_ecarte_sans_panic() {
        let dir = tmp_dir("corrupt");
        fs::write(dir.join("bad.json"), b"{ ceci n'est pas du json ").unwrap();
        fs::write(dir.join("ok.json"), serde_json::to_string(&doc("reggae", "ternaire", serde_json::json!({}))).unwrap()).unwrap();
        let prof = learn_from_dir(&dir);
        assert_eq!(prof.files_analyzed, 0, "aucune note perceptible");
        assert!(prof.files_skipped.iter().any(|s| s.file == "bad.json"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn doc_sans_notes_est_ecarte() {
        let dir = tmp_dir("nonotes");
        fs::write(
            dir.join("empty.json"),
            serde_json::to_string(&doc("reggae", "binaire", serde_json::json!({}))).unwrap(),
        )
        .unwrap();
        let prof = learn_from_dir(&dir);
        assert_eq!(prof.files_analyzed, 0);
        assert!(prof.files_skipped.iter().any(|s| s.reason.contains("percussion")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_positions_et_manuel_vs_auto() {
        let dir = tmp_dir("extract");
        // 2 mesures de drums : kick t1 (auto) + charley t2 (manuel)
        let notes = serde_json::json!({
            "9": [
                {"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 60, "id": "seed-9-0"},
                {"pitch": 36, "startTime": 4.0, "duration": 0.5, "velocity": 60, "id": "seed-9-1"},
                {"pitch": 42, "startTime": 2.0, "duration": 0.25, "velocity": 50, "id": "n-abc"},
                {"pitch": 42, "startTime": 6.0, "duration": 0.25, "velocity": 50, "id": "n-def"}
            ]
        });
        fs::write(
            dir.join("g.json"),
            serde_json::to_string(&doc("reggae", "binaire", notes)).unwrap(),
        )
        .unwrap();
        let prof = learn_from_dir(&dir);
        assert_eq!(prof.files_analyzed, 1);
        let st = prof.styles.get("reggae|binaire").expect("style présent");
        assert_eq!(st.files, 1);
        assert_eq!(st.measures, 2);
        let ch = st.channels.get("9").expect("canal 9");
        assert_eq!(ch.total_notes, 4);
        assert_eq!(ch.auto_notes, 2);
        assert_eq!(ch.manual_notes, 2);
        assert_eq!(ch.measures_terrain, 2, "notes manuelles présentes → mesures terrain");
        // kick à la position 0 : auto → rate_manual nul
        let kick = ch.hits.iter().find(|h| h.note == 36).unwrap();
        assert_eq!(kick.pos, 0.0);
        assert_eq!(kick.rate_manual, 0.0);
        assert!((kick.rate - 1.0).abs() < 1e-9);
        // charley au temps 2 (pos 2.0 en binaire) : manuel → rate_manual = 1.0
        let hh = ch.hits.iter().find(|h| h.note == 42).unwrap();
        assert_eq!(hh.pos, 2.0);
        assert!((hh.rate_manual - 1.0).abs() < 1e-9);
        assert_eq!(hh.manual, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn percussions_canal_1_drums_est_inclus() {
        let dir = tmp_dir("percus");
        let notes = serde_json::json!({
            "1": [{"pitch": 56, "startTime": 1.0, "duration": 0.25, "velocity": 80, "id": "n-1"}],
            "9": [{"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 60, "id": "n-2"}]
        });
        fs::write(dir.join("p.json"), serde_json::to_string(&doc("reggae", "ternaire", notes)).unwrap()).unwrap();
        let prof = learn_from_dir(&dir);
        let st = prof.styles.get("reggae|ternaire").unwrap();
        assert!(st.channels.contains_key("1"), "canal Percus inclus via drums:true");
        assert!(st.channels.contains_key("9"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fichier_cache_ignore_et_hash_stable() {
        let dir = tmp_dir("hidden");
        fs::write(dir.join(RULES_FILE), "{}").unwrap();
        // un doc valide pour avoir un profil non vide et une empreinte
        fs::write(
            dir.join("a.json"),
            serde_json::to_string(&doc("reggae", "binaire", serde_json::json!({
                "9": [{"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 60, "id": "n-1"}]
            }))).unwrap(),
        )
        .unwrap();
        let p1 = learn_from_dir(&dir);
        let p2 = learn_from_dir(&dir);
        assert_eq!(p1.corpus_hash, p2.corpus_hash, "empreinte déterministe");
        assert_eq!(p1.files_analyzed, 1, "le fichier .rules.json est ignoré");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rules_file_round_trip_et_corruption() {
        // round-trip sérialisation
        let mut r = RulesFile { version: PROFILE_VERSION, enabled: true, ..Default::default() };
        r.profile.files_analyzed = 7;
        let s = serde_json::to_string(&r).unwrap();
        let back: RulesFile = serde_json::from_str(&s).unwrap();
        assert!(back.enabled);
        assert_eq!(back.profile.files_analyzed, 7);

        // un JSON corrompu ne doit jamais lever : on obtient les défauts
        let bad: RulesFile = serde_json::from_str("{\"enabled\": ").unwrap_or_default();
        assert!(!bad.enabled);
        assert_eq!(bad.profile.files_analyzed, 0);

        // un objet partiel complète par défaut (champs manquants tolérés)
        let partial: RulesFile = serde_json::from_str("{\"enabled\": true}").unwrap();
        assert!(partial.enabled);
        assert_eq!(partial.version, 0, "champ absent → défaut (0) avant normalisation");
    }

    #[test]
    fn taux_bornes_a_un() {
        // des doublons de la même note à la même position ne dépassent pas 1.0
        let dir = tmp_dir("clamp");
        let notes = serde_json::json!({
            "9": [
                {"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 60, "id": "n-1"},
                {"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 60, "id": "n-2"}
            ]
        });
        fs::write(dir.join("c.json"), serde_json::to_string(&doc("rock", "ternaire", notes)).unwrap()).unwrap();
        let prof = learn_from_dir(&dir);
        let st = prof.styles.get("rock|ternaire").unwrap();
        for h in &st.channels["9"].hits {
            assert!(h.rate <= 1.0, "rate borné à 1");
            assert!(h.rate_manual <= 1.0);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
