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
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;

/// Nom du fichier de règles dans le dossier corpus (caché).
pub const RULES_FILE: &str = ".rules.json";

/// Version du format de profil (à incrémenter en cas de changement de schéma).
pub const PROFILE_VERSION: u32 = 2;

/// Garde-fou : au-delà de ce seuil, un motif (note, position) est considéré
/// comme du BRUIT et écarté du profil (taux < 2 % d'une mesure).
const MIN_RATE_KEPT: f64 = 0.02;
/// Garde-fou : nombre maximal de motifs conservés par canal (les plus denses).
const MAX_HITS_PER_CHANNEL: usize = 200;

// ── SEUILS DE CONFIANCE (05/10/2026) ────────────────────────────────────
// Un modèle appris ne remplace le moteur que s'il est ÉTAYÉ par assez de
// données ET montre une figure DOMINANTE. Appris le 05/10 : sans ces gardes,
// activer le corpus (12 morceaux, sections fragmentées, instrumentation
// hétérogène) produisait un résultat inécoutable — sections de 1-2 mesures
// remplaçant le groove par un mur de coups (taux 100 %), et pistes mélodiques
// aux degrés quasi aléatoires (taux 3-7 %) et au registre effondré.
/// Mesures minimales d'une SECTION pour qu'elle prime sur le modèle global.
const MIN_SECTION_MEASURES: u32 = 12;
/// Mesures « terrain » minimales pour qu'un canal mélodique soit remplacé.
const MIN_MELODIC_MEASURES: u32 = 32;
/// Taux EFFECTIF minimal du motif dominant pour juger une piste mélodique
/// « cohérente » (sous ce seuil = pas de figure nette → on garde le moteur).
const MIN_MELODIC_RATE: f64 = 0.25;

// ── INFLUENCE (règle Eric 05/10/2026) ───────────────────────────────────
// Le profil ne REMPLACE plus le moteur : il le PONDÈRE (influence).
// L'influence grandit avec la quantité de données : plus on fournit de
// morceaux, plus la pondération du moteur diminue (le profil prend le pas).
/// Influence MAXIMALE (0..1) atteinte quand le corpus est « plein ».
const INFLUENCE_MAX: f64 = 0.85;
/// Mesures du (pattern|groove) à partir desquelles l'influence est MAXIMALE.
const INFLUENCE_FULL_MEASURES: f64 = 6000.0;
/// Influence d'un style/section selon ses mesures observées (mode AUTOMATIQUE).
fn auto_influence(measures: u32, full: f64) -> f64 {
    let x = (measures as f64 / full.max(1.0)).clamp(0.0, 1.0);
    // Racine carrée : l'influence monte vite au début puis sature doucement.
    x.sqrt() * INFLUENCE_MAX
}

// ─────────────────────────────────────────────────────────────────────────
// CHEMINS
// ─────────────────────────────────────────────────────────────────────────

/// Dossier du corpus : `~/ChordZIC/corpus/`.
///
/// Depuis le 18/10/2026, le corpus est ORGANISÉ PAR STYLE : un sous-dossier
/// par pattern (`reggae/`, `jazz/`, `salsa/`…) — l'apprentissage d'un style
/// ne puise QUE dans son dossier. Les fichiers restés à la racine sont
/// traités comme des exemples « legacy » (leur pattern déclaré fait foi).
pub fn corpus_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("ChordZIC").join("corpus")
}

/// Sous-dossier du corpus pour UN style (`corpus/<style>/`), nom sécurisé.
pub fn style_dir(style: &str) -> PathBuf {
    let s = crate::util::sanitize_name_or(style, "inconnu");
    corpus_dir().join(s)
}

/// Retrouve un fichier du corpus par NOM, à la racine ou dans un sous-dossier.
/// Renvoie (style, chemin).
pub fn find_corpus_file(name: &str) -> Option<(String, PathBuf)> {
    let safe = secure_name(name)?;
    let file = format!("{safe}.json");
    let root = corpus_dir();
    let legacy = root.join(&file);
    if legacy.exists() {
        let style = fs::read_to_string(&legacy).ok()
            .and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok())
            .and_then(|d| d.get("pattern").and_then(|v| v.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| "inconnu".to_string());
        return Some((style, legacy));
    }
    if let Ok(entries) = fs::read_dir(&root) {
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            let p = d.join(&file);
            if p.exists() {
                let style = d.file_name().and_then(|n| n.to_str()).unwrap_or("inconnu").to_string();
                return Some((style, p));
            }
        }
    }
    None
}

/// Liste récursive des fichiers `.json` du corpus, avec le STYLE imposé par
/// le sous-dossier (None = fichier à la racine = style lu dans le document).
fn collect_corpus_files(dir: &FsPath, forced: Option<String>, out: &mut Vec<(PathBuf, Option<String>)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            if !name.starts_with('.') {
                collect_corpus_files(&p, Some(name), out);
            }
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue; // .rules.json, fichiers temporaires
        }
        out.push((p, forced.clone()));
    }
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
    /// CANAL MÉLODIQUE (basse, lead, nappes, accent, piano) : le modèle est
    /// exprimé en DEGRÉS relatifs à l'accord (`degrees`), transposables —
    /// `hits` reste vide. Ajouté le 27/09/2026.
    pub melodic: bool,
    pub degrees: Vec<DegreeStat>,
}

/// Un motif MÉLODIQUE appris : (degré relatif à l'accord, position) → stats.
/// `degree` = hauteur − fondamentale de l'accord (demi-tons) : rejouable sur
/// n'importe quel accord, le registre relatif étant préservé.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DegreeStat {
    pub degree: i16,
    /// Position dans la mesure, EN TEMPS, quantifiée sur la grille du groove.
    pub pos: f64,
    pub count: u32,
    pub manual: u32,
    pub auto: u32,
    pub rate: f64,
    pub rate_manual: f64,
    pub vel: u8,
    pub dur: f64,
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
    /// MODÈLES PAR SECTION (demande Eric 05/10/2026) : un modèle par balise
    /// (`Intro`, `Couplet`, `Refrain`…) — les balises portent la DYNAMIQUE
    /// (une intro ne se joue pas comme un refrain). Le moteur s'en sert quand
    /// la mesure en cours tombe dans une section, sinon il retombe sur
    /// `channels` (modèle global).
    pub sections: BTreeMap<String, SectionModel>,
}

/// Modèle appris d'un TYPE de section (toutes les occurrences d'une balise
/// `Intro` du corpus confondues).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SectionModel {
    pub name: String,
    /// Mesures cumulées de cette section dans le corpus.
    pub measures: u32,
    /// Fichiers contenant au moins une occurrence de la section.
    pub files: u32,
    /// Canal → modèle (mêmes conventions que `StyleModel.channels`).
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
    /// PONDÉRATION des notes MANUELLES (vérité terrain) — en pourcents.
    /// `<= 100` = aucune pondération (le moteur suit la distribution observée
    /// globale). `300` = une note manuelle pèse comme trois notes auto.
    pub manual_weight: u32,
    /// INFLUENCE MANUELLE du profil sur le moteur, en pourcents (0..=100).
    /// `None` = AUTOMATIQUE : influence graduée selon la taille du corpus
    /// (`influence_full_measures`). Règle Eric 05/10/2026.
    pub influence: Option<u32>,
    /// Seuil de SATURATION (mesures du style) de l'influence automatique :
    /// au-delà, l'influence atteint son maximum.
    #[serde(default = "default_influence_full")]
    pub influence_full_measures: u32,
    pub profile: LearnedProfile,
}

/// Seuil de saturation par défaut de l'influence automatique (mesures).
fn default_influence_full() -> u32 {
    6000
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
    /// Canaux MÉLODIQUES : (degré relatif à l'accord, position) → stats.
    degrees: BTreeMap<(i16, i32), HitAcc>,
}

/// Accumulateur d'un TYPE de section (`Intro`, `Couplet`…) : mesures cumulées,
/// fichiers, et canaux (mêmes stats que le modèle global).
#[derive(Default)]
struct SectionAcc {
    measures: u32,
    files: u32,
    channels: BTreeMap<u8, ChanAcc>,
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
    /// Modèles par balise de section (`Intro` → stats) — cf. `StyleModel`.
    sections: BTreeMap<String, SectionAcc>,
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

    // 1) canaux EFFECTIVEMENT présents (non vides) — percussifs ET mélodiques
    //    (basse, lead, nappes, accent, piano : appris par DEGRÉS).
    let mut present: Vec<(u8, &Vec<serde_json::Value>)> = Vec::new();
    for (k, v) in pn {
        if let (Ok(c), Some(arr)) = (k.parse::<u8>(), v.as_array()) {
            if !arr.is_empty() {
                present.push((c, arr));
            }
        }
    }
    if present.is_empty() {
        return Err("aucune note".into());
    }

    // Harmonie + PLAGES DE SECTIONS (balises `<Intro>`…) du fichier : les
    // balises portent la DYNAMIQUE (une intro ne se joue pas comme un
    // refrain) → un modèle par section est appris EN PLUS du modèle global.
    let (chords, spans) = doc
        .get("input")
        .and_then(|v| v.as_str())
        .map(crate::chordtheory::parse_grille_sections)
        .unwrap_or_default();

    // TONALITÉ de la partie observée (règle Eric 05/10/2026) : les degrés
    // mélodiques sont exprimés RELATIFS À LA TONALITÉ de la partie, pas au seul
    // accord local — les notes manuelles font foi, transposées en degrés de la
    // tonalité. `None` = pas d'harmonie → pas d'apprentissage mélodique.
    let file_tonic = grille_tonic_ref(&chords);

    // 2) borne haute (startTime + duration) pour le dénominateur (mesures)
    let mut beats_total = 0.0f64;
    for (_, arr) in &present {
        for nt in arr.iter() {
            let st = nt.get("startTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let d = nt.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if st + d > beats_total {
                beats_total = st + d;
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

    // ── CANAUX (modèle GLOBAL) ────────────────────────────────────────
    for (c, arr) in &present {
        let is_perc = perc.contains(c);
        // Piste MÉLODIQUE sans harmonie : rien à apprendre (on ne devine pas).
        if !is_perc && chords.is_empty() {
            continue;
        }
        let chan = acc.channels.entry(*c).or_default();
        let manual = accumulate_notes(chan, arr, file_tonic.unwrap_or(48), is_perc, beats, sub, None);
        // mesures « terrain » : le document ne les compte que si AU MOINS une
        // note manuelle existe sur ce canal (les notes manuelles = vérité).
        if manual > 0 {
            chan.measures_terrain += measures;
        }
    }

    // ── CANAUX PAR SECTION (balises `Intro`, `Couplet`…) ───────────────
    if !spans.is_empty() {
        let mut seen: BTreeMap<String, ()> = BTreeMap::new();
        for span in &spans {
            if span.end <= span.start + 1e-9 {
                continue; // section vide (balise sans contenu)
            }
            let sec_measures = ((span.end - span.start) / beats).ceil() as u32;
            if sec_measures == 0 {
                continue;
            }
            let sd = acc.sections.entry(span.name.clone()).or_default();
            sd.measures += sec_measures;
            seen.insert(span.name.clone(), ());
            // Tonalité DE LA SECTION (partie observée) — repli sur celle du
            // fichier si la section porte trop peu d'accords.
            let sec_chords: Vec<crate::chordtheory::GrilleChord> = chords
                .iter()
                .filter(|c| c.start + 1e-9 >= span.start && c.start < span.end - 1e-9)
                .cloned()
                .collect();
            let sec_tonic = grille_tonic_ref(&sec_chords).or(file_tonic).unwrap_or(48);
            for (c, arr) in &present {
                let is_perc = perc.contains(c);
                if !is_perc && chords.is_empty() {
                    continue;
                }
                let chan = sd.channels.entry(*c).or_default();
                let manual = accumulate_notes(
                    chan, arr, sec_tonic, is_perc, beats, sub, Some((span.start, span.end)),
                );
                if manual > 0 {
                    chan.measures_terrain += sec_measures;
                }
            }
        }
        // nombre de FICHIERS portant la section (diagnostic)
        for name in seen.keys() {
            if let Some(sd) = acc.sections.get_mut(name) {
                sd.files += 1;
            }
        }
    }

    Ok(())
}

/// Ajoute UNE note à un accumulateur de canal (percussion à hauteur absolue,
/// ou piste mélodique en degrés relatifs). Sans effet si mélodique sans degré.
fn accumulate_note(
    chan: &mut ChanAcc,
    is_perc: bool,
    note: u8,
    idx: i32,
    vel: u8,
    dur: f64,
    is_auto: bool,
    deg: Option<i16>,
) {
    if !is_perc && deg.is_none() {
        return;
    }
    {
        let h = if is_perc {
            chan.hits.entry((note, idx)).or_default()
        } else {
            chan.degrees.entry((deg.unwrap(), idx)).or_default()
        };
        h.count += 1;
        h.vels.push(vel);
        h.durs.push(dur);
        if is_auto {
            h.auto += 1;
        } else {
            h.manual += 1;
        }
    }
    if is_auto {
        chan.auto += 1;
    } else {
        chan.manual += 1;
    }
    chan.total += 1;
}

/// Accumule TOUTES les notes d'un tableau dans un accumulateur de canal ;
/// `span` restreint à une plage (section) si fourni. `tonic_ref` = fondamentale
/// de référence de la TONALITÉ de la partie (`48 + pc`) : les pistes mélodiques
/// sont apprises en DEGRÉS RELATIFS À LA TONALITÉ (transposables). Renvoie le
/// nombre de notes MANUELLES comptées (vérité terrain).
#[allow(clippy::too_many_arguments)]
fn accumulate_notes(
    chan: &mut ChanAcc,
    arr: &[serde_json::Value],
    tonic_ref: i32,
    is_perc: bool,
    beats: f64,
    sub: f64,
    span: Option<(f64, f64)>,
) -> u32 {
    let mut manual = 0u32;
    for nt in arr {
        let st = nt.get("startTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if let Some((a, b)) = span {
            if st < a - 1e-9 || st >= b - 1e-9 {
                continue;
            }
        }
        let note = nt.get("pitch").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
        let vel = nt.get("velocity").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
        let dur = nt.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let id = nt.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let is_auto = id.starts_with("seed-");

        // position dans la mesure, quantifiée sur la grille du groove
        let pos_in_measure = st.rem_euclid(beats);
        let idx = (pos_in_measure * sub).round() as i32;

        // mélodique : DEGRÉ relatif à la TONALITÉ de la partie (transposable)
        let deg = if is_perc { None } else { Some(note as i16 - tonic_ref as i16) };
        accumulate_note(chan, is_perc, note, idx, vel, dur, is_auto, deg);
        if !is_auto {
            manual += 1;
        }
    }
    manual
}

/// Fondamentale de référence (`48 + pc`, octave 3) de la TONALITÉ d'une liste
/// d'accords, via la détection de tonalité du moteur (walking).
fn grille_tonic_ref(chords: &[crate::chordtheory::GrilleChord]) -> Option<i32> {
    if chords.is_empty() {
        return None;
    }
    let arrays: Vec<Vec<u8>> = chords.iter().map(|c| c.notes.clone()).collect();
    crate::walking::detect_key_tonality(&arrays).map(|(tonic, _)| 48 + tonic as i32)
}

/// Convertit un accumulateur de canal en `ChannelModel` sérialisable.
/// `measures` = dénominateur des taux (mesures globales du style, ou mesures
/// cumulées de la section pour un modèle de section).
fn finalize_channel(ch: &ChanAcc, measures: u32, groove: &str) -> ChannelModel {
    let m_all = ch.measures_terrain.max(1) as f64;
    let sub = grid_sub(groove);
    let mut hits: Vec<HitStat> = Vec::with_capacity(ch.hits.len());
    for ((note, idx), h) in &ch.hits {
        let rate_all = (h.count as f64 / measures.max(1) as f64).min(1.0);
        let rate_manual = (h.manual as f64 / m_all).min(1.0);
        if rate_all < MIN_RATE_KEPT && rate_manual < MIN_RATE_KEPT {
            continue;
        }
        hits.push(HitStat {
            note: *note,
            pos: *idx as f64 / sub,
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
    // ── DEGRÉS MÉLODIQUES ───────────────────────────────────────────
    let mut degrees: Vec<DegreeStat> = Vec::with_capacity(ch.degrees.len());
    for ((deg, idx), h) in &ch.degrees {
        let rate_all = (h.count as f64 / measures.max(1) as f64).min(1.0);
        let rate_manual = (h.manual as f64 / m_all).min(1.0);
        if rate_all < MIN_RATE_KEPT && rate_manual < MIN_RATE_KEPT {
            continue;
        }
        degrees.push(DegreeStat {
            degree: *deg,
            pos: *idx as f64 / sub,
            count: h.count,
            manual: h.manual,
            auto: h.auto,
            rate: rate_all,
            rate_manual,
            vel: median_u8(&h.vels),
            dur: median_f64(&h.durs),
        });
    }
    degrees.sort_by(|x, y| {
        y.rate_manual
            .partial_cmp(&x.rate_manual)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(y.rate.partial_cmp(&x.rate).unwrap_or(std::cmp::Ordering::Equal))
    });
    degrees.truncate(MAX_HITS_PER_CHANNEL);
    degrees.sort_by(|x, y| {
        x.degree
            .cmp(&y.degree)
            .then(x.pos.partial_cmp(&y.pos).unwrap_or(std::cmp::Ordering::Equal))
    });
    let melodic = !degrees.is_empty();
    ChannelModel {
        total_notes: ch.total,
        manual_notes: ch.manual,
        auto_notes: ch.auto,
        measures,
        measures_terrain: ch.measures_terrain,
        hits,
        melodic,
        degrees,
    }
}

/// Scanne le dossier corpus et construit le profil. **Ne panique jamais** :
/// tout fichier illisible est écarté avec sa raison.
pub fn learn_from_dir(dir: &FsPath) -> LearnedProfile {
    let mut styles: BTreeMap<String, StyleAcc> = BTreeMap::new();
    let mut skipped: Vec<SkippedFile> = Vec::new();
    let mut analyzed = 0u32;
    let mut hash_parts: Vec<String> = Vec::new();

    if !dir.exists() {
        eprintln!("[learn] dossier corpus absent ({})", dir.display());
        return LearnedProfile { version: PROFILE_VERSION, ..Default::default() };
    }

    // Ordre déterministe (nom de fichier) pour un profil reproductible.
    // RACINE + sous-dossiers par style : `corpus/<style>/*.json`. Le dossier
    // IMPOSE le pattern (isolation stricte de l'apprentissage par style).
    let mut files: Vec<(PathBuf, Option<String>)> = Vec::new();
    collect_corpus_files(dir, None, &mut files);

    for (path, forced_style) in files {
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
        if let Some(ref st) = forced_style {
            hash_parts.push(format!("[{st}]"));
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

        let pattern = forced_style
            .as_deref()
            .unwrap_or_else(|| doc.get("pattern").and_then(|v| v.as_str()).unwrap_or(""));
        let groove = doc.get("groove").and_then(|v| v.as_str()).unwrap_or("ternaire");
        let key = style_key(pattern, groove);
        let acc = styles.entry(key).or_default();

        match analyze_doc(&doc, acc) {
            Ok(()) => analyzed += 1,
            Err(reason) => skipped.push(SkippedFile { file, reason }),
        }
        // Le SOUS-DOSSIER fait foi : même si le document déclare un autre
        // pattern, l'exemple reste rattaché au style de son dossier.
        if let Some(ref st) = forced_style {
            acc.pattern = st.clone();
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
            sections: BTreeMap::new(),
        };
        for (c, ch) in a.channels {
            model.channels.insert(c.to_string(), finalize_channel(&ch, a.measures, &model.groove));
        }
        // ── MODÈLES PAR SECTION (balises `<Intro>`, `<Couplet>`…) ──────
        for (name, sd) in a.sections {
            let mut sm = SectionModel {
                name: name.clone(),
                measures: sd.measures,
                files: sd.files,
                channels: BTreeMap::new(),
            };
            for (c, ch) in sd.channels {
                sm.channels
                    .insert(c.to_string(), finalize_channel(&ch, sd.measures, &model.groove));
            }
            model.sections.insert(name, sm);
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

/// PROFILS DE SECTION dérivés du CORPUS — pattern → type de section
/// (INTRO, VERSE, CHORUS…) → gains de densité par instrument.
///
/// Les gains sont calculés **par rapport à la section Couplet/Verse** du
/// même style (ou au modèle global du style si elle manque) : 1.0 = densité
/// de référence, < 1.0 = partie allégée. Ils sont réinstallés au démarrage
/// et à chaque `/learn`, afin que la couche de base SUIVE le corpus au lieu
/// de constantes figées.
pub fn compute_section_profiles(
    profile: &LearnedProfile,
) -> BTreeMap<String, BTreeMap<String, crate::render::SectionProfile>> {
    use crate::render::{section_kind_of, SectionKind, SectionProfile};
    let rates = |channels: &BTreeMap<String, ChannelModel>, measures: u32| -> [f64; 10] {
        let den = measures.max(1) as f64;
        let mut r = [0.0; 10];
        for (c, m) in channels {
            if let Ok(ch) = c.parse::<usize>() {
                if ch < 10 {
                    r[ch] = m.total_notes as f64 / den;
                }
            }
        }
        r
    };
    let gain = |rate: f64, reference: f64| -> f64 {
        if reference <= 0.01 { 1.0 } else { (rate / reference).clamp(0.0, 1.0) }
    };
    let avg = |a: SectionProfile, b: SectionProfile| SectionProfile {
        lead: (a.lead + b.lead) / 2.0,
        accent: (a.accent + b.accent) / 2.0,
        percus: (a.percus + b.percus) / 2.0,
        bass_ghost: (a.bass_ghost + b.bass_ghost) / 2.0,
        drum_orn: (a.drum_orn + b.drum_orn) / 2.0,
        nappes: (a.nappes + b.nappes) / 2.0,
    };
    let mut out: BTreeMap<String, BTreeMap<String, SectionProfile>> = BTreeMap::new();
    for style in profile.styles.values() {
        let overall = rates(&style.channels, style.measures);
        let reference = style
            .sections
            .iter()
            .find(|(n, _)| section_kind_of(n) == SectionKind::Verse)
            .map(|(_, sec)| rates(&sec.channels, sec.measures))
            .unwrap_or(overall);
        let entry = out.entry(style.pattern.clone()).or_default();
        for (name, sec) in &style.sections {
            let kind = section_kind_of(name);
            if kind == SectionKind::Unknown {
                continue;
            }
            let r = rates(&sec.channels, sec.measures);
            let p = SectionProfile {
                lead: gain(r[0], reference[0]),
                accent: gain(r[4], reference[4]),
                percus: gain(r[1], reference[1]),
                bass_ghost: gain(r[2], reference[2]),
                drum_orn: gain(r[9], reference[9]),
                nappes: gain(r[3], reference[3]),
            };
            match entry.get_mut(kind.key()) {
                Some(e) => *e = avg(*e, p),
                None => {
                    entry.insert(kind.key().to_string(), p);
                }
            }
        }
    }
    out
}

/// Apprend depuis le dossier corpus par défaut et renvoie le profil.
pub fn learn() -> LearnedProfile {
    learn_from_dir(&corpus_dir())
}

/// Liste les fichiers du corpus (métadonnées légères, valides ou non).
///
/// Parcourt la RACINE et chaque sous-dossier de style. Chaque entrée porte
/// `style` (le sous-dossier impose le style) et `path` (relatif au corpus).
pub fn list_corpus() -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let root = corpus_dir();
    let mut files: Vec<(PathBuf, Option<String>)> = Vec::new();
    collect_corpus_files(&root, None, &mut files);

    for (path, forced_style) in files {
        let file = match path.file_name().and_then(|n| n.to_str()) {
            Some(f) if !f.starts_with('.') => f.to_string(),
            _ => continue,
        };
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let md = fs::metadata(&path).ok();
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
        let (valid, pattern_doc, groove, tempo, sig, measures, perc_channels) = match &doc {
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
        let style = forced_style.unwrap_or_else(|| pattern_doc.clone());
        out.push(serde_json::json!({
            "file": file,
            "path": rel,
            "style": style,
            "size": size,
            "date": date,
            "valid": valid,
            "pattern": pattern_doc,
            "groove": groove,
            "tempo": tempo,
            "sig": sig,
            "measures": measures,
            "percussiveChannels": perc_channels,
        }));
    }
    out.sort_by(|a, b| b["date"].as_i64().unwrap_or(0).cmp(&a["date"].as_i64().unwrap_or(0)));
    out
}

/// Sécurise un nom de fichier du corpus (même logique que grilles/presets).
pub fn secure_name(name: &str) -> Option<String> {
    crate::util::secure_path_name_or(name, "exemple")
}

// ─────────────────────────────────────────────────────────────────────────
// PHASE 2 — RÉFÉRENCE DU MOTEUR + RAPPORT DIFFÉRENTIEL
// ─────────────────────────────────────────────────────────────────────────

/// Nom français d'une percussion GM (les courantes ; numéro brut en repli).
pub fn gm_drum_name(note: u8) -> String {
    let name = match note {
        35 => "Grosse caisse 0",
        36 => "Grosse caisse",
        37 => "Rimshot",
        38 => "Caisse claire",
        39 => "Clap",
        40 => "Caisse claire élec.",
        41 => "Tom grave",
        42 => "Charley fermé",
        43 => "Tom haut",
        44 => "Charley pédale",
        45 => "Tom bas",
        46 => "Charley ouvert",
        47 => "Tom médium grave",
        48 => "Tom médium aigu",
        49 => "Crash",
        50 => "Tom aigu",
        51 => "Ride",
        52 => "China",
        53 => "Cloche ride",
        54 => "Tambourin",
        55 => "Splash",
        56 => "Cowbell",
        57 => "Crash 2",
        58 => "Vibraslap",
        59 => "Ride 2",
        60 => "Bongo aigu",
        61 => "Bongo grave",
        62 => "Conga aigu (muet)",
        63 => "Conga aigu",
        64 => "Conga grave",
        65 => "Timbale aiguë",
        66 => "Timbale grave",
        67 => "Agogo aigu",
        68 => "Agogo grave",
        69 => "Cabasa",
        70 => "Maracas",
        71 => "Sifflet court",
        72 => "Sifflet long",
        73 => "Guiro court",
        74 => "Guiro long",
        75 => "Claves",
        76 => "Wood block aigu",
        77 => "Wood block grave",
        78 => "Cuica muet",
        79 => "Cuica ouvert",
        80 => "Triangle muet",
        81 => "Triangle ouvert",
        _ => return format!("Perc. {note}"),
    };
    name.to_string()
}

/// Position lisible (temps 1-indexés) : « T3 » (temps 3), « T2 +1/3 »
/// (3e triolet du temps 2), « T2 +1/2 » (contretemps, groove binaire).
fn pos_label(pos: f64, groove: &str) -> String {
    let beat = pos.floor();
    let frac = pos - beat;
    let t = beat as i64 + 1;
    if frac.abs() < 1e-6 {
        return format!("T{t}");
    }
    if groove == "binaire" {
        if (frac - 0.5).abs() < 1e-6 {
            return format!("T{t} +1/2");
        }
    } else {
        let s3 = (frac * 3.0).round();
        if s3 == 1.0 {
            return format!("T{t} +1/3");
        }
        if s3 == 2.0 {
            return format!("T{t} +2/3");
        }
    }
    format!("T{t}+{frac:.2}")
}

/// RÉFÉRENCE DU MOTEUR : taux d'occurrence par (canal, note, position en
/// subdivisions) pour un style, moyenné sur `seeds` seeds × `measures`
/// mesures (96 mesures = 12 cycles de phrase : fills/breaths inclus).
///
/// Vide si le style n'a pas de générateur de motif (rock/pop/bossa sont joués
/// autrement). Canal 9 = batterie (reggae/jazz/salsa), canal 1 = percussions.
pub fn reference_hits(
    pattern: &str,
    groove: &str,
    measures: u32,
    seeds: u64,
) -> BTreeMap<(u8, u8, i32), f64> {
    let binaire = groove == "binaire";
    if pattern != "reggae" && pattern != "jazz" && pattern != "salsa" {
        return BTreeMap::new();
    }
    let vars = crate::reggae::ReggaeVars::default();
    let svars = crate::salsa::SalsaVars::default();
    let mut counts: BTreeMap<(u8, u8, i32), u32> = BTreeMap::new();
    for s in 0..seeds.max(1) {
        let seed = (s + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let host_seed = crate::render::mix64(seed);
        for m in 0..measures.max(1) {
            if pattern == "salsa" {
                for (pt, pp, _v, _d) in crate::salsa::salsa_drums(seed, m, &svars) {
                    *counts.entry((9, pp, pt as i32)).or_insert(0) += 1;
                }
                for (pt, pp, _v, _d) in crate::salsa::salsa_percus(seed, m, &svars) {
                    *counts.entry((1, pp, pt as i32)).or_insert(0) += 1;
                }
                continue;
            }
            let drums = if pattern == "jazz" {
                crate::patterns::jazz_hits(seed, host_seed, m, binaire)
            } else {
                crate::patterns::reggae_hits(seed, host_seed, m, binaire, &vars)
            };
            for (pt, pp, _v, _d) in drums {
                *counts.entry((9, pp, pt as i32)).or_insert(0) += 1;
            }
            for (pt, pp, _v, _d) in crate::patterns::percus_hits(seed, host_seed, m, binaire, &vars) {
                *counts.entry((1, pp, pt as i32)).or_insert(0) += 1;
            }
        }
    }
    let denom = (measures.max(1) as u64 * seeds.max(1)) as f64;
    counts
        .into_iter()
        .map(|(k, c)| (k, (c as f64 / denom).min(1.0)))
        .collect()
}

/// Seuil de conformité d'un motif (écart de taux toléré).
const DIFF_TOLERANCE: f64 = 0.10;

/// Motifs d'un modèle de canal en JSON (percussions : note+position ;
/// mélodique : degré+position) — utilisé pour les SECTIONS (sans référence
/// moteur). Le taux « appris » suit la même règle que le rapport global.
fn channel_motifs_json(cm: &ChannelModel, groove: &str) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    if cm.melodic {
        for d in &cm.degrees {
            let learned = if cm.measures_terrain > 0 { d.rate_manual } else { d.rate };
            out.push(serde_json::json!({
                "degree": d.degree,
                "name": degree_label(d.degree),
                "pos": d.pos,
                "posLabel": pos_label(d.pos, groove),
                "learned": (learned * 100.0).round() / 100.0,
                "vel": d.vel,
                "manual": d.manual,
                "auto": d.auto,
            }));
        }
    } else {
        for h in &cm.hits {
            let learned = if cm.measures_terrain > 0 { h.rate_manual } else { h.rate };
            out.push(serde_json::json!({
                "note": h.note,
                "name": gm_drum_name(h.note),
                "pos": h.pos,
                "posLabel": pos_label(h.pos, groove),
                "learned": (learned * 100.0).round() / 100.0,
                "vel": h.vel,
                "manual": h.manual,
                "auto": h.auto,
            }));
        }
    }
    out
}

/// RAPPORT DIFFÉRENTIEL : compare le profil appris à ce que le moteur génère
/// aujourd'hui (référence en dur) et renvoie {JSON structuré, texte lisible}.
pub fn build_report(profile: &LearnedProfile) -> serde_json::Value {
    let mut text = String::new();
    text.push_str(&format!(
        "Rapport d'apprentissage — {} fichier(s) analysé(s), {} écarté(s)\n",
        profile.files_analyzed,
        profile.files_skipped.len()
    ));
    text.push_str(&format!("Empreinte du corpus : {}\n", profile.corpus_hash));
    for s in &profile.files_skipped {
        text.push_str(&format!("  · écarté : {} ({})\n", s.file, s.reason));
    }

    let mut styles_json: Vec<serde_json::Value> = Vec::new();

    for (key, st) in &profile.styles {
        text.push_str(&format!(
            "\n═══ {key} — {} fichier(s), {} mesure(s) ═══\n",
            st.files, st.measures
        ));
        let ref_hits = reference_hits(&st.pattern, &st.groove, 96, 8);
        let has_ref = !ref_hits.is_empty();
        if !has_ref {
            text.push_str("  (aucune référence moteur pour ce style)\n");
        }
        let mut chans_json: Vec<serde_json::Value> = Vec::new();

        for (c, m) in &st.channels {
            let cnum: u8 = c.parse().unwrap_or(255);
            let label = if cnum == 9 {
                "Batterie"
            } else if m.melodic {
                "Mélodique"
            } else {
                "Percussions"
            };
            text.push_str(&format!(
                "  • canal {c} ({label}) — {} notes ({} manuelles / {} auto), {} mesure(s) terrain\n",
                m.total_notes, m.manual_notes, m.auto_notes, m.measures_terrain
            ));

            // ── CANAL MÉLODIQUE : degrés relatifs à l'accord (pas de
            //    référence moteur en dur : le rapport les liste seuls).
            if m.melodic {
                let mut motifs: Vec<serde_json::Value> = Vec::new();
                let mut lines: Vec<(f64, String)> = Vec::new();
                for d in &m.degrees {
                    let learned = if m.measures_terrain > 0 { d.rate_manual } else { d.rate };
                    let name = degree_label(d.degree);
                    let pl = pos_label(d.pos, &st.groove);
                    motifs.push(serde_json::json!({
                        "degree": d.degree,
                        "name": name,
                        "pos": d.pos,
                        "posLabel": pl,
                        "learned": (learned * 100.0).round() / 100.0,
                        "ref": serde_json::Value::Null,
                        "delta": serde_json::Value::Null,
                        "verdict": "sans reference",
                        "vel": d.vel,
                        "manual": d.manual,
                        "auto": d.auto,
                    }));
                    lines.push((
                        learned,
                        format!("      {:<24} {:<9} corpus {:>3.0}%\n", name, pl, learned * 100.0),
                    ));
                }
                lines.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                for (_, l) in lines {
                    text.push_str(&l);
                }
                chans_json.push(serde_json::json!({
                    "channel": c,
                    "label": label,
                    "melodic": true,
                    "motifs": motifs,
                    "missing": [],
                    "conformity": serde_json::Value::Null,
                }));
                continue;
            }

            // référence indexée par (note, subdivision) pour CE canal
            let mut ref_by_key: BTreeMap<(u8, i32), f64> = BTreeMap::new();
            for ((rc, rn, ri), r) in &ref_hits {
                if *rc == cnum {
                    ref_by_key.insert((*rn, *ri), *r);
                }
            }

            let sub = grid_sub(&st.groove);
            let mut motifs: Vec<serde_json::Value> = Vec::new();
            let mut ok_count = 0usize;
            let mut cmp_count = 0usize;
            let mut seen_ref: std::collections::BTreeSet<(u8, i32)> = std::collections::BTreeSet::new();

            for h in &m.hits {
                let learned = if m.measures_terrain > 0 { h.rate_manual } else { h.rate };
                let idx = (h.pos * sub).round() as i32;
                let r = ref_by_key.get(&(h.note, idx)).copied();
                if r.is_some() {
                    seen_ref.insert((h.note, idx));
                }
                let (delta, verdict) = match r {
                    Some(rv) => {
                        let d = learned - rv;
                        cmp_count += 1;
                        let v = if d.abs() <= DIFF_TOLERANCE {
                            ok_count += 1;
                            "conforme"
                        } else if d > 0.0 {
                            "corpus + dense"
                        } else {
                            "corpus - dense"
                        };
                        (Some(d), v.to_string())
                    }
                    None => (
                        None,
                        if has_ref { "hors reference".to_string() } else { "sans reference".to_string() },
                    ),
                };
                motifs.push(serde_json::json!({
                    "note": h.note,
                    "name": gm_drum_name(h.note),
                    "pos": h.pos,
                    "posLabel": pos_label(h.pos, &st.groove),
                    "learned": (learned * 100.0).round() / 100.0,
                    "ref": r.map(|v| (v * 100.0).round() / 100.0),
                    "delta": delta.map(|v| (v * 100.0).round() / 100.0),
                    "verdict": verdict,
                    "vel": h.vel,
                    "manual": h.manual,
                    "auto": h.auto,
                }));
            }

            // motifs du moteur ABSENTS du corpus (à ajouter ?)
            let mut missing: Vec<serde_json::Value> = Vec::new();
            for ((rn, ri), rv) in &ref_by_key {
                if *rv >= 0.15 && !seen_ref.contains(&(*rn, *ri)) {
                    missing.push(serde_json::json!({
                        "note": rn,
                        "name": gm_drum_name(*rn),
                        "pos": *ri as f64 / sub,
                        "posLabel": pos_label(*ri as f64 / sub, &st.groove),
                        "ref": (*rv * 100.0).round() / 100.0,
                    }));
                }
            }
            missing.sort_by(|a, b| {
                b["ref"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .partial_cmp(&a["ref"].as_f64().unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            // texte : les motifs les plus présents d'abord
            let mut lines: Vec<(f64, String)> = Vec::new();
            for mt in &motifs {
                let learned = mt["learned"].as_f64().unwrap_or(0.0);
                let ver = mt["verdict"].as_str().unwrap_or("");
                let ref_s = match mt["ref"].as_f64() {
                    Some(r) => format!("réf {:.0}%", r * 100.0),
                    None => "réf n/a".to_string(),
                };
                let mark = match ver {
                    "conforme" => "✅",
                    "corpus + dense" => "🔺",
                    "corpus - dense" => "🔻",
                    _ => "  ",
                };
                lines.push((
                    learned,
                    format!(
                        "    {mark} {:<18} {:<9} corpus {:>3.0}%  {:<9}  {}\n",
                        mt["name"].as_str().unwrap_or(""),
                        mt["posLabel"].as_str().unwrap_or(""),
                        learned * 100.0,
                        ref_s,
                        ver
                    ),
                ));
            }
            lines.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            for (_, l) in lines {
                text.push_str(&l);
            }
            if !missing.is_empty() {
                text.push_str("    ⟳ présents dans le moteur, absents du corpus :\n");
                for mi in &missing {
                    text.push_str(&format!(
                        "        {} {} (réf {:.0}%)\n",
                        mi["name"].as_str().unwrap_or(""),
                        mi["posLabel"].as_str().unwrap_or(""),
                        mi["ref"].as_f64().unwrap_or(0.0) * 100.0
                    ));
                }
            }

            let conformity = if cmp_count > 0 {
                Some((ok_count as f64 / cmp_count as f64 * 100.0).round() / 100.0)
            } else {
                None
            };
            chans_json.push(serde_json::json!({
                "channel": c,
                "label": label,
                "motifs": motifs,
                "missing": missing,
                "conformity": conformity,
            }));
        }

        // ── SECTIONS apprises (balises `<Intro>`, `<Couplet>`…) ────────
        let mut sections_json: Vec<serde_json::Value> = Vec::new();
        if !st.sections.is_empty() {
            text.push_str(&format!("  ── sections ({} type(s)) ──\n", st.sections.len()));
        }
        for (sname, sm) in &st.sections {
            text.push_str(&format!(
                "    ▸ {sname} — {} fichier(s), {} mesure(s)\n",
                sm.files, sm.measures
            ));
            let mut schans: Vec<serde_json::Value> = Vec::new();
            for (c, cm) in &sm.channels {
                let motifs = channel_motifs_json(cm, &st.groove);
                // texte : les motifs les plus présents d'abord (6 max)
                let mut lines: Vec<(f64, String)> = motifs
                    .iter()
                    .map(|m| {
                        (
                            m["learned"].as_f64().unwrap_or(0.0),
                            format!(
                                "        {:<24} {:<9} {:>3.0}%\n",
                                m["name"].as_str().unwrap_or(""),
                                m["posLabel"].as_str().unwrap_or(""),
                                m["learned"].as_f64().unwrap_or(0.0) * 100.0
                            ),
                        )
                    })
                    .collect();
                lines.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                for (_, l) in lines.into_iter().take(6) {
                    text.push_str(&l);
                }
                schans.push(serde_json::json!({
                    "channel": c,
                    "melodic": cm.melodic,
                    "motifs": motifs,
                }));
            }
            sections_json.push(serde_json::json!({
                "name": sname,
                "files": sm.files,
                "measures": sm.measures,
                "channels": schans,
            }));
        }

        styles_json.push(serde_json::json!({
            "key": key,
            "pattern": st.pattern,
            "groove": st.groove,
            "files": st.files,
            "measures": st.measures,
            "referenceAvailable": has_ref,
            "channels": chans_json,
            "sections": sections_json,
        }));
    }

    if profile.styles.is_empty() {
        text.push_str("\n(aucun style appris : corpus vide)\n");
    }

    serde_json::json!({
        "ok": true,
        "version": profile.version,
        "corpusHash": profile.corpus_hash,
        "generatedAt": profile.generated_at,
        "filesAnalyzed": profile.files_analyzed,
        "filesSkipped": profile.files_skipped,
        "styles": styles_json,
        "text": text,
    })
}

// ─────────────────────────────────────────────────────────────────────────
// PHASE 3 — BRANCHEMENT MOTEUR : le générateur suit le profil appris
// ─────────────────────────────────────────────────────────────────────────

/// Profil actif pour le MOTEUR (cache d'accès rapide, une lecture par mesure).
/// `None` = aucune règle apprise → le moteur garde ses patterns en dur.
static ACTIVE: RwLock<Option<Arc<ActiveRules>>> = RwLock::new(None);

/// Profil actif INDEXÉ par style (`pattern|groove`) pour un lookup sans clone.
#[derive(Debug, Default)]
pub struct ActiveRules {
    by_style: HashMap<String, Arc<StyleModel>>,
    manual_weight: u32,
    /// Influence MANUELLE (0..=100 %) ; `None` = automatique (données).
    manual_influence: Option<u32>,
    /// Seuil de saturation (mesures) du mode automatique.
    influence_full: u32,
}

impl ActiveRules {
    /// Modèle du style demandé (clonage d'un `Arc`, pas du modèle).
    pub fn model(&self, pattern: &str, groove: &str) -> Option<Arc<StyleModel>> {
        self.by_style.get(&style_key(pattern, groove)).cloned()
    }

    /// Influence EFFECTIVE (0..1) : manuelle si réglée, sinon graduée par le
    /// nombre de mesures observées (0 si aucune donnée).
    pub fn influence_of(&self, measures: u32) -> f64 {
        match self.manual_influence {
            Some(p) => (p as f64 / 100.0).clamp(0.0, 1.0),
            None => {
                if measures == 0 {
                    0.0
                } else {
                    let full = if self.influence_full == 0 {
                        INFLUENCE_FULL_MEASURES
                    } else {
                        self.influence_full as f64
                    };
                    auto_influence(measures, full)
                }
            }
        }
    }
}

/// Installe (ou retire) le profil actif du moteur. Appelé par le serveur au
/// démarrage et à chaque changement (apprentissage, activation, effacement).
pub fn set_active(
    profile: Option<LearnedProfile>,
    manual_weight: u32,
    manual_influence: Option<u32>,
    influence_full: u32,
) {
    let val = profile.map(|p| {
        let mut by_style = HashMap::new();
        for (k, m) in &p.styles {
            by_style.insert(k.clone(), Arc::new(m.clone()));
        }
        Arc::new(ActiveRules { by_style, manual_weight, manual_influence, influence_full })
    });
    if let Ok(mut g) = ACTIVE.write() {
        *g = val;
    }
}

/// Profil actif (lecture rapide ; `None` si aucune règle apprise active).
pub fn active() -> Option<Arc<ActiveRules>> {
    ACTIVE.read().ok().and_then(|g| g.clone())
}

/// Générateur pseudo-aléatoire déterministe → [0,1[ (splitmix64).
/// La décision « ce motif tombe-t-il sur CETTE mesure ? » est une fonction
/// PURE de (seed, host_seed, mesure, a, b) → le rendu Navig et le Live
/// produisent exactement les mêmes coups.
fn h01i(seed: u64, host_seed: u64, mes: u32, a: i32, b: i32) -> f64 {
    let mut z = seed
        ^ host_seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (mes as u64).wrapping_mul(0xD1B5_4A32_D192_ED03)
        ^ (a as i64 as u64).wrapping_mul(0x94D0_49BB_1331_11EB)
        ^ (b as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// Variante percussion : (hauteur, position).
fn h01(seed: u64, host_seed: u64, mes: u32, note: u8, idx: i32) -> f64 {
    h01i(seed, host_seed, mes, note as i32, idx)
}

/// Taux EFFECTIF d'un motif : `rate` (défaut), ou pondération des notes
/// manuelles (vérité terrain) quand `manual_weight > 100`.
fn effective_rate(h: &HitStat, cm: &ChannelModel, manual_weight: u32) -> f64 {
    if manual_weight <= 100 {
        return h.rate;
    }
    let w = manual_weight as f64 / 100.0;
    let terrain = cm.measures_terrain as f64;
    let auto_meas = (cm.measures.saturating_sub(cm.measures_terrain)) as f64;
    let denom = terrain * w + auto_meas;
    if denom <= 0.0 {
        return h.rate;
    }
    (((h.manual as f64) * w + h.auto as f64) / denom).min(1.0)
}

/// Coups d'une mesure générés depuis un MODÈLE appris (fonction PURE —
/// testable sans état global). Renvoie `None` si le canal n'a pas de motifs.
/// Format identique aux générateurs en dur : (position en subdivisions, note,
/// vélocité, durée en subdivisions).
/// Coups d'UNE mesure depuis un MODÈLE DE CANAL (global OU de section).
fn hits_from_cm(
    cm: &ChannelModel,
    groove: &str,
    seed: u64,
    host_seed: u64,
    mes_abs: u32,
    manual_weight: u32,
) -> Option<Vec<(u8, u8, u8, u8)>> {
    if cm.hits.is_empty() {
        return None;
    }
    let sub = grid_sub(groove);
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();
    for h in &cm.hits {
        let t = effective_rate(h, cm, manual_weight);
        if t <= 0.0 {
            continue;
        }
        let idx = (h.pos * sub).round().max(0.0) as i32;
        if t >= 1.0 || h01(seed, host_seed, mes_abs, h.note, idx) < t {
            let dur_sub = (h.dur * sub).round().clamp(1.0, 255.0) as u8;
            out.push((idx.min(255) as u8, h.note, h.vel, dur_sub));
        }
    }
    Some(out)
}

/// (Compatibilité) Coups d'une mesure depuis le MODÈLE GLOBAL d'un style.
#[allow(dead_code)]
pub fn hits_from_model(
    model: &StyleModel,
    channel: u8,
    seed: u64,
    host_seed: u64,
    mes_abs: u32,
    manual_weight: u32,
) -> Option<Vec<(u8, u8, u8, u8)>> {
    let cm = model.channels.get(&channel.to_string())?;
    hits_from_cm(cm, &model.groove, seed, host_seed, mes_abs, manual_weight)
}

/// Modèle de canal pour une mesure : celui de la SECTION courante s'il existe
/// (assez de données + motifs), sinon le modèle GLOBAL du style. Renvoie aussi
/// le nombre de MESURES du conteneur (pour graduer l'influence).
fn pick_channel<'a>(
    model: &'a StyleModel,
    section: Option<&str>,
    channel: u8,
) -> Option<(&'a ChannelModel, u32)> {
    if let Some(sec) = section {
        // Section trop MAIGRE (1-2 mesures) → ne prime pas sur le global.
        if let Some(sm) = model.sections.get(sec) {
            if sm.measures >= MIN_SECTION_MEASURES {
                if let Some(cm) = sm.channels.get(&channel.to_string()) {
                    if !cm.hits.is_empty() {
                        return Some((cm, sm.measures));
                    }
                }
            }
        }
    }
    model.channels.get(&channel.to_string()).map(|cm| (cm, model.measures))
}

/// Un modèle mélodique est-il « cohérent » (assez de données + figure nette) ?
/// Sinon le moteur garde sa propre ligne (walking, comping…).
fn melodic_confident(cm: &ChannelModel) -> bool {
    if cm.degrees.len() < 2 {
        return false;
    }
    if cm.measures_terrain < MIN_MELODIC_MEASURES {
        return false;
    }
    // Figure DOMINANTE exigée : le meilleur motif doit être franc.
    let top = cm
        .degrees
        .iter()
        .map(|d| d.rate.max(d.rate_manual))
        .fold(0.0f64, f64::max);
    top >= MIN_MELODIC_RATE
}

/// Modèle MÉLODIQUE (degrés) de canal pour une mesure : section courante si
/// elle est étayée ET cohérente, sinon modèle global (s'il est cohérent).
/// `None` = aucune donnée criblable → le moteur garde sa piste.
fn pick_channel_melodic<'a>(
    model: &'a StyleModel,
    section: Option<&str>,
    channel: u8,
) -> Option<(&'a ChannelModel, u32)> {
    if let Some(sec) = section {
        if let Some(sm) = model.sections.get(sec) {
            if sm.measures >= MIN_SECTION_MEASURES {
                if let Some(cm) = sm.channels.get(&channel.to_string()) {
                    if !cm.degrees.is_empty() && melodic_confident(cm) {
                        return Some((cm, sm.measures));
                    }
                }
            }
        }
    }
    model
        .channels
        .get(&channel.to_string())
        .filter(|cm| melodic_confident(cm))
        .map(|cm| (cm, model.measures))
}

/// INFLUENCE des coups de PERCUSSION du moteur par le profil appris — le moteur
/// joue, le profil le PONDÈRE (jamais de remplacement) :
///  · un coup du MOTEUR que le corpus ne connaît pas (ou rarement) est ATTÉNUÉ
///    (probabilité `1 - infl·(1 - taux_corpus)`) ;
///  · un motif FRÉQUENT du corpus que le moteur ne joue pas est AJOUTÉ
///    (probabilité `infl · taux_corpus`).
/// `infl = 0` → moteur inchangé ; `infl → 1` → le profil prend le pas.
/// Déterministe (mêmes coups en Navig et en Live).
pub fn influence_hits(
    pattern: &str,
    groove: &str,
    channel: u8,
    section: Option<&str>,
    engine: &[(u8, u8, u8, u8)],
    seed: u64,
    host_seed: u64,
    mes_abs: u32,
) -> Vec<(u8, u8, u8, u8)> {
    let Some(active) = active() else { return engine.to_vec() };
    let Some(model) = active.model(pattern, groove) else { return engine.to_vec() };
    let Some((cm, measures)) = pick_channel(&model, section, channel) else {
        return engine.to_vec();
    };
    let infl = active.influence_of(measures);
    if infl <= 0.0 {
        return engine.to_vec();
    }
    let sub = grid_sub(&model.groove);
    let mw = active.manual_weight;
    let rate_at = |note: u8, idx: i32| -> f64 {
        cm.hits
            .iter()
            .find(|h| h.note == note && (h.pos * sub).round().max(0.0) as i32 == idx)
            .map(|h| effective_rate(h, cm, mw))
            .unwrap_or(0.0)
    };
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();
    let mut seen: std::collections::HashSet<(u8, i32)> = std::collections::HashSet::new();
    for &(pt, note, vel, dur) in engine {
        let idx = pt as i32;
        seen.insert((note, idx));
        let r = rate_at(note, idx).min(1.0);
        let keep = 1.0 - infl * (1.0 - r);
        if r >= 1.0 || h01(seed, host_seed, mes_abs, note, idx) < keep {
            out.push((pt, note, vel, dur));
        }
    }
    for h in &cm.hits {
        let idx = (h.pos * sub).round().max(0.0) as i32;
        if seen.contains(&(h.note, idx)) {
            continue;
        }
        let r = effective_rate(h, cm, mw);
        if r > 0.0 && h01(seed, host_seed, mes_abs, h.note, idx) < infl * r {
            let dur_sub = (h.dur * sub).round().clamp(1.0, 255.0) as u8;
            out.push((idx.min(255) as u8, h.note, h.vel, dur_sub));
        }
    }
    out
}

/// (Conservé pour compat/tests) Coups d'une mesure depuis le PROFIL, sans
/// influence du moteur (influence = remplacement pur).
#[allow(dead_code)]
pub fn learned_hits(
    pattern: &str,
    groove: &str,
    channel: u8,
    section: Option<&str>,
    seed: u64,
    host_seed: u64,
    mes_abs: u32,
) -> Option<Vec<(u8, u8, u8, u8)>> {
    let active = active()?;
    let model = active.model(pattern, groove)?;
    let (cm, _measures) = pick_channel(&model, section, channel)?;
    hits_from_cm(cm, &model.groove, seed, host_seed, mes_abs, active.manual_weight)
}

/// Taux effectif d'un motif MÉLODIQUE (même règle que `effective_rate`).
fn effective_rate_d(d: &DegreeStat, cm: &ChannelModel, manual_weight: u32) -> f64 {
    if manual_weight <= 100 {
        return d.rate;
    }
    let h = HitStat {
        note: 0,
        pos: d.pos,
        count: d.count,
        manual: d.manual,
        auto: d.auto,
        rate: d.rate,
        rate_manual: d.rate_manual,
        vel: d.vel,
        dur: d.dur,
    };
    effective_rate(&h, cm, manual_weight)
}

/// Masque de gamme (tonalité) — majeur / mineur naturel.
fn scale_mask(tonic: u8, minor: bool) -> [bool; 12] {
    let steps: [i32; 7] = if minor {
        [0, 2, 3, 5, 7, 8, 10]
    } else {
        [0, 2, 4, 5, 7, 9, 11]
    };
    let mut m = [false; 12];
    for s in steps {
        m[((tonic as i32 + s).rem_euclid(12)) as usize] = true;
    }
    m
}

/// Rejoue une hauteur issue du profil : registre REPLIÉ autour de la tonique
/// (2 octaves) puis accroché à la GAMME de la tonalité (note de gamme la plus
/// proche), bornée à [28, 96]. Évite les registres effondrés et les notes
/// hors-gamme du profil brut.
fn snap_to_scale(target: i32, center: i32, scale: &[bool; 12]) -> u8 {
    let mut p = target;
    let lo = center - 12;
    let hi = center + 11;
    while p < lo {
        p += 12;
    }
    while p > hi {
        p -= 12;
    }
    let mut best = p;
    let mut best_d = i32::MAX;
    for cand in (p - 6)..=(p + 6) {
        if scale[(cand.rem_euclid(12)) as usize] {
            let dd = (cand - p).abs();
            if dd < best_d {
                best_d = dd;
                best = cand;
            }
        }
    }
    best.clamp(28, 96) as u8
}

/// Une note MÉLODIQUE produite depuis le profil appris.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MelodicNote {
    pub channel: u8,
    /// Début ABSOLU (temps depuis le début du morceau).
    pub start: f64,
    pub pitch: u8,
    pub dur: f64,
    pub vel: u8,
}

/// Notes MÉLODIQUES issues du profil appris, à AJOUTER aux pistes du moteur
/// (INFLUENCE, jamais de remplacement) — seuls les canaux jugés CONFIABLES
/// contribuent, et chaque degré n'est ajouté qu'avec la probabilité
/// `influence · taux`. Les hauteurs sont relatives à la TONALITÉ de la partie,
/// rejouées sur la tonalité cible, registre borné, accrochées à la gamme.
/// `None` = rien à ajouter.
pub fn melodic_profile_notes(
    pattern: &str,
    groove: &str,
    notes_arrays: &[Vec<u8>],
    beats: &[f64],
    bpb: f64,
    structure: &[crate::render::StructEv],
    seed: u64,
    host_seed: u64,
) -> Option<Vec<MelodicNote>> {
    let active = active()?;
    let model = active.model(pattern, groove)?;
    let sub = grid_sub(&model.groove);
    // Canaux mélodiques couverts par le profil (modèle GLOBAL ou d'une SECTION)
    // — uniquement ceux jugés CONFIABLES (assez de données + figure nette).
    let mut covered_set: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
    for (k, c) in model.channels.iter() {
        if c.melodic && melodic_confident(c) {
            if let Ok(ch) = k.parse::<u8>() {
                covered_set.insert(ch);
            }
        }
    }
    for sm in model.sections.values() {
        if sm.measures < MIN_SECTION_MEASURES {
            continue;
        }
        for (k, c) in sm.channels.iter() {
            if c.melodic && melodic_confident(c) {
                if let Ok(ch) = k.parse::<u8>() {
                    covered_set.insert(ch);
                }
            }
        }
    }
    let covered: Vec<u8> = covered_set.into_iter().collect();
    if covered.is_empty() || bpb <= 0.0 {
        return None;
    }
    // TONALITÉ de la partie CIBLE (règle Eric) : les degrés appris sont relatifs
    // à la tonalité, on les rejoue sur CETTE tonalité (tonique en octave 3).
    let (tonic, minor) = crate::walking::detect_key_tonality(notes_arrays).unwrap_or((0, false));
    let tonic_ref = 48 + tonic as i32;
    let scale = scale_mask(tonic, minor);
    let mut out: Vec<MelodicNote> = Vec::new();
    let mut abs = 0.0f64;
    for (i, notes) in notes_arrays.iter().enumerate() {
        let bc = beats.get(i).copied().unwrap_or(4.0);
        if notes.is_empty() {
            abs += bc;
            continue;
        }
        let n_mes = ((bc / bpb).ceil() as u32).max(1);
        for m in 0..n_mes {
            let mes_abs = (abs / bpb).floor() as u32 + m;
            let base = abs + m as f64 * bpb;
            // SECTION couvrant la mesure (balise `<Intro>`…) : priorité au
            // modèle appris de la section, sinon modèle global du style.
            let section = crate::render::section_name_at(structure, mes_abs, bpb);
            for c in &covered {
                let Some((cm, measures)) = pick_channel_melodic(&model, section, *c) else { continue };
                if cm.degrees.is_empty() {
                    continue;
                }
                // INFLUENCE graduée : le profil n'ajoute des notes qu'à hauteur
                // de son influence (qui grandit avec les données).
                let infl = active.influence_of(measures);
                if infl <= 0.0 {
                    continue;
                }
                for d in &cm.degrees {
                    let t = effective_rate_d(d, cm, active.manual_weight) * infl;
                    if t <= 0.0 {
                        continue;
                    }
                    let idx = (d.pos * sub).round() as i32;
                    if t >= 1.0 || h01i(seed, host_seed, mes_abs, d.degree as i32, idx) < t {
                        // Degré (relatif à la tonalité) replacé sur la tonique
                        // cible, registre borné, accroché à la GAMME.
                        let pitch = snap_to_scale(tonic_ref + d.degree as i32, tonic_ref, &scale);
                        out.push(MelodicNote {
                            channel: *c,
                            start: base + d.pos,
                            pitch,
                            dur: d.dur,
                            vel: d.vel,
                        });
                    }
                }
            }
        }
        abs += bc;
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Libellé lisible d'un degré relatif à la fondamentale (demi-tons).
pub fn degree_label(deg: i16) -> String {
    let name = match deg {
        0 => "fondamentale",
        2 => "2de M.",
        3 => "3ce m.",
        4 => "3ce M.",
        5 => "4te",
        6 => "5te dim.",
        7 => "quinte",
        8 => "5te aug.",
        9 => "6te",
        10 => "7e m.",
        11 => "7e M.",
        12 => "octave",
        13 => "9e m.",
        14 => "9e",
        15 => "9e aug.",
        17 => "11e",
        18 => "11e aug.",
        21 => "13e",
        -12 => "fondamentale −8ve",
        -7 => "quinte −8ve",
        -5 => "4te −8ve",
        -4 => "3ce M. −8ve",
        _ => "",
    };
    if name.is_empty() {
        format!("{deg:+} dt")
    } else {
        format!("{deg:+} · {name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sérialise les tests qui installent un profil ACTIF (état global).
    static ACTIVE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

    /// PROFILS DE SECTION dérivés du corpus : les gains sont calculés par
    /// rapport à la section Couplet/Verse du même style.
    #[test]
    fn profils_de_section_derives_du_corpus() {
        use std::collections::BTreeMap;
        let ch = |n: u32| ChannelModel { total_notes: n, ..Default::default() };
        let mut base = BTreeMap::new();
        for (c, n) in [("0", 40), ("1", 8), ("2", 12), ("3", 0), ("4", 24), ("9", 40)] {
            base.insert(c.to_string(), ch(n));
        }
        let mut intro_ch = BTreeMap::new();
        for (c, n) in [("0", 20), ("1", 8), ("2", 12), ("3", 0), ("4", 12), ("9", 40)] {
            intro_ch.insert(c.to_string(), ch(n));
        }
        let mut sections = BTreeMap::new();
        sections.insert("Couplet".to_string(), SectionModel {
            name: "Couplet".into(), measures: 4, files: 1, channels: base.clone(),
        });
        sections.insert("Intro".to_string(), SectionModel {
            name: "Intro".into(), measures: 4, files: 1, channels: intro_ch,
        });
        let style = StyleModel {
            pattern: "reggae".into(), groove: "binaire".into(),
            measures: 8, channels: base, sections, ..Default::default()
        };
        let mut styles = BTreeMap::new();
        styles.insert("reggae|binaire".into(), style);
        let prof = LearnedProfile { styles, ..Default::default() };
        let t = compute_section_profiles(&prof);
        let intro = t.get("reggae").and_then(|m| m.get("INTRO")).expect("INTRO");
        assert!((intro.lead - 0.5).abs() < 1e-9, "lead intro = {}", intro.lead);
        assert!((intro.accent - 0.5).abs() < 1e-9, "accent intro = {}", intro.accent);
        let verse = t.get("reggae").and_then(|m| m.get("VERSE")).expect("VERSE");
        assert!((verse.lead - 1.0).abs() < 1e-9, "verse = référence");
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

    /// Depuis le 18/10/2026 le corpus est organisé PAR STYLE : chaque
    /// sous-dossier impose son pattern. Un fichier déclarant « reggae »
    /// rangé dans `jazz/` alimente JAZZ uniquement — l'apprentissage d'un
    /// style ne puise jamais dans le corpus d'un autre.
    #[test]
    fn corpus_par_style_isole_les_apprentissages() {
        let dir = tmp_dir("par_style");
        let notes = serde_json::json!({
            "9": [
                {"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 100},
                {"pitch": 42, "startTime": 1.0, "duration": 0.5, "velocity": 80}
            ]
        });
        fs::create_dir_all(dir.join("reggae")).unwrap();
        fs::create_dir_all(dir.join("jazz")).unwrap();
        fs::write(
            dir.join("reggae/a.json"),
            serde_json::to_string(&doc("reggae", "binaire", notes)).unwrap(),
        )
        .unwrap();
        // Même document déclaré reggae, MAIS rangé dans jazz/ : le dossier
        // doit gagner (isolation stricte).
        fs::write(
            dir.join("jazz/b.json"),
            serde_json::to_string(&doc("reggae", "binaire", serde_json::json!({
                "9": [{"pitch": 38, "startTime": 2.0, "duration": 0.5, "velocity": 90}]
            })))
            .unwrap(),
        )
        .unwrap();
        let prof = learn_from_dir(&dir);
        assert_eq!(prof.files_analyzed, 2, "les deux fichiers sont pris");
        assert!(prof.styles.contains_key("reggae|binaire"), "style reggae appris");
        assert!(prof.styles.contains_key("jazz|binaire"), "style jazz appris depuis SON dossier");
        let reggae = &prof.styles["reggae|binaire"];
        let jazz = &prof.styles["jazz|binaire"];
        assert_eq!(reggae.files, 1, "un seul fichier dans reggae/");
        assert_eq!(jazz.files, 1, "le fichier jazz/ ne va PAS dans reggae");
        assert_eq!(jazz.pattern, "jazz", "le dossier impose le pattern");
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
        assert!(prof.files_skipped.iter().any(|s| s.reason.contains("aucune note")));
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
    fn hits_from_model_taux_certain_et_rare() {
        // modèle synthétique : kick à taux 1.0 (toujours), charley à 0.1
        let mut m = StyleModel {
            pattern: "reggae".into(),
            groove: "binaire".into(),
            beats_per_measure: 4.0,
            files: 1,
            measures: 100,
            ..Default::default()
        };
        m.channels.insert(
            "9".into(),
            ChannelModel {
                measures: 100,
                hits: vec![
                    HitStat { note: 36, pos: 2.0, count: 100, manual: 0, auto: 100, rate: 1.0, rate_manual: 0.0, vel: 110, dur: 0.5 },
                    HitStat { note: 42, pos: 0.0, count: 10, manual: 0, auto: 10, rate: 0.1, rate_manual: 0.0, vel: 60, dur: 0.25 },
                ],
                ..Default::default()
            },
        );
        let mut kick = 0;
        let mut hh = 0;
        for mes in 0..200u32 {
            let h = hits_from_model(&m, 9, 12345, 999, mes, 100).expect("canal présent");
            if h.iter().any(|&(pt, n, _, _)| n == 36 && pt == 4) {
                kick += 1; // pos 2.0 en binaire → pt = 4
            }
            if h.iter().any(|&(_, n, _, _)| n == 42) {
                hh += 1;
            }
        }
        assert_eq!(kick, 200, "taux 1.0 → présent sur toutes les mesures");
        assert!(hh > 0 && hh < 60, "taux 0.1 → ~10 % (obtenu {hh}/200)");
        // canal sans motifs → None
        assert!(hits_from_model(&m, 3, 1, 1, 0, 100).is_none());
    }

    #[test]
    fn ponderation_terrain_augmente_le_taux() {
        let cm = ChannelModel {
            total_notes: 25,
            manual_notes: 20,
            auto_notes: 5,
            measures: 100,
            measures_terrain: 50,
            hits: vec![HitStat {
                note: 38, pos: 1.0, count: 25, manual: 20, auto: 5,
                rate: 0.25, rate_manual: 0.4, vel: 80, dur: 0.5,
            }],
            melodic: false,
            degrees: vec![],
        };
        let h = &cm.hits[0];
        assert!((effective_rate(h, &cm, 100) - 0.25).abs() < 1e-9, "défaut = distribution globale");
        // w=3 : (20×3 + 5) / (50×3 + 50) = 65/200 = 0.325
        assert!((effective_rate(h, &cm, 300) - 0.325).abs() < 1e-9, "manuel pondéré ×3");
    }

    #[test]
    fn set_active_branche_le_moteur_pour_son_style() {
        let _guard = ACTIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Style VOLONTAIREMENT exotique : aucun autre test ne l'utilise, donc
        // l'activation temporaire ne peut pas perturber les tests parallèles.
        let mut m = StyleModel {
            pattern: "testxyz".into(),
            groove: "binaire".into(),
            ..Default::default()
        };
        m.channels.insert(
            "9".into(),
            ChannelModel {
                hits: vec![HitStat {
                    note: 36, pos: 0.0, count: 10, manual: 0, auto: 10,
                    rate: 1.0, rate_manual: 0.0, vel: 100, dur: 0.5,
                }],
                ..Default::default()
            },
        );
        let mut p = LearnedProfile::default();
        p.styles.insert("testxyz|binaire".into(), m);

        set_active(Some(p), 100, None, 6000);
        let h = learned_hits("testxyz", "binaire", 9, None, 1, 2, 0).expect("profil actif");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].1, 36);
        // style non appris → None (le moteur garde ses règles en dur)
        assert!(learned_hits("reggae", "binaire", 9, None, 1, 2, 0).is_none());

        set_active(None, 100, None, 6000);
        assert!(learned_hits("testxyz", "binaire", 9, None, 1, 2, 0).is_none());
    }

    #[test]
    fn extraction_melodique_par_degres() {
        let dir = tmp_dir("melodic");
        // « 4:Cm7 4:Fm7 » — basse jouée une octave sous la fondamentale de
        // référence (C3 = 48, F3 = 53) → degrés négatifs.
        let doc = serde_json::json!({
            "pattern": "reggae", "groove": "binaire", "sig": "4/4", "tempo": 120,
            "input": "4:Cm7 4:Fm7",
            "tracks": [{"channel": 2, "drums": false, "label": "Bass"}],
            "pianoNotes": {"2": [
                {"pitch": 36, "startTime": 0.0, "duration": 1.0, "velocity": 100, "id": "n-1"},
                {"pitch": 39, "startTime": 1.0, "duration": 1.0, "velocity": 100, "id": "n-2"},
                {"pitch": 41, "startTime": 4.0, "duration": 1.0, "velocity": 100, "id": "n-3"}
            ]}
        });
        fs::write(dir.join("m.json"), serde_json::to_string(&doc).unwrap()).unwrap();
        let prof = learn_from_dir(&dir);
        let st = prof.styles.get("reggae|binaire").expect("style appris");
        let ch = st.channels.get("2").expect("canal basse");
        assert!(ch.melodic, "canal mélodique");
        assert!(ch.hits.is_empty(), "pas de hauteurs absolues pour un mélodique");
        let degs: Vec<i16> = ch.degrees.iter().map(|d| d.degree).collect();
        assert!(degs.contains(&-12), "C2 sous C3 → -12 (obtenu {degs:?})");
        assert!(degs.contains(&-9), "Eb2 sous C3 → -9");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generation_melodique_depuis_le_profil() {
        let _guard = ACTIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Style exotique : aucun autre test ne l'utilise.
        let mut m = StyleModel {
            pattern: "testxyz".into(),
            groove: "binaire".into(),
            measures: 20000,
            ..Default::default()
        };
        m.channels.insert(
            "2".into(),
            ChannelModel {
                melodic: true,
                measures_terrain: 100,
                degrees: vec![
                    DegreeStat {
                        degree: -12, pos: 0.0, count: 10, manual: 0, auto: 10,
                        rate: 1.0, rate_manual: 0.0, vel: 100, dur: 1.0,
                    },
                    // Second degré inerte (rate 0) : rend le modèle « confiant »
                    // (≥ 2 degrés) sans ajouter de note.
                    DegreeStat {
                        degree: 7, pos: 0.0, count: 0, manual: 0, auto: 0,
                        rate: 0.0, rate_manual: 0.0, vel: 100, dur: 1.0,
                    },
                ],
                ..Default::default()
            },
        );
        let mut p = LearnedProfile::default();
        p.styles.insert("testxyz|binaire".into(), m);
        set_active(Some(p), 100, None, 6000);

        let notes_arrays = vec![vec![60u8, 63, 67]]; // C4 Eb4 G4 → grave 60 → réf 48
        let beats = vec![4.0];
        let res = melodic_profile_notes("testxyz", "binaire", &notes_arrays, &beats, 4.0, &[], 1, 2)
            .expect("notes mélodiques générées");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].channel, 2);
        assert_eq!(res[0].pitch, 36, "fondamentale 48 + degré −12");
        assert_eq!(res[0].start, 0.0);

        set_active(None, 100, None, 6000);
        assert!(melodic_profile_notes("testxyz", "binaire", &notes_arrays, &beats, 4.0, &[], 1, 2).is_none());
    }

    #[test]
    fn noms_de_percussions_gm() {
        assert_eq!(gm_drum_name(36), "Grosse caisse");
        assert_eq!(gm_drum_name(42), "Charley fermé");
        assert_eq!(gm_drum_name(37), "Rimshot");
        assert_eq!(gm_drum_name(200), "Perc. 200");
    }

    #[test]
    fn libelles_de_position() {
        assert_eq!(pos_label(0.0, "ternaire"), "T1");
        assert_eq!(pos_label(2.0, "ternaire"), "T3");
        assert_eq!(pos_label(1.0 / 3.0, "ternaire"), "T1 +1/3");
        assert_eq!(pos_label(2.0 / 3.0, "ternaire"), "T1 +2/3");
        assert_eq!(pos_label(2.5, "binaire"), "T3 +1/2");
    }

    #[test]
    fn reference_moteur_contient_le_drop_reggae() {
        // Le « drop » one-drop (kick 36 + rim 37) tombe au temps 3 de chaque
        // mesure en reggae → positions pt = 4 en binaire (sub = 2).
        let refh = reference_hits("reggae", "binaire", 96, 4);
        assert!(!refh.is_empty(), "référence non vide pour reggae binaire");
        let kick = refh.get(&(9, 36, 4)).copied().unwrap_or(0.0);
        let rim = refh.get(&(9, 37, 4)).copied().unwrap_or(0.0);
        assert!(kick > 0.8, "kick du drop très fréquent (obtenu {kick})");
        assert!(rim > 0.8, "rim du drop très fréquent (obtenu {rim})");
        // Un style sans générateur de motif → référence vide.
        assert!(reference_hits("rock", "ternaire", 96, 4).is_empty());
        assert!(reference_hits("bossa", "binaire", 96, 4).is_empty());
    }

    #[test]
    fn rapport_sur_profil_vide_est_inerte() {
        let prof = LearnedProfile { version: PROFILE_VERSION, ..Default::default() };
        let rep = build_report(&prof);
        assert_eq!(rep["ok"], serde_json::json!(true));
        assert!(rep["styles"].as_array().unwrap().is_empty());
        assert!(rep["text"].as_str().unwrap().contains("corpus vide"));
    }

    #[test]
    fn rapport_compare_corpus_et_reference() {
        // profil synthétique : un kick au drop (taux 1.0) → conforme à la réf
        let mut prof = LearnedProfile { version: PROFILE_VERSION, ..Default::default() };
        let mut model = StyleModel {
            pattern: "reggae".into(),
            groove: "binaire".into(),
            beats_per_measure: 4.0,
            files: 1,
            measures: 10,
            ..Default::default()
        };
        model.channels.insert(
            "9".into(),
            ChannelModel {
                total_notes: 10,
                manual_notes: 10,
                auto_notes: 0,
                measures: 10,
                measures_terrain: 10,
                hits: vec![HitStat {
                    note: 36,
                    pos: 2.0,
                    count: 10,
                    manual: 10,
                    auto: 0,
                    rate: 1.0,
                    rate_manual: 1.0,
                    vel: 100,
                    dur: 0.5,
                }],
                melodic: false,
                degrees: vec![],
            },
        );
        prof.styles.insert("reggae|binaire".into(), model);

        let rep = build_report(&prof);
        let st = &rep["styles"][0];
        assert_eq!(st["referenceAvailable"], serde_json::json!(true));
        let motif = &st["channels"][0]["motifs"][0];
        assert_eq!(motif["name"], serde_json::json!("Grosse caisse"));
        assert_eq!(motif["posLabel"], serde_json::json!("T3"));
        assert_eq!(motif["verdict"], serde_json::json!("conforme"));
        assert!(rep["text"].as_str().unwrap().contains("Grosse caisse"));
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

    #[test]
    fn extraction_des_sections_par_balise() {
        let dir = tmp_dir("sections");
        // `<Intro>` (mesure 0) : kick t1 ; `<Couplet>` (mesure 1) : charley t1.
        let d = serde_json::json!({
            "pattern": "reggae", "groove": "binaire", "sig": "4/4", "tempo": 120,
            "input": "<Intro>\n    4:Cm\n</Intro>\n<Couplet>\n    4:Fm\n</Couplet>",
            "tracks": [{"channel": 9, "drums": false}, {"channel": 1, "drums": true, "label": "Percus"}],
            "pianoNotes": {"9": [
                {"pitch": 36, "startTime": 0.0, "duration": 0.5, "velocity": 100, "id": "n-1"},
                {"pitch": 42, "startTime": 4.0, "duration": 0.25, "velocity": 80, "id": "n-2"}
            ]}
        });
        fs::write(dir.join("s.json"), serde_json::to_string(&d).unwrap()).unwrap();
        let prof = learn_from_dir(&dir);
        let st = prof.styles.get("reggae|binaire").expect("style appris");
        assert!(st.sections.contains_key("Intro"), "section Intro apprise");
        assert!(st.sections.contains_key("Couplet"));
        let intro = &st.sections["Intro"];
        assert_eq!(intro.name, "Intro");
        assert_eq!(intro.files, 1);
        assert_eq!(intro.measures, 1, "Intro = 1 mesure (4 temps)");
        assert!(
            intro.channels["9"].hits.iter().any(|h| h.note == 36 && h.pos == 0.0),
            "kick t1 dans l'Intro"
        );
        // Le kick est dans l'INTRO, pas dans le COUPLET (attribution par position).
        assert!(st.sections["Couplet"].channels["9"].hits.iter().any(|h| h.note == 42));
        assert!(!st.sections["Couplet"].channels["9"].hits.iter().any(|h| h.note == 36));
        // Le modèle GLOBAL reste alimenté (2 mesures).
        assert_eq!(st.channels["9"].measures, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generation_priorise_la_section() {
        let _guard = ACTIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = StyleModel { pattern: "testsec".into(), groove: "binaire".into(), ..Default::default() };
        // GLOBAL : kick t1 (taux 1)
        m.channels.insert(
            "9".into(),
            ChannelModel {
                hits: vec![HitStat { note: 36, pos: 0.0, count: 10, manual: 0, auto: 10, rate: 1.0, rate_manual: 0.0, vel: 100, dur: 0.5 }],
                ..Default::default()
            },
        );
        // SECTION « Intro » : rimshot au temps 3 (taux 1)
        let mut sm = SectionModel { name: "Intro".into(), measures: 20, files: 1, ..Default::default() };
        sm.channels.insert(
            "9".into(),
            ChannelModel {
                hits: vec![HitStat { note: 37, pos: 2.0, count: 10, manual: 0, auto: 10, rate: 1.0, rate_manual: 0.0, vel: 90, dur: 0.5 }],
                ..Default::default()
            },
        );
        m.sections.insert("Intro".into(), sm);
        let mut p = LearnedProfile::default();
        p.styles.insert("testsec|binaire".into(), m);
        set_active(Some(p), 100, None, 6000);

        // Hors section → modèle GLOBAL (kick pt 0)
        let g = learned_hits("testsec", "binaire", 9, None, 1, 2, 0).expect("global");
        assert!(g.iter().any(|&(pt, n, _, _)| n == 36 && pt == 0));
        // Dans la section Intro → rimshot pos 2.0 → pt 4 (binaire)
        let i = learned_hits("testsec", "binaire", 9, Some("Intro"), 1, 2, 0).expect("intro");
        assert!(i.iter().any(|&(pt, n, _, _)| n == 37 && pt == 4));
        assert!(!i.iter().any(|&(_, n, _, _)| n == 36), "le kick global ne joue pas dans l'Intro");
        // Section inconnue → repli global
        let u = learned_hits("testsec", "binaire", 9, Some("Refrain"), 1, 2, 0).expect("repli");
        assert!(u.iter().any(|&(_, n, _, _)| n == 36));

        set_active(None, 100, None, 6000);
    }

    #[test]
    fn rapport_liste_les_sections() {
        let mut prof = LearnedProfile { version: PROFILE_VERSION, ..Default::default() };
        let mut model = StyleModel {
            pattern: "reggae".into(), groove: "binaire".into(), beats_per_measure: 4.0,
            files: 1, measures: 8, ..Default::default()
        };
        let mut sm = SectionModel { name: "Intro".into(), measures: 4, files: 1, ..Default::default() };
        sm.channels.insert("9".into(), ChannelModel {
            measures: 4, measures_terrain: 4,
            hits: vec![HitStat { note: 36, pos: 0.0, count: 4, manual: 4, auto: 0, rate: 1.0, rate_manual: 1.0, vel: 100, dur: 0.5 }],
            ..Default::default()
        });
        model.sections.insert("Intro".into(), sm);
        prof.styles.insert("reggae|binaire".into(), model);
        let rep = build_report(&prof);
        let secs = rep["styles"][0]["sections"].as_array().expect("sections dans le rapport");
        assert_eq!(secs[0]["name"], serde_json::json!("Intro"));
        assert_eq!(secs[0]["measures"], serde_json::json!(4));
        assert!(rep["text"].as_str().unwrap().contains("Intro"));
    }

    #[test]
    fn influence_pondere_sans_remplacer() {
        let _guard = ACTIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = StyleModel {
            pattern: "testinf".into(),
            groove: "binaire".into(),
            measures: 20000,
            ..Default::default()
        };
        // Corpus : rim (37) au T3 (pos 2 -> pt 4) à 100 %, jamais le kick (36).
        m.channels.insert(
            "9".into(),
            ChannelModel {
                measures: 20000,
                measures_terrain: 20000,
                hits: vec![HitStat {
                    note: 37, pos: 2.0, count: 20000, manual: 0, auto: 20000,
                    rate: 1.0, rate_manual: 0.0, vel: 90, dur: 0.5,
                }],
                ..Default::default()
            },
        );
        let mut p = LearnedProfile::default();
        p.styles.insert("testinf|binaire".into(), m);
        set_active(Some(p), 100, None, 6000);

        // Moteur : un kick (36) au T1.
        let engine = vec![(0u8, 36u8, 100u8, 2u8)];
        let (mut kick, mut rim) = (0u32, 0u32);
        for mes in 0..400u32 {
            let h = influence_hits("testinf", "binaire", 9, None, &engine, 12345, 999, mes);
            if h.iter().any(|&(_, n, _, _)| n == 36) {
                kick += 1;
            }
            if h.iter().any(|&(_, n, _, _)| n == 37) {
                rim += 1;
            }
        }
        // Le kick du MOTEUR (inconnu du corpus) est ATTÉNUÉ mais pas éliminé.
        assert!(kick > 0 && kick < 400, "kick atténué (obtenu {kick}/400)");
        // Le rim du CORPUS (100 %) est AJOUTÉ souvent.
        assert!(rim > 200, "rim ajouté (obtenu {rim}/400)");
        set_active(None, 100, None, 6000);
        // Sans profil actif → moteur inchangé.
        assert_eq!(influence_hits("testinf", "binaire", 9, None, &engine, 12345, 999, 0), engine);
    }
}
