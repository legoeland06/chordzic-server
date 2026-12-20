/// Render — génération de fichiers WAV à partir d'une grille d'accords.
///
/// Pipeline :
/// 1. `generate_smf_fmt0()` : génère un fichier SMF (Standard MIDI File) Format 0
///    contenant tous les événements MIDI (notes, program changes, tempo) pour
///    les 5 pistes (lead, basse, nappes, drums, accent).
/// 2. `render_wav()`         : appelle FluidSynth en ligne de commande pour
///    convertir le SMF en fichier WAV, puis tronque à la durée exacte.
///
/// Contrairement au live (midi.rs), le render est un batch déterministe :
/// il produit le même WAV pour les mêmes paramètres d'entrée.
///
/// Format SMF produit :
/// - Format 0 (single track, multi-canal)
/// - Résolution : 288 ticks/noire (divisible par 3 et 4 → triolets 1/12, 1/6,
///   1/3 et sextolets 1/24, 1/18 exacts, ainsi que toutes les subdivisions
///   binaires jusqu'au 1/32)
/// - Événements triés par tick (delta-time encoding)
/// - Meta events : tempo, end-of-track
use std::process::Command;
use serde::Serialize;
#[cfg(test)]
use crate::walking::detect_key;

use crate::patterns::{drum_build_hits, fill_variant, reggae_hits, percus_hits, sc, section_crash};
use crate::walking::{is_minor as is_minor_chord, generate_walking_line_beats as walking_line_notes_beats, detect_key_tonality, DEAD_NOTE_OFFSET, DEAD_NOTE_PREV_DURATION, dead_pitch_of, dead_target};

/// Résolution : 288 ticks par noire (multiple commun de 32, 24, 18, 16, 12,
/// 8, 6, 4, 3, 2, 1 → tous les snaps du PianoRoll sont exacts, notamment les
/// triolets). 288 = 2^5 × 3^2, divisible par 18 et 24.
const TICKS_PER_BEAT: u32 = 288;
/// Ticks par noire — partagé avec l'export MIDI (`midi_export.rs`).
pub(crate) const TICKS: u32 = TICKS_PER_BEAT;

use crate::util::next_temp_tag;

/// Tag UNIQUE par appel de rendu — évite la course sur les fichiers
/// temporaires quand deux rendus se chevauchent (scrubs rapides en mode
/// séparé, render-tracks + render-wav simultanés…). Avant : noms fixes
/// /tmp/chordj_render.mid|.wav → le premier appel supprimait les fichiers
/// pendant que le second les lisait (« No such file or directory »).
///
/// Délégué au compteur **global** de `util` (préfixe `chordj_render`) :
/// l'unicité est ainsi garantie même face à un autre type de travail
/// (ex. rendu externe `chordj_engine`).
pub fn next_render_tag() -> String {
    next_temp_tag("chordj_render")
}

/// Seed aléatoire GLOBAL : change à chaque appel pour que les choix musicaux
/// (ligne de walking bass, noire visée par les ghost notes, positions du
/// comping piano) varient d'un rendu à l'autre — plus de motifs récurrents.
/// Mélange l'horloge (nanosecondes) avec un compteur atomique (anti-collision
/// entre deux appels rapprochés).
pub fn random_seed() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0x243F_6A88_85A3_08D3);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    t ^ COUNTER
        .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
        .rotate_left(17)
}

// ─── Helpers SMF ───────────────────────────────────────────────────────

// VLQ MIDI : implémentation unique dans `util` (partagée avec `midi_export`).
use crate::util::write_vlq;

/// Écrit un u16 en big-endian dans le buffer (format MIDI).
fn write_u16(buf: &mut Vec<u8>, v: u16) { buf.extend_from_slice(&v.to_be_bytes()); }

/// Écrit un u32 en big-endian dans le buffer (format MIDI).
fn write_u32(buf: &mut Vec<u8>, v: u32) { buf.extend_from_slice(&v.to_be_bytes()); }

// ─── Canaux MIDI ──────────────────────────────────────────────────────
// Mêmes assignations que dans midi.rs pour la cohérence live/render.
const CH_LEAD: u8 = 0;   // Lead — pompe skank
const CH_BASS: u8 = 2;   // Basse — walking ou tenue
pub(crate) const CH_STR: u8 = 3;    // Nappes (strings/pad)
const CH_ACC: u8 = 4;    // Accent 2&4
const CH_PIANO: u8 = 5;  // Piano — GIMIC (figure adaptée à l'accord contextuel)
const CH_DRUMS: u8 = 9;  // Drums (GM percussions)

// Raccourcis notes drums (mêmes valeurs que dans patterns.rs)
const KICK: u8 = 36;     // Grosse caisse
const SNARE: u8 = 38;    // Caisse claire
const HH: u8 = 42;       // Hi-hat fermée
const RIM: u8 = 37;      // Rimshot

// ─── Config de rendu ─────────────────────────────────────────────────

/// Événement de STRUCTURE du morceau — soit une balise de SECTION
/// (`<Couplet>`), soit une ANNOTATION. Une annotation peut être :
/// - **PONCTUELLE** (`** FILL`) : n'agit que sur SA mesure (`end_beat = None`) ;
/// - **ENCADRANTE** (`<DRUMS ONLY> … </DRUMS ONLY>`) : agit sur TOUTE la plage
///   `[beat, end_beat[` (en temps).
///
/// `depth` = profondeur d'imbrication (0 = niveau le plus externe). En cas de
/// chevauchement, la balise la PLUS INTERNE (depth la plus grande) écrase les
/// flags concurrents des balises qui la contiennent (règle Eric 14/09/2026).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct StructEv {
    pub beat: f64,
    /// Balise de section (ex. "Couplet") — None si c'est une annotation.
    pub tag: Option<String>,
    /// Annotation (ex. "FILL DRUMS", "BREAK", "DRUMS ONLY") — None si balise.
    pub mark: Option<String>,
    /// Fin de la PLAGE d'une annotation encadrante (temps, exclusive).
    /// `None` = annotation ponctuelle (n'agit que sur sa mesure).
    pub end_beat: Option<f64>,
    /// Profondeur d'imbrication (0 = externe). La plus grande gagne.
    pub depth: u32,
}

/// Sous-ensemble musical d'un événement de structure pour UNE mesure.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StructFlags {
    /// Fill de batterie demandé (annotation FILL/ROLL ou fin de section).
    pub fill: bool,
    /// Break : tous les instruments sauf la batterie se taisent.
    pub brk: bool,
    /// Première mesure d'une nouvelle section (attaque : crash…).
    pub section_start: bool,
    /// Dernière mesure d'une section (fill de transition avant la suivante).
    pub section_end: bool,
    /// DRUMS ONLY / BATTERIE SEULE : seuls le kit et les perçus jouent.
    pub drums_only: bool,
    /// NO DRUMS / SANS BATT : batterie + perçus muets, le mélodique continue.
    pub no_drums: bool,
    /// BUILD / MONTE / CRESCENDO : montée (densification rythmique).
    pub build: bool,
    /// DROP : retour PLEIN (annule toute réduction de la mesure) + crash.
    pub drop: bool,
    /// SHOT : coup d'arrêt net — crash au temps 1, tout le reste se tait.
    pub shot: bool,
    /// SOLO : le lead est mis en avant, l'accompagnement s'allège (comping off).
    pub solo: bool,
    /// VAMP : comping seul — le lead se tait, l'harmonie tourne.
    pub vamp: bool,
    /// STAB : un unique accord court et accentué sur le temps 1.
    pub stab: bool,
    /// RIFF : motif répété au lead (notes de l'accord en croches).
    pub riff: bool,
    /// GIMIC : figure de PIANO adaptée à l'accord contextuel (canal 5).
    /// Exemple de référence : `ChordZIC/grilles/sansTitreTest.json` mesure 59.
    pub gimic: bool,
    /// BREAK CYMBAL (variante reggae) : caisse claire + crash sur 2 temps
    /// (le reste de la batterie de la mesure est coupé).
    pub break_cymbal: bool,
    /// Reprise DÉPOUILLÉE (mesure SUIVANT un BREAK CYMBAL) : pas de cymbales
    /// (« pêches » incluses : crash, splash, ride, charley).
    pub no_cymbals: bool,
    /// WB / WALKING BASS : walking bass LOCALISÉ sur cette mesure (annotation
    /// `** WB` ou plage `<WB>…</WB>`) — active la ligne de walking même si le
    /// walking global du morceau est désactivé.
    pub wb: bool,
    /// NO SKANK : la pompe/skank du LEAD (canal 0) est COUPÉE sur la
    /// mesure/plage — l'harmonie, la basse et le rythme continuent.
    pub no_skank: bool,
    /// NO BASS : la BASSE (canal 2) est COUPÉE sur la mesure/plage.
    pub no_bass: bool,
    /// NO LEAD / CUT LEAD : le LEAD (canal 0) est COUPÉ.
    pub no_lead: bool,
    /// NO PERCUS / CUT PERCUS : les PERCUSSIONS sont COUPÉES.
    pub no_percus: bool,
    /// NO NAPPES / CUT NAPPES : les NAPPES (canal 3) sont COUPÉES.
    pub no_nappes: bool,
    /// NO ACCENT / CUT ACCENT : l'ACCENT (canal 4) est COUPÉ.
    pub no_accent: bool,
    /// NAPPES : force la piste Nappes (canal 3) à jouer sur la mesure/plage
    /// avec un son TENU — violons (String Ensemble 2, GM 48) ou Pad 2 (warm,
    /// GM 89) via `<NAPPES PAD>` — même si la piste est muette ou ABSENTE.
    pub nappes: bool,
    /// STYLE LOCAL pour TOUS les instruments (`<REGGAE>`, `<JAZZ>`, `<SALSA>`).
    pub style: Option<StyleKind>,
    /// STYLE LOCAL de la BATTERIE (`<REGGAE DRUMS>`…).
    pub style_drums: Option<StyleKind>,
    /// STYLE LOCAL de la BASSE (`<REGGAE BASSE>`…).
    pub style_bass: Option<StyleKind>,
    /// GROOVE LOCAL du style global : Some(false) = binaire (défaut),
    /// Some(true) = ternaire (`T` dans la balise).
    pub style_ternaire: Option<bool>,
    /// GROOVE LOCAL de la batterie (`<REGGAE DRUMS T>`…).
    pub style_drums_ternaire: Option<bool>,
    /// GROOVE LOCAL de la basse (`<REGGAE BASSE B>`…).
    pub style_bass_ternaire: Option<bool>,
    /// ISOLATION : seul cet instrument joue (`<BASS ONLY>`, `<ONLY SKANK>`…).
    pub only: Option<OnlyKind>,
    /// TRANSPOSITION LOCALE (`** Transpo +4` / `<Transpo +4>`) — demi-tons,
    /// appliquée à toutes les pistes MIDI sauf batteries/percussions.
    pub transpose: Option<i32>,
    /// GAIN DE DYNAMIQUE global (0,55..1,30) sur la mesure — les balises
    /// `<DOUX>`, `<FORT>`, `<CRESC>`, `<DIM>`… modulent les vélocités.
    pub dyn_gain: Option<f64>,
    /// MODE local de la section (`<DORIEN>`, `<MIXOLYDIEN>`…).
    pub mode: Option<Mode>,
}

impl StructFlags {
    /// Les instruments MÉLODIQUES (lead, basse, nappes, accent) sont-ils
    /// muets sur la mesure ? (BREAK / DRUMS ONLY / SHOT)
    pub fn melodic_muted(&self) -> bool {
        self.brk || self.drums_only || self.shot
    }
    /// La batterie et les perçus sont-elles muettes ? (NO DRUMS / SHOT —
    /// un DROP l'emporte : retour plein.)
    pub fn drums_muted(&self) -> bool {
        (self.no_drums || self.shot) && !self.drop
    }
    /// LE LEAD est-il muet ? (`<ONLY LEAD>` et `<ONLY SKANK>` le gardent.)
    pub fn lead_muted(&self) -> bool {
        self.brk || self.shot || self.drums_only || self.no_lead
            || matches!(self.only, Some(
                OnlyKind::Bass | OnlyKind::Nappes | OnlyKind::Percus | OnlyKind::Accent
            ))
    }
    /// La BASSE est-elle muette ? (seul `<ONLY BASS>` la garde.)
    pub fn bass_muted(&self) -> bool {
        self.brk || self.shot || self.drums_only || self.no_bass
            || matches!(self.only, Some(
                OnlyKind::Skank | OnlyKind::Lead | OnlyKind::Nappes
                | OnlyKind::Percus | OnlyKind::Accent
            ))
    }
    /// Les NAPPES sont-elles muettes ? (seul `<ONLY NAPPES>` les garde.)
    pub fn nappes_muted(&self) -> bool {
        self.brk || self.shot || self.drums_only || self.no_nappes
            || matches!(self.only, Some(
                OnlyKind::Bass | OnlyKind::Skank | OnlyKind::Lead
                | OnlyKind::Percus | OnlyKind::Accent
            ))
    }
    /// L'ACCENT est-il muet ? (seul `<ONLY ACCENT>` le garde.)
    pub fn accent_muted(&self) -> bool {
        self.brk || self.shot || self.drums_only || self.no_accent
            || matches!(self.only, Some(
                OnlyKind::Bass | OnlyKind::Skank | OnlyKind::Lead
                | OnlyKind::Nappes | OnlyKind::Percus
            ))
    }
    /// La BATTERIE est-elle muette pour une isolation ?
    pub fn drums_muted_only(&self) -> bool {
        self.drums_muted()
            || matches!(self.only, Some(
                OnlyKind::Bass | OnlyKind::Skank | OnlyKind::Lead
                | OnlyKind::Nappes | OnlyKind::Percus | OnlyKind::Accent
            ))
    }
    /// Les PERCUSSIONS sont-elles muettes ? (`<ONLY PERCUS>` et
    /// `<DRUMS ONLY>` les gardent.)
    pub fn percus_muted(&self) -> bool {
        self.drums_muted() || self.drums_only || self.no_percus
            || matches!(self.only, Some(
                OnlyKind::Bass | OnlyKind::Skank | OnlyKind::Lead
                | OnlyKind::Nappes | OnlyKind::Accent
            ))
    }
}

/// Configuration complète d'un rendu batch.
/// Les champs correspondent aux paramètres envoyés depuis le frontend.
///
/// `Serialize` sert au test garde-fou du mapping des requêtes (comparaison
/// champ par champ avec les défauts) et au débogage.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RenderCfg {
    pub tempo: f64,                 // BPM (120 par défaut)
    pub pattern: String,            // Pattern drums : "rock"|"reggae"|"jazz"|"pop"|"bossa"|"onedrop"
    pub walking: bool,              // Walking bass activée ?
    pub sig: String,                // Signature rythmique, ex "4/4"
    pub lead_inst: u16,             // Program MIDI pour le lead
    pub tracks: Vec<TrackCfg>,      // Configuration des pistes (DYNAMIQUE : ajout/suppression)
    /// GROOVE rythmique : "ternaire" (défaut — triolets de croches,
    /// décomposition reggae/jazz de référence) ou "binaire" (croches —
    /// reggae skank, jazz rapide). Changé par le toggle du frontend ;
    /// déclenche une régénération complète comme un changement de tempo.
    pub groove: String,
    /// CARTE DES TEMPI : `(beat, bpm)` triée par beat (vide = tempo unique).
    /// La DERNIÈRE entrée de beat ≤ position donne le tempo en vigueur.
    pub tempo_map: Vec<(f64, f64)>,
    /// Seed des choix musicaux (walking bass, comping piano, ghost notes).
    /// `None` = seed ALEATOIRE à chaque rendu (variété d'une écoute à
    /// l'autre) ; `Some(n)` = rendu déterministe reproductible.
    pub seed: Option<u64>,
    /// STRUCTURE du morceau (balises + annotations `**`, positions en temps).
    /// Vide = aucune structure → génération purement seedée (comportement
    /// historique). Règle Eric 10/09/2026 : le générateur réagit aux
    /// balises ET aux annotations.
    pub structure: Vec<StructEv>,
    /// PARAMÈTRES de VARIABILITÉ reggae (Eric 14/09) : densité d'ornements,
    /// taux de fill/breath, variété de charley, fantaisie de basse. Défaut =
    /// comportement HISTORIQUE (aucune régression) — réglables côté serveur.
    pub reggae: crate::reggae::ReggaeVars,
    /// MODE GLOBAL choisi dans l'interface (None = mode par défaut de la
    /// tonalité : ionien si majeur, éolien si mineur). Les balises de section
    /// peuvent le surcharger.
    pub mode: Option<Mode>,
    /// Paramètres de variabilité SALSA (Eric 18/10/2026) — générateur du
    /// style salsa : clave, tumbao, montuno, batterie, percussions.
    pub salsa: crate::salsa::SalsaVars,
    /// Paramètres de variabilité JAZZ (Eric 18/10/2026) — comping, ride,
    /// fills, bombs, percussions.
    pub jazz: crate::jazz::JazzVars,
    /// KIT DE BATTERIE PERSO (🥁) : nom du kit stocké côté serveur — quand il
    /// est défini, la piste BATTERIE (canal 9) n'est plus synthétisée par
    /// FluidSynth mais MIXÉE depuis les échantillons du kit (v1.1).
    pub kit: Option<String>,
    /// KITS de batterie perso PAR PISTE (canal → nom du kit) — PRIORITAIRE sur
    /// `kit` (kit global historique). Plusieurs pistes de percussion peuvent
    /// ainsi jouer des kits DIFFÉRENTS (Eric 15/09/2026).
    pub kits: std::collections::HashMap<u8, String>,
    /// TONALITÉ détectée par l'ASSISTANT D'HARMONIE (frontend) — `None` =
    /// inconnue. Sert aux FIGURES qui gagnent à être diatoniques : le motif du
    /// RIFF puise dans les degrés de la gamme, et la mesure de BREAK reçoit une
    /// APPROCHE diatonique qui relance (Eric 15/09/2026).
    pub tonality: Option<Tonality>,
    /// EXTENSIONS DIATONIQUES des accords (option commutable, Eric 18/09/2026) :
    /// quand la tonalité est connue, les instruments d'ACCORD (nappes,
    /// comping piano, appuis Lead/Accent, STAB) enrichissent leur voicing avec
    /// la 9e (puis la 6e) DIATONIQUE de la gamme. `false` = approche standard
    /// (notes de l'accord uniquement).
    pub diatonic_ext: bool,
    /// ACCORDAGE A=432 Hz (Eric 22/09/2026) : quand `true`, le RENDU FluidSynth
    /// est accordé A=432 via un RPN « Channel Fine Tuning » (0x0001) de
    /// −31,77 cents sur chaque canal mélodique → la lecture navigateur ET les
    /// exports (WAV/MP3/MIDI) sonnent en 432. Paramètre d'ACCORDAGE (et non
    /// Pitch Bend) : indépendant de la plage de bend du synthé, roulé dans le
    /// fichier rendu.
    pub use432: bool,
}

/// Valeur 14 bits du RPN « Channel Fine Tuning » (0x0001).
/// 8192 (0x2000) = 440 Hz (aucun changement). A=432 → ratio 432/440 =
/// −31,77 cents → 8192 × (1 − 31,77/100) ≈ 5589.
#[allow(dead_code)] // valeur de référence documentée (aucune modification de l'accordage)
pub const FINE_TUNING_440: u16 = 8192;
pub const FINE_TUNING_432: u16 = 5589;

/// Écrit la séquence RPN « Channel Fine Tuning » (0x0001) sur un canal (tick 0) :
/// sélection du RPN (CC 101/100), entrée de données MSB/LSB (CC 6/38), RPN null.
fn push_fine_tuning(evs: &mut Vec<Ev>, ch: u8, val: u16) {
    let msb = ((val >> 7) & 0x7F) as u8;
    let lsb = (val & 0x7F) as u8;
    e(evs, 0, &[0xB0 | ch, 101, 0]);   // RPN MSB = 0
    e(evs, 0, &[0xB0 | ch, 100, 1]);   // RPN LSB = 1 → Fine Tuning
    e(evs, 0, &[0xB0 | ch, 6, msb]);   // Data Entry MSB
    e(evs, 0, &[0xB0 | ch, 38, lsb]);  // Data Entry LSB
    e(evs, 0, &[0xB0 | ch, 101, 127]); // RPN null
    e(evs, 0, &[0xB0 | ch, 100, 127]);
}

/// Canaux MÉLODIQUES d'un rendu : tous les canaux porteurs de notes, SAUF le
/// kit de batterie (canal 9) et les pistes marquées `drums` (percussions sur un
/// autre canal, ex. Percus) — l'accordage n'a pas de sens pour la percussion.
fn melodic_channels(notes: &[CustomNote], tracks: &[TrackCfg]) -> Vec<u8> {
    let mut chans: Vec<u8> = notes.iter().map(|n| n.channel).collect();
    for t in tracks {
        if !t.drums && t.channel != CH_DRUMS {
            chans.push(t.channel);
        }
    }
    chans.retain(|c| *c != CH_DRUMS);
    chans.sort_unstable();
    chans.dedup();
    chans
}

/// Tonalité du morceau : `tonic` = classe de hauteur (0 = C), `minor` = mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Tonality {
    pub tonic: u8,
    pub minor: bool,
}

/// MODES MUSICAUX (demande Eric 26/10/2026) — échelles diatoniques relatives
/// à une tonique. Le mode GLOBAL est choisi dans l'interface ; les balises
/// `<DORIEN>`, `<PHRYGIEN>`… l'appliquent à une SECTION (la tonique reste
/// celle détectée/choisie).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Ionian,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    Aeolian,
    Locrian,
}

impl Mode {
    /// Intervalles (demi-tons depuis la tonique).
    pub fn intervals(self) -> [u8; 7] {
        match self {
            Mode::Ionian => [0, 2, 4, 5, 7, 9, 11],
            Mode::Dorian => [0, 2, 3, 5, 7, 9, 10],
            Mode::Phrygian => [0, 1, 3, 5, 7, 8, 10],
            Mode::Lydian => [0, 2, 4, 6, 7, 9, 11],
            Mode::Mixolydian => [0, 2, 4, 5, 7, 9, 10],
            Mode::Aeolian => [0, 2, 3, 5, 7, 8, 10],
            Mode::Locrian => [0, 1, 3, 5, 6, 8, 10],
        }
    }

    /// Degrés CARACTÉRISTIQUES du mode (demi-tons depuis la tonique).
    #[allow(dead_code)] // métadonnées du mode (couche modale, exposées pour l’UI)
    pub fn characteristic(self) -> &'static [u8] {
        match self {
            Mode::Ionian => &[4, 11],
            Mode::Dorian => &[9],
            Mode::Phrygian => &[1],
            Mode::Lydian => &[6],
            Mode::Mixolydian => &[10],
            Mode::Aeolian => &[8],
            Mode::Locrian => &[6],
        }
    }

    /// Degrés à ÉVITER (notes qui font perdre la couleur du mode).
    #[allow(dead_code)] // métadonnées du mode (couche modale)
    pub fn avoid(self) -> &'static [u8] {
        match self {
            Mode::Ionian => &[],
            Mode::Dorian => &[11],
            Mode::Phrygian => &[9],
            Mode::Lydian => &[5],
            Mode::Mixolydian => &[11],
            Mode::Aeolian => &[9],
            Mode::Locrian => &[7],
        }
    }

    /// Nom français (affichage).
    #[allow(dead_code)] // métadonnées du mode (couche modale)
    pub fn label_fr(self) -> &'static str {
        match self {
            Mode::Ionian => "Ionien",
            Mode::Dorian => "Dorien",
            Mode::Phrygian => "Phrygien",
            Mode::Lydian => "Lydien",
            Mode::Mixolydian => "Mixolydien",
            Mode::Aeolian => "Éolien",
            Mode::Locrian => "Locrien",
        }
    }

    /// Reconnaît un nom de mode (français/anglais, casse et accents ignorés).
    pub fn parse(name: &str) -> Option<Mode> {
        let t: Vec<String> = name
            .chars()
            .map(|c| {
                let u = fold_ascii(c);
                if u.is_ascii_alphanumeric() { u } else { ' ' }
            })
            .collect::<String>()
            .split_whitespace()
            .map(|w| w.to_string())
            .collect();
        let has = |w: &str| t.iter().any(|x| x == w);
        if has("IONIEN") || has("IONIAN") { Some(Mode::Ionian) }
        else if has("DORIEN") || has("DORIAN") { Some(Mode::Dorian) }
        else if has("PHRYGIEN") || has("PHRYGIAN") { Some(Mode::Phrygian) }
        else if has("LYDIEN") || has("LYDIAN") { Some(Mode::Lydian) }
        else if has("MIXOLYDIEN") || has("MIXOLYDIAN") { Some(Mode::Mixolydian) }
        else if has("AEOLIEN") || has("EOLIEN") || has("AEOLIAN") { Some(Mode::Aeolian) }
        else if has("LOCRIEN") || has("LOCRIAN") { Some(Mode::Locrian) }
        else { None }
    }

    /// Mode par défaut d'une tonalité détectée (majeur → ionien, mineur → éolien).
    pub fn default_for(minor: bool) -> Mode {
        if minor { Mode::Aeolian } else { Mode::Ionian }
    }
}

/// MASQUE de la gamme d'un MODE (tonique + intervalles du mode).
pub fn mode_scale_mask(tonic: u8, mode: Mode) -> [bool; 12] {
    let mut m = [false; 12];
    for i in mode.intervals() {
        m[((tonic + i) % 12) as usize] = true;
    }
    m
}

/// Note de la gamme du MODE immédiatement sous `pitch` (approche diatonique).
pub fn mode_step_below(tonic: u8, mode: Mode, pitch: u8) -> Option<u8> {
    let mask = mode_scale_mask(tonic, mode);
    for d in 1..=2u8 {
        if pitch >= d + 24 {
            let cand = pitch - d;
            if mask[(cand % 12) as usize] {
                return Some(cand);
            }
        }
    }
    None
}

/// Intervalles de la gamme MAJEURE (demi-tons depuis la tonique).
#[allow(dead_code)] // gammes de référence (couche modale, utilisées par les tests)
const SCALE_MAJOR: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
/// Intervalles de la gamme MINEURE naturelle (éolien).
#[allow(dead_code)] // gammes de référence (couche modale, utilisées par les tests)
const SCALE_MINOR: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];

impl Tonality {
    /// Classes de hauteur de la gamme (7 notes).
    #[allow(dead_code)] // API de gamme (couche modale, vérifiée par les tests)
    pub fn scale_pcs(&self) -> [u8; 7] {
        let base = if self.minor { SCALE_MINOR } else { SCALE_MAJOR };
        let mut out = [0u8; 7];
        for i in 0..7 {
            out[i] = (self.tonic + base[i]) % 12;
        }
        out
    }

    /// La note (pitch MIDI) appartient-elle à la gamme ?
    #[allow(dead_code)] // API de gamme (couche modale)
    pub fn contains(&self, pitch: u8) -> bool {
        self.scale_pcs().contains(&(pitch % 12))
    }

    /// Note de la gamme immédiatement SOUS `pitch` (1-2 demi-tons) — sert
    /// d'approche diatonique. `None` si aucune (gamme exotique).
    #[allow(dead_code)] // approche diatonique (couche modale)
    pub fn step_below(&self, pitch: u8) -> Option<u8> {
        for d in 1..=2u8 {
            if pitch >= d + 24 {
                let cand = pitch - d;
                if self.contains(cand) {
                    return Some(cand);
                }
            }
        }
        None
    }

    /// MASQUE de la gamme (`[bool; 12]` indexé par pitch class) — format
    /// attendu par les générateurs de ligne (walking bass, approches).
    #[allow(dead_code)] // masque de gamme (couche modale)
    pub fn scale_mask(&self) -> [bool; 12] {
        let mut m = [false; 12];
        for pc in self.scale_pcs() {
            m[pc as usize] = true;
        }
        m
    }
}

/// CARTE DES TONALITÉS du morceau — **une ou plusieurs** : le morceau peut
/// MODULER. La tonalité est détectée **par section** (les accords réellement
/// joués dans chaque section délimitée par les balises `<Intro>`,
/// `<Couplet>`…), avec la tonalité GLOBALE en repli (celle de l'assistant
/// d'harmonie si elle est fournie, sinon détectée sur toute la séquence).
///
/// Tous les générateurs MÉLODIQUES la consultent **par mesure**
/// (`keymap.at(mes)`) : walking bass et basse reggae (approches diatoniques),
/// RIFF du lead (pool accord + degrés de la gamme) et relance de BREAK
/// (approche diatonique). Aucun segment n'est créé quand tout le morceau est
/// dans la même tonalité (comportement historique inchangé).
pub struct KeyMap {
    /// Changements de tonalité : (mesure de début, tonalité), triés.
    segs: Vec<(u32, Tonality)>,
    /// Tonalité globale (aucune section applicable / structure absente).
    global: Option<Tonality>,
}

impl KeyMap {
    fn build(
        notes_arrays: &[Vec<u8>],
        beats: &[f64],
        cfg: &RenderCfg,
        beats_per_bar: f64,
    ) -> KeyMap {
        // Tonalité GLOBALE : assistant d'harmonie d'abord, sinon détection
        // interne sur la séquence entière.
        let global = cfg.tonality.or_else(|| {
            detect_key_tonality(notes_arrays).map(|(tonic, minor)| Tonality { tonic, minor })
        });
        let bpb = if beats_per_bar > 0.0 { beats_per_bar } else { 4.0 };
        // Début ABSOLU (en temps) de chaque accord.
        let mut starts: Vec<f64> = Vec::with_capacity(beats.len());
        let mut acc = 0.0f64;
        for b in beats {
            starts.push(acc);
            acc += *b;
        }
        // Mesure (0-based) de chaque BALISE de section — les sections vont
        // d'une balise à la suivante (la dernière court jusqu'à la fin).
        let mut tags: Vec<u32> = cfg
            .structure
            .iter()
            .filter(|e| e.tag.is_some())
            .map(|e| (e.beat / bpb).floor().max(0.0) as u32)
            .collect();
        tags.sort_unstable();
        tags.dedup();
        let mut segs: Vec<(u32, Tonality)> = Vec::new();
        for (i, &start) in tags.iter().enumerate() {
            let end = tags.get(i + 1).copied().unwrap_or(u32::MAX);
            // Accords RÉELLEMENT joués dans la section.
            let mut subset: Vec<Vec<u8>> = Vec::new();
            for (ci, arr) in notes_arrays.iter().enumerate() {
                let m = (starts.get(ci).copied().unwrap_or(0.0) / bpb).floor() as u32;
                if m >= start && m < end {
                    subset.push(arr.clone());
                }
            }
            let key = detect_key_tonality(&subset)
                .map(|(tonic, minor)| Tonality { tonic, minor })
                .or(global);
            if let Some(k) = key {
                // On n'enregistre qu'un CHANGEMENT de tonalité.
                if segs.last().map(|(_, prev)| *prev) != Some(k) {
                    segs.push((start, k));
                }
            }
        }
        KeyMap { segs, global }
    }

    /// MODE EFFECTIF de la mesure : balise de section, sinon mode global,
    /// sinon mode par défaut de la tonalité (ionien/éolien).
    pub(crate) fn effective_mode(&self, mes: u32, cfg: &RenderCfg, bpb: f64) -> Option<Mode> {
        let t = self.at(mes)?;
        Some(
            cfg.struct_flags(mes, bpb.max(1e-9))
                .mode
                .or(cfg.mode)
                .unwrap_or(Mode::default_for(t.minor)),
        )
    }

    /// MASQUE de la gamme EFFECTIVE (tonalité + mode de la mesure).
    pub(crate) fn scale_mask_at(&self, mes: u32, cfg: &RenderCfg, bpb: f64) -> Option<[bool; 12]> {
        let t = self.at(mes)?;
        let m = self.effective_mode(mes, cfg, bpb)?;
        Some(mode_scale_mask(t.tonic, m))
    }

    /// Tonalité EN VIGUEUR à la mesure `mes` (globale si aucune section ne
    /// s'applique — structure absente ou morceau sans balise).
    fn at(&self, mes: u32) -> Option<Tonality> {
        let mut out = self.global;
        for (start, key) in &self.segs {
            if *start <= mes {
                out = Some(*key);
            } else {
                break;
            }
        }
        out
    }
}

/// EXTENSION DIATONIQUE d'un accord (option « extensions 9e/6e », demande
/// Eric 18/09/2026) : la note de la GAMME de la tonalité en vigueur qui
/// enrichit le voicing — la **9e** (majeure puis mineure) si elle n'est pas
/// déjà dans l'accord, sinon la **6e** (13e). L'extension est calculée depuis
/// la FONDAMENTALE de l'accord (`root`, la note de basse jouée) et placée
/// AU-DESSUS de `chord` (jamais de doublon d'une note de l'accord, jamais
/// hors tessiture). `None` = pas d'extension : tonalité inconnue, aucune note
/// de gamme disponible, ou option désactivée (l'appelant décide).
#[allow(dead_code)] // variante historique (sans mode) — conservée pour compatibilité
pub fn diatonic_extension(chord: &[u8], root: u8, key: Option<Tonality>) -> Option<u8> {
    diatonic_extension_mode(chord, root, key, key.map(|t| Mode::default_for(t.minor)))
}

/// Variante MODE-AWARE de `diatonic_extension` : l'extension 9e/6e est prise
/// dans la gamme du MODE effectif (section/global).
pub fn diatonic_extension_mode(
    chord: &[u8], root: u8, key: Option<Tonality>, mode: Option<Mode>,
) -> Option<u8> {
    let ton = key?;
    let top = *chord.iter().max()?;
    let pcs: Vec<u8> = chord.iter().map(|n| n % 12).collect();
    let root_pc = root % 12;
    let scale = mode_scale_mask(ton.tonic, mode.unwrap_or(Mode::default_for(ton.minor)));
    // Candidats dans l'ordre : 9e M, 9e m, 6e/13e (degrés depuis la FONDAMENTALE).
    for step in [2u8, 1, 9] {
        let pc = (root_pc + step) % 12;
        if !scale[pc as usize] || pcs.contains(&pc) {
            continue;
        }
        // Note placée AU-DESSUS du voicing (première occurrence > top).
        let inc = (pc + 12 - (top % 12)) % 12;
        let pitch = top as i32 + if inc == 0 { 12 } else { inc as i32 };
        if pitch <= 127 {
            return Some(pitch as u8);
        }
    }
    None
}

/// REGISTRE CIBLE des accords PLAQUÉS (demande Eric 18/09/2026) : la
/// fondamentale du voicing est posée dans une FENÊTRE D'UNE OCTAVE —
/// `[G3 … F#4]` (55..66) — donc une seule octave possible par fondamentale,
/// et l'ambitus du voicing reste borné au-dessus (≤ 9e M, soit MIDI ≤ 80).
/// « les notes pour constituer l'accord doivent rester regroupées dans un
/// intervalle ni trop bas comme le CM7 (C, E, G, B) ni trop haut comme
/// l'accord B13 (B, D#, F#, A, C#, G#) ».
pub const VOICING_ROOT_LOW: u8 = 55; // G3 — note la plus grave du voicing
/// Ambitus MAXIMAL conservé tel quel : 9e M (14 demi-tons). Les accords de
/// 9e gardent leur position classique (fondamentale en bas, 9e au sommet) ;
/// au-delà (11e +17, 13e +21…) le voicing est RE-EMPILÉ en position serrée.
pub const VOICING_AMBITUS_MAX: i32 = 14;

/// VOICING « REGROUPÉ » d'un accord plaqué — recalculé à CHAQUE accord.
///
/// 1. **Empilement par degrés** (l'ordre de la notation : fondamentale,
///    tierce, quinte, septième, 9e, 13e…), chaque note à la plus petite
///    hauteur ≥ la précédente de la bonne classe de hauteur — c'est la
///    position classique, conservée quand son ambitus tient dans
///    `VOICING_AMBITUS_MAX` (CM7 = C-E-G-B, m9 = D-F-A-C-E…).
/// 2. **Re-empilement COMPACT** au-delà (renversement) : les classes de
///    hauteur sont resserrées au-dessus de la fondamentale (B13 →
///    B-C#-D#-F#-G#-A, soit un ambitus de 10 au lieu de 21) ; l'ORDRE de
///    l'accord est restauré dans le résultat (les figures qui s'appuient
///    dessus — GIMIC — gardent leur sémantique de degrés).
/// 3. **Translation d'octave** : la fondamentale est posée dans
///    `[VOICING_ROOT_LOW … +11]` (G3…F#4), donc le voicing reste dans le
///    registre MÉDIAN — ni écrasé dans le grave, ni étalé dans l'aigu.
///
/// La basse n'est JAMAIS concernée (elle est jouée séparément, notes[0]).
pub fn voicing_regroupe(chord: &[u8]) -> Vec<u8> {
    if chord.is_empty() {
        return Vec::new();
    }
    let root = (chord[0] % 12) as i32;
    // 1) Empilement par degrés (décalages en demi-tons au-dessus du grave).
    let mut offs: Vec<i32> = Vec::with_capacity(chord.len());
    let mut prev = -1i32;
    for &n in chord {
        let pc = (n % 12) as i32;
        let mut d = (pc - root).rem_euclid(12);
        while d <= prev {
            d += 12;
        }
        offs.push(d);
        prev = d;
    }
    // 2) Ambitus trop large → re-empilement COMPACT (position serrée).
    if prev > VOICING_AMBITUS_MAX {
        let mut used: Vec<i32> = Vec::new();
        offs = chord
            .iter()
            .map(|&n| {
                let mut d = ((n % 12) as i32 - root).rem_euclid(12);
                while used.contains(&d) {
                    d += 12; // doublon de classe de hauteur (rare) : une 8ve au-dessus
                }
                used.push(d);
                d
            })
            .collect();
    }
    // 3) Translation d'octave : fondamentale dans [VOICING_ROOT_LOW, +11].
    let base = VOICING_ROOT_LOW as i32 + (root - VOICING_ROOT_LOW as i32).rem_euclid(12);
    offs.iter().map(|d| (base + d).clamp(0, 127) as u8).collect()
}

/// VOICING d'un accord pour les instruments d'HARMONIE : l'accord REGROUPÉ
/// dans le registre médian (voir `voicing_regroupe`), enrichi ou non de son
/// extension diatonique (option 9e/6e active ET tonalité connue). `root` = la
/// FONDAMENTALE jouée (notes[0]) : l'extension en est un degré, même si le
/// voicing ne la contient pas (les instruments d'accord ne jouent que les
/// chord tones).
#[allow(dead_code)] // variante historique (sans mode) — conservée pour compatibilité
pub fn harmony_voicing(chord: &[u8], root: u8, key: Option<Tonality>, ext_on: bool) -> Vec<u8> {
    harmony_voicing_mode(
        chord, root, key, ext_on,
        key.map(|t| Mode::default_for(t.minor)),
    )
}

/// Variante MODE-AWARE de `harmony_voicing` (extensions 9e/6e du mode).
pub fn harmony_voicing_mode(
    chord: &[u8], root: u8, key: Option<Tonality>, ext_on: bool, mode: Option<Mode>,
) -> Vec<u8> {
    let mut v = voicing_regroupe(chord);
    if ext_on {
        if let Some(ext) = diatonic_extension_mode(&v, root, key, mode) {
            v.push(ext);
        }
    }
    v
}

/// Programmes GM des sons TENUS de la balise `<NAPPES>` : VIOLONS
/// (String Ensemble 2 = GM 48, le défaut de la piste Nappes de l'app) et
/// Pad 2 (warm) = GM 89.
pub const NAPPES_PROG_VIOLONS: u16 = 48;
pub const NAPPES_PROG_PAD: u16 = 89;
/// Fenêtre de registre du voicing CONDUIT des nappes tenues (C3 … C6).
const PAD_VOICING_LO: i32 = 48;
const PAD_VOICING_HI: i32 = 84;

/// RE-VOICING « CONDUITE DE VOIX » d'un accord TENU (nappes violons/pad) :
/// chaque note de `voicing` est placée à l'octave la plus PROCHE d'une note du
/// voicing PRÉCÉDENT (renversement choisi pour lier les accords, sans saut de
/// registre), dans la fenêtre [`PAD_VOICING_LO`, `PAD_VOICING_HI`]. Le résultat
/// est trié du grave à l'aigu et dédoublonné. Sans voicing précédent : `voicing`
/// rendu tel quel (position de départ).
pub fn pad_voicing(voicing: &[u8], prev: Option<&[u8]>) -> Vec<u8> {
    if voicing.is_empty() {
        return Vec::new();
    }
    let Some(prev) = prev.filter(|p| !p.is_empty()) else {
        return voicing.to_vec();
    };
    let mut out: Vec<u8> = Vec::with_capacity(voicing.len());
    for &n in voicing {
        let pc = (n % 12) as i32;
        // Candidats = toutes les octaves de la classe de hauteur dans la fenêtre.
        let mut best = (60 + (pc - 60).rem_euclid(12)) as u8; // repli : autour de C4
        let mut best_d = i32::MAX;
        let mut v = PAD_VOICING_LO + (pc - PAD_VOICING_LO).rem_euclid(12);
        while v <= PAD_VOICING_HI {
            // Distance à la note PRÉCÉDENTE la plus proche (conduite de voix).
            let d = prev
                .iter()
                .map(|&p| (v - p as i32).abs())
                .min()
                .unwrap_or(i32::MAX / 2);
            if d < best_d {
                best_d = d;
                best = v as u8;
            }
            v += 12;
        }
        out.push(best);
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Programme GM du son TENU demandé par la balise `<NAPPES>` : violons
/// (GM 48) par défaut, Pad 2 (warm, GM 89) si la balise porte le mot « PAD ».
/// `None` si la structure ne contient aucune balise `<NAPPES>`.
pub fn nappes_tag_program(structure: &[StructEv]) -> Option<u16> {
    let mut out: Option<u16> = None;
    for ev in structure {
        if let Some(m) = &ev.mark {
            if annot_kind(m) == AnnotKind::Nappes {
                out = Some(if has_words(m, &["PAD"]) {
                    NAPPES_PROG_PAD
                } else {
                    NAPPES_PROG_VIOLONS
                });
            }
        }
    }
    out
}

/// Configuration d'une piste pour le render.
/// Similaire à midi::TrackCfg mais sans Option (valeurs requises).
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct TrackCfg {
    pub channel: u8,    // Canal MIDI
    pub program: u16,   // Program change (instrument GM)
    pub volume: u8,     // Volume (0-127)
    pub mute: bool,     // Mute — si true, la piste est silencieuse
    /// Piste percussion (kit drums) sur un canal ≠ 9 : programmée via la
    /// banque percussion GM2 (bank select 128) + kit Standard (program 0).
    pub drums: bool,
    /// Bank select drums (CC0 MSB / CC32 LSB) — kits alternatifs (ex. Roland).
    pub bank_msb: u8,
    pub bank_lsb: u8,
    pub fx: crate::dsp::Fx,  // Effets par piste (reverb/chorus/delay/drive)
    /// TRANSPOSITION GLOBALE de la piste (demi-tons, −36..+36). Toutes les
    /// notes de la piste sont décalées chromatiquement au rendu / à la
    /// lecture. JAMAIS appliquée aux pistes de percussion (hauteur des kits
    /// GM — canal 9 natif ou piste marquée `drums`). 0 = aucun décalage.
    pub transpose: i32,
}

/// Normalise une valeur de banque MIDI : 128 (« banque percussion » du
/// sélecteur chordZIC) → 127, par DÉCRÉMENT. MIDI n'accepte que 0..127 sur
/// CC0/CC32 ; un masquage `& 0x7F` transformerait 128 en 0 (banque ignorée).
pub fn normalize_bank(v: u8) -> u8 {
    // 1-based (sélecteur de kit) → 0-based : 1 → 0, 128 → 127.
    if v == 0 { 0 } else { (v - 1).min(127) }
}

/// Constructeurs de piste (refacto 24/09/2026).
///
/// Avant : quatorze littéraux `TrackCfg { .. }` recopiaient les mêmes sept
/// champs (dont `bank_msb: 0, bank_lsb: 0, fx: Default::default()` à chaque
/// fois) — un champ ajouté à la struct obligeait à repasser partout, et deux
/// littéraux pouvaient diverger en silence. Les setters chaînables couvrent
/// le mapping des requêtes (champs optionnels du payload front).
impl TrackCfg {
    /// Piste MÉLODIQUE : instrument GM (`program`), volume, non muette, sans kit.
    pub fn melodic(channel: u8, program: u16, volume: u8) -> Self {
        Self {
            channel,
            program,
            volume,
            mute: false,
            drums: false,
            bank_msb: 0,
            bank_lsb: 0,
            fx: crate::dsp::Fx::default(),
            transpose: 0,
        }
    }

    /// Piste de PERCUSSION (kit drums) portée par `channel` (≠ 9 : la
    /// « Percus »). `program` = kit (0 = Standard) ; kits alternatifs via
    /// `.bank(msb, lsb)`.
    pub fn drums(channel: u8, program: u16, volume: u8) -> Self {
        Self { drums: true, ..Self::melodic(channel, program, volume) }
    }

    /// Mode percussion ON/OFF (chaînable) — pour le mapping d'un payload où
    /// `drums` n'est pas connu à la construction.
    pub fn percus(mut self, on: bool) -> Self {
        self.drums = on;
        self
    }

    /// Piste muette ou non (le rendu ignore les pistes muettes).
    pub fn mute(mut self, mute: bool) -> Self {
        self.mute = mute;
        self
    }

    /// Bank select drums (CC0 MSB / CC32 LSB) — kits alternatifs (ex. Roland).
    pub fn bank(mut self, msb: u8, lsb: u8) -> Self {
        self.bank_msb = normalize_bank(msb);
        self.bank_lsb = normalize_bank(lsb);
        self
    }

    /// Effets par piste (reverb/chorus/delay/drive).
    pub fn fx(mut self, fx: crate::dsp::Fx) -> Self {
        self.fx = fx;
        self
    }

    /// TRANSPOSITION GLOBALE de la piste (demi-tons, −36..+36). Bornée à la
    /// plage demandée ; sans effet sur les pistes de percussion (voir
    /// `transpose_of`).
    pub fn transpose(mut self, semi: i32) -> Self {
        self.transpose = semi.clamp(-36, 36);
        self
    }
}

/// TRANSPOSITION d'une piste : nombre de demi-tons à appliquer au canal
/// `channel`, ou 0 si la piste n'existe pas / est une piste de percussion.
///
/// Les pistes de percussion (canal 9 natif, ou piste marquée `drums`) ne sont
/// JAMAIS transposées : une note de kit GM n'a pas de hauteur musicale — la
/// décaler produirait un autre instrument, pas une transposition.
/// Fonction pure (testée).
pub fn transpose_of(tracks: &[TrackCfg], channel: u8) -> i32 {
    if channel == CH_DRUMS {
        return 0;
    }
    match tracks.iter().find(|t| t.channel == channel) {
        Some(t) if !t.drums => t.transpose.clamp(-36, 36),
        _ => 0,
    }
}

/// Applique la TRANSPOSITION GLOBALE des pistes à une liste de notes :
/// chaque note est décalée des demi-tons de sa piste (clamp 0..127). Les
/// pistes de percussion sont ignorées. Fonction pure (testée).
pub fn apply_transpose(notes: &mut [CustomNote], tracks: &[TrackCfg]) {
    for n in notes.iter_mut() {
        let d = transpose_of(tracks, n.channel);
        if d != 0 {
            n.pitch = (n.pitch as i32 + d).clamp(0, 127) as u8;
        }
    }
}

impl Default for RenderCfg {
    fn default() -> Self {
        Self {
            tempo: 120.0, pattern: "rock".into(), groove: "ternaire".into(), walking: false, sig: "4/4".into(), lead_inst: 51,
            seed: None,
            structure: Vec::new(),
            tempo_map: Vec::new(),
            reggae: crate::reggae::ReggaeVars::default(),
            mode: None,
            salsa: crate::salsa::SalsaVars::default(),
            jazz: crate::jazz::JazzVars::default(),
            kit: None,
            kits: Default::default(),
            tonality: None,
            diatonic_ext: false,
            use432: false,
            tracks: vec![
                TrackCfg::melodic(0, 51, 60),
                TrackCfg::melodic(2, 33, 70),
                TrackCfg::melodic(3, 48, 60),
                TrackCfg::melodic(9, 1, 90),
                TrackCfg::melodic(4, 2, 50),
                // PERCUS : piste drums sur un canal ≠ 9 — générée
                // automatiquement en reggae/jazz (cycle de 8 mesures
                // ternaire/binaire, bongos/congas/cabasa/cowbell/vibraslap).
                // Volume aligné sur la basse (70).
                TrackCfg::drums(1, 0, 80),
            ],
        }
    }
}

/// Constructeur fluide de `RenderCfg` (pattern **Builder**) : évite de
/// répéter les quinze champs à chaque construction (mapping des requêtes,
/// tests) tout en gardant des DÉFAUTS cohérents pour tout champ non réglé.
///
/// `RenderCfg::builder().tempo(133).pattern("reggae").build()`
pub struct RenderCfgBuilder {
    cfg: RenderCfg,
}

impl RenderCfgBuilder {
    pub fn tempo(mut self, v: f64) -> Self { self.cfg.tempo = v; self }
    pub fn pattern(mut self, v: impl Into<String>) -> Self { self.cfg.pattern = v.into(); self }
    pub fn groove(mut self, v: impl Into<String>) -> Self { self.cfg.groove = v.into(); self }
    pub fn tempo_map(mut self, v: Vec<(f64, f64)>) -> Self { self.cfg.tempo_map = v; self }
    pub fn walking(mut self, v: bool) -> Self { self.cfg.walking = v; self }
    pub fn sig(mut self, v: impl Into<String>) -> Self { self.cfg.sig = v.into(); self }
    pub fn lead_inst(mut self, v: u16) -> Self { self.cfg.lead_inst = v; self }
    pub fn tracks(mut self, v: Vec<TrackCfg>) -> Self { self.cfg.tracks = v; self }
    pub fn seed(mut self, v: Option<u64>) -> Self { self.cfg.seed = v; self }
    pub fn structure(mut self, v: Vec<StructEv>) -> Self { self.cfg.structure = v; self }
    pub fn reggae(mut self, v: crate::reggae::ReggaeVars) -> Self { self.cfg.reggae = v; self }
    pub fn mode(mut self, v: Option<Mode>) -> Self { self.cfg.mode = v; self }
    pub fn salsa(mut self, v: crate::salsa::SalsaVars) -> Self { self.cfg.salsa = v; self }
    pub fn jazz(mut self, v: crate::jazz::JazzVars) -> Self { self.cfg.jazz = v; self }
    pub fn kit(mut self, v: Option<String>) -> Self { self.cfg.kit = v; self }
    pub fn kits(mut self, v: std::collections::HashMap<u8, String>) -> Self { self.cfg.kits = v; self }
    pub fn tonality(mut self, v: Option<Tonality>) -> Self { self.cfg.tonality = v; self }
    pub fn diatonic_ext(mut self, v: bool) -> Self { self.cfg.diatonic_ext = v; self }
    pub fn use432(mut self, v: bool) -> Self { self.cfg.use432 = v; self }
    /// Termine la construction.
    pub fn build(self) -> RenderCfg { self.cfg }
}

/// Convertit un temps (beats) en SECONDES en tenant compte de la carte de
/// tempi : intégration par morceaux, la dernière entrée de beat ≤ position
/// donnant le tempo en vigueur. `tempo` sert de valeur avant la première
/// entrée (et si la carte est vide).
/// BPM en vigueur au beat donné : dernier événement de beat ≤ position.
/// Sert au DÉCOMPTE d'enregistrement (le décompte doit être au tempo qui
/// s'appliquera à la tête de lecture, pas au tempo du début du morceau).
pub fn bpm_at(beat: f64, tempo: f64, map: &[(f64, f64)]) -> f64 {
    let mut bpm = tempo.max(1.0);
    for (b, v) in map { if *b <= beat + 1e-9 && *v > 0.0 { bpm = *v; } }
    bpm
}

/// Microsecondes par noire pour le meta-event MIDI 0x51.
/// Grille EFFECTIVE historique : floor(60e6 / bpm). Pour un BPM entier, le
/// résultat est identique à l'ancienne division entière (133 → 451127 µs).
/// Pour un BPM décimal (ex. 172.65 → 347523 µs), l'erreur est < 1 µs/noire.
pub fn tempo_micros(bpm: f64) -> u32 {
    // Compatibilité historique : tempo nul/invalide → repli 1 BPM (max(1)),
    // comme l'ancienne division entière. Les bornes UI empêchent ce cas.
    let b = if bpm.is_finite() && bpm > 0.0 { bpm } else { 1.0 };
    let us = (60_000_000.0 / b).floor();
    us.max(1.0) as u32
}

pub fn beat_to_sec(beat: f64, tempo: f64, map: &[(f64, f64)]) -> f64 {
    let mut sec = 0.0;
    let mut b0 = 0.0;
    let mut bpm = tempo.max(1.0);
    for (b, v) in map {
        if *b <= 0.0 { bpm = (*v).max(1.0); continue; }
        if *b >= beat { break; }
        sec += (b - b0) * 60.0 / bpm;
        b0 = *b;
        bpm = (*v).max(1.0);
    }
    sec + (beat - b0).max(0.0) * 60.0 / bpm
}

/// INVERSE de `beat_to_sec` : secondes → temps (beats), carte des tempi incluse.
/// Utilisé par l'automatisation temps réel (position courante → valeur de courbe).
pub fn sec_to_beat(sec: f64, tempo: f64, map: &[(f64, f64)]) -> f64 {
    let mut acc = 0.0f64;
    let mut b0 = 0.0f64;
    let mut bpm = tempo.max(1.0);
    for (b, v) in map {
        if *b <= 0.0 { bpm = (*v).max(1.0); continue; }
        let seg = (b - b0) * 60.0 / bpm;
        if acc + seg >= sec {
            return b0 + (sec - acc) * bpm / 60.0;
        }
        acc += seg;
        b0 = *b;
        bpm = (*v).max(1.0);
    }
    b0 + (sec - acc).max(0.0) * bpm / 60.0
}

impl RenderCfg {
    /// Démarre un `RenderCfg` depuis les DÉFAUTS (voir `RenderCfgBuilder`).
    pub fn builder() -> RenderCfgBuilder { RenderCfgBuilder { cfg: RenderCfg::default() } }
}

/// Nature d'une annotation `** …` du champ d'édition : instruction musicale
/// reconnue (fill / break) ou texte libre (paroles) → ignoré.
/// Style musical LOCALISÉ par une annotation de plage (`<REGGAE>`,
/// `<JAZZ DRUMS>`, `<SALSA BASSE>`…). Permet de générer UN instrument (ou
/// tous) dans un style différent du pattern global du morceau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleKind {
    Reggae,
    Jazz,
    Salsa,
}

impl StyleKind {
    /// Clé de style = valeur de `RenderCfg::pattern` utilisée par les
    /// générateurs (`patterns.rs`, `salsa.rs`).
    pub fn key(self) -> &'static str {
        match self {
            StyleKind::Reggae => "reggae",
            StyleKind::Jazz => "jazz",
            StyleKind::Salsa => "salsa",
        }
    }
}

/// ISOLATION d'un instrument (`<BASS ONLY>`, `<ONLY SKANK>`…) : seul cet
/// instrument joue sur la plage. `Drums` reste géré par `drums_only`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnlyKind {
    Bass,
    Skank,
    Lead,
    Nappes,
    Percus,
    Accent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotKind {
    None,
    Fill,
    Break,
    /// BREAK « cymbales » (variante reggae) : caisse claire + crash sur
    /// 2 temps, puis la mesure SUIVANTE reprend SANS cymbales (ni « pêches »).
    BreakCymbal,
    DrumsOnly,
    NoDrums,
    Build,
    Drop,
    Shot,
    Solo,
    Vamp,
    Stab,
    Riff,
    /// GIMIC : figure de piano (motif à deux voix) calée sur l'accord.
    Gimic,
    /// WB / WALKING BASS : ligne de walking LOCALISÉE (annotation `** WB` ou
    /// plage `<WB>…</WB>`) — active la ligne de walking sur la/les mesure(s)
    /// même si le walking global du morceau est désactivé.
    Wb,
    /// NO SKANK : coupe la pompe/skank du lead (canal 0) sur la plage.
    NoSkank,
    /// NO BASS : coupe la basse (canal 2) sur la plage.
    NoBass,
    /// NAPPES : force la piste Nappes (canal 3) sur la plage, avec un son
    /// TENU (violons GM 48, ou Pad 2 (warm) GM 89 si la balise porte « PAD »).
    Nappes,
    // ── STYLES LOCAUX (18/10/2026) ───────────────────────────────────
    /// `<REGGAE>` / `<JAZZ>` / `<SALSA>` : TOUS les instruments de la plage
    /// sont générés dans ce style (pistes manquantes créées côté frontend).
    StyleReggae,
    StyleJazz,
    StyleSalsa,
    /// `<REGGAE DRUMS>` / `<JAZZ DRUMS>` / `<SALSA DRUMS>` : seule la
    /// BATTERIE (canal 9) est générée dans ce style.
    StyleReggaeDrums,
    StyleJazzDrums,
    StyleSalsaDrums,
    /// `<REGGAE BASSE>` / `<JAZZ BASSE>` / `<SALSA BASSE>` : seule la
    /// BASSE (canal 2) est générée dans ce style.
    StyleReggaeBass,
    StyleJazzBass,
    StyleSalsaBass,
    // ── ISOLATIONS (`<BASS ONLY>`, `<ONLY SKANK>`…) ───────────────────
    OnlyBass,
    OnlySkank,
    OnlyLead,
    OnlyNappes,
    OnlyPercus,
    OnlyAccent,
    // ── MUTES par instrument (`<CUT LEAD>`, `<MUTE NAPPES>`…) ─────────
    NoLead,
    NoPercus,
    NoNappes,
    NoAccent,
    // ── RÉACTIVATIONS (`<LEAD ON>` annule un `<CUT LEAD>`) ────────────
    OnLead,
    OnBass,
    OnDrums,
    OnPercus,
    OnNappes,
    OnAccent,
    OnSkank,
    // ── TRANSPOSITION LOCALE / DYNAMIQUE ──────────────────────────────
    Transpo,
    Dynamics,
    // ── MODES MUSICAUX (section locale) ──────────────────────────────
    ModeIonian,
    ModeDorian,
    ModePhrygian,
    ModeLydian,
    ModeMixolydian,
    ModeAeolian,
    ModeLocrian,
}

/// Pliage d'un caractère accentué (français) vers son équivalent ASCII
/// MAJUSCULE — pour que « Montée » matche le mot-clé « MONTEE ».
fn fold_ascii(c: char) -> char {
    match c {
        'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' | 'À' | 'Â' | 'Ä' | 'Á' | 'Ã' | 'Å' => 'A',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'E',
        'î' | 'ï' | 'í' | 'ì' | 'Î' | 'Ï' | 'Í' | 'Ì' => 'I',
        'ô' | 'ö' | 'ó' | 'ò' | 'õ' | 'Ô' | 'Ö' | 'Ó' | 'Ò' | 'Õ' => 'O',
        'û' | 'ü' | 'ú' | 'ù' | 'Û' | 'Ü' | 'Ú' | 'Ù' => 'U',
        'ç' | 'Ç' => 'C',
        'ñ' | 'Ñ' => 'N',
        _ => c.to_ascii_uppercase(),
    }
}

/// Vrai si l'annotation contient la SUITE DE MOTS `words` en MOTS ENTIERS
/// (insensible à la casse, accents pliés, séparateurs non alphanumériques
/// ignorés).
///
/// Remplace l'ancien test de sous-chaîne : « ROLL » ne doit PAS matcher
/// « ROLLING STONE » — seules les vraies instructions agissent.
fn has_words(text: &str, words: &[&str]) -> bool {
    let norm: String = text
        .chars()
        .map(|c| {
            let u = fold_ascii(c);
            if u.is_ascii_alphanumeric() { u } else { ' ' }
        })
        .collect();
    let tokens: Vec<&str> = norm.split_whitespace().collect();
    if words.is_empty() || tokens.len() < words.len() {
        return false;
    }
    tokens.windows(words.len()).any(|w| w == words)
}

/// Nom de la SECTION (balise `<Intro>`, `<Couplet>`…) couvrant la mesure
/// `mes` — la balise la plus récente dont le temps de départ est ≤ au début de
/// la mesure. `None` si aucune balise ne précède la mesure (morceau sans
/// structure, ou avant la première balise).
///
/// Sert au moteur d'APPRENTISSAGE : un profil par section (intro, couplet…)
/// a PRIORITÉ sur le profil global quand la mesure tombe dans la section.
pub fn section_name_at(structure: &[StructEv], mes: u32, bpb: f64) -> Option<&str> {
    if structure.is_empty() || bpb <= 0.0 {
        return None;
    }
    let debut = mes as f64 * bpb;
    let mut best: Option<&StructEv> = None;
    for ev in structure {
        if ev.tag.is_none() || ev.beat > debut + 1e-9 {
            continue;
        }
        match best {
            Some(b) if b.beat >= ev.beat => {}
            _ => best = Some(ev),
        }
    }
    best.and_then(|e| e.tag.as_deref())
}

/// TYPE de section musicale (`<Intro>`, `<Couplet>`, `<Refrain>`…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Intro,
    Verse,
    Chorus,
    Bridge,
    Solo,
    Final,
    Transition,
    Interlude,
    Unknown,
}

impl SectionKind {
    /// Clé stable pour les tables de profils issues du corpus.
    pub fn key(self) -> &'static str {
        match self {
            SectionKind::Intro => "INTRO",
            SectionKind::Verse => "VERSE",
            SectionKind::Chorus => "CHORUS",
            SectionKind::Bridge => "BRIDGE",
            SectionKind::Solo => "SOLO",
            SectionKind::Final => "FINAL",
            SectionKind::Transition => "TRANSITION",
            SectionKind::Interlude => "INTERLUDE",
            SectionKind::Unknown => "UNKNOWN",
        }
    }
}

/// Profil de DENSITÉ d'une section — calibré sur 45 morceaux JSON enregistrés
/// (mesures avec sections + `pianoNotes`). Gains ≤ 1 : on ALLÈGE les parties
/// optionnelles, on n'ajoute pas de notes. La salsa n'est jamais filtrée
/// (fidélité au relevé).
#[derive(Debug, Clone, Copy)]
pub(crate) struct SectionProfile {
    pub(crate) lead: f64,
    pub(crate) accent: f64,
    pub(crate) percus: f64,
    pub(crate) bass_ghost: f64,
    pub(crate) drum_orn: f64,
    pub(crate) nappes: f64,
}

fn section_profile(kind: SectionKind) -> SectionProfile {
    match kind {
        // Intro : lead/accent plus rares, nappes présentes (relevé : 9,3 lead
        // et 4,8 accent par mesure contre 11,6 / 6,5 en couplet).
        SectionKind::Intro => SectionProfile {
            lead: 0.80, accent: 0.74, percus: 0.94,
            bass_ghost: 1.0, drum_orn: 1.0, nappes: 1.0,
        },
        // Couplet : référence.
        SectionKind::Verse => SectionProfile {
            lead: 1.0, accent: 1.0, percus: 1.0,
            bass_ghost: 1.0, drum_orn: 1.0, nappes: 1.0,
        },
        // Refrain : lead/accent légèrement allégés, percus un peu moins.
        SectionKind::Chorus => SectionProfile {
            lead: 0.91, accent: 0.92, percus: 0.95,
            bass_ghost: 1.0, drum_orn: 1.0, nappes: 0.5,
        },
        // Pont : plein (le relevé est plus dense que le couplet).
        SectionKind::Bridge => SectionProfile {
            lead: 1.0, accent: 1.0, percus: 1.0,
            bass_ghost: 1.0, drum_orn: 1.0, nappes: 1.0,
        },
        // Partie / solo : drums et percus allégés, lead/accent portés.
        SectionKind::Solo => SectionProfile {
            lead: 1.0, accent: 1.0, percus: 0.91,
            bass_ghost: 0.75, drum_orn: 0.87, nappes: 0.0,
        },
        // Final : percus ≈ 50 %, nappes quasi absentes, lead/basse allégés.
        SectionKind::Final => SectionProfile {
            lead: 0.91, accent: 0.98, percus: 0.50,
            bass_ghost: 0.50, drum_orn: 1.0, nappes: 0.2,
        },
        // Changement / pré-couplet : transition, basse plus sobre.
        SectionKind::Transition => SectionProfile {
            lead: 0.84, accent: 0.93, percus: 1.0,
            bass_ghost: 0.50, drum_orn: 1.0, nappes: 0.0,
        },
        // Interlude : plein, sans nappes.
        SectionKind::Interlude => SectionProfile {
            lead: 1.0, accent: 0.98, percus: 0.98,
            bass_ghost: 1.0, drum_orn: 1.0, nappes: 0.0,
        },
        SectionKind::Unknown => SectionProfile {
            lead: 1.0, accent: 1.0, percus: 1.0,
            bass_ghost: 1.0, drum_orn: 1.0, nappes: 1.0,
        },
    }
}

/// Reconnaît le TYPE d'une balise de section (synonymes, casse, accents).
pub(crate) fn section_kind_of(name: &str) -> SectionKind {
    let t = tokens_of(name);
    let has = |w: &str| t.iter().any(|x| x == w);
    if has("INTRO") || has("INTRODUCTION") || has("INTROD") {
        SectionKind::Intro
    } else if has("CHANGEMENT") || has("TRANSITION") || has("PRE") || has("PRECOUPLET") {
        // « Pré-couplet » / « pré-refrain » : transition, AVANT le mot
        // couplet/refrain qu'ils contiennent.
        SectionKind::Transition
    } else if has("COUPLET") || has("VERSE") || has("STROPHE") {
        SectionKind::Verse
    } else if has("REFRAIN") || has("CHORUS") {
        SectionKind::Chorus
    } else if has("PONT") || has("BRIDGE") {
        SectionKind::Bridge
    } else if has("SOLO") || has("PARTIE") || has("PART") {
        SectionKind::Solo
    } else if has("FINAL") || has("OUTRO") || has("FIN") || has("CODA") || has("ENDING") {
        SectionKind::Final
    } else if has("INTERLUDE") {
        SectionKind::Interlude
    } else {
        SectionKind::Unknown
    }
}

/// TABLE de profils de section issue du CORPUS (pattern → type → gains).
/// Remplie au démarrage et à chaque `/learn` ; vide = profils statiques.
type SectionProfileTable =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, SectionProfile>>;

static SECTION_PROFILES: std::sync::OnceLock<
    std::sync::RwLock<Option<SectionProfileTable>>,
> = std::sync::OnceLock::new();

fn section_table() -> &'static std::sync::RwLock<Option<SectionProfileTable>> {
    SECTION_PROFILES.get_or_init(|| std::sync::RwLock::new(None))
}

/// Installe les profils calculés depuis le corpus (démarrage / `/learn`).
pub(crate) fn set_section_profiles(table: SectionProfileTable) {
    if let Ok(mut g) = section_table().write() {
        *g = Some(table);
    }
}

/// Vide la table (retour aux profils statiques) — tests / reset.
#[allow(dead_code)]
pub(crate) fn clear_section_profiles() {
    if let Ok(mut g) = section_table().write() {
        *g = None;
    }
}

/// Profil EFFECTIF : corpus si disponible pour ce pattern et ce type de
/// section, sinon profil statique calibré.
fn section_profile_for(pattern: &str, kind: SectionKind) -> SectionProfile {
    if let Ok(g) = section_table().read() {
        if let Some(table) = g.as_ref() {
            if let Some(by_kind) = table.get(pattern) {
                if let Some(p) = by_kind.get(kind.key()) {
                    return *p;
                }
            }
        }
    }
    section_profile(kind)
}

/// TRANSPOSITION LOCALE (`** Transpo +4`) : décale toutes les pistes MIDI
/// SAUF batteries/percussions. Appliquée après génération, avant les filtres.
fn appliquer_transpositions(out: &mut [CustomNote], cfg: &RenderCfg, bpb: f64) {
    if cfg.structure.is_empty() { return; }
    for n in out.iter_mut() {
        let mes = (n.start_time / bpb).floor() as u32;
        let sf = cfg.struct_flags(mes, bpb);
        if let Some(t) = sf.transpose {
            let is_drum = n.channel == CH_DRUMS
                || cfg.tracks.iter().any(|tr| tr.channel == n.channel && tr.drums);
            if !is_drum {
                n.pitch = (n.pitch as i32 + t).clamp(0, 127) as u8;
            }
        }
    }
}

/// DYNAMIQUE GLOBALE (`<DOUX>`, `<FORT>`, `<CRESC>`…) : module la VÉLOCITÉ
/// de toutes les pistes de la mesure, y compris batterie/percussions.
fn appliquer_dynamique(out: &mut [CustomNote], cfg: &RenderCfg, bpb: f64) {
    if cfg.structure.is_empty() { return; }
    for n in out.iter_mut() {
        let mes = (n.start_time / bpb).floor() as u32;
        let sf = cfg.struct_flags(mes, bpb);
        if let Some(g) = sf.dyn_gain {
            n.velocity = ((n.velocity as f64) * g).round().clamp(1.0, 127.0) as u8;
        }
    }
}

/// Décision déterministe de garder une note optionnelle (gain 0..1).
fn keep_with_gain(seed: u64, mes: u32, ch: u8, start: f64, pitch: u8, gain: f64) -> bool {
    if gain >= 0.999 { return true; }
    if gain <= 0.0 { return false; }
    let h = mix64(
        seed
            ^ (mes as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ ((ch as u64) << 40)
            ^ ((pitch as u64) << 24)
            ^ ((start * 96.0) as u64),
    );
    (h % 1000) < (gain * 1000.0).round() as u64
}

/// Applique les profils de SECTION aux notes générées (avant les filtres de
/// break). N'allège QUE les parties optionnelles : lead, accent, percus,
/// ornements de batterie, ghosts de basse et nappes. La salsa est laissée
/// intacte (rythme et montuno figés sur le relevé).
fn appliquer_sections(out: &mut Vec<CustomNote>, cfg: &RenderCfg, bpb: f64, seed: u64) {
    if cfg.structure.is_empty() { return; }
    out.retain(|n| {
        let mes = (n.start_time / bpb).floor() as u32;
        let Some(name) = section_name_at(&cfg.structure, mes, bpb) else { return true; };
        let kind = section_kind_of(name);
        let p = section_profile_for(cfg.pattern.as_str(), kind);
        let sf = cfg.struct_flags(mes, bpb);
        let is_percus = n.channel != CH_DRUMS
            && cfg.tracks.iter().any(|t| t.channel == n.channel && t.drums);
        let style = match n.channel {
            CH_LEAD | CH_PIANO => sf.style,
            CH_BASS => sf.style_bass.or(sf.style),
            CH_DRUMS => sf.style_drums.or(sf.style),
            1 if is_percus => sf.style,
            _ if is_percus => sf.style,
            _ => sf.style,
        };
        let style_key = style.map(StyleKind::key).unwrap_or(cfg.pattern.as_str());
        if style_key == "salsa" { return true; }
        let gain = match n.channel {
            CH_LEAD => p.lead,
            CH_ACC => p.accent,
            CH_STR => p.nappes,
            CH_DRUMS => {
                if matches!(n.pitch, 42 | 44 | 46 | 49 | 51 | 52 | 53 | 55 | 57 | 59) {
                    p.drum_orn
                } else { 1.0 }
            }
            CH_BASS => {
                if n.duration <= 0.2 { p.bass_ghost } else { 1.0 }
            }
            _ if is_percus => p.percus,
            _ => 1.0,
        };
        keep_with_gain(seed, mes, n.channel, n.start_time, n.pitch, gain)
    });
}

/// Valeur d'une annotation de TRANSPOSITION : `+4`, `-3`, `4` (demi-tons,
/// |v| ≤ 36). None si aucun nombre exploitable.
fn transpose_value(text: &str) -> Option<i32> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '+' || chars[i] == '-' {
            let sign = if chars[i] == '-' { -1 } else { 1 };
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() { j += 1; }
            let start = j;
            while j < chars.len() && chars[j].is_ascii_digit() { j += 1; }
            if j > start {
                let digits: String = chars[start..j].iter().collect();
                if let Ok(v) = digits.parse::<i32>() {
                    let v = sign * v;
                    if v.abs() <= 36 { return Some(v); }
                }
            }
        }
        i += 1;
    }
    // Sans signe : un nombre isolé 1..36 (positif).
    for w in tokens_of(text) {
        if let Ok(v) = w.parse::<i32>() {
            if (1..=36).contains(&v) { return Some(v); }
        }
    }
    None
}

/// Gain de DYNAMIQUE d'une annotation : valeurs fixes (p/pp/mp/f/ff) ou
/// rampe (CRESC / DIM) interpolée sur la plage encadrante.
fn dynamics_gain(text: &str, start: f64, end: f64, mes_debut: f64) -> Option<f64> {
    let t = tokens_of(text);
    let has = |w: &str| t.iter().any(|x| x == w);
    if has("PP") { return Some(0.55); }
    if has("P") || has("PIANO") || has("DOUX") || has("SOFT") { return Some(0.70); }
    if has("MP") || has("MEZZO") || has("MOYEN") { return Some(0.85); }
    if has("MF") { return Some(1.0); }
    if has("FF") || has("FORTISSIMO") || (has("TRES") && has("FORT")) { return Some(1.30); }
    if has("F") || has("FORT") || has("FORTE") { return Some(1.15); }
    let ramp = if has("CRESC") {
        Some((0.70, 1.20))
    } else if has("DIM") || has("DIMINUENDO") || has("DECRESCENDO") {
        Some((1.20, 0.70))
    } else {
        None
    };
    ramp.map(|(a, b)| {
        let span = (end - start).max(1e-9);
        let p = ((mes_debut - start) / span).clamp(0.0, 1.0);
        a + (b - a) * p
    })
}

/// Reconnaît les annotations MUSICALES du champ d'édition. Vocabulaire
/// volontairement restreint : les paroles libres (`** Bébé je t'aime`) ne
/// déclenchent rien — seules les instructions explicites agissent.
///
/// Vocabulaire validé par Eric (11/09/2026) — matching MOT ENTIER :
///   · FILL / ROLL / TOM FILL            → fill de batterie
///   · BREAK / STOP / TACET / SILENCE    → coupure mélodique
///   · DRUMS ONLY / BATTERIE SEULE       → seul le rythme joue
///   · NO DRUMS / SANS BATT              → batterie muette, mélodique gardé
///   · BUILD / BUILD-UP / MONTE / CRESCENDO → montée
///   · DROP                              → retour plein + crash
///   · SHOT                              → coup d'arrêt + crash
///   · SOLO                              → lead en avant (comping off)
///   · VAMP                              → comping seul (lead off)
///   · STAB                              → accord court accentué
///   · RIFF                              → motif répété au lead
///   · WB / WALKING                      → walking bass localisée
///   · NO SKANK                          → coupe la pompe/skank du lead
///   · NO BASS                           → coupe la basse
///   · NAPPES [PAD]                      → force la piste Nappes (son tenu)
/// Tokenise un libellé d'annotation (accents pliés, casse ignorée).
fn tokens_of(text: &str) -> Vec<String> {
    text.chars()
        .map(|c| {
            let u = fold_ascii(c);
            if u.is_ascii_alphanumeric() { u } else { ' ' }
        })
        .collect::<String>()
        .split_whitespace()
        .map(|w| w.to_string())
        .collect()
}

/// Groove d'une balise de STYLE LOCAL : `T`/`TERNAIRE` → ternaire ; `B`/
/// `BINAIRE` **ou absent** → binaire (règle Eric 20/10/2026).
fn style_ternaire_from(text: &str) -> bool {
    let t = tokens_of(text);
    let has = |w: &str| t.iter().any(|x| x == w);
    has("T") || has("TERNAIRE") || has("TERNARY") || has("TRIPLET")
        || has("TRIPLETS") || has("SWING")
}

/// Reconnaît les annotations MUSICALES du champ d'édition.
///
/// PARSEUR RÉSILIENT (Eric 20/10/2026) : le vocabulaire est combinatoire et
/// l'ORDRE DES MOTS est libre.
/// - **STYLES LOCAUX** : `REGGAE` / `JAZZ` / `SALSA` ± `DRUMS`/`BATTERIE`/
///   `PERCUS` ou `BASSE`/`BASS`, ± `T` (ternaire) / `B` (binaire, défaut).
/// - **MUTE** : `NO`, `SANS`, `MUTE`, `MUET`, `COUPE`, `OFF`, `CUT`, `STOP`,
///   `SILENCE`, `TACET` + instrument (`DRUMS`, `BATTERIE`, `BASS`, `SKANK`…).
/// - **ONLY** : `ONLY`, `SEULE`, `SEULEMENT`, `UNIQUEMENT`, `JUSTE` +
///   instrument (`DRUMS`, `BATTERIE`, `PERCUS`…) → seul le rythme joue.
/// - Le reste (FILL, BREAK, BUILD, DROP, SHOT, SOLO, VAMP, STAB, RIFF,
///   GIMIC, WB/WALKING, NAPPES) est inchangé.
pub fn annot_kind(mark: &str) -> AnnotKind {
    let t = tokens_of(mark);
    let has = |w: &str| t.iter().any(|x| x == w);
    let any = |ws: &[&str]| ws.iter().any(|w| has(w));

    // ── 1) STYLES LOCAUX (avant les mutes : « REGGAE BASS » n'est pas un mute) ──
    if any(&["REGGAE", "JAZZ", "SALSA"]) {
        let style = if has("REGGAE") {
            StyleKind::Reggae
        } else if has("JAZZ") {
            StyleKind::Jazz
        } else {
            StyleKind::Salsa
        };
        let drums = any(&[
            "DRUMS", "DRUM", "BATTERIE", "BATT", "PERCUS", "PERCUSSION", "PERCUSSIONS",
        ]);
        let bass = any(&["BASSE", "BASS"]);
        return match (style, drums, bass) {
            (StyleKind::Reggae, true, _) => AnnotKind::StyleReggaeDrums,
            (StyleKind::Jazz, true, _) => AnnotKind::StyleJazzDrums,
            (StyleKind::Salsa, true, _) => AnnotKind::StyleSalsaDrums,
            (StyleKind::Reggae, false, true) => AnnotKind::StyleReggaeBass,
            (StyleKind::Jazz, false, true) => AnnotKind::StyleJazzBass,
            (StyleKind::Salsa, false, true) => AnnotKind::StyleSalsaBass,
            (StyleKind::Reggae, false, false) => AnnotKind::StyleReggae,
            (StyleKind::Jazz, false, false) => AnnotKind::StyleJazz,
            (StyleKind::Salsa, false, false) => AnnotKind::StyleSalsa,
        };
    }

    // ── 1 bis) MODES MUSICAUX (`<DORIEN>`, `<MIXOLYDIEN>`…) ─────────────
    if let Some(m) = Mode::parse(mark) {
        return match m {
            Mode::Ionian => AnnotKind::ModeIonian,
            Mode::Dorian => AnnotKind::ModeDorian,
            Mode::Phrygian => AnnotKind::ModePhrygian,
            Mode::Lydian => AnnotKind::ModeLydian,
            Mode::Mixolydian => AnnotKind::ModeMixolydian,
            Mode::Aeolian => AnnotKind::ModeAeolian,
            Mode::Locrian => AnnotKind::ModeLocrian,
        };
    }

    // ── 2) MUTE / ONLY — vocabulaire combinatoire, ordre libre ──────────
    let only = any(&["ONLY", "SEUL", "SEULE", "SEULES", "SEULEMENT", "UNIQUEMENT", "JUSTE"]);
    let mute = any(&[
        "NO", "SANS", "MUTE", "MUET", "MUTEZ", "COUPE", "COUPER", "OFF", "CUT",
        "STOP", "SILENCE", "TACET",
    ]);
    let drums = any(&["DRUMS", "DRUM", "BATTERIE", "BATT", "RHYTHM", "RYTHMIQUE"]);
    let percus = any(&["PERCUS", "PERCUSSION", "PERCUSSIONS"]);
    let bass = any(&["BASS", "BASSE"]);
    let skank = any(&["SKANK", "POMPE"]);
    let lead = any(&["LEAD", "MELODIE", "MELODY", "CHANT"]);
    let nappes = has("NAPPES");
    let accent = any(&["ACCENT", "APPUI"]);
    // RÉACTIVATIONS (`<LEAD ON>` annule un `<CUT LEAD>`).
    let on = any(&["ON", "ACTIF", "ACTIVE", "ENABLE"]);
    if on {
        if drums { return AnnotKind::OnDrums; }
        if percus { return AnnotKind::OnPercus; }
        if bass { return AnnotKind::OnBass; }
        if skank { return AnnotKind::OnSkank; }
        if lead { return AnnotKind::OnLead; }
        if nappes { return AnnotKind::OnNappes; }
        if accent { return AnnotKind::OnAccent; }
    }
    if only {
        if drums { return AnnotKind::DrumsOnly; }
        if percus { return AnnotKind::OnlyPercus; }
        if bass { return AnnotKind::OnlyBass; }
        if skank { return AnnotKind::OnlySkank; }
        if lead { return AnnotKind::OnlyLead; }
        if nappes { return AnnotKind::OnlyNappes; }
        if accent { return AnnotKind::OnlyAccent; }
    }
    if mute && drums {
        return AnnotKind::NoDrums;
    }
    if mute && percus {
        return AnnotKind::NoPercus;
    }
    if mute && bass {
        return AnnotKind::NoBass;
    }
    if mute && skank {
        return AnnotKind::NoSkank;
    }
    if mute && lead {
        return AnnotKind::NoLead;
    }
    if mute && nappes {
        return AnnotKind::NoNappes;
    }
    if mute && accent {
        return AnnotKind::NoAccent;
    }

    // ── 3) TRANSPOSITION / DYNAMIQUE ───────────────────────────────────
    if any(&["TRANSPO", "TRANSPOSE"]) {
        return AnnotKind::Transpo;
    }
    if any(&[
        "PP", "P", "DOUX", "SOFT", "MP", "MEZZO", "MOYEN", "MF",
        "FF", "FORTISSIMO", "F", "FORT", "FORTE", "CRESC", "DIM",
        "DIMINUENDO", "DECRESCENDO", "DYNAMIQUE", "DYNAMICS",
    ]) {
        return AnnotKind::Dynamics;
    }

    // ── 4) Autres annotations (les plus spécifiques d'abord) ────────────
    if any(&["BREAK2"]) || (has("BREAK") && has("CYMBAL")) || has("PECHE") {
        AnnotKind::BreakCymbal
    } else if has("BREAK") {
        AnnotKind::Break
    } else if any(&["STOP", "TACET", "SILENCE"]) {
        AnnotKind::Break
    } else if any(&["FILL", "ROLL"]) {
        AnnotKind::Fill
    } else if any(&["BUILD", "MONTE", "MONTEE", "CRESCENDO", "BUILDUP"]) {
        AnnotKind::Build
    } else if has("DROP") {
        AnnotKind::Drop
    } else if has("SHOT") {
        AnnotKind::Shot
    } else if has("SOLO") {
        AnnotKind::Solo
    } else if has("VAMP") {
        AnnotKind::Vamp
    } else if has("STAB") {
        AnnotKind::Stab
    } else if has("RIFF") {
        AnnotKind::Riff
    } else if any(&["GIMIC", "GIMMICK"]) {
        AnnotKind::Gimic
    } else if any(&["WB", "WALKING", "WALK"]) {
        AnnotKind::Wb
    } else if has("NAPPES") {
        AnnotKind::Nappes
    } else {
        AnnotKind::None
    }
}

/// Clé stable d'un type d'annotation (tests de complétude du catalogue —
/// la route `/annotations` envoie directement les fiches d'`annotations_catalog`).
#[cfg(test)]
impl AnnotKind {
    pub fn key(&self) -> &'static str {
        match self {
            AnnotKind::None => "NONE",
            AnnotKind::Fill => "FILL",
            AnnotKind::Break => "BREAK",
            AnnotKind::BreakCymbal => "BREAK_CYMBAL",
            AnnotKind::DrumsOnly => "DRUMS_ONLY",
            AnnotKind::NoDrums => "NO_DRUMS",
            AnnotKind::Build => "BUILD",
            AnnotKind::Drop => "DROP",
            AnnotKind::Shot => "SHOT",
            AnnotKind::Solo => "SOLO",
            AnnotKind::Vamp => "VAMP",
            AnnotKind::Stab => "STAB",
            AnnotKind::Riff => "RIFF",
            AnnotKind::Gimic => "GIMIC",
            AnnotKind::Wb => "WB",
            AnnotKind::NoSkank => "NO_SKANK",
            AnnotKind::NoBass => "NO_BASS",
            AnnotKind::StyleReggae => "REGGAE",
            AnnotKind::StyleJazz => "JAZZ",
            AnnotKind::StyleSalsa => "SALSA",
            AnnotKind::StyleReggaeDrums => "REGGAE_DRUMS",
            AnnotKind::StyleJazzDrums => "JAZZ_DRUMS",
            AnnotKind::StyleSalsaDrums => "SALSA_DRUMS",
            AnnotKind::StyleReggaeBass => "REGGAE_BASSE",
            AnnotKind::StyleJazzBass => "JAZZ_BASSE",
            AnnotKind::StyleSalsaBass => "SALSA_BASSE",
            AnnotKind::OnlyBass => "ONLY_BASS",
            AnnotKind::OnlySkank => "ONLY_SKANK",
            AnnotKind::OnlyLead => "ONLY_LEAD",
            AnnotKind::OnlyNappes => "ONLY_NAPPES",
            AnnotKind::OnlyPercus => "ONLY_PERCUS",
            AnnotKind::OnlyAccent => "ONLY_ACCENT",
            AnnotKind::NoLead => "NO_LEAD",
            AnnotKind::NoPercus => "NO_PERCUS",
            AnnotKind::NoNappes => "NO_NAPPES",
            AnnotKind::NoAccent => "NO_ACCENT",
            AnnotKind::OnLead => "ON_LEAD",
            AnnotKind::OnBass => "ON_BASS",
            AnnotKind::OnDrums => "ON_DRUMS",
            AnnotKind::OnPercus => "ON_PERCUS",
            AnnotKind::OnNappes => "ON_NAPPES",
            AnnotKind::OnAccent => "ON_ACCENT",
            AnnotKind::OnSkank => "ON_SKANK",
            AnnotKind::Transpo => "TRANSPO",
            AnnotKind::Dynamics => "DYNAMIQUE",
            AnnotKind::ModeIonian => "IONIEN",
            AnnotKind::ModeDorian => "DORIEN",
            AnnotKind::ModePhrygian => "PHRYGIEN",
            AnnotKind::ModeLydian => "LYDIEN",
            AnnotKind::ModeMixolydian => "MIXOLYDIEN",
            AnnotKind::ModeAeolian => "AEOLIEN",
            AnnotKind::ModeLocrian => "LOCRIEN",
            AnnotKind::Nappes => "NAPPES",
        }
    }
}

/// TOUS les types d'annotation reconnus (hors `None`).
///
/// ⚠️ Un NOUVEAU type d'annotation doit être ajouté ICI **et** dans
/// `annotations_catalog()` : le test `annotations_catalog_couvre_tous_les_types`
/// échoue sinon. C'est la garantie que le panneau « Annotations » du champ
/// d'édition (frontend) reste SYSTÉMATIQUEMENT à jour des futures
/// implémentations.
#[cfg(test)]
pub const ANNOT_KINDS: [AnnotKind; 17] = [
    AnnotKind::Fill,
    AnnotKind::Break,
    AnnotKind::BreakCymbal,
    AnnotKind::DrumsOnly,
    AnnotKind::NoDrums,
    AnnotKind::Build,
    AnnotKind::Drop,
    AnnotKind::Shot,
    AnnotKind::Solo,
    AnnotKind::Vamp,
    AnnotKind::Stab,
    AnnotKind::Riff,
    AnnotKind::Gimic,
    AnnotKind::Wb,
    AnnotKind::NoSkank,
    AnnotKind::NoBass,
    AnnotKind::Nappes,
];

/// Fiche d'une annotation — sert le panneau « Annotations » du champ
/// d'édition (route `GET /annotations`) : mots reconnus, effet sur la
/// génération, catégorie et exemple d'écriture.
#[derive(Serialize)]
pub struct AnnotInfo {
    /// Clé du type (`AnnotKind::key`).
    pub kind: &'static str,
    /// Mot-clé canonique employé comme balise (`<FILL> … </FILL>`).
    pub label: &'static str,
    /// Catégorie d'affichage (regroupement du panneau).
    pub category: &'static str,
    /// Tous les mots reconnus (alias compris).
    pub words: &'static [&'static str],
    /// Effet sur la génération.
    pub effect: &'static str,
    /// Exemple d'écriture dans le champ d'édition.
    pub example: &'static str,
}

/// CATALOGUE des annotations du générateur — SOURCE UNIQUE DE VÉRITÉ.
/// Le frontend ne duplique PAS cette liste : il la récupère via
/// `GET /annotations` et affiche le panneau « Annotations » du champ
/// d'édition, où chaque entrée s'insère au curseur sous forme de paire de
/// balises (`<FILL> … </FILL>`).
pub fn annotations_catalog() -> Vec<AnnotInfo> {
    vec![
        AnnotInfo {
            kind: "FILL",
            label: "FILL",
            category: "Fills & montées",
            words: &["FILL", "ROLL", "TOM FILL"],
            effect: "Fill de batterie sur la mesure : roulement (toms + caisse claire) ; la basse se pose \
                     (fondamentale tenue, ghost notes coupées) et le piano respire.",
            example: "<FILL>4:Cm7 4:F</FILL>  ou  ** FILL",
        },
        AnnotInfo {
            kind: "BUILD",
            label: "BUILD",
            category: "Fills & montées",
            words: &["BUILD", "BUILD-UP", "MONTE", "MONTEE", "CRESCENDO"],
            effect: "Montée : densification rythmique de la batterie (crescendo) sur la mesure ou la plage.",
            example: "<BUILD>4:Am 4:F</BUILD>  ou  ** Montée",
        },
        AnnotInfo {
            kind: "BREAK",
            label: "BREAK",
            category: "Coupures",
            words: &["BREAK", "STOP", "TACET", "SILENCE"],
            effect: "Coupure mélodique : tous les instruments SAUF la batterie se taisent (le rythme continue).",
            example: "<BREAK>4:Dm7 4:G7</BREAK>  ou  ** TACET",
        },
        AnnotInfo {
            kind: "BREAK_CYMBAL",
            label: "BREAK CYMBAL",
            category: "Coupures",
            words: &["BREAK2", "BREAK CYMBAL", "CYMBAL BREAK", "PECHE"],
            effect: "Coup de cymbale (variante reggae) : caisse claire + crash sur 2 temps, puis la mesure \
                     suivante reprend SANS cymbales.",
            example: "<BREAK CYMBAL>4:Gm 4:F</BREAK CYMBAL>  ou  ** Pêche",
        },
        AnnotInfo {
            kind: "DRUMS_ONLY",
            label: "DRUMS ONLY",
            category: "Coupures",
            words: &["DRUMS ONLY", "BATTERIE SEULE"],
            effect: "Seule la BATTERIE joue : l'harmonie, la basse, le lead, les nappes et les percussions se taisent.",
            example: "<DRUMS ONLY>4:Cm 4:Ab</DRUMS ONLY>",
        },
        AnnotInfo {
            kind: "NO_DRUMS",
            label: "NO DRUMS",
            category: "Coupures",
            words: &["NO DRUMS", "SANS BATT", "SANS BATTERIE", "CUT DRUMS", "MUTE DRUMS", "DRUMS OFF", "COUPE BATTERIE", "BATTERIE MUTE"],
            effect: "Batterie et perçus muets : l'harmonie, la basse et le lead continuent (break de rythme).",
            example: "<NO DRUMS>4:F 4:Bb</NO DRUMS>",
        },
        AnnotInfo {
            kind: "SHOT",
            label: "SHOT",
            category: "Coupures",
            words: &["SHOT"],
            effect: "Coup d'arrêt net : crash au temps 1 puis TOUT se tait (silence dramatique jusqu'à la mesure suivante).",
            example: "<SHOT>4:Cm7</SHOT>  ou  ** SHOT",
        },
        AnnotInfo {
            kind: "DROP",
            label: "DROP",
            category: "Coupures",
            words: &["DROP"],
            effect: "Retour PLEIN : annule toute réduction de la mesure (fin de break / no drums / shot) + crash. Le DROP \
                     l'emporte sur SHOT et NO DRUMS.",
            example: "<DROP>4:Eb 4:Cm</DROP>  ou  ** DROP",
        },
        AnnotInfo {
            kind: "SOLO",
            label: "SOLO",
            category: "Jeu & rôles",
            words: &["SOLO"],
            effect: "Le lead passe DEVANT : l'accompagnement s'allège (plus de comping de piano ni de nappes).",
            example: "<SOLO>4:Dm7 4:G7</SOLO>  ou  ** SOLO",
        },
        AnnotInfo {
            kind: "VAMP",
            label: "VAMP",
            category: "Jeu & rôles",
            words: &["VAMP"],
            effect: "Comping SEUL : le lead se tait, l'harmonie tourne (le pianiste accompagne).",
            example: "<VAMP>4:Cm7 4:F7</VAMP>  ou  ** VAMP",
        },
        AnnotInfo {
            kind: "STAB",
            label: "STAB",
            category: "Jeu & rôles",
            words: &["STAB"],
            effect: "Un UNIQUE accord court et accentué sur le temps 1 de la mesure (le lead est coupé).",
            example: "<STAB>2:Cm</STAB>  ou  ** STAB",
        },
        AnnotInfo {
            kind: "RIFF",
            label: "RIFF",
            category: "Jeu & rôles",
            words: &["RIFF"],
            effect: "Motif RÉPÉTÉ au lead (notes de l'accord en croches) ; la mélodie des degrés suit la tonalité \
                     détectée quand elle est connue.",
            example: "<RIFF>4:Cm7 4:F7</RIFF>  ou  ** RIFF",
        },
        AnnotInfo {
            kind: "GIMIC",
            label: "GIMIC",
            category: "Jeu & rôles",
            words: &["GIMIC", "GIMMICK"],
            effect: "Figure de PIANO adaptée à l'accord du moment (motif à deux voix, canal des nappes/piano).",
            example: "<GIMIC>4:Bb 4:Eb</GIMIC>  ou  ** Gimmick",
        },
        AnnotInfo {
            kind: "WB",
            label: "WB",
            category: "Basse",
            words: &["WB", "WALKING"],
            effect: "Active la ligne de walking bass sur la mesure/plage, MÊME si le walking global du morceau est \
                     désactivé (walking localisé).",
            example: "<WB>4:Dm7 4:G7</WB>  ou  ** WB",
        },
        AnnotInfo {
            kind: "NO_SKANK",
            label: "NO SKANK",
            category: "Jeu & rôles",
            words: &["NO SKANK", "CUT SKANK", "SANS SKANK", "SKANK OFF", "MUTE SKANK"],
            effect: "Coupe la pompe/skank du LEAD (canal 0) sur la mesure/plage : l'harmonie, la basse et le rythme \
                     continuent (le skank se tait).",
            example: "<NO SKANK>4:Cm7 4:F7</NO SKANK>",
        },
        AnnotInfo {
            kind: "NO_BASS",
            label: "NO BASS",
            category: "Jeu & rôles",
            words: &["NO BASS", "CUT BASS", "CUT BASSE", "SANS BASSE", "BASS OFF", "MUTE BASS", "COUPE BASSE"],
            effect: "Coupe la BASSE (canal 2) sur la mesure/plage : l'harmonie, le lead et le rythme continuent.",
            example: "<NO BASS>4:Cm7 4:F7</NO BASS>",
        },
        AnnotInfo {
            kind: "NO_LEAD",
            label: "CUT LEAD",
            category: "Jeu & rôles",
            words: &["CUT LEAD", "NO LEAD", "SANS LEAD", "MUTE LEAD", "COUPE LEAD", "LEAD OFF"],
            effect: "Coupe le LEAD (canal 0) sur la mesure/plage : batterie, basse, nappes et accent continuent.",
            example: "<CUT LEAD>4:Cm7 4:F7</CUT LEAD>",
        },
        AnnotInfo {
            kind: "NO_PERCUS",
            label: "CUT PERCUS",
            category: "Jeu & rôles",
            words: &["CUT PERCUS", "NO PERCUS", "SANS PERCUS", "MUTE PERCUS", "PERCUS OFF"],
            effect: "Coupe les PERCUSSIONS sur la mesure/plage (la batterie et le mélodique continuent).",
            example: "<CUT PERCUS>4:Cm7 4:F7</CUT PERCUS>",
        },
        AnnotInfo {
            kind: "NO_NAPPES",
            label: "CUT NAPPES",
            category: "Jeu & rôles",
            words: &["CUT NAPPES", "NO NAPPES", "SANS NAPPES", "MUTE NAPPES", "NAPPES OFF"],
            effect: "Coupe les NAPPES (canal 3) sur la mesure/plage.",
            example: "<CUT NAPPES>4:Cm7 4:F7</CUT NAPPES>",
        },
        AnnotInfo {
            kind: "NO_ACCENT",
            label: "CUT ACCENT",
            category: "Jeu & rôles",
            words: &["CUT ACCENT", "NO ACCENT", "SANS ACCENT", "MUTE ACCENT", "ACCENT OFF"],
            effect: "Coupe l'ACCENT (canal 4) sur la mesure/plage.",
            example: "<CUT ACCENT>4:Cm7 4:F7</CUT ACCENT>",
        },
        AnnotInfo {
            kind: "NAPPES",
            label: "NAPPES",
            category: "Harmonie",
            words: &["NAPPES"],
            effect: "Force la piste NAPPES (canal 3) à jouer sur la mesure/plage avec un son TENU — violons \
                     (String Ensemble 2, GM 48) par défaut, ou Pad 2 (warm, GM 89) avec `<NAPPES PAD>` — même si la \
                     piste est muette ou absente (elle est alors créée). Les accords sont enchaînés par conduite de \
                     voix (renversements choisis pour sonner liés).",
            example: "<NAPPES>4:Cm7 4:F7</NAPPES>  ou  <NAPPES PAD>4:Am 4:F</NAPPES PAD>",
        },
        // ── STYLES LOCAUX (18/10/2026) ────────────────────────────────
        AnnotInfo {
            kind: "REGGAE",
            label: "REGGAE",
            category: "Styles locaux",
            words: &["REGGAE"],
            effect: "Génère TOUS les instruments de la plage dans le style REGGAE (batterie, basse, lead, \
                     accords, percussions), même si le pattern global est different. Les pistes manquantes sont \
                     créées côté app.",
            example: "<REGGAE>4:Cm 4:F</REGGAE>",
        },
        AnnotInfo {
            kind: "REGGAE_DRUMS",
            label: "REGGAE DRUMS",
            category: "Styles locaux",
            words: &["REGGAE DRUMS"],
            effect: "Génère la BATTERIE (canal 9) dans le style REGGAE sur la plage, même si le pattern global \
                     est différent. La piste Drums est créée si nécessaire.",
            example: "<REGGAE DRUMS>4:Cm 4:F</REGGAE DRUMS>",
        },
        AnnotInfo {
            kind: "REGGAE_BASSE",
            label: "REGGAE BASSE",
            category: "Styles locaux",
            words: &["REGGAE BASSE"],
            effect: "Génère la BASSE (canal 2) dans le style REGGAE sur la plage, même si le pattern global \
                     est différent. La piste Bass est créée si nécessaire.",
            example: "<REGGAE BASSE>4:Cm 4:F</REGGAE BASSE>",
        },
        AnnotInfo {
            kind: "JAZZ",
            label: "JAZZ",
            category: "Styles locaux",
            words: &["JAZZ"],
            effect: "Génère TOUS les instruments de la plage dans le style JAZZ (batterie, walking bass, piano, \
                     accords), même si le pattern global est différent. Pistes manquantes créées.",
            example: "<JAZZ>4:Dm7 4:G7</JAZZ>",
        },
        AnnotInfo {
            kind: "JAZZ_DRUMS",
            label: "JAZZ DRUMS",
            category: "Styles locaux",
            words: &["JAZZ DRUMS"],
            effect: "Génère la BATTERIE dans le style JAZZ sur la plage. La piste Drums est créée si nécessaire.",
            example: "<JAZZ DRUMS>4:Dm7 4:G7</JAZZ DRUMS>",
        },
        AnnotInfo {
            kind: "JAZZ_BASSE",
            label: "JAZZ BASSE",
            category: "Styles locaux",
            words: &["JAZZ BASSE"],
            effect: "Génère la BASSE (walking) dans le style JAZZ sur la plage. La piste Bass est créée si nécessaire.",
            example: "<JAZZ BASSE>4:Dm7 4:G7</JAZZ BASSE>",
        },
        AnnotInfo {
            kind: "SALSA",
            label: "SALSA",
            category: "Styles locaux",
            words: &["SALSA"],
            effect: "Génère TOUS les instruments de la plage dans le style SALSA (batterie, basse, montuno, \
                     clave, percussions), même si le pattern global est différent. Pistes manquantes créées.",
            example: "<SALSA>4:Am 4:Dm 4:Em</SALSA>",
        },
        AnnotInfo {
            kind: "SALSA_DRUMS",
            label: "SALSA DRUMS",
            category: "Styles locaux",
            words: &["SALSA DRUMS"],
            effect: "Génère la BATTERIE + percussions dans le style SALSA sur la plage. La piste Drums est créée \
                     si nécessaire.",
            example: "<SALSA DRUMS>4:Am 4:Dm 4:Em</SALSA DRUMS>",
        },
        AnnotInfo {
            kind: "SALSA_BASSE",
            label: "SALSA BASSE",
            category: "Styles locaux",
            words: &["SALSA BASSE"],
            effect: "Génère la BASSE dans le style SALSA sur la plage. La piste Bass est créée si nécessaire.",
            example: "<SALSA BASSE>4:Am 4:Dm 4:Em</SALSA BASSE>",
        },
        // ── ISOLATIONS (`<BASS ONLY>`, `<ONLY SKANK>`…) ──────────────
        AnnotInfo {
            kind: "ONLY_BASS",
            label: "BASS ONLY",
            category: "Jeu & rôles",
            words: &["BASS ONLY", "ONLY BASS", "BASSE SEULE", "SEULEMENT BASSE"],
            effect: "Seule la BASSE joue sur la plage : batterie, lead, accords, percussions et accent sont muets.",
            example: "<BASS ONLY>4:Cm 4:F</BASS ONLY>",
        },
        AnnotInfo {
            kind: "ONLY_SKANK",
            label: "SKANK ONLY",
            category: "Jeu & rôles",
            words: &["SKANK ONLY", "ONLY SKANK", "POMPE SEULE", "SEULEMENT SKANK"],
            effect: "Seule la POMPE/SKANK du lead joue : basse, batterie, nappes, accent et percussions muets.",
            example: "<SKANK ONLY>4:Cm 4:F</SKANK ONLY>",
        },
        AnnotInfo {
            kind: "ONLY_LEAD",
            label: "LEAD ONLY",
            category: "Jeu & rôles",
            words: &["LEAD ONLY", "ONLY LEAD", "MELODIE SEULE"],
            effect: "Seul le LEAD joue sur la plage (tous les autres instruments sont muets).",
            example: "<LEAD ONLY>4:Cm 4:F</LEAD ONLY>",
        },
        AnnotInfo {
            kind: "ONLY_NAPPES",
            label: "NAPPES ONLY",
            category: "Jeu & rôles",
            words: &["NAPPES ONLY", "ONLY NAPPES"],
            effect: "Seules les NAPPES jouent sur la plage (accord tenu, piste créée/activée si besoin).",
            example: "<NAPPES ONLY>4:Cm 4:F</NAPPES ONLY>",
        },
        AnnotInfo {
            kind: "ONLY_PERCUS",
            label: "PERCUS ONLY",
            category: "Jeu & rôles",
            words: &["PERCUS ONLY", "ONLY PERCUS", "PERCUSSIONS SEULES"],
            effect: "Seules les PERCUSSIONS jouent sur la plage (batterie et instruments mélodiques muets).",
            example: "<PERCUS ONLY>4:Cm 4:F</PERCUS ONLY>",
        },
        AnnotInfo {
            kind: "ONLY_ACCENT",
            label: "ACCENT ONLY",
            category: "Jeu & rôles",
            words: &["ACCENT ONLY", "ONLY ACCENT", "APPUI SEUL"],
            effect: "Seul l'ACCENT (appuis 2 & 4) joue sur la plage.",
            example: "<ACCENT ONLY>4:Cm 4:F</ACCENT ONLY>",
        },
        // ── RÉACTIVATIONS (`<LEAD ON>` annule un `<CUT LEAD>`) ─────────
        AnnotInfo {
            kind: "ON_LEAD",
            label: "LEAD ON",
            category: "Jeu & rôles",
            words: &["LEAD ON", "ON LEAD", "ACTIVE LEAD", "MELODIE ON"],
            effect: "RÉACTIVE le LEAD sur la plage (annule un CUT LEAD / NO LEAD posé à l'extérieur).",
            example: "<CUT LEAD>4:Cm <LEAD ON>4:F</LEAD ON> 4:G</CUT LEAD>",
        },
        AnnotInfo {
            kind: "ON_BASS",
            label: "BASS ON",
            category: "Jeu & rôles",
            words: &["BASS ON", "BASSE ON", "ON BASS"],
            effect: "RÉACTIVE la BASSE (annule CUT BASS / NO BASS).",
            example: "<CUT BASS>4:Cm <BASS ON>4:F</BASS ON> 4:G</CUT BASS>",
        },
        AnnotInfo {
            kind: "ON_DRUMS",
            label: "DRUMS ON",
            category: "Jeu & rôles",
            words: &["DRUMS ON", "ON DRUMS", "BATTERIE ON"],
            effect: "RÉACTIVE la BATTERIE (annule NO DRUMS / CUT DRUMS / DRUMS ONLY).",
            example: "<NO DRUMS>4:Cm <DRUMS ON>4:F</DRUMS ON> 4:G</NO DRUMS>",
        },
        AnnotInfo {
            kind: "ON_PERCUS",
            label: "PERCUS ON",
            category: "Jeu & rôles",
            words: &["PERCUS ON", "ON PERCUS"],
            effect: "RÉACTIVE les PERCUSSIONS (annule CUT PERCUS / DRUMS ONLY).",
            example: "<DRUMS ONLY>4:Cm <PERCUS ON>4:F</PERCUS ON> 4:G</DRUMS ONLY>",
        },
        AnnotInfo {
            kind: "ON_NAPPES",
            label: "NAPPES ON",
            category: "Jeu & rôles",
            words: &["NAPPES ON", "ON NAPPES"],
            effect: "RÉACTIVE les NAPPES (annule CUT NAPPES).",
            example: "<CUT NAPPES>4:Cm <NAPPES ON>4:F</NAPPES ON> 4:G</CUT NAPPES>",
        },
        AnnotInfo {
            kind: "ON_ACCENT",
            label: "ACCENT ON",
            category: "Jeu & rôles",
            words: &["ACCENT ON", "ON ACCENT"],
            effect: "RÉACTIVE l'ACCENT (annule CUT ACCENT).",
            example: "<CUT ACCENT>4:Cm <ACCENT ON>4:F</ACCENT ON> 4:G</CUT ACCENT>",
        },
        AnnotInfo {
            kind: "ON_SKANK",
            label: "SKANK ON",
            category: "Jeu & rôles",
            words: &["SKANK ON", "ON SKANK"],
            effect: "RÉACTIVE la pompe/skank du lead (annule CUT SKANK / NO SKANK).",
            example: "<NO SKANK>4:Cm <SKANK ON>4:F</SKANK ON> 4:G</NO SKANK>",
        },
        // ── TRANSPOSITION / DYNAMIQUE ─────────────────────────────────
        AnnotInfo {
            kind: "TRANSPO",
            label: "TRANSPO",
            category: "Transposition",
            words: &["TRANSPO", "TRANSPOSE"],
            effect: "TRANSPOSE localement toutes les pistes MIDI (hors batteries/percussions) : `** Transpo +4`, `<Transpo -3>`, `<TRANSPO 7>`.",
            example: "** Transpo +4   ou   <Transpo +4>4:Cm 4:F</Transpo +4>",
        },
        AnnotInfo {
            kind: "DYNAMIQUE",
            label: "DYNAMIQUE",
            category: "Dynamique",
            words: &["PP", "P", "DOUX", "SOFT", "MP", "MEZZO", "MOYEN", "MF", "FF", "FORTISSIMO", "F", "FORT", "FORTE", "CRESC", "DIM", "DIMINUENDO", "DECRESCENDO"],
            effect: "Dynamique GLOBALE de la plage : PP/P (doux), MP/MEZZO, MF, F/FORTE, FF/FORTISSIMO ; CRESC = montée progressive, DIM/DIMINUENDO = descente. Modifie les vélocités de TOUTES les pistes (y compris batterie).",
            example: "<DOUX>4:Cm 4:F</DOUX>  ou  <CRESC>4:Cm 4:F 4:G</CRESC>",
        },
        // ── MODES MUSICAUX (section locale) ──────────────────────────
        AnnotInfo {
            kind: "IONIEN", label: "IONIEN", category: "Modes",
            words: &["IONIEN", "IONIAN"],
            effect: "Mode IONIEN (majeur de référence) sur la section : la gamme, les approches, le riff et les extensions 9e/6e suivent ce mode. La tonique reste celle du morceau.",
            example: "<IONIEN>4:C 4:G 4:Am 4:F</IONIEN>",
        },
        AnnotInfo {
            kind: "DORIEN", label: "DORIEN", category: "Modes",
            words: &["DORIEN", "DORIAN"],
            effect: "Mode DORIEN : mineur à 6e MAJEURE (note caractéristique). Éviter la 7e majeure. Sur la section, walking/riff/approches et extensions suivent ce mode.",
            example: "<DORIEN>4:Dm7 4:G7</DORIEN>",
        },
        AnnotInfo {
            kind: "PHRYGIEN", label: "PHRYGIEN", category: "Modes",
            words: &["PHRYGIEN", "PHRYGIAN"],
            effect: "Mode PHRYGIEN : seconde MINEURE (b2) caractéristique. Éviter la 6e majeure. Couleur espagnole / flamenco.",
            example: "<PHRYGIEN>4:Em 4:F</PHRYGIEN>",
        },
        AnnotInfo {
            kind: "LYDIEN", label: "LYDIEN", category: "Modes",
            words: &["LYDIEN", "LYDIAN"],
            effect: "Mode LYDIEN : quarte AUGMENTÉE (#4) caractéristique. Éviter la quarte juste. Couleur lumineuse.",
            example: "<LYDIEN>4:C 4:D</LYDIEN>",
        },
        AnnotInfo {
            kind: "MIXOLYDIEN", label: "MIXOLYDIEN", category: "Modes",
            words: &["MIXOLYDIEN", "MIXOLYDIAN"],
            effect: "Mode MIXOLYDIEN : septième MINEURE (b7) caractéristique. Éviter la 7e majeure. Couleur dominante / blues rock.",
            example: "<MIXOLYDIEN>4:G 4:F</MIXOLYDIEN>",
        },
        AnnotInfo {
            kind: "AEOLIEN", label: "AEOLIEN", category: "Modes",
            words: &["AEOLIEN", "EOLIEN", "AEOLIAN"],
            effect: "Mode ÉOLIEN (mineur naturel) : sixième MINEURE (b6) caractéristique. Éviter la 6e majeure.",
            example: "<AEOLIEN>4:Am 4:F</AEOLIEN>",
        },
        AnnotInfo {
            kind: "LOCRIEN", label: "LOCRIEN", category: "Modes",
            words: &["LOCRIEN", "LOCRIAN"],
            effect: "Mode LOCRIEN : quinte DIMINUÉE (b5) caractéristique. Éviter la quinte juste. Couleur instable.",
            example: "<LOCRIEN>4:Bm7b5 4:C</LOCRIEN>",
        },
    ]
}

/// Applique une annotation aux flags de la mesure — en ÉCRASANT les flags
/// CONCURRENTS de la même catégorie (coupure / rôle). Utilisé dans l'ordre
/// externe → interne : la balise la plus interne gagne.
fn apply_struct_kind(
    f: &mut StructFlags,
    kind: AnnotKind,
    ternaire: bool,
    transpo: Option<i32>,
    dyn_gain: Option<f64>,
) {
    // Réinitialise les flags de coupure (une seule réduction à la fois).
    let clear_cut = |f: &mut StructFlags| {
        f.brk = false; f.break_cymbal = false; f.drums_only = false;
        f.no_drums = false; f.shot = false; f.drop = false;
    };
    let clear_role = |f: &mut StructFlags| {
        f.solo = false; f.vamp = false; f.stab = false; f.riff = false;
        f.gimic = false;
    };
    match kind {
        AnnotKind::Fill => f.fill = true,
        AnnotKind::Build => f.build = true,
        AnnotKind::Break => { clear_cut(f); f.brk = true; }
        AnnotKind::BreakCymbal => { clear_cut(f); f.break_cymbal = true; }
        AnnotKind::DrumsOnly => { clear_cut(f); f.drums_only = true; }
        AnnotKind::NoDrums => { clear_cut(f); f.no_drums = true; }
        AnnotKind::Shot => { clear_cut(f); f.shot = true; }
        AnnotKind::Drop => { clear_cut(f); f.drop = true; }
        AnnotKind::Solo => { clear_role(f); f.solo = true; }
        AnnotKind::Vamp => { clear_role(f); f.vamp = true; }
        AnnotKind::Stab => { clear_role(f); f.stab = true; }
        AnnotKind::Riff => { clear_role(f); f.riff = true; }
        AnnotKind::Gimic => { clear_role(f); f.gimic = true; }
        AnnotKind::Wb => f.wb = true,
        // Mutes d'INSTRUMENT : cumulables (indépendants des catégories
        // coupure/rôle) — ils ne réinitialisent AUCUN autre flag.
        AnnotKind::NoSkank => f.no_skank = true,
        AnnotKind::NoBass => f.no_bass = true,
        AnnotKind::NoLead => f.no_lead = true,
        AnnotKind::NoPercus => f.no_percus = true,
        AnnotKind::NoNappes => f.no_nappes = true,
        AnnotKind::NoAccent => f.no_accent = true,
        // RÉACTIVATIONS : un tag interne annule le mute externe.
        AnnotKind::OnLead => f.no_lead = false,
        AnnotKind::OnBass => f.no_bass = false,
        AnnotKind::OnDrums => { f.no_drums = false; f.drums_only = false; }
        AnnotKind::OnPercus => { f.no_percus = false; f.drums_only = false; }
        AnnotKind::OnNappes => f.no_nappes = false,
        AnnotKind::OnAccent => f.no_accent = false,
        AnnotKind::OnSkank => f.no_skank = false,
        // TRANSPOSITION / DYNAMIQUE locales.
        AnnotKind::Transpo => f.transpose = transpo,
        AnnotKind::Dynamics => f.dyn_gain = dyn_gain,
        AnnotKind::ModeIonian => f.mode = Some(Mode::Ionian),
        AnnotKind::ModeDorian => f.mode = Some(Mode::Dorian),
        AnnotKind::ModePhrygian => f.mode = Some(Mode::Phrygian),
        AnnotKind::ModeLydian => f.mode = Some(Mode::Lydian),
        AnnotKind::ModeMixolydian => f.mode = Some(Mode::Mixolydian),
        AnnotKind::ModeAeolian => f.mode = Some(Mode::Aeolian),
        AnnotKind::ModeLocrian => f.mode = Some(Mode::Locrian),
        AnnotKind::Nappes => f.nappes = true,
        // STYLES LOCAUX — le tag le plus INTERNE gagne (application
        // du plus externe au plus interne dans struct_flags).
        AnnotKind::StyleReggae => { f.style = Some(StyleKind::Reggae); f.style_ternaire = Some(ternaire); }
        AnnotKind::StyleJazz => { f.style = Some(StyleKind::Jazz); f.style_ternaire = Some(ternaire); }
        AnnotKind::StyleSalsa => { f.style = Some(StyleKind::Salsa); f.style_ternaire = Some(ternaire); }
        AnnotKind::StyleReggaeDrums => { f.style_drums = Some(StyleKind::Reggae); f.style_drums_ternaire = Some(ternaire); }
        AnnotKind::StyleJazzDrums => { f.style_drums = Some(StyleKind::Jazz); f.style_drums_ternaire = Some(ternaire); }
        AnnotKind::StyleSalsaDrums => { f.style_drums = Some(StyleKind::Salsa); f.style_drums_ternaire = Some(ternaire); }
        AnnotKind::StyleReggaeBass => { f.style_bass = Some(StyleKind::Reggae); f.style_bass_ternaire = Some(ternaire); }
        AnnotKind::StyleJazzBass => { f.style_bass = Some(StyleKind::Jazz); f.style_bass_ternaire = Some(ternaire); }
        AnnotKind::StyleSalsaBass => { f.style_bass = Some(StyleKind::Salsa); f.style_bass_ternaire = Some(ternaire); }
        // ISOLATIONS — un seul instrument joue sur la plage.
        AnnotKind::OnlyBass => f.only = Some(OnlyKind::Bass),
        AnnotKind::OnlySkank => f.only = Some(OnlyKind::Skank),
        AnnotKind::OnlyLead => f.only = Some(OnlyKind::Lead),
        AnnotKind::OnlyNappes => { f.only = Some(OnlyKind::Nappes); f.nappes = true; }
        AnnotKind::OnlyPercus => f.only = Some(OnlyKind::Percus),
        AnnotKind::OnlyAccent => f.only = Some(OnlyKind::Accent),
        AnnotKind::None => {}
    }
}

impl RenderCfg {
    /// Événements de STRUCTURE de la mesure absolue `mes` (balises + 
    /// annotations). Une balise ouvre une section → `section_start` sur sa
    /// mesure et `section_end` (donc fill de transition) sur la précédente ;
    /// une annotation FILL/BREAK agit sur sa mesure. Fonction pure.
    /// Événements de STRUCTURE de la mesure absolue `mes`.
    ///
    /// - Balise de SECTION → `section_start` sur sa mesure + `section_end`
    ///   (donc fill de transition) sur la précédente.
    /// - ANNOTATIONS : une ponctuelle (`** FILL`) n'agit que sur SA mesure ;
    ///   une encadrante (`<DRUMS ONLY> … </DRUMS ONLY>`) agit sur TOUTE sa
    ///   plage. En cas de chevauchement, les balises sont appliquées de la
    ///   plus EXTERNE à la plus INTERNE : la plus interne écrase les flags
    ///   CONCURRENTS (même catégorie) des balises qui la contiennent.
    pub fn struct_flags(&self, mes: u32, beats_per_bar: f64) -> StructFlags {
        if self.structure.is_empty() || beats_per_bar <= 0.0 {
            return StructFlags::default();
        }
        let mes_i = mes as i64;
        let debut = mes_i as f64 * beats_per_bar;
        let fin = debut + beats_per_bar;
        let mut f = StructFlags::default();
        // Directives applicables : (profondeur, position, kind, ternaire,
        // transpo, gain de dynamique).
        let mut dirs: Vec<(u32, f64, AnnotKind, bool, Option<i32>, Option<f64>)> = Vec::new();
        for ev in &self.structure {
            let b = (ev.beat / beats_per_bar).floor() as i64;
            if ev.tag.is_some() {
                if b == mes_i { f.section_start = true; }
                // Dernière mesure AVANT une nouvelle section → transition.
                if b == mes_i + 1 { f.section_end = true; }
            }
            let Some(mark) = &ev.mark else { continue };
            let kind = annot_kind(mark);
            // ── Dépouille d'un BREAK CYMBAL : la mesure qui suit sa FIN. ──
            if kind == AnnotKind::BreakCymbal {
                let fin_plage = ev.end_beat.unwrap_or(ev.beat + beats_per_bar);
                let b_apres = (fin_plage / beats_per_bar).floor() as i64;
                if b_apres == mes_i { f.no_cymbals = true; }
            }
            if kind == AnnotKind::None { continue; }
            // La mesure est-elle couverte ?
            let couvre = match ev.end_beat {
                Some(end) => ev.beat < fin - 1e-9 && end > debut + 1e-9,
                None => b == mes_i,
            };
            if couvre {
                let transpo = if kind == AnnotKind::Transpo {
                    transpose_value(mark)
                } else {
                    None
                };
                let dyn_gain = if kind == AnnotKind::Dynamics {
                    let d_end = ev.end_beat.unwrap_or(ev.beat + beats_per_bar);
                    dynamics_gain(mark, ev.beat, d_end, debut)
                } else {
                    None
                };
                dirs.push((
                    ev.depth,
                    ev.beat,
                    kind,
                    style_ternaire_from(mark),
                    transpo,
                    dyn_gain,
                ));
            }
        }
        // Applique de la plus EXTERNE (depth faible) à la plus INTERNE.
        dirs.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)));
        for (_, _, kind, ternaire, transpo, dyn_gain) in dirs {
            apply_struct_kind(&mut f, kind, ternaire, transpo, dyn_gain);
        }
        if f.section_end { f.fill = true; }
        f
    }
}

// ─── SMF Format 0 ─────────────────────────────────────────────────────

/// Événement MIDI avec tick absolu (pour le tri avant sérialisation).
struct Ev {
    tick: u32,          // Tick absolu depuis le début
    bytes: Vec<u8>,     // Message MIDI brut (status + data)
}

/// Ajoute un événement à la liste, avec tick absolu.
fn e(evs: &mut Vec<Ev>, tick: u32, bytes: &[u8]) {
    evs.push(Ev { tick, bytes: bytes.to_vec() });
}

/// Génère un fichier SMF Format 0 à partir de la grille d'accords et de
/// la configuration de rendu.
///
/// # Étapes
/// 1. Meta event : tempo (au tick 0)
/// 2. Program Changes (au tick 0) pour chaque piste
/// 3. Notes générées par `generate_notes()` (lead, basse, nappes, drums, accent)
/// 4. End-of-track meta event
///
/// Les événements sont triés par tick absolu puis sérialisés en delta-time.
///
/// # Paramètres
/// - `notes_arrays` : notes MIDI pour chaque accord (Vec<u8> = notes de l'accord)
/// - `beats`        : durée en temps de chaque accord
/// - `cfg`          : configuration de rendu
pub fn generate_smf_fmt0(
    notes_arrays: &[Vec<u8>],
    beats: &[f64],
    cfg: &RenderCfg,
    automation: &std::collections::HashMap<String, crate::types::TrackAutomation>,
) -> Vec<u8> {
    // Tempo en microsecondes par noire (MIDI meta event 0x51)
    let tempo_us = tempo_micros(cfg.tempo);
    let tpb = TICKS_PER_BEAT;      // Ticks par noire

    let mut evs: Vec<Ev> = Vec::new();

    // ── Meta event : Tempo (SMF meta 0x51, 3 bytes big-endian) ──
    e(&mut evs, 0, &[0xFF, 0x51, 0x03,
        ((tempo_us >> 16) & 0xFF) as u8,
        ((tempo_us >> 8)  & 0xFF) as u8,
        (tempo_us & 0xFF) as u8]);
    // ── Meta events TEMPO (<TEMPO n> multiples) ──
    // (Le « crash » qui avait fait retirer ce bloc était un ARTEFACT du
    //  sandbox d'exec qui tuait le groupe de processus — pas ce code.)
    for (tb, tv) in cfg.tempo_map.iter() {
        if *tb <= 0.0 { continue; }
        let us = tempo_micros(*tv);
        let tick = (*tb * TICKS_PER_BEAT as f64).round().max(0.0) as u32;
        e(&mut evs, tick, &[0xFF, 0x51, 0x03,
            ((us >> 16) & 0xFF) as u8, ((us >> 8) & 0xFF) as u8, (us & 0xFF) as u8]);
    }

    // ── Program Changes initiaux ─────────────────────────────────
    // Chaque piste reçoit son instrument GM au tick 0. Les pistes
    // percussion sur d'autres canaux n'ont pas besoin de programmation
    // (leurs notes sont redirigées vers le canal drums natif 9).
    for tc in &cfg.tracks {
        // BANK SELECT PAR PISTE (CC0 MSB / CC32 LSB) AVANT le program change :
        // même règle que le chemin PianoRoll — la banque de la piste doit
        // précéder le programme, sur le canal de SORTIE (drums → canal 9).
        let out_ch = if tc.drums && tc.channel != CH_DRUMS { CH_DRUMS } else { tc.channel };
        if tc.bank_msb != 0 || tc.bank_lsb != 0 {
            e(&mut evs, 0, &[0xB0 | out_ch, 0, tc.bank_msb & 0x7F]);
            e(&mut evs, 0, &[0xB0 | out_ch, 32, tc.bank_lsb & 0x7F]);
        }
        // 0xC0 | channel = Program Change, suivi du numéro de program
        e(&mut evs, 0, &[0xC0 | out_ch, tc.program as u8]);
    }

    // AUTOMATISATION (pitch/volume) du chemin CLASSIQUE : elle n'était
    // appliquée que par le chemin PianoRoll (generate_smf_from_custom_*).
    // « sur chordzic aussi » (Eric 24/11).
    push_automation_events(&mut evs, automation, tpb, beats.iter().sum::<f64>());
    // Fallback : si CH_LEAD n'est pas dans tracks, envoyer cfg.lead_inst
    let has_lead = cfg.tracks.iter().any(|t| t.channel == CH_LEAD);
    if !has_lead {
        e(&mut evs, 0, &[0xC0 | CH_LEAD, cfg.lead_inst as u8]);
    }

    // ── Notes (lead, basse, nappes, drums, accent) ───────────────
    // La génération musicale est centralisée dans `generate_notes()`,
    // partagée avec le PianoRoll via l'endpoint /render-notes.
    let mut notes = generate_notes(notes_arrays, beats, cfg);
    // Pistes percussion (drums, canal ≠ 9 — ex. « Percus » canal 1) :
    // leurs notes sont redirigées vers le canal drums natif 9 (le kit
    // sonne quel que soit le canal de saisie — le PianoRoll, lui, garde
    // le canal de la piste).
    for n in notes.iter_mut() {
        if let Some(t) = cfg.tracks.iter().find(|t| t.channel == n.channel) {
            if t.drums && n.channel != CH_DRUMS {
                n.channel = CH_DRUMS;
            }
        }
    }
    // ── Accordage A=432 Hz (option) : RPN Fine Tuning sur chaque canal
    //    mélodique (le kit de batterie — canal 9 — n'est jamais accordé).
    if cfg.use432 {
        for ch in melodic_channels(&notes, &cfg.tracks) {
            push_fine_tuning(&mut evs, ch, FINE_TUNING_432);
        }
    }

    for n in &notes {
        let start_tick = (n.start_time * tpb as f64).round() as u32;
        let end_tick = ((n.start_time + n.duration) * tpb as f64).round() as u32;
        e(&mut evs, start_tick, &[0x90 | n.channel, n.pitch, n.velocity]);
        e(&mut evs, end_tick, &[0x80 | n.channel, n.pitch, 64]);
    }

    // ── Sérialisation SMF ──────────────────────────────────────────
    // 1. Trier les événements par tick absolu
    evs.sort_by_key(|e| e.tick);

    // 2. Encoder en delta-time : chaque événement écrit la différence
    //    de ticks depuis le précédent (VLQ) + le message MIDI brut.
    let mut track_data = Vec::new();
    let mut prev_tick = 0u32;
    for ev in &evs {
        let delta = ev.tick - prev_tick;
        write_vlq(&mut track_data, delta);
        track_data.extend_from_slice(&ev.bytes);
        prev_tick = ev.tick;
    }

    // 3. End-of-Track meta event (obligatoire pour un SMF valide)
    write_vlq(&mut track_data, 0);
    track_data.extend_from_slice(&[0xFF, 0x2F, 0x00]);

    // 4. Assemblage du fichier SMF complet
    let mut smf = Vec::new();
    // Entête MThd
    smf.extend_from_slice(b"MThd");
    write_u32(&mut smf, 6);          // Taille de l'entête = 6 bytes
    write_u16(&mut smf, 0);          // Format 0 (1 track)
    write_u16(&mut smf, 1);          // 1 piste
    write_u16(&mut smf, tpb as u16); // Résolution : ticks par noire
    // Track MTrk
    smf.extend_from_slice(b"MTrk");
    write_u32(&mut smf, track_data.len() as u32);
    smf.extend_from_slice(&track_data);

    smf
}

/// Position (beats, relatif au début de l'accord) où le pianiste (piste
/// Nappes, piano GM program 0) plaque son accord — déterministe via
/// seed + index d'accord (hash de Fibonacci, bits hauts mélangés).
///
/// Distribution : 65 % temps 1 (0.0), 20 % un autre temps (1, 2 ou 3),
/// 15 % le 3e triolet de croche d'un temps (t + 2/3) — le même placement
/// que la ghost du contrebassiste, mais indépendant d'elle.
/// Mélangeur déterministe 64 bits (splitmix64) — bien meilleure répartition
/// que la simple multiplication pour les petits indices (les bits bas d'un
/// hash multiplicatif sont corrélés).
pub(crate) fn mix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub fn piano_position(seed: u64, chord_idx: usize) -> f64 {
    let r = mix64(seed.wrapping_add(chord_idx as u64)) >> 32;
    match (r % 20) as u32 {
        // 70 % temps 1 (dominance préservée malgré les rejets d'espacement)
        0..=13 => 0.0,
        // 10 % : PICKUP — 1 triolet de croche avant le temps 1 de la mesure
        // (l'accord est joué à l'avance, sec ou maintenu)
        14..=15 => -1.0 / 3.0,
        16..=17 => ((r / 20) % 2 + 1) as f64, // 10 % : temps 2 ou 3
        _ => {
            // 10 % : 3e triolet de croche (t + 2/3), t ∈ {0, 1, 2, 3}
            let t = ((r / 20) % 4) as f64;
            t + 2.0 / 3.0
        }
    }
}

/// Humanisation des drums par le seed : chaque coup reçoit un micro-décalage
/// de vélocité (±8) et de timing (±1/48 de temps ≈ 10 ms à 120 BPM) —
/// déterministe via (seed, mesure, position, pitch). Les drums varient d'un
/// rendu à l'autre, comme la walking bass et le comping piano.
pub fn drum_jitter(seed: u64, mes: u8, pt: u8, pitch: u8) -> (i8, f64) {
    let h = mix64(
        seed
            .wrapping_add((mes as u64) << 40)
            .wrapping_add((pt as u64) << 32)
            .wrapping_add(pitch as u64),
    );
    let vel_delta = ((h & 0xFF) as i16 % 17) - 8; // −8..+8
    let t = ((h >> 8) & 0xFF) as f64 / 255.0; // 0..1
    (vel_delta as i8, (t - 0.5) / 24.0) // ±1/48 de temps
}

/// Rythme de la basse REGGAE pour une mesure — positions tirées par seed
/// selon les probabilités extraites de R.json (canal 2) : le temps 3
/// (le « drop ») est TOUJOURS joué, les autres positions selon leur
/// fréquence dans le fichier. TERNAIRE (défaut, triolets 12/mesure) ;
/// BINAIRE quand `binaire` (croches 8/mesure : temps 1 41 %, et1 20 %,
/// t2 6 %, et2 34 %, drop 100 %, et3 30 %, t4 26 %, et4 9 %). Durées en
/// unités de subdivision (1 = tier ou croche). Retourne (position, durée),
/// triées.
pub fn reggae_bass_rythme(seed: u64, mesure: u32, binaire: bool, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8)> {
    // (position en subdivision, probabilité % relevée dans R.json)
    let cands: [(u8, u8); 8] = if binaire {
        [(0, 41), (1, 20), (2, 6), (3, 34), (4, 100), (5, 30), (6, 26), (7, 9)]
    } else {
        [(0, 41), (2, 20), (3, 6), (5, 34), (6, 100), (8, 30), (9, 26), (11, 9)]
    };
    let drop: u8 = if binaire { 4 } else { 6 };
    // Variété de la basse : facteur sur les probabilités non-drop
    // (0 % = sobre, 100 % = R.json historique, >100 % = plus libre).
    let bf = vars.bass_variety as f64 / 100.0;
    let mut out: Vec<(u8, u8)> = Vec::new();
    for &(p, prob) in &cands {
        let h = mix64(seed ^ ((mesure as u64) << 8) ^ (p as u64 * 0x9E37_79B9));
        let peff = (prob as f64 * bf).round().min(100.0) as u64;
        let joue = if p == drop { true } else { (h % 100) < peff };
        if joue {
            // Durées (en unités de subdivision) : le drop (simultané aux
            // cymbales + grosse caisse) est TENDU 1 temps presque toujours ;
            // le temps 1 et le temps 4 peuvent aussi durer 1 temps.
            let dur = match p {
                0 => if h % 3 == 0 { if binaire { 2 } else { 3 } } else if h & 1 == 0 { 2 } else { 1 },
                p if p == drop => if h % 5 == 0 { if binaire { 1 } else { 2 } } else { 2 },
                // Temps 4 : ternaire pos 9, binaire pos 6.
                p if p == if binaire { 6 } else { 9 } => if h & 1 == 0 { 2 } else { 1 },
                _ => 1,
            };
            out.push((p, dur));
        }
    }
    // Toujours au moins 2 notes (le drop + le temps 1).
    if out.len() <= 1 {
        out.push((0, 2));
    }
    out.sort_unstable();
    out
}

/// Durée du plaqué de piano — tirage déterministe via seed :
/// - sec : 0.5 (croche)
/// - MAINTENU : plus long qu'1 temps (1.5) — ou, pour un pickup (pos < 0),
///   maintenu un temps entier EN PLUS du dernier triolet (1/3 + 1 = 4/3).
/// La durée est bornée par la fin de l'accord (bc − pos).
fn piano_duration(seed: u64, chord_idx: usize, pos: f64, bc: f64) -> f64 {
    let r = mix64(seed.wrapping_add(chord_idx as u64).wrapping_add(0x517C_C1B7_2722_0A95));
    let held = (r & 1) == 0; // 50 % maintenu, 50 % sec
    let dur: f64 = if pos < 0.0 {
        if held {
            1.0 + 1.0 / 3.0 // pickup maintenu : 1/3 + 1 temps entier
        } else {
            0.5
        }
    } else if held {
        1.5
    } else {
        0.5
    };
    dur.min(bc - pos)
}

/// Espacement minimal entre deux plaqués de piano (en temps) : le pianiste
/// ne plaque jamais deux accords trop proches l'un de l'autre.
pub const PIANO_MIN_GAP: f64 = 2.0;

/// Choisit la position ET la durée du plaqué de piano (comping) — règles :
/// 1. Jamais deux plaqués à moins de `PIANO_MIN_GAP` temps l'un de l'autre.
/// 2. Pas de plaqué en 2e partie de mesure (≥ 2.0) QUAND la mesure est
///    suivie d'un accord DIFFÉRENT — sauf le PICKUP (pos < 0, 1 triolet de
///    croche avant le temps 1) qui joue l'accord de la mesure courante et
///    rejoint la walking bass (qui anticipe déjà l'accord suivant).
/// 3. Durée : sec (0.5) ou maintenue (> 1 temps), voir `piano_duration`.
///
/// GÉNÉRATEUR-HÔTE (`ev`) : pendant un FILL de drums, le pianiste RESPIRE
/// (aucun plaqué — la drums fait sa descente, l'ensemble se repose) ; sur
/// un début de phrase ou une mesure « breath », le plaqué est posé au
/// temps 1 de façon GARANTIE (le repère fort) au lieu du tirage 70 %.
///
/// Le tirage original (`piano_position`) est essayé en premier ; s'il viole
/// une règle, on retombe sur la première position autorisée dans l'ordre de
/// préférence (temps 1, autres temps, pickup, 3e triolets). Retourne `None`
/// si aucune position ne convient (le pianiste laisse respirer).
pub fn piano_plaque(
    seed: u64,
    chord_idx: usize,
    last_abs: Option<f64>,
    abs_start: f64,
    next_chord_diff: bool,
    bc: f64,
    ev: crate::host::HostEvents,
) -> Option<(f64, f64)> {
    // FILL : la drums joue sa descente → le piano respire (lien événementiel).
    if ev.fill {
        return None;
    }
    // Début de phrase / breath : plaqué au temps 1 GARANTI (repère fort).
    let mut first = piano_position(seed, chord_idx);
    if ev.phrase_start || ev.breath {
        first = 0.0;
    }
    // Ordre de préférence pour les replis : temps 1 d'abord, puis autres
    // temps, pickup, puis 3e triolets de croche.
    let replis: [f64; 9] = [
        0.0, 1.0, 2.0, 3.0, -1.0 / 3.0, 2.0 / 3.0, 1.0 + 2.0 / 3.0, 2.0 + 2.0 / 3.0, 3.0 + 2.0 / 3.0,
    ];
    let mut cands: Vec<f64> = Vec::with_capacity(10);
    cands.push(first);
    for c in replis {
        if (c - first).abs() > 1e-12 {
            cands.push(c);
        }
    }
    for pos in cands {
        let start_abs = abs_start + pos;
        if start_abs < 0.0 {
            continue; // pas avant le début du morceau (pickup du 1er accord)
        }
        if pos >= bc {
            continue; // la position doit être dans l'accord (le pickup < 0 anticipe)
        }
        if next_chord_diff && pos >= 2.0 {
            continue; // règle 2 : pas de plaqué en 2e partie avant changement
        }
        if let Some(la) = last_abs {
            if (start_abs - la).abs() < PIANO_MIN_GAP {
                continue; // règle 1 : espacement minimal
            }
        }
        let dur = piano_duration(seed, chord_idx, pos, bc);
        return Some((pos, dur));
    }
    None
}

/// Génère les notes MIDI structurées de toutes les pistes (mode classique).
///
/// C'est la source de vérité musicale partagée entre :
/// - `generate_smf_fmt0()` : rendu WAV classique (conversion en événements SMF)
/// - Endpoint `POST /render-notes` : pré-remplissage des PianoRolls frontend
///
/// Retourne des notes avec positions/durées en **beats**, dans le même format
/// que les `custom_notes` envoyées par le PianoRoll (channel, start_time,
/// pitch, duration, velocity).
///
/// # Étapes (par accord)
/// 1. Lead : pompe skank sur contretemps (8ème, staccato 16ème) — en REGGAE,
///    sur le 3e TRIOLET (t + 2/3, durée 1/12, fidèle à R.json), sauf en
///    GROOVE BINAIRE où elle revient au contretemps 8ème (t + 0.5, 1/16).
/// 2. Basse : walking (4 notes/mesure) ou note tenue — avec GHOST NOTES :
///    une note très courte et grave (octave sous la ligne, vélocité max)
///    placée 1 triolet de croche avant une noire, une mesure sur deux ;
///    la note précédente est lâchée plus tôt (durée 2/3 = noire − 1 triolet).
///    En REGGAE (walking off) : les notes viennent de la ligne de walking
///    (accord complet + approches diatoniques), jouées selon le RYTHME de
///    R.json (positions en triolets tirées par seed, temps 3 toujours joué,
///    durées legato 1 temps sur le drop, enchaînées sans chevauchement)
/// 3. Nappes : piano GM (program 0) = accords PLAQUÉS façon comping :
///    majoritairement temps 1 (70 %), sinon autre temps, 3e triolet de
///    croche ou PICKUP (1 triolet avant le temps 1) ; durées SEC (0,5) ou
///    MAINTENUES (> 1 temps, pickup maintenu = 4/3) ; espacement min 2
///    temps entre plaqués ; pas de plaqué en 2e partie de mesure avant un
///    changement d'accord ; accords < 2 temps → plaqué simple au temps 1 ;
///    les autres instruments gardent les notes tenues
/// 4. Drums : pattern complet selon le style — JAZZ et REGGAE sont des
///    patterns de 8 MESURES en triolets fidèles aux grilles de référence
///    (WalkingBassline.json / R.json / MyBeautyFull_123.json), générés par
///    seed mesure par mesure (jazz_hits/reggae_hits dans patterns.rs) : le
///    SOCLE du style est fixe (ride sur les temps / one-drop), la RYTHMIQUE
///    JOUE (charley reggae, ride+snare+crash jazz) et des percussions
///    discrètes colorent le pattern (ghost snare, china, splash,
///    ride-bell) ; humanisés par le seed (vélocité ±8, timing ±1/48) ; les
///    autres styles gardent leurs patterns par temps
/// 5. Accent : coup sur temps 2&4
///
/// Le SEED des choix musicaux (ligne de walking, ghost, comping piano,
/// drums, basse reggae) est ALEATOIRE par défaut (`cfg.seed = None`) pour
/// varier d'un rendu à l'autre ; `Some(n)` = rendu déterministe.
///
/// # GROOVE rythmique (`cfg.groove`)
/// "ternaire" (défaut) = triolets de croches (la décomposition reggae/jazz
/// de référence) ; "binaire" = croches (reggae skank, jazz rapide). Le
/// toggle frontend déclenche une régénération complète (comme un
/// changement de tempo) : la pompe lead, les drums reggae, la basse reggae
/// et les GHOST NOTES de la walking (1 croche avant la noire au lieu d'1
/// triolet) passent sur la grille 8ème — l'Accent 2&4 ne change pas.
///
/// # Générateur-HÔTE (host.rs)
/// Les instruments ne tirent plus leurs choix INDÉPENDAMMENT : un
/// `host_seed` STABLE (mix64 du seed d'origine, JAMAIS muté — la walking
/// incrémente `seed`) produit les mêmes événements de phrase pour TOUS les
/// générateurs, en render comme en live : début/fin de phrase (cycle de 8
/// mesures), mesures de FILL (~25 % sur m 3/6) et mesures « breath »
/// (~50 % sur m 4/5). La drums y répond par des fills de toms / charleys
/// allégées-denses ; le piano RESPIRE pendant les fills (aucun plaqué) et
/// plaque au temps 1 de façon garantie sur les débuts de phrase.
/// Applique le SWING à un offset de contretemps : la croche binaire (0,5)
/// devient le 3e triolet (2/3) en ternaire.
fn swing(off: f64, binaire: bool) -> f64 {
    if !binaire && (off - 0.5).abs() < 1e-9 { 2.0 / 3.0 } else { off }
}

/// Applique le GROOVE à une position ABSOLUE (en temps) : en TERNAIRE, la
/// croche de contretemps (x,5) devient le 3e TRIOLET (x + 2/3) — même
/// convention que la pompe lead et les ghost notes ; en BINAIRE, inchangée.
fn swing_pos(pos: f64, binaire: bool) -> f64 {
    let b = pos.floor();
    b + swing(pos - b, binaire)
}

/// Rythme de la pompe LEAD par STYLE : liste (offset DANS le temps, durée)
/// répétée sur chaque temps de l'accord. Les contretemps (0,5) SWINGUENT en
/// ternaire (→ 2/3). Demande Eric 13/09 : chaque style a SA rythmique — en
/// Rock/Pop/Bossa/OneDrop le lead ne joue plus la pompe skank du reggae.
fn lead_rhythm(style: &str, binaire: bool) -> &'static [(f64, f64)] {
    match style {
        // JAZZ : lead vierge (règle Eric — le style laisse walking + comping).
        "jazz" => &[],
        // REGGAE : skank sur le contretemps (binaire) / 3e triolet (ternaire).
        "reggae" => {
            if binaire { &[(0.5, 1.0 / 16.0)] } else { &[(2.0 / 3.0, 1.0 / 12.0)] }
        }
        // ONEDROP : skank « one drop » posé SUR le temps.
        "onedrop" => &[(0.0, 0.35)],
        // BOSSA : comping syncopé (temps + croche du 2e temps, swinguée).
        "bossa" => &[(0.0, 0.4), (0.5, 0.25)],
        // POP : accord plaqué sur le temps, aéré (pas de contretemps).
        "pop" => &[(0.0, 0.5)],
        // ROCK (défaut) : guitare rythmique en croches (contretemps swingué).
        _ => &[(0.0, 0.28), (0.5, 0.22)],
    }
}

/// Figure de GIMIC — motif de PIANO **adapté à l'accord contextuel** : deux
/// voix qui alternent deux renversements de l'accord, posées sur les
/// contretemps. Positions exprimées en FRACTIONS de mesure (donc valables
/// pour toute signature) : 1/4, 3/8, 5/8, 3/4.
///
/// En 4/4 cela donne exactement l'exemple d'Eric
/// (`ChordZIC/grilles/sansTitreTest.json`, mesure 59, accord Dm) :
///   temps 1   → 3ce + 5te        (F3  A3)
///   temps 1&  → fondamentale + 3ce à l'octave (D4  F4)
///   temps 2&  → idem                          (D4  F4)
///   temps 3   → 5te                            (A3)
///
/// `bass` = la FONDAMENTALE (1re note de l'accord, ex. D3 = 50) et `chord`
/// = les notes SUIVANTES (3ce, 5te… — Dm → [53, 57]). Les positions sont
/// exprimées en FRACTIONS de mesure (donc valables pour toute signature) et
/// SUIVENT LE GROOVE : `binaire = false` (ternaire) → les contretemps (croches
/// offbeat, 3/8 et 5/8 de la mesure en 4/4) sont posés sur le 3e TRIOLET
/// (x + 2/3) ; `binaire = true` → croches droites. Renvoie des couples
/// (décalage en temps DANS la mesure, pitch) — fonction PURE (testable),
/// aucune dépendance au seed : la figure est un CHOIX musical assumé, seule
/// la transposition suit l'accord contextuel.
pub fn gimic_figure(
    bass: u8,
    chord: &[u8],
    bar_beats: f64,
    variant: u8,
    binaire: bool,
) -> Vec<(f64, u8)> {
    // Accord d'une seule note : on réutilise la fondamentale (dégénère bien).
    let t1 = chord.first().copied().unwrap_or(bass);
    let t2 = chord.get(1).copied().unwrap_or(t1);
    // Décalage d'octave borné (jamais hors plage MIDI).
    let oct = |p: u8, n: i32| -> u8 {
        let v = p as i32 + 12 * n;
        v.clamp(0, 127) as u8
    };
    // Les 4 figures partagent la MÊME cellule rythmique (1/4, 3/8, 5/8, 3/4
    // de la mesure) : seule la conduite des voix change — dont l'OCTAVE.
    let (a, b, c, d): ((u8, u8), (u8, u8), (u8, u8), u8) = match variant % 4 {
        // 0 — référence (mesure 59) : 3ce/5te puis fondamentale/3ce +8.
        0 => ((t1, t2), (oct(bass, 1), oct(t1, 1)), (oct(bass, 1), oct(t1, 1)), t2),
        // 1 — une octave PLUS HAUT (3ce/5te +8, fondamentale/3ce +24, 5te +12).
        1 => ((oct(t1, 1), oct(t2, 1)), (oct(bass, 2), oct(t1, 2)), (oct(bass, 2), oct(t1, 2)), oct(t2, 1)),
        // 2 — miroir DESCENDANT : commence en haut, retombe sur l'accord.
        2 => ((oct(bass, 1), oct(t1, 1)), (t1, t2), (t1, t2), oct(bass, 1)),
        // 3 — octaves CROISSANTES : +8, puis +24, fin sur la 5te +12.
        3 => ((t1, t2), (oct(bass, 1), oct(t1, 1)), (oct(bass, 2), oct(t2, 2)), oct(t2, 1)),
        _ => unreachable!(),
    };
    vec![
        (swing_pos(0.250 * bar_beats, binaire), a.0),
        (swing_pos(0.250 * bar_beats, binaire), a.1),
        (swing_pos(0.375 * bar_beats, binaire), b.0),
        (swing_pos(0.375 * bar_beats, binaire), b.1),
        (swing_pos(0.625 * bar_beats, binaire), c.0),
        (swing_pos(0.625 * bar_beats, binaire), c.1),
        (swing_pos(0.750 * bar_beats, binaire), d),
    ]
}

/// Variante de GIMIC tirée PAR MESURE (comme `riff_cell`) : le morceau
/// voyage d'une figure à l'autre au fil des mesures. `variety` = nombre de
/// variantes actives (1 = toujours la figure de référence).
pub fn gimic_cell(seed: u64, mes_abs: u32, variety: u32) -> u8 {
    let n = variety.clamp(1, 4) as u64;
    (mix64(seed ^ (mes_abs as u64).wrapping_mul(0xD1B5_4A32_D192_ED03)) % n) as u8
}

/// Motifs de RIFF — REMPLACÉS par la banque de PHRASES du module `riff`
/// (demande Eric 18/09/2026 : « enrichir les phrases de RIFF ») :
/// `crate::riff::PHRASES` (arpèges, pédales, syncopes, question-réponse,
/// montées, allégées, doubles-croches, triolets — 1, 2 ou 4 mesures) et
/// `crate::riff::pick` / `crate::riff::expand` pour le tirage et l'écriture.

/// CAPACITÉ d'une phrase RIFF DÉMARRANT à l'entrée `ci` : 4, 2 ou 1 mesures.
/// Une phrase de N mesures exige N entrées existantes, chacune commençant sur
/// un temps 1 (alignement des mesures), avec l'annotation RIFF active et non
/// coupée (BREAK / TACET / DRUMS ONLY…) sur toute la plage.
fn riff_caps(
    notes_arrays: &[Vec<u8>],
    starts: &[f64],
    cfg: &RenderCfg,
    bpb: f64,
    ci: usize,
) -> usize {
    for n in [4usize, 2, 1] {
        if ci + n > notes_arrays.len() || starts.len() < ci + n {
            continue;
        }
        let ok = (0..n).all(|k| {
            let s = starts[ci + k];
            let m = (s / bpb).floor() as u32;
            if (s - m as f64 * bpb).abs() > 1e-9 {
                return false; // ne démarre pas sur un temps 1
            }
            let f = cfg.struct_flags(m, bpb);
            f.riff && !f.melodic_muted()
        });
        if ok {
            return n;
        }
    }
    1
}

/// Vrai si la mesure `end_m` est une FRONTIÈRE du RIFF : la plage RIFF
/// s'arrête là, une section commence, ou le générateur-hôte termine sa phrase
/// musicale à la mesure précédente → on y préfère une phrase de MONTÉE.
fn riff_final_boundary(cfg: &RenderCfg, host_seed: u64, end_m: u32, bpb: f64) -> bool {
    let after = cfg.struct_flags(end_m, bpb);
    let last = crate::host::host_events_v(host_seed, end_m.saturating_sub(1), &cfg.reggae);
    !after.riff || after.section_start || last.phrase_end
}

/// RÉSERVE de notes du RIFF : le **voicing REGROUPÉ** de l'accord (le MÊME
/// registre médian que la pompe — cohérence demandée par Eric) plus, tonalité
/// connue, les **degrés de la gamme** sur deux octaves à partir de sa note la
/// plus grave. Triée du grave à l'aigu → les indices des phrases
/// (`riff::PHRASES`) sont des positions dans cette réserve :
/// `0 = fondamentale · 1 = 2de · 2 = 3ce · 3 = 4te · 4 = 5te · 5 = 6te ·
/// 6 = 7e · 7 = fondamentale à l'octave`, etc.
pub fn riff_pool(chord: &[u8], ton: Option<Tonality>) -> Vec<u8> {
    riff_pool_mode(chord, ton, ton.map(|t| Mode::default_for(t.minor)))
}

/// Variante MODE-AWARE de `riff_pool` : la réserve de degrés suit le mode
/// effectif (section/global) au lieu du seul majeur/mineur.
pub fn riff_pool_mode(chord: &[u8], ton: Option<Tonality>, mode: Option<Mode>) -> Vec<u8> {
    let mut pool = voicing_regroupe(chord);
    pool.sort_unstable();
    pool.dedup();
    if let Some(t) = ton {
        let mask = mode_scale_mask(t.tonic, mode.unwrap_or(Mode::default_for(t.minor)));
        if let Some(&base) = pool.first() {
            // Degrés de la gamme À PARTIR de la fondamentale du voicing
            // (deux octaves) : l'indice reste un degré, quel que soit l'accord.
            for d in 0..24u8 {
                let p = base + d;
                if p < 108 && mask[(p % 12) as usize] {
                    pool.push(p);
                }
            }
        }
        pool.sort_unstable();
        pool.dedup();
    }
    pool
}

/// Variantes de BREAK : motif de batterie AJOUTÉ sur la mesure (offsets en
/// TEMPS, pitch, vélocité). Tiré par MESURE (seed) — comme les variantes de
/// RIFF. `&[]` = aucun ajout (les mélodiques se taisent, la batterie garde
/// son groove). Demande Eric 14/09.
fn break_variant(seed: u64, mes_abs: u32, variety: u32) -> &'static [(f64, u8, u8)] {
    const V: [&[(f64, u8, u8)]; 5] = [
        &[],                                                                     // vA : aucun ajout
        &[(0.0, 49, 105)],                                                       // vB : crash
        &[(0.0, 38, 105), (1.0, 38, 105), (2.0, 38, 110), (3.0, 38, 118)],       // vC : roulement caisse claire
        &[(0.0, 50, 100), (1.0, 47, 105), (2.0, 45, 110), (3.0, 38, 120)],       // vD : descente de toms
        &[(0.0, 36, 115), (2.0, 38, 118)],                                       // vE : kick + snare
    ];
    let n = V.len() as u64;
    let v = (variety.clamp(1, n as u32)) as u64;
    let h = mix64(seed ^ ((mes_abs as u64).wrapping_mul(0x517C_C1B7_2722_0A95)));
    V[(h % v) as usize]
}

/// Variantes de BREAK CYMBAL : motif (offsets en TEMPS, pitch, vélocité) qui
/// REMPLACE la batterie de la mesure. Tiré par MESURE (seed). Chaque variante
/// contient UN SEUL coup de cymbale (demande Eric).
fn break_cymbal_variant(seed: u64, mes_abs: u32, variety: u32) -> &'static [(f64, u8, u8)] {
    const V: [&[(f64, u8, u8)]; 4] = [
        &[(0.0, 49, 120), (0.0, 38, 110), (1.0, 38, 110)],                                       // vA : crash + caisse claire sur 2 temps
        &[(0.0, 49, 120), (0.0, 38, 110)],                                                        // vB : crash + caisse claire (1 temps)
        &[(0.0, 49, 120), (0.0, 38, 105), (1.0, 38, 110), (2.0, 38, 115)],                        // vC : 3 temps
        &[(0.0, 49, 120), (0.0, 38, 100), (1.0, 38, 105), (2.0, 38, 110), (3.0, 38, 118)],        // vD : roulement 4 temps
    ];
    let n = V.len() as u64;
    let v = (variety.clamp(1, n as u32)) as u64;
    let h = mix64(seed ^ ((mes_abs as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    V[(h % v) as usize]
}

/// Notes de la piste PERCUS pour LA mesure courante (bongos, congas, cabasa,
/// cowbell, vibraslap, agogo — le pattern de référence créé par Eric dans
/// `coolre.json`), générée par seed comme la drums jazz/reggae : cycle de
/// 8 mesures en ternaire ou binaire, allégée pendant les FILL/BREATH,
/// humanisée par le jitter. Les notes gardent le canal de la piste
/// (PianoRoll) ; le SMF les redirige vers le canal drums natif 9.
///
/// Extraite de `generate_notes` (refacto du 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_percus(
    cfg: &RenderCfg,
    style: &str,
    sf: &StructFlags,
    percus_mute: bool,
    percus_ch: u8,
    percus_vol: u8,
    seed: u64,
    host_seed: u64,
    binaire: bool,
    sub: f64,
    bpb: f64,
    abs_beats: f64,
    bc: f64,
) -> Vec<CustomNote> {
    let mut out = Vec::new();
    if percus_mute || sf.percus_muted() || !(style == "jazz" || style == "reggae" || style == "salsa") {
        return out;
    }
    let pvol = sc(percus_vol, 127);
    let mes_debut = (abs_beats / bpb).floor() * bpb;
    let mes_abs = (mes_debut / bpb) as u32;
    // SECTION couvrant la mesure (balise) → le profil appris de la section a
    // priorité sur le modèle global.
    let section = section_name_at(&cfg.structure, mes_abs, bpb);
    // INFLUENCE — le moteur joue, le profil appris le PONDÈRE (jamais de
    // remplacement) : coups du moteur atténués s'ils sont rares au corpus,
    // motifs fréquents du corpus ajoutés.
    let engine = if style == "salsa" {
        crate::salsa::salsa_percus(seed, mes_abs, &cfg.salsa)
    } else {
        percus_hits(seed, host_seed, mes_abs, binaire, &cfg.reggae)
    };
    // La salsa travaille en doubles-croches (16 par mesure).
    let psub = if style == "salsa" { 4.0 } else { sub };
    let hits = crate::learn::influence_hits(
        style, &cfg.groove, percus_ch, section, &engine, seed, host_seed, mes_abs,
    );
    for &(pt, pp, hv, hd) in &hits {
        let (vd, td) = drum_jitter(seed, (mes_abs % 8) as u8, pt, pp);
        let start = (mes_debut + pt as f64 / psub + td).max(abs_beats);
        if start < abs_beats + bc {
            // Vélocité globale DOUBLÉE (demande Eric : la percus était trop
            // discrète) — clampée à 127.
            out.push(CustomNote::note(
                percus_ch, start, pp, hd as f64 / psub,
                (sc(pvol, hv.saturating_add_signed(vd)) * 2).min(127),
            ));
        }
    }
    out
}

/// Notes de BATTERIE (canal 9) d'une mesure : le pattern du style (jazz /
/// reggae par seed) + les événements de STRUCTURE (fill de transition, crash
/// d'attaque de section, BUILD, BREAK, BREAK CYMBAL) — mêmes hits pour tous
/// les styles. Positions en triolets de croche, humanisées par le seed
/// (vélocité ±8, timing ±1/48, clampé à l'accord courant).
///
/// Extraite de `generate_notes` (refacto du 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_drums(
    cfg: &RenderCfg,
    style: &str,
    sf: &StructFlags,
    drums_mute: bool,
    drums_vol: u8,
    seed: u64,
    host_seed: u64,
    binaire: bool,
    sub: f64,
    bpb: f64,
    abs_beats: f64,
    bc: f64,
    mes_cour: u32,
) -> Vec<CustomNote> {
    let mut out = Vec::new();
    // ── Drums JAZZ / REGGAE — générés par seed, mesure par mesure :
    // le SOCLE du style est fixe (ride sur les temps / one-drop), mais
    // la RYTHMIQUE JOUE (charley reggae, ride+snare+crash jazz) et des
    // percussions discrètes colorent le pattern (ghost snare, china,
    // splash, ride-bell…). Positions en triolets de croche (12 par
    // mesure), générées hors de la boucle par temps (elles ne tombent
    // pas sur les temps entiers). La mesure du pattern = mesure ABSOLUE
    // de la grille (mod 8) ; les coups hors de l'accord courant sont
    // filtrés. Vélocités et durées originales, humanisées par le seed
    // (vélocité ±8, timing ±1/48 — début clampé à l'accord).
    // ── STRUCTURE — batterie : fill de transition (fin de section ou
    // annotation FILL) + crash d'attaque de section. Mêmes hits pour
    // TOUS les styles (le pattern par temps reste inchangé par ailleurs).
    if !drums_mute && (sf.fill || sf.section_start || sf.build || sf.drop || sf.shot || sf.break_cymbal || sf.brk) {
        let dv = sc(drums_vol, 127);
        let mes_debut = (abs_beats / bpb).floor() * bpb;
        // BREAK : variante AJOUTÉE à la batterie (roulement, toms, crash…).
        if sf.brk {
            for &(off, p, v) in break_variant(host_seed, mes_cour, cfg.reggae.break_variety) {
                let at = abs_beats + off;
                if at < abs_beats + bc {
                    out.push(CustomNote::drums(at, p, 0.25, sc(dv, v)));
                }
            }
        }
        // BREAK CYMBAL (variante reggae, `<BREAK2>` / `** BREAK CYMBAL`) :
        // motif (crash + caisse claire) tiré par mesure ; le reste de la
        // batterie de la mesure est coupé par le filtre final.
        if sf.break_cymbal {
            for &(off, p, v) in break_cymbal_variant(host_seed, mes_cour, cfg.reggae.break2_variety) {
                let at = abs_beats + off;
                if at < abs_beats + bc {
                    out.push(CustomNote::drums(at, p, 0.25, sc(dv, v)));
                }
            }
        }
        if sf.fill && !sf.drums_muted_only() {
            for &(pt, pp, pv, pd) in fill_variant(host_seed, mes_cour, binaire, cfg.reggae.fill_variety) {
                let start = (mes_debut + pt as f64 / sub).max(abs_beats);
                if start < abs_beats + bc {
                    out.push(CustomNote::drums(start, pp, pd as f64 / sub, sc(dv, pv)));
                }
            }
        }
        // BUILD (annotation `** BUILD`) : montée — densification de
        // caisse claire / toms en crescendo sur la mesure.
        if sf.build && !sf.drums_muted_only() {
            for &(pt, pp, pv, pd) in &drum_build_hits(binaire) {
                let start = (mes_debut + pt as f64 / sub).max(abs_beats);
                if start < abs_beats + bc {
                    out.push(CustomNote::drums(start, pp, pd as f64 / sub, sc(dv, pv)));
                }
            }
        }
        if (sf.section_start || sf.drop || sf.shot) && !sf.no_drums {
            let (cp, cv, cd) = section_crash();
            out.push(CustomNote::drums(abs_beats, cp, cd as f64 / sub, sc(dv, cv)));
        }
    }

    if !drums_mute && !sf.drums_muted_only()
        && (style == "jazz" || style == "reggae" || style == "salsa")
    {
        let dv = sc(drums_vol, 127);
        let mes_debut = (abs_beats / bpb).floor() * bpb;
        let mes_abs = (mes_debut / bpb) as u32;
        // SECTION couvrant la mesure (balise) → priorité au profil de section.
        let section = section_name_at(&cfg.structure, mes_abs, bpb);
        // INFLUENCE — batterie du MOTEUR, pondérée par le profil appris
        // (jamais remplacée) : les coups rares au corpus s'atténuent, les
        // motifs fréquents du corpus s'ajoutent — d'autant plus que le corpus
        // est fourni.
        let engine: Vec<(u8, u8, u8, u8)> = if style == "jazz" {
            crate::patterns::jazz_hits_v(seed, host_seed, mes_abs, binaire, &cfg.jazz)
        } else if style == "salsa" {
            crate::salsa::salsa_drums(seed, mes_abs, &cfg.salsa)
        } else {
            reggae_hits(seed, host_seed, mes_abs, binaire, &cfg.reggae)
        };
        // Salsa : positions en doubles-croches ; jazz/reggae : sub du groove.
        let dsub = if style == "salsa" { 4.0 } else { sub };
        let hits = crate::learn::influence_hits(
            style, &cfg.groove, CH_DRUMS, section, &engine, seed, host_seed, mes_abs,
        );
        for &(pt, pp, pv, pd) in &hits {
            // SALSA : grille EXACTE (pas d'humanisation) — le placement
            // rythmique est figé sur Salsa.json (Eric 18/10/2026).
            let (vd, td) = if style == "salsa" {
                (0i8, 0.0)
            } else {
                drum_jitter(seed, (mes_abs % 8) as u8, pt, pp)
            };
            let start = (mes_debut + pt as f64 / dsub + td).max(abs_beats);
            if start < abs_beats + bc {
                out.push(CustomNote::drums(start, pp, pd as f64 / dsub, sc(dv, pv.saturating_add_signed(vd))));
            }
        }
        // ── ORNEMENTS de charley en DOUBLES-CROCHES (16es) — reggae
        // BINAIRE uniquement : la « richesse » des lignes relevées (ex.
        // sansTitreder.json mes. 1). Grille 16es → division par 4.0
        // (indépendante du `sub` 8es des hits principaux).
        if style == "reggae" && binaire {
            for &(pt, pp, pv, pd) in
                &crate::patterns::reggae_hh16_ornaments(seed, host_seed, mes_abs, &cfg.reggae)
            {
                let (vd, td) = drum_jitter(seed, (mes_abs % 8) as u8, pt, pp);
                let start = (mes_debut + pt as f64 / 4.0 + td).max(abs_beats);
                if start < abs_beats + bc {
                    out.push(CustomNote::drums(start, pp, pd as f64 / 4.0, sc(dv, pv.saturating_add_signed(vd))));
                }
            }
        }
    }
    out
}

/// GIMIC (annotation `** GIMIC`) — figure de PIANO (canal 5) ADAPTÉE à
/// l'accord contextuel : les notes suivent l'harmonie de la mesure (voir
/// `gimic_figure`). Piste absente ou muette = rien.
///
/// Extraite de `generate_notes` (refacto du 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_gimic(
    cfg: &RenderCfg,
    sf: &StructFlags,
    pian_mute: bool,
    pian_vol: u8,
    host_seed: u64,
    mes_cour: u32,
    bass_note: u8,
    chord: &[u8],
    bc: f64,
    bpb: f64,
    binaire: bool,
    abs_beats: f64,
) -> Vec<CustomNote> {
    let mut out = Vec::new();
    // ── GIMIC (annotation `** GIMIC`) — figure de PIANO (canal 5)
    // ADAPTÉE à l'accord contextuel : les notes suivent l'harmonie de la
    // mesure (voir `gimic_figure`). Piste absente ou muette = rien.
    if !pian_mute && sf.gimic && !sf.lead_muted() {
        let pv = sc(pian_vol, 127);
        let bar = bc.min(bpb).max(1.0);
        let variant = gimic_cell(host_seed, mes_cour, cfg.reggae.gimic_variety);
        for (off, pitch) in gimic_figure(bass_note, &chord, bar, variant, binaire) {
            out.push(CustomNote::note(CH_PIANO, abs_beats + off, pitch, 0.0625, pv));
        }
    }


    out
}

/// STAB (annotation `** STAB`) — un unique accord COURT et ACCENTUÉ sur le
/// temps 1 (canal Accent), puis silence : remplace comping et pompe.
///
/// Extraite de `generate_notes` (refacto du 24/09/2026) — logique identique.
fn notes_stab(
    sf: &StructFlags,
    acc_mute: bool,
    acc_vol: u8,
    harm_voicing: &[u8],
    chord: &[u8],
    abs_beats: f64,
) -> Vec<CustomNote> {
    let mut out = Vec::new();
    // ── STAB (annotation `** STAB`) — un unique accord COURT et ACCENTUÉ
    // sur le temps 1 (canal Accent), puis silence : remplace comping et
    // pompe de la mesure.
    if !acc_mute && sf.stab && !sf.accent_muted() && !chord.is_empty() {
        let av = sc(acc_vol, 127);
        out.extend(CustomNote::plaque(CH_ACC, abs_beats, &harm_voicing, 0.125, av));
    }


    out
}

/// Nappes (canal 3) sur la mesure courante : piano GM (program 0) = accords
/// PLAQUÉS façon comping (espacement min, pas de plaqué en 2e partie avant un
/// changement, pickup possible) ; autres instruments = accord TENU.
/// En reggae, les nappes ne jouent que sur les accords courts.
///
/// Extraite de `generate_notes` (refacto du 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_nappes(
    cfg: &RenderCfg,
    style: &str,
    sf: &StructFlags,
    str_mute: bool,
    str_vol: u8,
    str_is_piano: bool,
    harm_voicing: &[u8],
    seed: u64,
    host_seed: u64,
    ci: usize,
    notes: &[u8],
    notes_arrays: &[Vec<u8>],
    bc: f64,
    abs_beats: f64,
    bpb: f64,
    last_piano_abs: &mut Option<f64>,
) -> Vec<CustomNote> {
    let mut out = Vec::new();
    // ── Nappes — piano GM (program 0) : accords PLAQUÉS façon comping ──
    // Le pianiste plaque majoritairement sur le temps 1 de la mesure,
    // parfois sur un autre temps, parfois sur le 3e triolet de croche
    // (t + 2/3 — comme la ghost du contrebassiste, mais indépendant).
    // Les autres instruments (nappes tenues) gardent l'ancien
    // comportement. En reggae, les nappes ne jouent que sur les accords
    // courts.
    let reggae_skip_nappe = style == "reggae" && bc > 1.0 && !sf.nappes;
    if !str_mute && !reggae_skip_nappe && !sf.nappes_muted() && !sf.solo && !sf.stab {
        let sv = sc(str_vol, 127);
        let is_piano = str_is_piano;
        // La balise `<NAPPES>` impose des nappes TENUES (legato) : même sur
        // une piste piano (program 0), on joue l'accord tenu, pas le comping.
        if is_piano && !sf.nappes {
            if bc < 2.0 {
                // Règle 2 (Eric) : accords de MOINS de 2 temps → toutes
                // les règles de comping disparaissent, plaqué simple sur
                // le premier temps.
                let dur = 0.5f64.min(bc);
                if dur > 0.0 {
                    out.extend(CustomNote::plaque(CH_STR, abs_beats, &harm_voicing, dur, sv));
                    *last_piano_abs = Some(abs_beats);
                }
            } else {
                // Comping complet : espacement min entre plaqués, pas de
                // plaqué en 2e partie avant un changement d'accord, PICKUP
                // possible (1 triolet de croche avant le temps 1), durées
                // sec (0.5) ou maintenues (> 1 temps).
                let next_diff = notes_arrays.get(ci + 1).map_or(false, |n| n != notes);
                // Générateur-hôte : événements de la mesure courante (fill,
                // début/fin de phrase, breath) — le piano y réagit comme
                // les drums (respiration pendant un fill, plaqué au temps 1
                // sur un repère fort).
                let mes_abs = (abs_beats / bpb).floor() as u32;
                let host_ev = crate::host::host_events_v(host_seed, mes_abs, &cfg.reggae);
                if let Some((pos, dur)) = piano_plaque(
                    seed, ci, *last_piano_abs, abs_beats, next_diff, bc, host_ev,
                ) {
                    if dur > 0.0 {
                        out.extend(CustomNote::plaque(CH_STR, abs_beats + pos, &harm_voicing, dur, sv));
                        *last_piano_abs = Some(abs_beats + pos);
                    }
                }
            }
        } else {
            out.extend(CustomNote::plaque(CH_STR, abs_beats, &harm_voicing, bc, sv));
        }
    }


    out
}

/// Notes de BASSE (canal 2) d'un run d'accords identiques : walking bass
/// (avec runs, notes sourdes/ghost, générateur-hôte, approches diatoniques) ou
/// basse REGGAE (même ligne, rythme tiré de R.json), sinon note tenue.
///
/// `seed` est passé par `&mut` : la ligne de walking AVANCE le seed de la
/// session (`seed += run`), exactement comme dans l'original — le générateur
/// suivant (nappes, drums) voit donc le même seed qu'avant l'extraction.
///
/// Extraite de `generate_notes` (refacto du 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_basse(
    cfg: &RenderCfg,
    style: &str,
    notes_arrays: &[Vec<u8>],
    beats: &[f64],
    keymap: &KeyMap,
    notes: &[u8],
    ci: usize,
    run: usize,
    is_run_start: bool,
    chord: &[u8],
    short_chord: bool,
    walk_start: bool,
    walk_covered: bool,
    walk_len: usize,
    run_start_walked: bool,
    bass_mute: bool,
    bass_vol: u8,
    bass_note: u8,
    host_seed: u64,
    binaire: bool,
    sub: f64,
    sub_u8: u8,
    bpb: f64,
    abs_beats: f64,
    bc: f64,
    tpb: f64,
    seed: &mut u64,
) -> Vec<CustomNote> {
    let mut out: Vec<CustomNote> = Vec::new();
    let mut seed_v = *seed;
    // ── Basse — walking bass ou note tenue ──
    // NB : on ne filtre PAS ici sur les annotations (break / drums only…)
    // — la basse d'un RUN d'accords identiques est générée au-delà de la
    // mesure courante. C'est le FILTRE FINAL (mesure par mesure) qui
    // applique les coupures.
    if !bass_mute {
        let bv = sc(bass_vol, 127);
        if walk_start && chord.len() >= 1 && !short_chord {
            // ── Walking bass (mesures complètes) ──
            // Durée identique au SMF historique : off 1 tick avant la
            // note suivante (legato brisé). Dernière note du run :
            // jusqu'à la fin du run.
            let short = (TICKS_PER_BEAT as f64 - 1.0) / tpb;

            // Run d'accords IDENTIQUES consécutifs : la ligne de walking
            // est générée sur la LONGUEUR TOTALE des répétitions — la
            // fondamentale n'est ancrée qu'au temps 1 de la PREMIÈRE
            // mesure du run, elle ne revient pas à chaque début de
            // mesure. La règle normale (fondamentale + approche) reprend
            // quand un accord différent arrive.
            {
                let next_root = notes_arrays.get(ci + walk_len)
                    .and_then(|n| n.first()).copied()
                    .or_else(|| notes_arrays.first().and_then(|n| n.first()).copied())
                    .unwrap_or(bass_note);

                // Accord COMPLET (basse + toutes les notes) : le
                // vocabulaire de la ligne inclut tierce, quinte, septième,
                // neuvième… — la quinte n'est plus absente.
                let mut chord_with_bass: Vec<u8> = Vec::with_capacity(chord.len() + 1);
                chord_with_bass.push(bass_note);
                chord_with_bass.extend_from_slice(chord);

                let total_run_beats: f64 = (ci..ci + walk_len)
                    .map(|k| beats.get(k).copied().unwrap_or(4.0))
                    .sum();
                // La ligne couvre le nombre TOTAL de TEMPS du run (une
                // note par temps), pas run × 4 : un accord de 2 temps
                // (2:Em) génère 2 notes, d'1 temps (4:Em) 1 note — plus
                // de notes débordant sur l'accord suivant (bug « deux
                // notes superposées »). Les mesures complètes (et les
                // runs qui en sont la somme, ex. 2:Emx4 = 8 temps)
                // gardent EXACTEMENT le comportement historique.
                let n_beats = (total_run_beats.round() as usize).max(1);
                // Tonalité du RUN (celle de sa PREMIÈRE mesure — les
                // approches de la ligne deviennent diatoniques).
                let mes_run_start = (abs_beats / bpb).floor() as u32;
                let scale_run = keymap.scale_mask_at(mes_run_start, cfg, bpb);
                let line = walking_line_notes_beats(
                    &chord_with_bass,
                    next_root, n_beats, seed_v,
                    is_minor_chord(notes),
                    scale_run,
                );
                seed_v = seed_v.wrapping_add(walk_len as u64);

                for (bi, &bn) in line.iter().enumerate() {
                    // Mesure musicale (4 temps) de la note — pour le
                    // générateur-hôte et les ghost notes.
                    let mesure = bi - bi % 4;
                    let mes_abs = ((abs_beats
                        + mesure as f64)
                        / bpb)
                        .floor() as u32;
                    let ev = crate::host::host_events_v(host_seed, mes_abs, &cfg.reggae);
                    // La WALKING n'est PAS réduite par FILL/BREATH : elle
                    // continue sa ligne (Eric 18/10/2026 « le walking n'est
                    // toujours pas efficient »). Seuls les accents de début
                    // de phrase subsistent.
                    let dur = if bi == line.len() - 1 {
                        total_run_beats - bi as f64
                    } else if bi % 4 == 3 {
                        // Dernière note de chaque mesure : tient jusqu'au
                        // temps 1 de la mesure suivante (SMF historique).
                        1.0f64.min(total_run_beats - bi as f64).max(0.0)
                    } else {
                        short
                    };
                    // Début de phrase : attaque franche au temps 1.
                    let vel = if ev.phrase_start && bi % 4 == 0 {
                        bv.saturating_add(15).min(127)
                    } else {
                        bv
                    };

                    // ── Note sourde (dead note) ──
                    // Une mesure sur deux (jamais la 1re du run), une note
                    // très courte est placée 1 triolet de croche avant une
                    // noire de la mesure : la note de la ligne jouée à
                    // cette noire, transposée d'une octave plus bas
                    // (clampée dans la tessiture) = ghost note. La noire
                    // visée dépend du seed_v (déterministe).
                    //
                    // Émise à l'itération de la NOIRE VISÉE (juste avant
                    // son push) : la note précédente est déjà dans `out`
                    // et est RACCOURCIE selon la règle d'Eric — durée
                    // fixe = noire − 1 triolet de croches (2/3 de temps) :
                    // le bassiste lâche la note avant la ghost, qui
                    // commence pile à la fin de la note. Pas de
                    // chevauchement, contraste accentué. INACTIVE
                    // pendant les FILLS/BREATH (la basse se pose).
                    // Densité des notes sourdes : une mesure sur
                    // `bass_ghost_every` (2 = historique : une sur deux ;
                    // 1 = toutes les mesures ; 0 = aucune).
                    let ghost_every = cfg.reggae.bass_ghost_every as usize;
                    if !ev.fill
                        && !ev.breath
                        && ghost_every > 0
                        && (mesure / 4) % ghost_every == ghost_every - 1
                    {
                        let target = dead_target(seed_v, mesure as usize / 4);
                        let nb = mesure + target; // noire visée dans la ligne
                        if bi == nb && nb < line.len() && (nb as f64) < total_run_beats {
                            // Ghost BINAIRE : 1 CROCHE avant la noire
                            // (contretemps) au lieu d'1 triolet — le
                            // bassiste reste sur la grille 8ème.
                            let dead_off = if binaire { 0.5 } else { DEAD_NOTE_OFFSET };
                            let start = abs_beats + nb as f64 - dead_off;
                            if start >= abs_beats {
                                let dead_pitch = dead_pitch_of(line[nb]);
                                if let Some(prev) = out.iter_mut().rev()
                                    .find(|n| n.channel == CH_BASS
                                        && n.start_time + n.duration > start)
                                {
                                    // Jamais plus longue que sa durée normale.
                                    let prev_dur = if binaire { 0.5 } else { DEAD_NOTE_PREV_DURATION };
                                    let ndur = prev_dur.min(prev.duration);
                                    if ndur > 0.0 {
                                        prev.duration = ndur;
                                    }
                                }
                                out.push(CustomNote::note(
            CH_BASS,
            start,
            dead_pitch,
            cfg.reggae.bass_ghost_dur,
            sc(bv, cfg.reggae.bass_ghost_vel.min(127) as u8),
        ));
                            }
                        }
                    }

                    if dur > 0.0 {
                        out.push(CustomNote::note(CH_BASS, abs_beats + bi as f64, bn, dur, vel));
                    }
                }
            }
            // Entrées au milieu d'un segment de walking : la basse a déjà
            // été générée par le début du segment.
        } else if walk_covered {
            // rien — la ligne du segment couvre cette mesure
        } else if style == "reggae" {
            // Run dont le DÉBUT était en walking : la ligne reggae n'a pas
            // été générée au début du run. Les mesures restantes APRÈS la
            // plage <WB> doivent quand même sonner (sinon basse coupée).
            if !is_run_start && run_start_walked && !walk_start && !walk_covered {
                out.push(CustomNote::note(CH_BASS, abs_beats, bass_note, bc, bv));
            }
            // Basse REGGAE — les NOTES viennent de la ligne de walking
            // (accord complet + approches diatoniques vers l'accord
            // suivant), jouées selon le RYTHME extrait de R.json (canal
            // 2) : positions en triolets tirées par seed_v (temps 3 — le
            // drop — toujours joué, durées variables). La ligne couvre
            // tout le run ; chaque mesure du run reçoit son propre rythme.
            if is_run_start {
                let next_root = notes_arrays.get(ci + run)
                    .and_then(|n| n.first()).copied()
                    .or_else(|| notes_arrays.first().and_then(|n| n.first()).copied())
                    .unwrap_or(bass_note);
                let mut chord_with_bass: Vec<u8> = Vec::with_capacity(chord.len() + 1);
                chord_with_bass.push(bass_note);
                chord_with_bass.extend_from_slice(chord);
                // Ligne couvrant le nombre TOTAL de temps du run (une
                // note par temps) — comme la walking classique, les
                // accords courts (2:Em) ne débordent pas sur la suite.
                let total_run_beats: f64 = (ci..ci + run)
                    .map(|k| beats.get(k).copied().unwrap_or(4.0))
                    .sum();
                let n_beats = (total_run_beats.round() as usize).max(1);
                // Tonalité du RUN (celle de sa première mesure).
                let mes_run_start = (abs_beats / bpb).floor() as u32;
                let scale_run = keymap.scale_mask_at(mes_run_start, cfg, bpb);
                let line = walking_line_notes_beats(
                    &chord_with_bass, next_root, n_beats, seed_v,
                    is_minor_chord(notes), scale_run,
                );
                seed_v = seed_v.wrapping_add(run as u64);
                    for m in 0..run {
                    let mes_debut = abs_beats
                        + (0..m).map(|k| beats.get(ci + k).copied().unwrap_or(4.0)).sum::<f64>();
                    let mes_abs = (mes_debut / bpb).floor() as u32;
                    let chord_bc = beats.get(ci + m).copied().unwrap_or(4.0);
                    // Début de l'entrée m dans le run (en temps) — sert
                    // à indexer la ligne (t_idx = base + bi).
                    let base = mes_debut - abs_beats;
                    let positions = reggae_bass_rythme(seed_v, mes_abs, binaire, &cfg.reggae);
                    for i in 0..positions.len() {
                        let (pt, pd) = positions[i];
                        let pt_f = pt as f64 / sub;
                        if pt_f >= chord_bc {
                            continue; // pas de note au-delà de la durée de l'entrée
                        }
                        let start = mes_debut + pt_f;
                        // Legato : la durée ne dépasse ni le prochain coup
                        // du rythme (enchaînement sans chevauchement) ni la
                        // fin de l'accord — les notes tenues 1 temps (drop)
                        // se prolongent jusqu'au silence suivant.
                        let next = positions.get(i + 1)
                            .map(|&(npt, _)| mes_debut + npt as f64 / sub)
                            .unwrap_or(mes_debut + chord_bc);
                        let dur = (pd as f64 / sub).min(next - start);
                        if dur > 0.0 {
                            let bi = (pt / sub_u8) as usize;
                            let note = line.get(base as usize + bi).copied().unwrap_or(bass_note);
                            out.push(CustomNote::note(CH_BASS, start, note, dur, bv));
                        }
                    }
                }
            }
        } else if style == "salsa" {
            // Idem reggae : le run commencé en walking n'a pas eu sa ligne
            // salsa → les mesures hors <WB> reçoivent une tenue.
            if !is_run_start && run_start_walked && !walk_start && !walk_covered {
                out.push(CustomNote::note(CH_BASS, abs_beats, bass_note, bc, bv));
            }
            // Basse SALSA — RYTHME FIGÉ (Salsa.json) et LIGNE HARMONIQUE
            // dédiée : fondamentale, quinte, septième, neuvième, octave.
            // Plus de walking : le contour suit le relevé (A1 E2 G2 A2 |
            // E2 A1 | A2 E2 | E2 A1) tout en restant généré depuis les
            // notes de l'accord.
            if is_run_start {
                // Fondamentale dans le registre grave (A1..G#2) : 33..44.
                let root_pc = bass_note % 12;
                let root = 33 + (root_pc + 12 - 33 % 12) % 12;
                let minor = is_minor_chord(notes);
                let fifth = root + 7;
                let seventh = root + if minor { 10 } else { 11 };
                let ninth = root + 2; // 9e grave (E2 sur Dm, cf. relevé)
                let octave = root.saturating_add(12);
                // Motif D (mesures 3/7) : descente à la quinte inférieure
                // quand le registre le permet (E2 → A1 dans Salsa.json).
                let fifth_below = if root >= 38 { root - 7 } else { fifth };
                let pitch_at = |mes_abs: u32, pt: u8| -> u8 {
                    match (mes_abs % 8, pt) {
                        (0 | 4, 0) => root,
                        (0 | 4, 6) => fifth,
                        (0 | 4, 10) => seventh,
                        (0 | 4, 14) => octave,
                        (1 | 5, 6) => fifth,
                        (1 | 5, 12) => root,
                        (2 | 6, 6) => fifth,
                        (2 | 6, 12) => ninth,
                        (3 | 7, 6) => root,
                        (3 | 7, 12) => fifth_below,
                        _ => root,
                    }
                };
                let total_run_beats: f64 = (ci..ci + run)
                    .map(|k| beats.get(k).copied().unwrap_or(4.0))
                    .sum();
                for m in 0..run {
                    let mes_debut = abs_beats
                        + (0..m).map(|k| beats.get(ci + k).copied().unwrap_or(4.0)).sum::<f64>();
                    let mes_abs = (mes_debut / bpb).floor() as u32;
                    let chord_bc = beats.get(ci + m).copied().unwrap_or(4.0);
                    let positions = crate::salsa::salsa_bass_positions(seed_v, mes_abs, &cfg.salsa);
                    for i in 0..positions.len() {
                        let (pt, pd) = positions[i];
                        let pt_f = pt as f64 / 4.0;
                        if pt_f >= chord_bc {
                            continue;
                        }
                        let start = mes_debut + pt_f;
                        // Durée du RELÉVÉ : la tenue peut franchir la barre
                        // et s'arrête exactement sur la note suivante.
                        let next = if let Some(&(npt, _)) = positions.get(i + 1) {
                            mes_debut + npt as f64 / 4.0
                        } else {
                            let np = crate::salsa::salsa_bass_positions(seed_v, mes_abs + 1, &cfg.salsa);
                            let first = np.first().map(|&(npt, _)| npt as f64 / 4.0).unwrap_or(0.0);
                            mes_debut + 4.0 + first
                        };
                        let mut dur = (pd as f64 / 4.0).min(next - start);
                        if m == run - 1 && ci + run >= beats.len() {
                            dur = dur.min(total_run_beats - (mes_debut - abs_beats) - pt_f);
                        }
                        if dur <= 0.0 { continue; }
                        // AUCUNE note sourde sur la basse salsa (Eric 18/10).
                        let note = pitch_at(mes_abs, pt);
                        let vel = if pt == 0 { bv } else { bv.saturating_sub(6) };
                        out.push(CustomNote::note(CH_BASS, start, note, dur, vel));
                    }
                }
            }
        } else {
            // Note tenue de basse sur toute la durée (walking off, accord
            // < 1 temps ou sans chord tones — 1 note = la fondamentale,
            // identique à l'ancien comportement walking court).
            out.push(CustomNote::note(CH_BASS, abs_beats, bass_note, bc, bv));
        }
    }
    *seed = seed_v;
    out
}

/// LEAD (canal 0) sur la mesure courante : pompe du style (`lead_rhythm`),
/// skank reggae transposé une octave plus bas, APPIU LEAD au contretemps d'un
/// temps fort (jamais simultané avec un appui Accent, >= 2 mesures d'écart).
/// Piste Jazz = VIERGE (règle Eric).
///
/// `last_appui` par `&mut` : mémoire de la dernière mesure d'appui.
/// Extraite de `generate_notes` (refacto 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_lead(
    cfg: &RenderCfg, style: &str, sf: &StructFlags, lead_mute: bool, lead_vol: u8,
    lead_voicing: &[u8], bass_note: u8, harm_voicing: &[u8], short_chord: bool,
    reggae_chop: f64, bc: f64, abs_beats: f64, nq: u32, bpb: f64,
    binaire: bool, appui_hash: u64, appui_lead: bool, gap_ok: bool,
    mes_cour: u32, last_appui: &mut Option<u32>,
) -> Vec<CustomNote> {
    let mut out: Vec<CustomNote> = Vec::new();
// ── Lead — pompe skank : staccato sur contretemps ──
// Start = beat + 0.5 (contretemps 8ème), durée 0.25 (1/16 staccato).
// En REGGAE (fidèle à R.json, canal 0) : la pompe est sur le 3e
// TRIOLET (beat + 2/3) avec une durée de 1/12 — pas le contretemps.
// Accord < 1 temps : plaqué au début (le contretemps déborderait).
// JAZZ : la piste Lead reste VIERGE (règle Eric) — le style laisse
// la walking bass, le comping piano et la drums faire le travail.
if !lead_mute && style != "jazz" && style != "salsa" && !sf.lead_muted()
    && !sf.vamp && !sf.stab && !sf.riff && !sf.no_skank
{
    // (<NO SKANK> : la pompe/skank est coupée sur la mesure ; le RIFF —
    //  autre usage du canal lead — reste joué, et l'Accent est coupé plus
    //  loin par le filtre final.)
    let lv = sc(lead_vol, 127);
    let reggae_pompe = style == "reggae";
    // REGGAE (binaire ET ternaire) : la pompe lead est transposée
    // UNE OCTAVE PLUS BAS (demande Eric) — le skank descend dans le
    // registre grave, comme la basse. Les notes déjà basses (< A1)
    // restent telles quelles. Les autres styles gardent l'octave.
    let lead_pitch = |n: u8| if reggae_pompe && n >= 33 { n - 12 } else { n };
    if short_chord {
        // REGGAE : longueur fixe (1/12 ou 1/16) — sinon 1/16 staccato
        // sur les accords courts des autres styles.
        let hauteurs: Vec<u8> = lead_voicing.iter().map(|&n| lead_pitch(n)).collect();
        let dur = if reggae_pompe { reggae_chop } else { bc.min(0.25) };
        out.extend(CustomNote::plaque(CH_LEAD, abs_beats, &hauteurs, dur, lv));
    } else {
        for b in 0..nq {
            // APPIU LEAD : la Lead reste TOUJOURS en contretemps
            // (règle Eric) — sa version longue est posée au
            // CONTRETEMPS d'un temps fort (t1 ou t3 selon le hash),
            // tenue 1 DEMI-TEMPS (0.5) au lieu du staccato court
            // (l'Accent, lui, tient 1 temps plein). Remplace la
            // pompe de ce temps. Jamais simultané avec l'appui
            // Accent (un seul kind par mesure) ni trop proche
            // (≥ 2 mesures entre deux appuis, règle Eric).
            let beat_mes = ((abs_beats + b as f64) % bpb) as u32;
            let appui_beat = if (appui_hash >> 24) & 1 == 0 { 0 } else { 2 };
            if appui_lead && gap_ok && beat_mes == appui_beat {
                let off = if binaire { 0.5 } else { 2.0 / 3.0 };
                // REGGAE : même longueur FIXE que la pompe (le plaqué
                // « tenu » n'existe que pour les autres styles).
                let base = if reggae_pompe { reggae_chop } else { 0.5f64 };
                let d = base.min(bc - b as f64 - off).max(0.0);
                if d > 0.0 {
                    let hauteurs: Vec<u8> = harm_voicing.iter().map(|&n| lead_pitch(n)).collect();
                    out.extend(CustomNote::plaque(CH_LEAD, abs_beats + b as f64 + off, &hauteurs, d, lv));
                }
                *last_appui = Some(mes_cour);
                continue; // pas de pompe staccato sur ce temps
            }
            // Rythme du style (`lead_rhythm`) : chaque style a SA pompe
            // — rock = croches de guitare, pop = plaqué, bossa = syncopé,
            // onedrop/reggae = skank… (demande Eric 13/09 : le lead ne
            // doit plus sonner reggae dans tous les styles).
            for &(off, dur) in lead_rhythm(style, binaire) {
                let off = swing(off, binaire);
                let start = abs_beats + b as f64 + off;
                let d = dur.min(bc - b as f64 - off).max(0.0);
                if d <= 0.0 { continue; }
                let hauteurs: Vec<u8> = lead_voicing.iter().map(|&n| lead_pitch(n)).collect();
                out.extend(CustomNote::plaque(CH_LEAD, start, &hauteurs, d, lv));
            }
        }
    }
}

// ── MONTUNO SALSA (canal Lead) — motif RELEVÉ sur la piste Lead de
// `Salsa.json` : APPEL (fondamentale doublée à l'octave, 7e ou sensible
// à l'octave) / RÉPONSE (tierce+quinte), accords complets syncopés.
// Les positions viennent de `salsa::salsa_montuno` (16es) ; les hauteurs
// sont construites à partir des DEGRÉS de l'accord (pas un plaqué brut).
// Remplacé par STAB/RIFF quand ces annotations sont actives.
if !lead_mute && style == "salsa" && !sf.lead_muted()
    && !sf.vamp && !sf.stab && !sf.riff && !sf.no_skank && !lead_voicing.is_empty()
{
    use crate::salsa::MontunoKind;
    let lv = sc(lead_vol, 127);
    let mes_debut = (abs_beats / bpb).floor() * bpb;
    let mes_abs = (mes_debut / bpb) as u32;
    // Degrés du voicing. ⚠️ La FONDAMENTALE vient de `bass_note` (la
    // première note de l'accord) — PAS de `lead_voicing[0]`, qui est la
    // note la plus grave du voicing regroupé (souvent la tierce ou la
    // quinte : Am → C4). On la ramène dans la fenêtre G3..F#4 (55..66).
    let pc = bass_note % 12;
    let root = 55 + (pc + 12 - 55 % 12) % 12;
    let pc_of = |n: u8| (n + 12 - root) % 12;
    let minor = lead_voicing.iter().any(|&n| pc_of(n) == 3);
    // Les chord tones sont RAMENÉS dans l'octave de la fondamentale
    // (root..root+11) : Em (voicing G3/B3/E4) doit jouer G4/B4, pas G3/B3
    // sous la fondamentale — c'est le registre de Salsa.json.
    let fit = |n: u8| {
        let mut x = n;
        while x < root { x += 12; }
        while x > root + 11 { x -= 12; }
        x
    };
    let third = fit(lead_voicing
        .iter()
        .copied()
        .find(|&n| matches!(pc_of(n), 3 | 4))
        .unwrap_or(root + if minor { 3 } else { 4 }));
    let fifth = fit(lead_voicing
        .iter()
        .copied()
        .find(|&n| matches!(pc_of(n), 6 | 7 | 8))
        .unwrap_or(root + 7));
    // Couleur : 6e/7e si l'accord en porte une, sinon 7e diatonique.
    let seventh = lead_voicing
        .iter()
        .copied()
        .find(|&n| matches!(pc_of(n), 9 | 10 | 11))
        .unwrap_or(root + if minor { 10 } else { 11 });
    let ninth = lead_voicing
        .iter()
        .copied()
        .find(|&n| matches!(pc_of(n), 1 | 2))
        .unwrap_or(root + 14);
    let steps = crate::salsa::salsa_montuno(
        appui_hash, mes_abs, &cfg.salsa, minor, true,
    );
    for st in steps {
        let off = st.pos as f64 / 4.0;
        if off >= bc { continue; }
        let dur = (st.dur as f64 / 4.0).min(bc - off).max(0.0);
        if dur <= 0.0 { continue; }
        let pitches: Vec<u8> = match st.kind {
            MontunoKind::RootOctave => vec![root, root.saturating_add(12)],
            MontunoKind::Upper => vec![third, fifth],
            MontunoKind::SeventhOctave => vec![seventh.saturating_sub(12), seventh],
            MontunoKind::Full => vec![root, third, fifth, root.saturating_add(12)],
            MontunoKind::Full9 => vec![root, third, fifth, ninth],
            MontunoKind::Third => vec![third],
            MontunoKind::Fifth => vec![fifth],
            MontunoKind::RootFifth => vec![root, fifth],
            MontunoKind::UpperM7 => vec![third, fifth, root.saturating_add(11)],
            MontunoKind::Seventh => vec![seventh.saturating_sub(12)],
            MontunoKind::LeadingOctave => vec![root.saturating_sub(1), root.saturating_add(11)],
            MontunoKind::RootThirdOctave => vec![root, third, root.saturating_add(12)],
        };
        out.extend(CustomNote::plaque(CH_LEAD, abs_beats + off, &pitches, dur, lv));
    }
}
    out
}

/// RIFF (annotation `<RIFF>` / `** RIFF`) — PHRASE de LEAD tirée de
/// `riff.rs` (1, 2 ou 4 mesures) : réserve PAR MESURE (voicing regroupé +
/// degrés de SA tonalité), fill/breath -> phrase allégée, fin de phrase ->
/// MONTÉE, approche diatonique avant l'accord suivant. Remplace la pompe.
///
/// `riff_free` par `&mut` : la phrase RÉSERVE les mesures qu'elle couvre.
/// Extraite de `generate_notes` (refacto 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_riff(
    cfg: &RenderCfg, sf: &StructFlags, notes_arrays: &[Vec<u8>], beats: &[f64],
    keymap: &KeyMap, chord_starts: &[f64], chord: &[u8], ci: usize,
    mes_cour: u32, abs_beats: f64, short_chord: bool, lead_mute: bool,
    lead_vol: u8, host_seed: u64, binaire: bool, bpb: f64,
    riff_free: &mut usize,
) -> Vec<CustomNote> {
    let mut out: Vec<CustomNote> = Vec::new();
    let mut rf = *riff_free;
// ── RIFF (annotation `<RIFF> … </RIFF>` ou `** RIFF`) — PHRASE de
// LEAD tirée dans la banque `riff.rs` (arpèges, pédales, syncopes,
// question-réponse, montées, allégées, doubles-croches, triolets…).
// Le MOTIF dure 1, 2 ou 4 mesures (tirage PAR PHRASE, plus par
// mesure) ; FILL/respiration → phrase ALLÉGÉE, fin de phrase / de
// plage / veille de section → MONTÉE (crescendo), et quand il reste
// un demi-temps libre avant l'accord suivant : APPROCHE diatonique
// (chromatique si la tonalité est inconnue). Remplace la pompe.
if !lead_mute && sf.riff && !sf.lead_muted() && !chord.is_empty() && !short_chord
    && ci >= rf
{
    let caps = riff_caps(notes_arrays, &chord_starts, cfg, bpb, ci);
    // Réserve PAR MESURE de la CAPACITÉ : chaque mesure porte SON
    // accord (voicing regroupé) + les degrés de SA tonalité
    // (modulations). La phrase puisera mesure par mesure.
    let pools: Vec<Vec<u8>> = (0..caps)
        .map(|k| {
            let m = mes_cour + k as u32;
            let ch: &[u8] = notes_arrays
                .get(ci + k)
                .filter(|n| n.len() > 1)
                .map(|n| &n[1..])
                .unwrap_or(&[]);
            riff_pool(ch, keymap.at(m))
        })
        .collect();
    // Réserve COMMUNE (borne basse/aiguë + indices disponibles) :
    // l'indice d'un pas doit exister dans la mesure o\u00f9 il tombe.
    let pool_min = pools.iter().map(|p| p.len()).min().unwrap_or(0);
    let pool_lo = pools.iter().filter_map(|p| p.first().copied()).min().unwrap_or(60);
    let pool_hi = pools.iter().filter_map(|p| p.last().copied()).max().unwrap_or(60);
    // Générateur-HÔTE (comme le piano) : le lead respire pendant un
    // fill/breath et monte en fin de phrase.
    let host_ev = crate::host::host_events_v(host_seed, mes_cour, &cfg.reggae);
    let simple = host_ev.fill || host_ev.breath || sf.build;
    let base_ctx = crate::riff::RiffCtx {
        binaire,
        bars: caps as u8,
        pool_len: pool_min,
        pool_lo,
        pool_hi,
        simple,
        final_bar: false,
        variety: cfg.reggae.riff_variety,
        seed: host_seed,
        phrase_idx: (abs_beats / bpb).floor() as u32,
    };
    let (mut phrase, mut oct) = crate::riff::pick(&base_ctx);
    // FIN de phrase : la phrase tombe sur la fin de la plage RIFF, une
    // veille de section ou une fin de phrase du générateur-hôte → on
    // préfère une MONTÉE (crescendo), à longueur identique.
    if !simple && riff_final_boundary(cfg, host_seed, mes_cour + phrase.bars as u32, bpb) {
        let (p2, o2) = crate::riff::pick(&crate::riff::RiffCtx {
            final_bar: true,
            bars: phrase.bars,
            ..base_ctx
        });
        phrase = p2;
        oct = o2;
    }
    // Durée RÉELLE de la phrase (sa longueur, pas la capacité).
    let phrase_bars = phrase.bars as usize;
    let span_beats: f64 = (0..phrase_bars)
        .map(|k| beats.get(ci + k).copied().unwrap_or(0.0))
        .sum();
    let lv = sc(lead_vol, 127);
    // Seed d'HUMANISATION de la phrase (stable : la lecture Live rejoue
    // exactement le même jeu que le Navig).
    let hseed = mix64(host_seed ^ ((base_ctx.phrase_idx as u64).wrapping_mul(0x517C_C1B7_2722_0A95)));
    // Les pas sont répartis sur les mesures : chacun puise dans la
    // réserve de SA mesure (la phrase se transpose sur les accords).
    let mut last_off = -1.0f64;
    for (mes_k, pool) in pools.iter().enumerate() {
        let m0 = mes_k as f64 * bpb;
        let m1 = m0 + beats.get(ci + mes_k).copied().unwrap_or(bpb);
        for (off, pitch, vel, dur) in crate::riff::expand(
            phrase, pool, oct, lv, binaire, span_beats, cfg.reggae.riff_human, hseed,
        ) {
            if off < m0 - 1e-9 || off >= m1 - 1e-9 {
                continue; // pas hors de CETTE mesure (autre réserve)
            }
            last_off = last_off.max(off);
            out.push(CustomNote::note(
                CH_LEAD, abs_beats + off, pitch,
                dur.min((m1 - off).max(0.03125)), vel,
            ));
        }
    }
    // La phrase couvre `phrase.bars` mesures : la suite attend.
    rf = ci + phrase.bars.max(1) as usize;
    // APPROCHE du dernier demi-temps vers l'accord SUIVANT — quand il
    // change (ou en montée finale) et si la place est libre (aucun pas
    // de la phrase sur ce demi-temps). La cible = la FONDAMENTALE du
    // voicing de l'accord suivant (même registre que le riff), et la
    // note = le degré diatonique juste en dessous (demi-ton si la
    // tonalité est inconnue) : elle AMÈNE l'accord suivant.
    let next_ci = ci + phrase.bars.max(1) as usize;
    let next: Option<&Vec<u8>> = notes_arrays.get(next_ci).filter(|n| !n.is_empty());
    let same = notes_arrays.get(next_ci) == notes_arrays.get(ci);
    if let Some(nx) = next {
        if (!same || phrase.kind == crate::riff::RiffKind::Montee)
            && span_beats - last_off > 0.5 + 1e-9
        {
            let m_next = mes_cour + phrase_bars as u32;
            let ton_next = keymap.at(m_next);
            let mode_next = keymap
                .effective_mode(m_next, cfg, bpb)
                .unwrap_or(Mode::Ionian);
            let next_chord: &[u8] = if nx.len() > 1 { &nx[1..] } else { &[] };
            let target = riff_pool_mode(next_chord, ton_next, Some(mode_next))
                .first()
                .copied()
                .unwrap_or(60);
            let p = ton_next
                .and_then(|t| mode_step_below(t.tonic, mode_next, target))
                .unwrap_or_else(|| target.saturating_sub(1));
            out.push(CustomNote::note(CH_LEAD, abs_beats + span_beats - 0.5, p, 0.5, (lv as i16 + 6).clamp(1, 127) as u8));
        }
    }
}
    *riff_free = rf;
    out
}

/// Coups « PAR TEMPS » de la mesure : pattern de batterie EXACT du style
/// (rock / pop / bossa / onedrop… — jazz et reggae sont générés hors boucle
/// par `notes_drums`) + l'ACCENT sur les temps 2 & 4.
///
/// Extraite de `generate_notes` (refacto 24/09/2026) — logique identique.
#[allow(clippy::too_many_arguments)]
fn notes_par_temps(
    _cfg: &RenderCfg, drums_style: &str, accent_style: &str,
    sf: &StructFlags, slots: u32, abs_beats: f64,
    bpb: u32, binaire: bool, short_chord: bool, drums_mute: bool,
    drums_vol: u8, acc_mute: bool, acc_vol: u8, harm_voicing: &[u8],
    seed: u64, reggae_chop: f64, bc: f64, acc_sur_temps: bool,
    appui_acc: bool, gap_ok: bool, mes_cour: u32,
    last_appui: &mut Option<u32>,
) -> Vec<CustomNote> {
    let mut out: Vec<CustomNote> = Vec::new();
// ── Drums + Accent : par temps ────────────
for b in 0..slots {
    // Beat absolu pour le pattern (wrap à bpb)
    let bar_beat = (abs_beats as u32 + b) % bpb;
    let t0 = abs_beats + b as f64;   // Début du temps
    // Contretemps : croche BINAIRE (t+0.5) ou 3e TRIOLET de croche
    // (t+2/3) selon le GROOVE — le hi-hat swingue comme la pompe lead.
    let up = t0 + if binaire { 0.5 } else { 2.0 / 3.0 };
    // Accord < 1 temps : pas de contretemps (il déborderait de l'accord)
    let play_up = !short_chord;

    // ── Drums — pattern exact comme drum_hit() ──────────
    if !drums_mute && !sf.drums_muted() {
        let dv = sc(drums_vol, 127);

        // Pre-calculs des vélocités scalées (identiques au SMF)
        let hh_beat = sc(dv, 80);   // HH sur temps (fort)
        let hh_eighth = sc(dv, 65); // HH sur croche (doux)
        let hh55 = sc(dv, 55);
        let hh45 = sc(dv, 45);
        let hh40 = sc(dv, 10);      // HH ghost

        // Durée drums : 1/16 (0.25 beat) — one-shot
        let mut hit = |p: u8, v: u8, at: f64| {
            // Humanisation : vélocité ±8 (timing inchangé pour ne pas
            // déborder des accords courts).
            let (vd, _) = drum_jitter(seed, bar_beat as u8, (at * 12.0) as u8, p);
            out.push(CustomNote::drums(at, p, 0.25, v.saturating_add_signed(vd)));
        };

        match drums_style {
            "reggae" => {
                // Drums reggae générés hors boucle (jazz_hits/
                // reggae_hits) — voir plus haut.
            }
            "jazz" => {
                // Drums jazz générés hors boucle (jazz_hits/
                // reggae_hits) — voir plus haut.
            }
            "salsa" => {
                // Drums salsa générés hors boucle (salsa_drums) —
                // positions en doubles-croches.
            }
            "pop" => {
                match bar_beat % 4 {
                    0 => {
                        hit(KICK, sc(dv, 85), t0);
                        hit(HH, sc(dv, 50), t0);
                    }
                    1 => {
                        hit(SNARE, sc(dv, 70), t0);
                        hit(HH, sc(dv, 50), t0);
                    }
                    2 => { hit(KICK, sc(dv, 75), t0); }
                    3 => {
                        hit(SNARE, sc(dv, 65), t0);
                        hit(HH, sc(dv, 50), t0);
                    }
                    _ => {}
                }
                if play_up { hit(HH, sc(dv, 45), up); }
            }
            "bossa" => {
                match bar_beat % 4 {
                    0 => {
                        hit(KICK, sc(dv, 55), t0);
                        hit(HH, hh45, t0);
                    }
                    1 => {
                        hit(SNARE, sc(dv, 30), t0);
                        hit(HH, hh45, t0);
                    }
                    2 => {
                        hit(KICK, sc(dv, 60), t0);
                        hit(HH, hh45, t0);
                    }
                    3 => {
                        hit(KICK, sc(dv, 50), t0);
                        hit(HH, hh45, t0);
                    }
                    _ => {}
                }
                if play_up { hit(HH, hh40, up); }
            }
            "onedrop" => {
                match bar_beat % 4 {
                    0 => {
                        hit(KICK, sc(dv, 90), t0);
                        hit(HH, hh55, t0);
                    }
                    1 => { hit(HH, hh40, t0); }
                    2 => {
                        hit(KICK, sc(dv, 90), t0);
                        hit(RIM, sc(dv, 65), t0);
                        hit(HH, hh45, t0);
                    }
                    3 => { hit(HH, hh55, t0); }
                    _ => {}
                }
                if play_up { hit(HH, hh40, up); }
            }
            // Pattern par défaut : ROCK
            _ => {
                match bar_beat % 4 {
                    0 => {
                        hit(KICK, sc(dv, 90), t0);
                        hit(HH, hh_beat, t0);
                    }
                    1 => {
                        hit(SNARE, sc(dv, 75), t0);
                        hit(HH, hh_beat, t0);
                    }
                    2 => {
                        hit(KICK, sc(dv, 80), t0);
                        hit(HH, hh_beat, t0);
                    }
                    3 => {
                        hit(SNARE, sc(dv, 70), t0);
                        hit(HH, hh_beat, t0);
                    }
                    _ => {}
                }
                if play_up { hit(HH, hh_eighth, up); }
            }
        }
        // GROOVE TERNAIRE — SHUFFLE du hi-hat : 1er triolet de croche
        // (ghost) en plus du contretemps décalé au 3e triolet (`up`).
        // Rend le groove ternaire audible sur TOUS les styles
        // (rock/pop/onedrop/bossa), demande Eric 13/09.
        if !binaire && play_up && drums_style != "reggae" && drums_style != "jazz" {
            hit(HH, sc(dv, 35), t0 + 1.0 / 3.0);
        }
    }

    // ── Accent (temps 2&4) ──────────────────────
    // Coup sec de Bright Acoustic Piano (canal 4) sur les temps
    // faibles (backbeat), façon ska/rocksteady. Durée 1/8 (60 ticks).
    if !acc_mute && accent_style != "jazz" && accent_style != "bossa" && accent_style != "salsa"
        && !sf.accent_muted() && !sf.stab && (b == 1 || b == 3)
    {
        let av = sc(acc_vol, 127);
        // APPIU ACCENT : l'accord du temps 2 est TENU 1 temps (au
        // lieu du coup sec 1/8) — jamais simultané avec l'appui
        // Lead (un seul kind par mesure) ni trop proche (≥ 2
        // mesures entre deux appuis, règle Eric).
        let tenu = appui_acc && gap_ok && bar_beat == 1;
        if tenu {
            *last_appui = Some(mes_cour);
        }
        // REGGAE : longueur FIXE (1/12 ou 1/16) — plus de coup sec
        // 1/8 ni d'accord tenu 1 temps (demande Eric 10/09).
        let reggae_acc = accent_style == "reggae";
        let dur = if reggae_acc {
            reggae_chop
        } else if tenu {
            1.0f64.min(bc - b as f64)
        } else {
            0.125
        };
        out.extend(CustomNote::plaque(CH_ACC, t0, &harm_voicing, dur, av));
    }
    // Événement Accent « sur le temps » : un accord posé sur le
    // temps 1 (attaque de mesure) — au plus 1 mesure sur 8 (cycle
    // de phrase, règle Eric). Indépendant des appuis (position
    // différente : temps 1).
    if !acc_mute && accent_style != "jazz" && accent_style != "bossa" && accent_style != "salsa"
        && !sf.accent_muted() && !sf.stab && bar_beat == 0 && acc_sur_temps && !short_chord
    {
        let av = sc(acc_vol, 127);
        // REGGAE : longueur FIXE (1/12 ou 1/16) — plus d'accord tenu.
        let dur = if accent_style == "reggae" { reggae_chop } else { 1.0f64.min(bc) };
        out.extend(CustomNote::plaque(CH_ACC, t0, &harm_voicing, dur, av));
    }
}
    out
}

/// FILTRE FINAL des BREAKs de structure : retire des instruments MÉLODIQUES
/// les notes tombant dans une mesure « break » (batterie/percussions
/// conservées), avec les cas BREAK CYMBAL / reprise DÉPOUILLÉE / SHOT.
/// Indispensable car certaines lignes (walking/basse reggae d'un RUN) sont
/// générées au-delà de la mesure courante.
///
/// Extraite de `generate_notes` (refacto 24/09/2026) — logique identique.
fn filtrer_breaks(out: &mut Vec<CustomNote>, cfg: &RenderCfg, beats_per_bar: u32) {
// ── BREAKs de structure — FILTRE FINAL : les notes des instruments
// mélodiques tombant dans une mesure « break » sont retirées (la
// batterie et les percussions restent). Indispensable car certaines
// lignes (walking bass / basse reggae d'un RUN d'accords identiques)
// sont générées au-delà de la mesure courante.
if !cfg.structure.is_empty() {
    let bpb = beats_per_bar as f64;
    let crash_pitch = section_crash().0;
    let is_drum_ch = |ch: u8| ch == CH_DRUMS
        || cfg.tracks.iter().any(|t| t.channel == ch && t.drums);
    out.retain(|n| {
        let m = (n.start_time / bpb).floor() as u32;
        let sf = cfg.struct_flags(m, bpb);
        if is_drum_ch(n.channel) {
            // BREAK CYMBAL : seuls le crash et la caisse claire SUR LES
            // POSITIONS ENTIÈRES (le motif) survivent.
            if sf.break_cymbal {
                let rel = n.start_time - (m as f64 * bpb);
                return (n.pitch == SNARE || n.pitch == crash_pitch)
                    && rel >= -1e-6 && rel.fract().abs() < 1e-6;
            }
            // Reprise DÉPOUILLÉE (mesure suivant un BREAK CYMBAL) : aucune
            // cymbale — charley (42/44/46), ride (51/53/59), crash (49/57),
            // china (52), splash (55).
            if sf.no_cymbals {
                return !matches!(n.pitch, 42 | 44 | 46 | 49 | 51 | 52 | 53 | 55 | 57 | 59);
            }
            // Seul le CRASH structurel d'un SHOT survit à la coupure.
            let drums_muted = if n.channel == CH_DRUMS {
                sf.drums_muted_only()
            } else {
                sf.percus_muted()
            };
            if drums_muted {
                return sf.shot && n.pitch == crash_pitch;
            }
            return true;
        }
        // NO SKANK : coupe aussi le canal ACCENT (2&4 + appuis) sur la
        // mesure — la pompe du lead est, elle, coupée dès la génération
        // (`notes_lead`, pour préserver un éventuel RIFF sur le canal lead).
        if n.channel == CH_ACC && sf.no_skank {
            return false;
        }
        // NO BASS : coupe la basse sur la mesure.
        if n.channel == CH_BASS && sf.no_bass {
            return false;
        }
        match n.channel {
            CH_LEAD | CH_PIANO => !sf.lead_muted(),
            CH_BASS => !sf.bass_muted(),
            CH_STR => !sf.nappes_muted(),
            CH_ACC => !sf.accent_muted(),
            _ => !sf.lead_muted(),
        }
    });
}
}

/// PICKUP de BREAK — relance DIATONIQUE posée APRÈS le filtre final (le BREAK
/// coupe les mélodiques, l'approche vient ensuite) : sur le dernier demi-temps
/// de chaque mesure de BREAK, vers la note la plus grave de l'accord qui SUIT.
/// Tonalité de la mesure via l'assistant d'harmonie ou la détection par
/// section ; sans tonalité -> BREAK muet (comportement historique).
///
/// Extraite de `generate_notes` (refacto 24/09/2026) — logique identique.
fn pickup_break(
    out: &mut Vec<CustomNote>,
    cfg: &RenderCfg,
    notes_arrays: &[Vec<u8>],
    beats: &[f64],
    keymap: &KeyMap,
    beats_per_bar: u32,
) {
// ── PICKUP de BREAK (tonalité connue) — ajouté APRÈS le filtre final : le
// BREAK coupe les mélodiques, l'approche doit donc être posée ensuite.
// Une approche DIATONIQUE sur le dernier demi-temps de chaque mesure de
// BREAK, menant à la note la plus grave de l'accord qui SUIT (figure de
// relance). Demande Eric 15/09/2026 : la tonalité de l'assistant d'harmonie
// sert au générateur de breaks. Sans tonalité → BREAK muet (historique).
if !cfg.structure.is_empty() {
    let lead_muted = cfg.tracks.iter().find(|t| t.channel == CH_LEAD).map_or(true, |t| t.mute);
    let lead_vol_v = cfg.tracks.iter().find(|t| t.channel == CH_LEAD).map(|t| t.volume).unwrap_or(70);
    if !lead_muted {
        let bpb = beats_per_bar as f64;
        // Début (en beats) de chaque accord + fin du morceau.
        let mut starts: Vec<f64> = Vec::with_capacity(beats.len());
        let mut acc = 0.0;
        for b in beats {
            starts.push(acc);
            acc += *b;
        }
        let total = acc;
        let nb_mes = (total / bpb).ceil() as u32;
        for m in 0..nb_mes {
            // Tonalité DE CETTE MESURE (assistant d'harmonie OU détection
            // par section) : la relance s'adapte aux modulations. Aucune
            // tonalité déductible → BREAK muet (comportement historique).
            let Some(t) = keymap.at(m) else { continue };
            if !cfg.struct_flags(m, bpb).brk {
                continue;
            }
            let m_start = m as f64 * bpb;
            let m_end = (m_start + bpb).min(total);
            // Accord qui SUIT la mesure (celui vers lequel on relance).
            let next_chord = starts
                .iter()
                .position(|&s| s >= m_end - 1e-9)
                .and_then(|i| notes_arrays.get(i))
                .and_then(|n| n.iter().copied().min())
                .or_else(|| notes_arrays.last().and_then(|n| n.iter().copied().min()));
            if let Some(target) = next_chord {
                let mode = keymap
                    .effective_mode(m, cfg, bpb)
                    .unwrap_or(Mode::Ionian);
                if let Some(p) = mode_step_below(t.tonic, mode, target) {
                    let start = m_end - 0.5;
                    if start + 1e-9 >= m_start {
                        out.push(CustomNote::note(CH_LEAD, start, p, 0.5, sc(lead_vol_v, 127)));
                    }
                }
            }
        }
    }
}
}

pub fn generate_notes(
    notes_arrays: &[Vec<u8>],
    beats: &[f64],
    cfg: &RenderCfg,
) -> Vec<CustomNote> {
    let tpb = TICKS_PER_BEAT as f64;
    // Résoudre la signature rythmique → temps par mesure
    let sig_parts: Vec<&str> = cfg.sig.split('/').collect();
    let beats_per_bar = sig_parts.first()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(4);  // Défaut 4/4

    // ── NORMALISATION DES DURÉES (correctif 27/09/2026) ──────────────
    // Les générateurs « par mesure » (batterie, percussions, accent) ne
    // produisaient qu'UNE mesure pour un accord PLUS LONG qu'une mesure
    // (ex. « 8:Cm7 » = 2 mesures) : la batterie s'arrêtait après la 1re
    // mesure alors que le lead couvrait toute la durée. On découpe donc
    // chaque accord en unités d'au plus UNE mesure. Sans effet pour les
    // accords ≤ 1 mesure — c'est-à-dire tous les morceaux actuels, la
    // notation « xN » étant déjà éclatée en entrées séparées par le parseur
    // (frontend), ce que le serveur regroupe ensuite en « run ».
    let bpb_f = beats_per_bar as f64;
    let mut na: Vec<Vec<u8>> = Vec::with_capacity(notes_arrays.len());
    let mut bt: Vec<f64> = Vec::with_capacity(beats.len());
    for (i, n) in notes_arrays.iter().enumerate() {
        let bc = beats.get(i).copied().unwrap_or(4.0);
        if bc > bpb_f + 1e-9 {
            let mut rem = bc;
            while rem > 1e-9 {
                let part = rem.min(bpb_f);
                na.push(n.clone());
                bt.push(part);
                rem -= part;
            }
        } else {
            na.push(n.clone());
            bt.push(bc);
        }
    }
    let notes_arrays: &[Vec<u8>] = &na;
    let beats: &[f64] = &bt;

    // ── Extraire les configs par canal ─────────────────────────────
    let lead_cfg = cfg.tracks.iter().find(|t| t.channel == CH_LEAD);
    let bass_cfg = cfg.tracks.iter().find(|t| t.channel == CH_BASS);
    let str_cfg = cfg.tracks.iter().find(|t| t.channel == CH_STR);
    let drums_cfg = cfg.tracks.iter().find(|t| t.channel == CH_DRUMS);
    let acc_cfg = cfg.tracks.iter().find(|t| t.channel == CH_ACC);
    // Piste PERCUS : toute piste percussion (drums) sur un canal ≠ 9 (ex.
    // « Percus » canal 1 de coolre.json) — générée automatiquement comme la
    // drums reggae (cycle de 8 mesures, ternaire/binaire).
    let percus_cfg = cfg.tracks.iter().find(|t| t.drums && t.channel != CH_DRUMS);
    // Piste PIANO (canal 5) : sert au GIMIC (`** GIMIC`). Absente = muette.
    let pian_cfg = cfg.tracks.iter().find(|t| t.channel == CH_PIANO);

    // Canal ABSENT de la config = piste supprimée côté utilisateur → MUET.
    // (map_or(true) : absence = muet. L'ancien map_or(false) laissait jouer
    // la piste par défaut — inoffensif tant que le frontend envoyait toujours
    // les 5 canaux, mais faux avec des pistes dynamiques.)
    let lead_mute = lead_cfg.map_or(true, |t| t.mute);
    let bass_mute = bass_cfg.map_or(true, |t| t.mute);
    let str_mute = str_cfg.map_or(true, |t| t.mute);
    let drums_mute = drums_cfg.map_or(true, |t| t.mute);
    let acc_mute = acc_cfg.map_or(true, |t| t.mute);
    let percus_mute = percus_cfg.map_or(true, |t| t.mute);
    let pian_mute = pian_cfg.map_or(true, |t| t.mute);

    let lead_vol = lead_cfg.map_or(80, |t| t.volume);
    let pian_vol = pian_cfg.map_or(80, |t| t.volume);
    let bass_vol = bass_cfg.map_or(90, |t| t.volume);
    let str_vol = str_cfg.map_or(60, |t| t.volume);
    let drums_vol = drums_cfg.map_or(100, |t| t.volume);
    let acc_vol = acc_cfg.map_or(70, |t| t.volume);
    let percus_vol = percus_cfg.map_or(80, |t| t.volume);
    let percus_ch = percus_cfg.map_or(CH_DRUMS, |t| t.channel);

    let mut out: Vec<CustomNote> = Vec::new();
    let mut abs_beats = 0.0f64;   // Position absolue en beats
    // Seed des choix musicaux : aléatoire par défaut (variété entre les
    // rendus), fixable via `cfg.seed` pour un rendu déterministe (tests,
    // cohérence PianoRoll/audio côté frontend).
    let seed_orig: u64 = cfg.seed.unwrap_or_else(random_seed);
    let mut seed: u64 = seed_orig;
    // GÉNÉRATEUR-HÔTE : seed STABLE dérivé du seed d'origine, JAMAIS muté
    // par les instruments (la walking incrémente `seed`) → tous les
    // générateurs (piano, drums, bientôt basse) voient les MÊMES événements
    // de phrase/fill/breath, en render comme en live (même fonction pure).
    let host_seed = mix64(seed_orig);
    // GROOVE rythmique : "ternaire" (défaut, triolets de croches — la
    // décomposition reggae/jazz de référence) ou "binaire" (croches —
    // reggae skank, jazz rapide). La subdivision change la pompe lead, les
    // drums et la basse reggae (l'Accent 2&4 ne change pas).
    let binaire = cfg.groove == "binaire";
    // REGGAE — longueur FIXE des accords plaqués Lead & Accent (demande
    // Eric 10/09, confirmée par les grilles de référence TheyWill_175 et
    // MyBeautyFull_123) : 1/16 de temps en BINAIRE (0,0625 — le skank
    // staccato de TheyWill_175) et 1/12 de temps en TERNAIRE (0,0833 — la
    // pompe de MyBeautyFull_123). Plus d'accords « trop longs » (appuis
    // tenus, coup sec 1/8…) : toutes ces notes prennent cette longueur.
    // Position absolue du DERNIER plaqué de piano (règle : espacement min).
    let mut last_piano_abs: Option<f64> = None;
    // DERNIER voicing des nappes TENUES (balise `<NAPPES>`) — conduit par
    // proximité au suivant (renversements choisis, conduite de voix).
    let mut last_pad_voicing: Option<Vec<u8>> = None;
    // APPIUS d'arrangement (pistes Lead/Accent) : un accord plaqué TENU
    // 1 temps. Règle (Eric) : les appuis Lead et Accent ne doivent JAMAIS
    // être simultanés ni trop proches — un seul kind par mesure (hash), et
    // ≥ 2 mesures entre deux appuis émis. Mémoire de la dernière mesure
    // où un appui a été émis.
    let mut last_appui: Option<u32> = None;
    // CARTE DES TONALITÉS (une ou plusieurs : le morceau peut moduler) —
    // SOURCE UNIQUE consultée par tous les générateurs MÉLODIQUES : walking
    // bass + basse reggae (approches diatoniques), RIFF du lead, relance de
    // BREAK. Détection par SECTION (balises) avec la tonalité globale en
    // repli (assistant d'harmonie, sinon détection interne).
    let keymap = KeyMap::build(notes_arrays, beats, cfg, beats_per_bar as f64);
    // Débuts ABSOLUS (en temps) de chaque accord — sert au RIFF (phrases de 1,
    // 2 ou 4 mesures : alignement sur les temps 1) et aux approches.
    let chord_starts: Vec<f64> = {
        let mut v = Vec::with_capacity(beats.len());
        let mut acc = 0.0;
        for b in beats {
            v.push(acc);
            acc += *b;
        }
        v
    };
    // Première entrée NON couverte par une phrase de RIFF déjà émise (une
    // phrase de N mesures ne s'écrit qu'UNE fois, à son premier pas).
    let mut riff_free: usize = 0;

    for (ci, notes) in notes_arrays.iter().enumerate() {
        // Nombre de temps que dure cet accord (4.0 = mesure complète)
        let bc = if ci < beats.len() { beats[ci] } else { 4.0 };
        let nq = bc as u32;       // Temps entiers dans cet accord (floor)
        // Accords plus courts qu'1 temps (notation 6:, 8:, 12:…) : au moins
        // un slot d'attaque pour que lead et drums ne soient pas muets.
        let slots = if bc > 0.0 && nq == 0 { 1 } else { nq };
        let short_chord = bc < 1.0;  // durées < 1 temps : traitement spécifique

        // ── Plan d'arrangement de la mesure courante (déterministe) ──
        // Les appuis Lead/Accent (accords plaqués TENUS 1 temps) sont tirés
        // par MESURE via un hash stable : un SEUL kind possible par mesure
        // (jamais Lead ET Accent simultanés — règle Eric) et l'espacement
        // est contrôlé par `last_appui` (≥ 2 mesures entre deux appuis).
        let mes_cour = (abs_beats / beats_per_bar as f64).floor() as u32;
        // ── Structure du morceau (balises + annotations `**`) : fill de
        // transition en fin de section / annotation FILL, crash d'attaque de
        // section, break (les instruments se taisent, la batterie reste). —
        let sf = cfg.struct_flags(mes_cour, beats_per_bar as f64);
        // ── STYLES LOCAUX (`<REGGAE>`, `<JAZZ DRUMS>`, `<SALSA BASSE>`…) ──
        // Le style par défaut est le pattern GLOBAL. Un tag de style local
        // remplace le pattern pour l'instrument visé (ou tous).
        let style_all = sf.style;
        let drums_pat = sf.style_drums.or(style_all)
            .map(StyleKind::key).unwrap_or(cfg.pattern.as_str());
        let bass_pat = sf.style_bass.or(style_all)
            .map(StyleKind::key).unwrap_or(cfg.pattern.as_str());
        let lead_pat = style_all.map(StyleKind::key).unwrap_or(cfg.pattern.as_str());
        let nappes_pat = lead_pat;
        let accent_pat = lead_pat;
        let percus_pat = lead_pat;
        // GROOVE par instrument : un tag de style peut imposer T (ternaire)
        // ou B (binaire, défaut). Le groove global reste le repli.
        let drums_binaire = sf.style_drums_ternaire.or(sf.style_ternaire)
            .map(|t| !t).unwrap_or(binaire);
        let bass_binaire = sf.style_bass_ternaire.or(sf.style_ternaire)
            .map(|t| !t).unwrap_or(binaire);
        let lead_binaire = sf.style_ternaire.map(|t| !t).unwrap_or(binaire);
        let percus_binaire = lead_binaire;
        let accent_binaire = lead_binaire;
        let sub_for = |b: bool| if b { 2.0 } else { 3.0 };
        let sub_u8_for = |b: bool| if b { 2 } else { 3 };
        let chop_for = |b: bool| if b { 1.0 / 16.0 } else { 1.0 / 12.0 };
        let sub_drums = sub_for(drums_binaire);
        let sub_percus = sub_for(percus_binaire);
        let sub_bass = sub_for(bass_binaire);
        let sub_bass_u8 = sub_u8_for(bass_binaire);
        let lead_chop = chop_for(lead_binaire);
        let accent_chop = chop_for(accent_binaire);

        let appui_hash = mix64(host_seed ^ (mes_cour as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let appui_kind: Option<bool> = if appui_hash % 100 < 18 {
            Some(((appui_hash >> 8) & 1) == 1) // true = Lead, false = Accent
        } else {
            None
        };
        let appui_lead = appui_kind == Some(true);
        let appui_acc = appui_kind == Some(false);
        let gap_ok = last_appui.map_or(true, |m| mes_cour >= m + 2);
        // Événement Accent « sur le temps » : un accord posé sur le temps 1
        // (attaque de mesure) — au plus 1 mesure sur 8 (cycle de phrase,
        // règle Eric). La position DANS le cycle est tirée par le hash de la
        // PHRASE (stable : la même mesure de chaque cycle de 8).
        let cycle = mes_cour / 8;
        let cible = (mix64(host_seed ^ (cycle as u64).wrapping_mul(0x85EB_CA6B_2C4B_6A2F)) >> 16) % 8;
        let acc_sur_temps = (mes_cour % 8) as u64 == cible;

        // Accord vide (silence) → skip sans générer de notes
        if notes.is_empty() {
            abs_beats += bc;
            continue;
        }

        // La première note = fondamentale (basse)
        let bass_note = notes[0];
        // Les notes suivantes = chord tones (lead, nappes, accent)
        let chord: &[u8] = if notes.len() > 1 { &notes[1..] } else { &[] };

        // VOICING des instruments d'HARMONIE (option « extensions 9e/6e ») :
        // l'accord seul (approche STANDARD, défaut) ou l'accord enrichi de son
        // extension DIATONIQUE — 9e puis 6e de la gamme en vigueur à CETTE
        // mesure (modulations comprises). La mélodie, la basse, la pompe et
        // les drums ne sont jamais concernés.
        let harm_voicing: Vec<u8> = harmony_voicing_mode(
            chord, bass_note, keymap.at(mes_cour), cfg.diatonic_ext,
            keymap.effective_mode(mes_cour, cfg, beats_per_bar as f64),
        );
        // NAPPES (balise `<NAPPES>`) : le voicing suit une CONDUITE DE VOIX
        // (renversements choisis par proximité au voicing précédent) pour un
        // enchaînement tenu et lié. Hors balise : voicing d'harmonie habituel.
        let nappes_voicing: Vec<u8> = if sf.nappes {
            let v = pad_voicing(&harm_voicing, last_pad_voicing.as_deref());
            last_pad_voicing = Some(v.clone());
            v
        } else {
            harm_voicing.clone()
        };
        // VOIX DU LEAD (pompe/plaqué par style) : c'est aussi un ACCORD
        // PLAQUÉ → même voicing REGROUPÉ, sauf le skank REGGAE qui garde son
        // registre grave historique (transposé −12 pour descendre près de la
        // basse, R.json — référence validée).
        let voicing: Vec<u8> = voicing_regroupe(chord);
        let lead_voicing: &[u8] = if lead_pat == "reggae" { chord } else { &voicing };

        // ── Lead — pompe du style + appui Lead. Voir `notes_lead`.
        out.extend(notes_lead(
            cfg, lead_pat, &sf, lead_mute, lead_vol, &lead_voicing, bass_note, &harm_voicing,
            short_chord, lead_chop, bc, abs_beats, nq, beats_per_bar as f64,
            lead_binaire, appui_hash, appui_lead, gap_ok, mes_cour, &mut last_appui,
        ));


        // ── RIFF (`<RIFF>` / `** RIFF`) — phrase de lead. Voir `notes_riff`.
        out.extend(notes_riff(
            cfg, &sf, notes_arrays, beats, &keymap, &chord_starts, &chord, ci,
            mes_cour, abs_beats, short_chord, lead_mute, lead_vol, host_seed,
            binaire, beats_per_bar as f64, &mut riff_free,
        ));


        // ── PICKUP de BREAK (tonalité connue) — le BREAK se tait, puis une
        // APPROCHE DIATONIQUE relance sur la fin de la mesure (demi-temps
        // final) vers la note la plus grave de l'accord SUIVANT. Demande Eric
        // 15/09/2026 : la tonalité de l'assistant d'harmonie sert au
        // générateur de breaks. Sans tonalité → aucun ajout (comportement
        // historique du BREAK, qui reste muet).
        // ── GIMIC (annotation `** GIMIC`) — figure de piano adaptée à
        //    l'accord. Voir `notes_gimic`.
        out.extend(notes_gimic(
            cfg, &sf, pian_mute, pian_vol, host_seed, mes_cour, bass_note,
            &chord, bc, beats_per_bar as f64, binaire, abs_beats,
        ));
        // ── STAB (annotation `** STAB`) — accord court et accentué. Voir
        //    `notes_stab`.
        out.extend(notes_stab(&sf, acc_mute, acc_vol, &harm_voicing, &chord, abs_beats));
        // Run d'accords IDENTIQUES consécutifs (multiplication « 1:Fm7x8 ») :
        // partagé entre la walking bass et la basse reggae — la ligne est
        // générée sur la LONGUEUR TOTALE du run (fondamentale ancrée à la 1re
        // mesure seulement).
        let mut run = 1;
        while ci + run < notes_arrays.len() && notes_arrays[ci + run] == *notes {
            run += 1;
        }
        let is_run_start = ci == 0 || notes_arrays[ci] != notes_arrays[ci - 1];

        // WALKING BASS activé pour ce RUN : le walking GLOBAL, ou une
        // annotation `** WB` / plage `<WB>…</WB>` sur N'IMPORTE LAQUELLE de
        // ses mesures (l'annotation est LOCALE, mais un run d'accords
        // identiques est généré d'un bloc au 1er accord).
        // WALKING BASS — LOCALISÉ PAR MESURE (correctif 18/10/2026) :
        // la ligne ne doit PAS déborder d'une plage `<WB>…</WB>` sur les
        // accords du run qui sont HORS de la plage. On calcule, mesure par
        // mesure du run, où le walking est actif, puis on ne génère la
        // ligne que sur des SEGMENTS contigus.
        let bpb_w = beats_per_bar as f64;
        let walk_at = |m: u32| {
            let f = cfg.struct_flags(m, bpb_w);
            // <JAZZ> et <JAZZ BASSE> IMPLIQUENT le walking bass (Eric
            // 20/10/2026) : plus besoin d'ajouter <WB> dans la plage.
            // ⚠️ Une mesure où la BASSE EST MUETTE (DRUMS ONLY, SHOT…)
            // n'ouvre PAS de segment : sinon la ligne du run serait
            // générée puis jetée, et les mesures suivantes resteraient
            // sans basse (régression 20/10/2026).
            (cfg.walking || f.wb
                || f.style == Some(StyleKind::Jazz)
                || f.style_bass == Some(StyleKind::Jazz))
                && !f.bass_muted()
        };
        let mut mes_run: Vec<u32> = Vec::with_capacity(run);
        let mut acc_w = abs_beats;
        for k in 0..run {
            mes_run.push((acc_w / bpb_w).floor() as u32);
            acc_w += beats.get(ci + k).copied().unwrap_or(4.0);
        }
        let walk_flags: Vec<bool> = mes_run.iter().map(|&m| walk_at(m)).collect();
        let walk_here = walk_flags.first().copied().unwrap_or(false);
        let prev_walking = if ci > 0 {
            let prev_m = ((abs_beats - beats.get(ci - 1).copied().unwrap_or(4.0)) / bpb_w)
                .floor() as u32;
            walk_at(prev_m)
        } else {
            false
        };
        let walk_start = walk_here && (is_run_start || !prev_walking);
        let walk_len = if walk_start {
            walk_flags.iter().take_while(|&&b| b).count()
        } else {
            0
        };
        let walk_covered = walk_here && !walk_start;
        // Le RUN a-t-il COMMENCÉ en walking ? (indice de début de run)
        let mut rs = ci;
        while rs > 0 && notes_arrays[rs - 1] == *notes {
            rs -= 1;
        }
        let run_start_walked = {
            let before: f64 = (rs..ci)
                .map(|k| beats.get(k).copied().unwrap_or(4.0))
                .sum();
            let m = ((abs_beats - before) / bpb_w).floor() as u32;
            walk_at(m)
        };

        // ── Basse — walking bass (par segment), basse reggae ou note tenue.
        out.extend(notes_basse(
            cfg, bass_pat, notes_arrays, beats, &keymap, notes, ci, run, is_run_start,
            &chord, short_chord, walk_start, walk_covered, walk_len,
            run_start_walked, bass_mute || sf.bass_muted(), bass_vol, bass_note,
            host_seed, bass_binaire, sub_bass, sub_bass_u8, beats_per_bar as f64, abs_beats,
            bc, tpb, &mut seed,
        ));
        // ── Nappes (canal 3) — comping piano ou accord tenu. Voir
        //    `notes_nappes`.
        out.extend(notes_nappes(
            cfg, nappes_pat, &sf, str_mute && !sf.nappes, str_vol,
            str_cfg.map_or(false, |t| t.program == 0),
            &nappes_voicing, seed, host_seed, ci, notes, notes_arrays,
            bc, abs_beats, beats_per_bar as f64, &mut last_piano_abs,
        ));
        // ── Drums JAZZ / REGGAE + STRUCTURE — pattern du style par seed
        //    (jazz/reggae) + fill / crash / build / break. Voir `notes_drums`.
        out.extend(notes_drums(
            cfg, drums_pat, &sf, drums_mute, drums_vol, seed, host_seed, drums_binaire,
            sub_drums, beats_per_bar as f64, abs_beats, bc, mes_cour,
        ));

        // ── PERCUS — piste percussion (drums sur un canal ≠ 9, ex.
        // « Percus » canal 1 de coolre.json) : générée par seed, mesure par
        // mesure, comme la drums reggae — cycle de 8 mesures en ternaire ou
        // binaire (bongos, congas, cabasa, cowbell, vibraslap, agogo — le
        // pattern de référence créé par Eric dans coolre.json), allégée
        // pendant les FILLS/BREATH, humanisée par le jitter. Les notes
        // gardent le canal de la piste (PianoRoll) ; le SMF les redirige
        // vers le canal drums natif 9 (le kit sonne).
        out.extend(notes_percus(
            cfg, percus_pat, &sf, percus_mute, percus_ch, percus_vol, seed, host_seed,
            percus_binaire, sub_percus, beats_per_bar as f64, abs_beats, bc,
        ));

        // ── Drums + Accent : coups par temps (pattern du style + accent 2&4).
        out.extend(notes_par_temps(
            cfg, drums_pat, accent_pat, &sf, slots, abs_beats, beats_per_bar, drums_binaire, short_chord,
            drums_mute, drums_vol, acc_mute, acc_vol, &harm_voicing, seed,
            accent_chop, bc, acc_sur_temps, appui_acc, gap_ok,
            mes_cour, &mut last_appui,
        ));


        // Position absolue pour le prochain accord
        abs_beats += bc;
    }

    // ── PROFILS DE SECTION (Intro/Couplet/Refrain…) — allègement des
    // parties optionnelles avant les filtres de break.
    appliquer_sections(&mut out, cfg, beats_per_bar as f64, seed_orig);
    // Transposition locale puis dynamique globale, avant les filtres de break.
    appliquer_transpositions(&mut out, cfg, beats_per_bar as f64);
    appliquer_dynamique(&mut out, cfg, beats_per_bar as f64);

    // ── BREAKs de structure — FILTRE FINAL (voir `filtrer_breaks`).
    filtrer_breaks(&mut out, cfg, beats_per_bar);


    // ── PICKUP de BREAK — relance après le filtre (voir `pickup_break`).
    pickup_break(&mut out, cfg, notes_arrays, beats, &keymap, beats_per_bar);

    // ── MODE PROFIL (phase 3) — pistes MÉLODIQUES (basse, lead, nappes,
    //    accent, piano) couvertes par un profil appris ACTIF : régénérées
    //    depuis les DEGRÉS appris (fondamentale de l'accord + degré) — le
    //    moteur « suit le corpus » aussi pour les hauteurs. Sans profil, ou
    //    pour un style non appris, `None` → aucune modification.
    if let Some(mel) = crate::learn::melodic_profile_notes(
        &cfg.pattern, &cfg.groove, notes_arrays, beats, beats_per_bar as f64, &cfg.structure, seed_orig, host_seed,
    ) {
        // INFLUENCE ADDITIVE : les notes apprises sont AJOUTÉES (on ne retire
        // JAMAIS une note du moteur). Uniquement sur les pistes ACTIVES et non
        // muettes, et sans doublon (même canal, même début ≈, même hauteur).
        for m in &mel {
            let active_track = cfg.tracks.iter().any(|t| t.channel == m.channel && !t.mute);
            if !active_track {
                continue;
            }
            let dup = out.iter().any(|n| {
                n.channel == m.channel
                    && n.pitch == m.pitch
                    && (n.start_time - m.start).abs() < 0.01
            });
            if !dup {
                out.push(CustomNote::note(m.channel, m.start, m.pitch, m.dur, m.vel));
            }
        }
    }

    // TRANSPOSITION GLOBALE des pistes (hors percussion) : appliquée à la
    // TOUTE DERNIÈRE étape de la génération → elle couvre TOUS les chemins
    // de notes (affichage `/render-notes`, rendu WAV, lecture MIDI, exports,
    // pré-écoutes). Les notes CUSTOM (Piano Roll) reçues du frontend sont, à
    // l'inverse, DÉJÀ transposées : elles ne passent jamais par ici (voir
    // `build_all_notes` : les canaux custom ne sont pas régénérés).
    apply_transpose(&mut out, &cfg.tracks);
    out
}

// ─── Render WAV ──────────────────────────────────────────────────────

/// Normalise un WAV au pic cible (-6 dBFS) puis applique le master volume.
///
/// MÊME règle que `render_wav_mixed` et `render-tracks` (normalisation au
/// pic 0,5 puis master/127) : le niveau d'un rendu ne dépend plus du chemin
/// emprunté (FX on/off) ni du nombre de pistes. Avant : gain fixe ×3 — les
/// rendus simple et par piste ne sonnaient pas au même niveau.
pub fn apply_gain(wav: &[u8], master_vol: u8) -> Vec<u8> {
    use hound::WavReader;
    let Ok(mut reader) = WavReader::new(std::io::Cursor::new(wav)) else {
        return wav.to_vec();
    };
    let spec = reader.spec();
    let samples: Vec<i16> = reader.samples::<i16>().filter_map(|s| s.ok()).collect();
    if samples.is_empty() { return wav.to_vec(); }

    // Pic du mix → normalisation à 0,5 (-6 dBFS), puis gain du master.
    let mut pic = 0f32;
    for &s in &samples {
        pic = pic.max((s as f32).abs() / 32768.0);
    }
    let norm = if pic > 1e-6 { 0.5 / pic } else { 1.0 };
    let gain = norm * (master_vol as f32 / 127.0);

    let mut out = Vec::new();
    if let Ok(mut w) = hound::WavWriter::new(std::io::Cursor::new(&mut out), spec) {
        for &s in &samples {
            let v = (s as f32 * gain).round().clamp(-32768.0, 32767.0) as i16;
            let _ = w.write_sample(v);
        }
        let _ = w.finalize();
    }
    if out.is_empty() { wav.to_vec() } else { out }
}

/// Applique un fade-out linéaire sur la fin du WAV.
///
/// Le rendu est tronqué à la durée musicale exacte (nécessaire pour que
/// la boucle reste synchrone), mais les queues de notes/réverbération
/// dépassent → coupure nette (clic) à la boucle. Un fade-out court
/// (80 ms) rend la transition douce sans créer de silence perceptible.
pub(crate) fn fade_out_wav(wav: &[u8], fade_ms: u64) -> Vec<u8> {
    use hound::WavReader;
    let Ok(mut reader) = WavReader::new(std::io::Cursor::new(wav)) else {
        return wav.to_vec();
    };
    let spec = reader.spec();
    let samples: Vec<i16> = reader.samples::<i16>().filter_map(|s| s.ok()).collect();
    if samples.is_empty() { return wav.to_vec(); }

    let fade_samples = (fade_ms as usize) * spec.sample_rate as usize
        * spec.channels as usize / 1000; // ms → secondes !
    let fade_samples = fade_samples.min(samples.len());
    let start = samples.len() - fade_samples;

    let mut out = Vec::new();
    if let Ok(mut w) = hound::WavWriter::new(std::io::Cursor::new(&mut out), spec) {
        for (i, &s) in samples.iter().enumerate() {
            let v = if i >= start {
                let t = (i - start) as f64 / fade_samples as f64; // 0→1
                (s as f64 * (1.0 - t)).round() as i16
            } else {
                s
            };
            let _ = w.write_sample(v);
        }
        let _ = w.finalize();
    }
    if out.is_empty() { wav.to_vec() } else { out }
}

/// Tronque un WAV à la durée attendue (`expected_sec` secondes).
///
/// FluidSynth peut produire un WAV légèrement plus long que la durée
/// musicale à cause de la résonance de la SoundFont.  Cette fonction
/// coupe le surplus pour que le fichier corresponde exactement à la
/// durée calculée (total_beats * 60 / BPM).
/// Tronque/complète un WAV à la durée EXACTE demandée (silence en fin si la
/// durée dépasse le contenu rendu). Nécessaire pour que la boucle [L, R[ soit
/// COMPLÈTE : le buffer de lecture doit couvrir R, même si R tombe après la
/// dernière note (sinon la boucle se coupe 1 temps ou 1/2 temps avant la fin).
fn trim_to_duration(wav: &[u8], expected_sec: f64) -> Vec<u8> {
    use hound::WavReader;
    let Ok(mut reader) = WavReader::new(std::io::Cursor::new(wav)) else {
        return wav.to_vec();
    };
    let spec = reader.spec();
    let samples: Vec<i16> = reader.samples::<i16>().filter_map(|s| s.ok()).collect();
    if samples.is_empty() { return wav.to_vec(); }

    // Nombre d'échantillons attendus = durée × sample_rate × canaux
    let expected_samples = (expected_sec * spec.sample_rate as f64).round() as usize
        * spec.channels as usize;
    let end = expected_samples.min(samples.len());

    // Ré-écriture : contenu disponible (tronqué à `end`) puis SILENCE si la
    // durée demandée dépasse ce que le synthé a produit.
    let mut out = Vec::new();
    if let Ok(mut w) = hound::WavWriter::new(std::io::Cursor::new(&mut out), spec) {
        for &s in &samples[..end] { let _ = w.write_sample(s); }
        for _ in samples.len()..expected_samples { let _ = w.write_sample(0i16); }
        let _ = w.finalize();
    }
    if out.is_empty() { wav.to_vec() } else { out }
}

/// Lance FluidSynth en ligne de commande pour convertir un SMF en WAV
/// (sans gain master ni fade : traitement du mix fait par l'appelant).
///
/// # Pipeline
/// 1. Écrit le SMF dans un fichier temporaire UNIQUE (`chordj_render_<pid>_<n>.mid`)
/// 2. Appelle `fluidsynth -F <wav> -T wav -g 1.0 -n -i <soundfont> <mid>`
/// 3. Lit le WAV produit
/// 4. Nettoie les fichiers temporaires
/// 5. Tronque le WAV à la durée exacte
pub fn render_wav_raw(smf: &[u8], soundfont: &str, duration_sec: f64) -> Result<Vec<u8>, String> {
    // Noms UNIQUES par appel : deux rendus simultanés ne se marchent plus
    // dessus (avant : /tmp/chordj_render.mid|.wav partagés → « No such file »).
    let tag = next_render_tag();
    let mid_path = std::env::temp_dir().join(format!("{}.mid", tag));
    let wav_path = std::env::temp_dir().join(format!("{}.wav", tag));

    // Étape 1 : écrire le SMF temporaire
    std::fs::write(&mid_path, smf).map_err(|e| format!("Impossible d'écrire le MIDI temporaire : {}", e))?;

    // Étape 2 : lancer FluidSynth
    // Options :
    //   -F <wav> : fichier de sortie WAV
    //   -T wav   : format de sortie
    //   -g 0.5   : gain de rendu conservateur — garantit que le mix brut
    //              ne sature JAMAIS (normalisation au pic ensuite)
    //   -n       : ne pas charger les defaults
    //   -i       : mode interactif (permet de charger un seul fichier)
    let output = Command::new("fluidsynth")
        .arg("-F").arg(&wav_path)
        .arg("-T").arg("wav")
        .arg("-g").arg("0.5")
        .arg("-n").arg("-i")
        .arg(soundfont)
        .arg(&mid_path)
        .output()
        .map_err(|e| format!("Impossible d'exécuter fluidsynth : {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_file(&mid_path);
        return Err(format!("FluidSynth a échoué : {}", stderr));
    }

    // Conserver les logs stderr pour le diagnostic
    if let Ok(s) = String::from_utf8(output.stderr) {
        let _ = std::fs::write(std::env::temp_dir().join("chordj_render.log"), &s);
    }

    // Étape 3 : lire le WAV produit
    let wav = std::fs::read(&wav_path)
        .map_err(|e| format!("Impossible de lire le WAV rendu : {}", e))?;

    // Étape 4 : nettoyage
    let _ = std::fs::remove_file(&mid_path);
    let _ = std::fs::remove_file(&wav_path);

    // Étape 5 : tronquer à la durée exacte (le gain/fade sont appliqués
    // par l'appelant : rendu unique → render_wav ; rendu par piste →
    // render_wav_mixed après le mixage).
    Ok(trim_to_duration(&wav, duration_sec))
}

/// Rendu simple (chemin historique) : SMF unique multi-canaux → WAV,
/// puis gain master (×3 normalisé) et micro fade-out.
pub fn render_wav(smf: &[u8], soundfont: &str, duration_sec: f64, master_vol: u8) -> Result<Vec<u8>, String> {
    let raw = render_wav_raw(smf, soundfont, duration_sec)?;
    let normalized = apply_gain(&raw, master_vol);
    Ok(fade_out_wav(&normalized, 30))
}

/// Résultat d'un rendu de piste individuelle (bounce multitrack).
pub struct RenderedTrack {
    pub channel: u8,
    pub wav: Vec<u8>,
}

/// Retire le début d'un WAV (offset en secondes) — utilisé par le repli
/// mixé de navig-play pour démarrer la lecture à la position demandée
/// (le clic reste mélangé, les accents de mesure restent à leur place).
pub fn slice_wav_from(wav: &[u8], start_sec: f64) -> Vec<u8> {
    if start_sec <= 0.0 {
        return wav.to_vec();
    }
    use hound::WavReader;
    let Ok(mut reader) = WavReader::new(std::io::Cursor::new(wav)) else {
        return wav.to_vec();
    };
    let spec = reader.spec();
    let samples: Vec<i16> = reader.samples::<i16>().filter_map(|s| s.ok()).collect();
    let ch = spec.channels.max(1) as usize;
    let start = ((start_sec * spec.sample_rate as f64).round() as usize) * ch;
    if start >= samples.len() {
        return wav.to_vec(); // garde-fou : offset au-delà de la durée
    }
    let mut out = Vec::new();
    if let Ok(mut w) = hound::WavWriter::new(std::io::Cursor::new(&mut out), spec) {
        for &s in &samples[start..] {
            let _ = w.write_sample(s);
        }
        let _ = w.finalize();
    }
    if out.is_empty() {
        wav.to_vec()
    } else {
        out
    }
}

/// Construit la liste des pistes à rendre : pistes actives (non mutées) +
/// piste drums par défaut si des notes canal 9 existent sans piste native
/// (piste drums sur canal ≠ 9 supprimée → les notes redirigées vers le 9
/// seraient perdues sinon, alors qu'elles jouent dans le rendu simple SMF
/// et en MIDI).
fn render_tracks_list(cfg: &RenderCfg, all_notes: &[CustomNote]) -> Vec<TrackCfg> {
    let mut tracks: Vec<TrackCfg> = cfg.tracks.iter().filter(|t| !t.mute).cloned().collect();
    let has_ch9 = tracks.iter().any(|t| t.channel == CH_DRUMS);
    if !has_ch9 && all_notes.iter().any(|n| n.channel == CH_DRUMS) {
        tracks.push(TrackCfg::melodic(CH_DRUMS, 1, 127));
    }
    tracks
}

/// Rendu « par piste » SANS mixage (bounce multitrack pour le mode PostProd).
///
/// Chaque piste active est rendue séparément (SMF mono-piste → FluidSynth →
/// WAV), passe dans sa chaîne d'effets (dsp::apply_fx : overdrive → delay →
/// chorus → reverb), puis retournée telle quelle : les niveaux relatifs entre
/// pistes sont préservés (le gain master et la normalisation au pic sont
/// appliqués par l'appelant — mix pour `/render-wav`, frontend pour PostProd).
///
/// Les notes (`all_notes`) doivent être DÉJÀ scalées par volume de piste
/// (fait en amont : generate_notes pour le classique, scaling custom).
pub fn render_tracks_individual(
    all_notes: &[CustomNote],
    cfg: &RenderCfg,
    soundfont: &str,
    duration_sec: f64,
) -> Result<Vec<RenderedTrack>, String> {
    render_tracks_individual_with(
        all_notes, cfg, soundfont, duration_sec,
        &std::collections::HashMap::new(), 0.0, f64::INFINITY, 0.0,
    )
}

/// Variante du bounce multitrack :
///  - `automation` : courbes pitch/volume par canal (appliquées dans le SMF
///    de la piste : CC11 volume + pitch-bend) ;
///  - `[from_beat, to_beat[` : seules les notes qui INTERSECTENT la section
///    sont prises en compte — une piste sans note dans la section est omise ;
///  - `slice_from_sec` : début de la section en secondes — chaque WAV rendu
///    (0 → to_beat) est coupé à partir de `slice_from_sec`.
pub fn render_tracks_individual_with(
    all_notes: &[CustomNote],
    cfg: &RenderCfg,
    soundfont: &str,
    duration_sec: f64,
    automation: &std::collections::HashMap<String, crate::types::TrackAutomation>,
    from_beat: f64,
    to_beat: f64,
    slice_from_sec: f64,
) -> Result<Vec<RenderedTrack>, String> {
    // Delay musical : une croche (0.5 beat) → 30000/tempo ms
    let delay_ms = (30_000.0 / cfg.tempo.max(20.0)).max(1.0).round() as u32;
    let tempo = cfg.tempo.max(20.0);

    let mut out: Vec<RenderedTrack> = Vec::new();
    let tracks = render_tracks_list(cfg, all_notes);
    for t in &tracks {
        let notes: Vec<CustomNote> = all_notes
            .iter()
            .filter(|n| n.channel == t.channel)
            // [from_beat, to_beat[ — piste vide dans la section → omise
            .filter(|n| n.start_time + n.duration > from_beat + 1e-6 && n.start_time < to_beat - 1e-6)
            .cloned()
            .collect();
        if notes.is_empty() {
            continue;
        }
        let out_ch = if t.drums && t.channel != CH_DRUMS { CH_DRUMS } else { t.channel };
        // Courbe de CETTE piste (clé canal ; piste drums redirigée → clé 9).
        let mut track_auto: std::collections::HashMap<String, crate::types::TrackAutomation> =
            std::collections::HashMap::new();
        let orig_key = t.channel.to_string();
        let eff_key = out_ch.to_string();
        if let Some(ta) = automation.get(&orig_key).or_else(|| automation.get(&eff_key)) {
            track_auto.insert(eff_key.clone(), ta.clone());
        }

        // SMF de la piste seule (program change + notes du canal + AUTOMATION
        // pitch/volume : pitch-bend + CC11, comme /render-wav).
        let smf = generate_smf_from_custom_with_automation(
            &notes, std::slice::from_ref(t), tempo, cfg.use432, &cfg.tempo_map, &track_auto,
        );
        // 🥁 Kit de batterie PERSO : TOUTE piste de percussion (canal 9 ET
        // pistes `drums: true`, ex. la piste Percus du canal 1) est MIXÉE
        // depuis les échantillons du kit (v1.1) au lieu d'être synthétisée
        // par FluidSynth. En cas d'échec (kit absent/vide/indécodable), on
        // retombe sur le rendu FluidSynth habituel.
        let is_drums = t.channel == CH_DRUMS || t.drums;
        // Kit de CETTE piste (multi-kit) sinon kit global (historique).
        let kit_for = cfg
            .kits
            .get(&t.channel)
            .map(|s| s.as_str())
            .or(cfg.kit.as_deref());
        let wav = match (kit_for, is_drums) {
            (Some(kit), true) => {
                let kn: Vec<crate::kits::KitNote> = notes
                    .iter()
                    .map(|n| crate::kits::KitNote {
                        start_time: n.start_time,
                        pitch: n.pitch,
                        velocity: n.velocity,
                    })
                    .collect();
                match crate::kits::render_kit_track(
                    std::path::Path::new(&crate::kits::kits_dir()),
                    kit,
                    &kn,
                    cfg.tempo as f64,
                    duration_sec,
                    44100,
                ) {
                    Ok(w) => {
                        // Kit sampler : pas de SMF → courbe VOLUME appliquée au WAV.
                        let mut w = w;
                        if let Some(ta) = track_auto.get(&eff_key) {
                            if let Some(cv) = ta.volume.as_ref() {
                                if cv.enabled && !cv.points.is_empty() {
                                    w = crate::dsp::apply_volume_curve(&w, cv, cfg.tempo, &cfg.tempo_map, 0.0);
                                }
                            }
                        }
                        w
                    }
                    Err(_) => render_wav_raw(&smf, soundfont, duration_sec)?,
                }
            }
            _ => render_wav_raw(&smf, soundfont, duration_sec)?,
        };

        // Chaîne d'effets de la piste (si réglée)
        let wav = if t.fx.is_off() { wav } else { crate::dsp::apply_fx(&wav, &t.fx, delay_ms) };
        // SECTION : ne garde que [slice_from_sec, fin[ (le rendu allait jusqu'à to_beat)
        let wav = if slice_from_sec > 0.0 { slice_wav_from(&wav, slice_from_sec) } else { wav };

        out.push(RenderedTrack { channel: t.channel, wav });
    }
    Ok(out)
}

/// Limiteur DOUX : transparent en dessous de 0,95, arrondit progressivement
/// au-delà (évite la saturation dure sans écraser le niveau).
fn soft_limit(x: f32) -> f32 {
    const T: f32 = 0.95;
    if x.abs() <= T {
        return x;
    }
    let s = x.signum();
    let e = (x.abs() - T) / (1.0 - T);
    s * (T + (1.0 - T) * (1.0 - (-e * 3.0).exp()))
}

/// Rendu « par piste » mixé : rend chaque piste séparément (voir
/// `render_tracks_individual`), additionne les WAVs, normalise au pic
/// (~0.5, -6 dBFS) pour un niveau stable quel que soit le nombre de pistes,
/// applique le master volume, et termine par un fade-out final.
pub fn render_wav_mixed(
    all_notes: &[CustomNote],
    cfg: &RenderCfg,
    soundfont: &str,
    duration_sec: f64,
    master_vol: u8,
) -> Result<Vec<u8>, String> {
    use hound::{WavReader, WavSpec, WavWriter, SampleFormat};

    let tracks = render_tracks_individual(all_notes, cfg, soundfont, duration_sec)?;
    if tracks.is_empty() {
        return Err("Aucune piste à rendre".into());
    }

    let mut mix_l: Option<Vec<f32>> = None;
    let mut mix_r: Option<Vec<f32>> = None;

    for rt in &tracks {
        // Décoder et additionner au mix
        let Ok(mut rd) = WavReader::new(std::io::Cursor::new(&rt.wav)) else { continue; };
        let ch = rd.spec().channels as usize;
        let s: Vec<i16> = rd.samples::<i16>().filter_map(|x| x.ok()).collect();
        let n = s.len() / ch.max(1);
        if n == 0 { continue; }
        if mix_l.is_none() {
            mix_l = Some(vec![0f32; n]);
            mix_r = Some(vec![0f32; n]);
        }
        if let (Some(ml), Some(mr)) = (mix_l.as_mut(), mix_r.as_mut()) {
            let m = ml.len().min(n);
            for i in 0..m {
                ml[i] += s[i * ch] as f32 / 32768.0;
                mr[i] += if ch > 1 { s[i * ch + 1] as f32 / 32768.0 } else { s[i * ch] as f32 / 32768.0 };
            }
        }
    }

    let (Some(ml), Some(mr)) = (mix_l, mix_r) else {
        return Err("Aucune piste à rendre".into());
    };

    // Normalisation au pic (~0.5, -6 dBFS) → niveau stable quel que soit
    // le nombre de pistes, puis gain du master volume.
    let mut pic = 0f32;
    for i in 0..ml.len() {
        pic = pic.max(ml[i].abs()).max(mr[i].abs());
    }
    // ⚠️ NORMALISATION AU PIC (0,5 = -6 dBFS) : INDISPENSABLE pour l'ÉQUILIBRE.
    // Le rendu « par piste » (FluidSynth par piste) est ~6× plus faible que le
    // rendu direct (SMF multi-canaux) : sans cette normalisation, dès qu'un kit
    // ou des FX forcent ce chemin, TOUTES les pistes deviennent quasi inaudibles.
    // La normalisation est un scalaire GLOBAL : elle ne change pas les rapports
    // entre pistes → les FADERS restent respectés (relativement).
    let norm = if pic > 1e-6 { 0.5 / pic } else { 1.0 };
    let gain = norm * (master_vol as f32) / 127.0;

    let spec = WavSpec {
        channels: 2, sample_rate: 44100,
        bits_per_sample: 16, sample_format: SampleFormat::Int,
    };
    let mut buf = Vec::new();
    if let Ok(mut w) = WavWriter::new(std::io::Cursor::new(&mut buf), spec) {
        for i in 0..ml.len() {
            let _ = w.write_sample((soft_limit(ml[i] * gain) * 32767.0) as i16);
            let _ = w.write_sample((soft_limit(mr[i] * gain) * 32767.0) as i16);
        }
        let _ = w.finalize();
    }
    if buf.is_empty() {
        return Err("Écriture du WAV impossible".into());
    }
    Ok(fade_out_wav(&buf, 30))
}

// ─── Piste de clic pour le rendu (mode Navig) ────────────────────────────

/// SMF de la piste de clic, rendu séparément puis mélangé au WAV principal →
/// synchronisation échantillon-parfaite par construction.
/// `sound` : 0 = métronome GM (percussion 33/34), 1 = Woodblock (115),
/// 2 = Agogo (114), 3 = Taiko (116). L'accent est sur le 1ᵉʳ temps de mesure.
pub fn generate_click_smf(tempo: f64, beats_per_bar: u64, total_beats: f64, accent: bool, sound: u8) -> Vec<u8> {
    let total = total_beats.ceil() as u64;
    let mut notes: Vec<CustomNote> = Vec::new();
    for b in 0..total {
        let acc = accent && b % beats_per_bar.max(1) == 0;
        let vel = if acc { 127 } else { 120 };
        // (canal, pitch, durée) selon le son choisi
        let (channel, pitch) = match sound {
            // Métronome GM : note 33 (clic) / 34 (cloche) sur le canal drums
            0 => (9u8, if acc { 34 } else { 33 }),
            // Sons mélodiques sur le canal 15 (program change ci-dessous)
            1 => (15u8, 72), // Woodblock
            2 => (15u8, 74), // Agogo
            _ => (15u8, 55), // Taiko
        };
        notes.push(CustomNote::note(channel, b as f64, pitch, 0.15, vel));
    }

    // Piste synthétique pour le program change des sons mélodiques
    let tracks: Vec<TrackCfg> = match sound {
        1 => vec![TrackCfg::melodic(15, 115, 127)],
        2 => vec![TrackCfg::melodic(15, 114, 127)],
        3 => vec![TrackCfg::melodic(15, 116, 127)],
        _ => vec![], // métronome GM : kit drums natif, pas de program change
    };
    generate_smf_from_custom(&notes, &tracks, tempo, false)
}

/// Mélange deux WAV 16-bit (même fréquence d'échantillonnage) :
/// `main + click * click_gain`. Le click mono est dupliqué sur tous les
/// canaux du main ; la sortie est tronquée à la plus courte des deux.
pub fn mix_wavs(main: &[u8], click: &[u8], click_gain: f32) -> Result<Vec<u8>, String> {
    let mut mr = hound::WavReader::new(std::io::Cursor::new(main)).map_err(|e| e.to_string())?;
    let mut cr = hound::WavReader::new(std::io::Cursor::new(click)).map_err(|e| e.to_string())?;
    let spec = mr.spec();
    let mch = spec.channels.max(1) as usize;
    let cch = cr.spec().channels.max(1) as usize;
    let ms: Vec<i16> = mr.samples::<i16>().collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    let cs: Vec<i16> = cr.samples::<i16>().collect::<Result<_, _>>().map_err(|e| e.to_string())?;

    let nframes = (ms.len() / mch).min(cs.len() / cch);
    let mut out: Vec<i16> = Vec::with_capacity(nframes * mch);
    for f in 0..nframes {
        for ch in 0..mch {
            let m = ms[f * mch + ch];
            let c = cs[f * cch + (ch % cch)] as f32 * click_gain;
            out.push((m as f32 + c).clamp(-32768.0, 32767.0) as i16);
        }
    }

    let wspec = hound::WavSpec {
        channels: spec.channels,
        sample_rate: spec.sample_rate,
        bits_per_sample: spec.bits_per_sample,
        sample_format: hound::SampleFormat::Int,
    };
    let mut buf: Vec<u8> = Vec::new();
    {
        let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut buf), wspec)
            .map_err(|e| e.to_string())?;
        for s in out {
            w.write_sample(s).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

// ─── Custom notes (PianoRoll) ──────────────────────────────────────────

/// Données d'une note personnalisée (provenant du PianoRoll frontend).
#[derive(Clone, Debug, Serialize)]
pub struct CustomNote {
    pub channel: u8,
    pub start_time: f64,
    pub pitch: u8,
    pub duration: f64,
    pub velocity: u8,
}

impl CustomNote {
    /// Note MÉLODIQUE (canal explicite) — cas général : lead, basse, nappes,
    /// accents, percus sur canal dédié…
    ///
    /// Les constructeurs existent pour que les 30+ constructions du moteur
    /// restent lisibles et ne puissent pas INVERSER deux champs (start/durée/
    /// vélocité) — refacto du 24/09/2026.
    pub fn note(channel: u8, start_time: f64, pitch: u8, duration: f64, velocity: u8) -> Self {
        Self { channel, start_time, pitch, duration, velocity }
    }

    /// Note de BATTERIE (canal 9) — la plupart des coups de drums/percussions.
    pub fn drums(start_time: f64, pitch: u8, duration: f64, velocity: u8) -> Self {
        Self::note(CH_DRUMS, start_time, pitch, duration, velocity)
    }

    /// ACCORD PLAQUÉ : une note par hauteur, même départ / durée / vélocité.
    /// Renvoie un `Vec` poussé par l'appelant (`out.extend(...)`).
    pub fn plaque(channel: u8, start_time: f64, pitches: &[u8], duration: f64, velocity: u8) -> Vec<Self> {
        pitches.iter().map(|&p| Self::note(channel, start_time, p, duration, velocity)).collect()
    }
}

/// Génère un SMF à partir de notes personnalisées (PianoRoll).
/// Remplace la génération automatique par accord.

/// Ajoute au flux SMF les événements d'AUTOMATISATION d'un canal :
///  - `pitch`  : RPN 0,0 (plage ±12 demi-tons) puis pitch-bend échantillonné
///               toutes les 0,05 beat — glissando continu ;
///  - `volume` : CC11 (expression) échantillonné sur la courbe.
///
/// Une courbe inactive ou vide n'émet RIEN : le comportement historique est
/// strictement préservé quand l'automatisation n'est pas utilisée.
fn push_automation_events(
    evs: &mut Vec<Ev>,
    automation: &std::collections::HashMap<String, crate::types::TrackAutomation>,
    tpb: u32,
    total_beats: f64,
) {
    use crate::types::AutomationCurve;
    const STEP: f32 = 0.05;
    let last_tick = (total_beats * tpb as f64).round() as u32;

    for (key, ta) in automation {
        let Ok(ch) = key.parse::<u8>() else { continue };
        if ch > 15 { continue; }

        if let Some(pitch) = ta.pitch.as_ref() {
            if pitch.enabled && !pitch.points.is_empty() {
                // Plage de pitch-bend = ±12 demi-tons (RPN 0,0).
                e(evs, 0, &[0xB0 | ch, 101, 0]);
                e(evs, 0, &[0xB0 | ch, 100, 0]);
                e(evs, 0, &[0xB0 | ch, 6, 12]);
                e(evs, 0, &[0xB0 | ch, 38, 0]);
                let mut b = 0.0f32;
                while b <= total_beats as f32 + 1e-6 {
                    if let Some(v) = pitch.value_at(b) {
                        let norm = (v / 12.0).clamp(-1.0, 1.0);
                        let val = (8192.0 + norm * 8191.0).round().clamp(0.0, 16383.0) as u16;
                        let tick = (b as f64 * tpb as f64).round() as u32;
                        e(evs, tick, &[0xE0 | ch, (val & 0x7F) as u8, ((val >> 7) & 0x7F) as u8]);
                    }
                    b += STEP;
                }
                // Recentrage en fin de morceau (le canal ne reste pas bendé).
                e(evs, last_tick, &[0xE0 | ch, 0x00, 0x40]);
            }
        }

        if let Some(vol) = ta.volume.as_ref() {
            if vol.enabled && !vol.points.is_empty() {
                // PRÉCÉDENCE : le volume de piste (CC7) est poussé au maximum,
                // la courbe pilote ensuite le niveau réel via CC11.
                e(evs, 0, &[0xB0 | ch, 7, 127]);
                let mut b = 0.0f32;
                while b <= total_beats as f32 + 1e-6 {
                    if let Some(v) = vol.value_at(b) {
                        let tick = (b as f64 * tpb as f64).round() as u32;
                        e(evs, tick, &[0xB0 | ch, 11, v.round().clamp(0.0, 127.0) as u8]);
                    }
                    b += STEP;
                }
            }
        }
        let _ = AutomationCurve::default();
    }
}

pub fn generate_smf_from_custom(
    notes: &[CustomNote],
    tracks: &[TrackCfg],
    tempo: f64,
    use432: bool,
) -> Vec<u8> {
    generate_smf_from_custom_with_tempo(notes, tracks, tempo, use432, &[])
}

/// Variante avec CARTE DES TEMPI : la branche PianoRoll (custom notes) doit
/// écrire les changements de tempo comme l'autre générateur — sinon le rendu
/// de l'app (qui envoie toujours des custom_notes) les ignore (bug 23/10).
pub fn generate_smf_from_custom_with_tempo(
    notes: &[CustomNote],
    tracks: &[TrackCfg],
    tempo: f64,
    use432: bool,
    tempo_map: &[(f64, f64)],
) -> Vec<u8> {
    generate_smf_from_custom_with_automation(notes, tracks, tempo, use432, tempo_map, &std::collections::HashMap::new())
}

/// Variante AVEC automatisation (pitch/volume) — utilisée par /render-wav.
pub fn generate_smf_from_custom_with_automation(
    notes: &[CustomNote],
    tracks: &[TrackCfg],
    tempo: f64,
    use432: bool,
    tempo_map: &[(f64, f64)],
    automation: &std::collections::HashMap<String, crate::types::TrackAutomation>,
) -> Vec<u8> {
    let tpb = TICKS_PER_BEAT;
    let tempo_us = tempo_micros(tempo);
    let mut evs: Vec<Ev> = Vec::new();

    // Tempo meta event
    e(&mut evs, 0, &[0xFF, 0x51, 0x03,
        ((tempo_us >> 16) & 0xFF) as u8,
        ((tempo_us >> 8)  & 0xFF) as u8,
        (tempo_us & 0xFF) as u8]);

    // Meta-events TEMPO (carte des tempi) — indispensable pour que la branche
    // PianoRoll (custom notes) respecte les changements de tempo.
    for (tb, tv) in tempo_map.iter() {
        if *tb <= 0.0 { continue; }
        let us = tempo_micros(*tv);
        let tick = (*tb * tpb as f64).round().max(0.0) as u32;
        e(&mut evs, tick, &[0xFF, 0x51, 0x03,
            ((us >> 16) & 0xFF) as u8, ((us >> 8) & 0xFF) as u8, (us & 0xFF) as u8]);
    }

    // Program changes pour chaque piste (le canal drums 9 est natif :
    // les pistes percussion sur d'autres canaux n'ont pas besoin de
    // programmation — leurs notes sont redirigées vers le canal 9).
    for tc in tracks {
        // BANK SELECT PAR PISTE (CC0 MSB / CC32 LSB) AVANT le program change :
        // FluidSynth change de banque, puis choisit le programme DANS cette
        // banque. Sans ces deux CC, une piste dont la banque diffère de la
        // banque principale était rendue avec la banque par défaut (le rendu
        // WAV ignorait la banque de la piste).
        let out_ch = if tc.drums && tc.channel != CH_DRUMS { CH_DRUMS } else { tc.channel };
        if tc.bank_msb != 0 || tc.bank_lsb != 0 {
            e(&mut evs, 0, &[0xB0 | out_ch, 0, tc.bank_msb & 0x7F]);
            e(&mut evs, 0, &[0xB0 | out_ch, 32, tc.bank_lsb & 0x7F]);
        }
        e(&mut evs, 0, &[0xC0 | out_ch, tc.program as u8]);
    }

    // AUTOMATISATION (pitch/volume) — après les program changes, avant les
    // notes : le RPN de plage de bend doit précéder le premier pitch-bend.
    let total_beats_auto = notes.iter()
        .map(|n| n.start_time + n.duration)
        .fold(0.0f64, f64::max);
    push_automation_events(&mut evs, automation, tpb, total_beats_auto);

    // Appliquer les réglages de piste (mute) aux notes : une piste mutée
    // est silencieuse. Le scaling de vélocité par volume de piste est fait
    // en amont (render_wav pour les notes custom ; generate_notes pour les
    // notes classiques) — pas de double scaling ici.
    let find_track = |ch: u8| tracks.iter().find(|t| t.channel == ch);
    let mut audible: Vec<CustomNote> = notes.iter()
        .filter(|n| find_track(n.channel).map_or(true, |t| !t.mute))
        .cloned()
        .collect();

    // Pistes percussion (drums, canal ≠ 9) : leurs notes sont redirigées
    // vers le canal drums natif (9) — le kit sonne sur n'importe quelle
    // piste drums, quel que soit son canal de saisie.
    for n in audible.iter_mut() {
        if let Some(t) = find_track(n.channel) {
            if t.drums && n.channel != CH_DRUMS {
                n.channel = CH_DRUMS;
            }
        }
    }

    // Trier les notes par start_time
    audible.sort_by(|a, b| a.start_time.partial_cmp(&b.start_time).unwrap_or(std::cmp::Ordering::Equal));

    // ── Accordage A=432 Hz (option) : RPN Fine Tuning sur chaque canal mélodique.
    if use432 {
        for ch in melodic_channels(&audible, tracks) {
            push_fine_tuning(&mut evs, ch, FINE_TUNING_432);
        }
    }

    for n in &audible {
        let start_tick = (n.start_time * tpb as f64).round() as u32;
        let end_tick = ((n.start_time + n.duration) * tpb as f64).round() as u32;

        // Note On
        e(&mut evs, start_tick, &[0x90 | n.channel, n.pitch, n.velocity]);
        // Note Off
        e(&mut evs, end_tick, &[0x80 | n.channel, n.pitch, 64]);
    }

    // End of Track
    let last_tick = audible.last()
        .map(|n| ((n.start_time + n.duration) * tpb as f64 + 4.0) as u32)
        .unwrap_or(288);
    e(&mut evs, last_tick, &[0xFF, 0x2F, 0x00]);

    // Trier les événements par tick
    evs.sort_by(|a, b| a.tick.cmp(&b.tick));

    // ── Sérialisation SMF Format 0 ──
    let mut buf = Vec::new();
    // Header "MThd"
    buf.extend_from_slice(b"MThd");
    write_u32(&mut buf, 6);
    write_u16(&mut buf, 0); // Format 0
    write_u16(&mut buf, 1); // 1 track
    write_u16(&mut buf, tpb as u16);

    // Track chunk "MTrk"
    let mut track_data = Vec::new();
    let mut last_tick: u32 = 0;
    for ev in &evs {
        let delta = ev.tick.saturating_sub(last_tick);
        write_vlq(&mut track_data, delta);
        track_data.extend_from_slice(&ev.bytes);
        last_tick = ev.tick;
    }

    buf.extend_from_slice(b"MTrk");
    write_u32(&mut buf, track_data.len() as u32);
    buf.extend_from_slice(&track_data);

    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    /// apply_gain normalise au pic ~0,5 (-6 dBFS) puis applique le master —
    /// même règle que render_wav_mixed et render-tracks (niveaux unifiés).
    #[test]
    fn apply_gain_normalise_au_pic_puis_master() {
        let spec = hound::WavSpec {
            channels: 1, sample_rate: 44100, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut buf = Vec::new();
        {
            let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
            for i in 0..1000 {
                let v = if i == 500 { (0.25 * 32767.0) as i16 } else { 100 };
                w.write_sample(v).unwrap();
            }
            w.finalize().unwrap();
        }
        let out = apply_gain(&buf, 127);
        let mut r = hound::WavReader::new(std::io::Cursor::new(&out)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|x| x.ok()).collect();
        let peak = s.iter().map(|&v| (v as f32).abs()).fold(0.0f32, f32::max);
        // pic cible = 0.5 × 32767 ≈ 16383 (±1 arrondi)
        assert!((peak - 16383.0).abs() <= 2.0, "peak {peak} != ~16383");
    }

    /// trim_to_duration complète avec du SILENCE quand la durée demandée dépasse
    /// le contenu rendu — indispensable pour que la boucle [L, R[ couvre R
    /// (locator droit en fin de grille : sinon la boucle coupe avant la fin).
    /// Les constructeurs de `CustomNote` (refacto 24/09/2026) : champs dans le
    /// BON ORDRE (le bug qu'ils empêchent : inverser start/durée/vélocité) et
    /// `plaque` = une note par hauteur, mêmes départ/durée/vélocité.
    #[test]
    fn constructeurs_customnote() {
        let n = CustomNote::note(CH_LEAD, 1.5, 64, 0.5, 90);
        assert_eq!(
            (n.channel, n.start_time, n.pitch, n.duration, n.velocity),
            (CH_LEAD, 1.5, 64, 0.5, 90)
        );
        let d = CustomNote::drums(2.0, 38, 0.25, 100);
        assert_eq!((d.channel, d.start_time, d.pitch), (CH_DRUMS, 2.0, 38));
        let p = CustomNote::plaque(CH_STR, 0.0, &[48, 52, 55], 2.0, 70);
        assert_eq!(p.len(), 3);
        assert!(p.iter().all(|x| x.channel == CH_STR && x.duration == 2.0 && x.velocity == 70));
        assert_eq!(p.iter().map(|x| x.pitch).collect::<Vec<_>>(), vec![48, 52, 55]);
        // Un voicing vide ne produit AUCUNE note (pas de panique).
        assert!(CustomNote::plaque(CH_STR, 0.0, &[], 1.0, 60).is_empty());
    }

    #[test]
    fn trim_to_duration_complete_avec_du_silence() {
        let spec = hound::WavSpec {
            channels: 1, sample_rate: 1000, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut buf = Vec::new();
        {
            let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
            for _ in 0..500 { w.write_sample(5000i16).unwrap(); } // 0,5 s de contenu
            w.finalize().unwrap();
        }
        let out = trim_to_duration(&buf, 1.0); // 1 s demandé
        let mut r = hound::WavReader::new(std::io::Cursor::new(&out)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|x| x.ok()).collect();
        assert_eq!(s.len(), 1000, "1 s à 1000 Hz");
        assert_eq!(s[100], 5000, "contenu conservé");
        assert_eq!(s[999], 0, "fin complétée par du silence");

        // Troncature (cas inverse) toujours correcte.
        let out2 = trim_to_duration(&buf, 0.25);
        let mut r2 = hound::WavReader::new(std::io::Cursor::new(&out2)).unwrap();
        let s2: Vec<i16> = r2.samples::<i16>().filter_map(|x| x.ok()).collect();
        assert_eq!(s2.len(), 250);
    }

    /// render_tracks_list ajoute une piste drums par défaut quand des notes
    /// canal 9 existent sans piste native (sinon elles seraient perdues).
    #[test]
    fn render_tracks_synthetise_la_piste_drums_manquante() {
        let cfg = RenderCfg {
            tempo_map: Vec::new(),
            tempo: 120.0, pattern: "rock".into(), groove: "ternaire".into(), walking: false, sig: "4/4".into(), lead_inst: 51,
            seed: Some(0),
            structure: Vec::new(),
            reggae: Default::default(), salsa: Default::default(), jazz: Default::default(), mode: None, kit: None, kits: Default::default(), tonality: None,
            diatonic_ext: false,
            use432: false,
            tracks: vec![TrackCfg {
                channel: 5, program: 1, volume: 100, mute: false, drums: true,
                bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
            }],
        };
        let notes = vec![CustomNote::drums(0.0, 36, 0.25, 100)];
        let list = render_tracks_list(&cfg, &notes);
        assert!(list.iter().any(|t| t.channel == CH_DRUMS),
            "une piste drums canal 9 doit être synthétisée");
        // Sans notes canal 9 → pas de synthèse inutile
        let empty: Vec<CustomNote> = vec![];
        let list2 = render_tracks_list(&cfg, &empty);
        assert!(!list2.iter().any(|t| t.channel == CH_DRUMS),
            "pas de synthèse sans notes canal 9");
        // Piste native canal 9 présente → rien d'ajouté
        let cfg2 = RenderCfg {
            tempo_map: Vec::new(),
            tempo: 120.0, pattern: "rock".into(), groove: "ternaire".into(), walking: false, sig: "4/4".into(), lead_inst: 51,
            seed: Some(0),
            structure: Vec::new(),
            reggae: Default::default(), salsa: Default::default(), jazz: Default::default(), mode: None, kit: None, kits: Default::default(), tonality: None,
            diatonic_ext: false,
            use432: false,
            tracks: vec![
                TrackCfg {
                    channel: 5, program: 1, volume: 100, mute: false, drums: true,
                    bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
                },
                TrackCfg {
                    channel: 9, program: 1, volume: 100, mute: false, drums: false,
                    bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
                },
            ],
        };
        let list3 = render_tracks_list(&cfg2, &notes);
        assert_eq!(list3.iter().filter(|t| t.channel == CH_DRUMS).count(), 1);
    }

    /// Les noms de fichiers temporaires de rendu doivent être UNIQUES par
    /// appel : deux rendus simultanés (ex. scrubs rapides en mode séparé)
    /// partageaient /tmp/chordj_render.mid|.wav → l'un supprimait les
    /// fichiers pendant que l'autre les lisait (« No such file or directory »).
    #[test]
    fn render_temp_tag_est_unique() {
        let a = next_render_tag();
        let b = next_render_tag();
        assert_ne!(a, b, "deux tags consécutifs doivent différer");
        let c = next_render_tag();
        assert_ne!(b, c);
        // Le tag contient le PID et un numéro → fichiers distincts
        assert!(a.starts_with("chordj_render_"));
    }

    // ─── CATALOGUE DES ANNOTATIONS (panneau du champ d'édition) ───

    /// Le catalogue des annotations (route GET /annotations) doit couvrir
    /// TOUS les types reconnus par `annot_kind` : c'est la garantie que le
    /// panneau « Annotations » du frontend reste à jour quand une nouvelle
    /// annotation est implémentée (le test échoue si on l'oublie).
    #[test]
    fn annotations_catalog_couvre_tous_les_types() {
        let cat = annotations_catalog();
        for k in ANNOT_KINDS.iter() {
            let key = k.key();
            assert!(
                cat.iter().any(|i| i.kind == key),
                "annotation absente du catalogue : {key}"
            );
        }
        // Aucune fiche en double
        let mut keys: Vec<&str> = cat.iter().map(|i| i.kind).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n, "clés dupliquées dans le catalogue");
    }

    /// Chaque mot du catalogue est réellement reconnu par `annot_kind` et
    /// classé dans le type annoncé (accents/casse/mots entiers).
    #[test]
    fn annotations_catalog_mots_reconnus_et_bien_classes() {
        for info in annotations_catalog() {
            assert!(!info.words.is_empty(), "{} sans mot-clé", info.kind);
            assert!(!info.effect.trim().is_empty(), "{} sans effet", info.kind);
            assert!(!info.category.trim().is_empty(), "{} sans catégorie", info.kind);
            for w in info.words {
                assert_eq!(
                    annot_kind(w).key(),
                    info.kind,
                    "le mot « {w} » n'est pas reconnu comme {}",
                    info.kind
                );
                // Écriture réelle dans le champ (préfixée) : « ** Montée »
                // doit déclencher BUILD.
                assert_eq!(annot_kind(&format!("** {w}")).key(), info.kind);
            }
        }
    }

    /// Les balises du catalogue écrites en paires (`<FILL> … </FILL>`) sont
    /// bien des ANNOTATIONS côté générateur — mots multi-mots compris
    /// (« DRUMS ONLY »).
    #[test]
    fn annotations_catalog_balises_paires_reconnues() {
        for info in annotations_catalog() {
            let k = annot_kind(&format!("<{}>", info.label));
            assert_eq!(k.key(), info.kind, "balise <{}> mal reconnue", info.label);
        }
    }

    /// slice_wav_from retire le début d'un WAV (offset en secondes) —
    /// utilisé par le repli mixé de navig-play pour démarrer à la position.
    #[test]
    fn slice_wav_from_coupe_le_debut() {
        let spec = hound::WavSpec {
            channels: 1, sample_rate: 1000, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut buf = Vec::new();
        {
            let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
            for i in 0..1000 {
                w.write_sample(i as i16).unwrap();
            }
            w.finalize().unwrap();
        }
        // offset 0 → identique
        assert_eq!(slice_wav_from(&buf, 0.0).len(), buf.len());
        // offset 0,25 s (250 éch @1000 Hz) → 750 échantillons restants
        let sliced = slice_wav_from(&buf, 0.25);
        let mut r = hound::WavReader::new(std::io::Cursor::new(&sliced)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|x| x.ok()).collect();
        assert_eq!(s.len(), 750, "250 échantillons retirés");
        assert_eq!(s[0], 250, "le premier échantillon = index 250 d'origine");
        assert_eq!(s[749], 999, "le dernier échantillon = index 999 d'origine");
        // offset au-delà de la durée → inchangé (garde-fou)
        assert_eq!(slice_wav_from(&buf, 99.0).len(), buf.len());
    }

    // ── SMF du clic métronome (feature récente : clic temps réel / rendu) ──

    /// Parse un SMF et renvoie les note-on : (canal, pitch, vélocité).
    /// Mini-parseur suffisant pour les fichiers générés par le serveur
    /// (gère delta-time VLQ, running status, meta events).
    fn parse_smf_notes(smf: &[u8]) -> Vec<(u8, u8, u8)> {
        let mut out = Vec::new();
        let mut i = 0;
        assert_eq!(&smf[i..i + 4], b"MThd", "header SMF attendu");
        i += 4;
        let hlen = u32::from_be_bytes(smf[i..i + 4].try_into().unwrap()) as usize;
        i += 4 + hlen;
        while i + 4 <= smf.len() {
            assert_eq!(&smf[i..i + 4], b"MTrk", "piste SMF attendue");
            i += 4;
            let tlen = u32::from_be_bytes(smf[i..i + 4].try_into().unwrap()) as usize;
            i += 4;
            let end = i + tlen;
            let mut running: Option<u8> = None;
            while i < end {
                // delta-time (VLQ)
                loop {
                    let b = smf[i];
                    i += 1;
                    if b & 0x80 == 0 {
                        break;
                    }
                }
                let mut status = smf[i];
                if status & 0x80 == 0 {
                    status = running.expect("running status sans statut initial");
                } else {
                    i += 1;
                }
                match status {
                    0x90..=0x9f | 0x80..=0x8f => {
                        let d1 = smf[i];
                        let d2 = smf[i + 1];
                        i += 2;
                        running = Some(status);
                        if status & 0xf0 == 0x90 && d2 > 0 {
                            out.push((status & 0x0f, d1, d2));
                        }
                    }
                    0xc0..=0xcf | 0xd0..=0xdf => {
                        i += 1;
                        running = Some(status);
                    }
                    0xb0..=0xbf | 0xe0..=0xef => {
                        i += 2;
                        running = Some(status);
                    }
                    0xff => {
                        i += 1; // type de meta event
                        let mut mlen = 0u32;
                        loop {
                            let b = smf[i];
                            i += 1;
                            mlen = (mlen << 7) | (b & 0x7f) as u32;
                            if b & 0x80 == 0 {
                                break;
                            }
                        }
                        i += mlen as usize; // données du meta event
                        running = None;
                    }
                    _ => {
                        running = Some(status);
                    }
                }
            }
            i = end;
        }
        out
    }

    /// generate_smf_from_custom : tempo décimal dans le meta-event 0x51.
    #[test]
    fn smf_tempo_decimal_meta_event() {
        let smf = generate_smf_from_custom(&[], &[], 172.65, false);
        // 347523 = 0x054D83 → FF 51 03 05 4D 83
        assert!(smf.windows(6).any(|w| w == [0xFF, 0x51, 0x03, 0x05, 0x4D, 0x83]),
            "meta-event tempo décimal attendu (347523 µs)");
        // Non-régression : 120 BPM → 500000 = 0x07A120
        let smf120 = generate_smf_from_custom(&[], &[], 120.0, false);
        assert!(smf120.windows(6).any(|w| w == [0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]));
    }

    /// generate_click_smf : une note par battement, accent (vel 127) sur
    /// chaque début de mesure — exactement le comportement du métronome
    /// rendu dans le WAV.
    #[test]
    fn generate_click_smf_notes_et_accents() {
        // 4/4, 8 battements → 8 notes, accents aux beats 0 et 4
        let smf = generate_click_smf(120.0, 4, 8.0, true, 0);
        assert!(smf.starts_with(b"MThd"));
        let evs = parse_smf_notes(&smf);
        assert_eq!(evs.len(), 8);
        let accented = evs.iter().filter(|(_, _, v)| *v == 127).count();
        assert_eq!(accented, 2, "2 débuts de mesure sur 8 battements en 4/4");
        // Sans accent : aucune vélocité 127
        let smf = generate_click_smf(120.0, 4, 8.0, false, 0);
        let evs = parse_smf_notes(&smf);
        assert_eq!(evs.len(), 8);
        assert!(evs.iter().all(|(_, _, v)| *v == 120));
        // 7/8 : accent au beat 0 seulement (mesures de 7 battements)
        let smf = generate_click_smf(120.0, 7, 14.0, true, 0);
        let evs = parse_smf_notes(&smf);
        assert_eq!(evs.len(), 14);
        let accented = evs.iter().filter(|(_, _, v)| *v == 127).count();
        assert_eq!(accented, 2);
    }

    /// generate_click_smf : canal/pitch selon le son choisi (métronome GM
    /// sur le canal drums, woodblock/agogo/taiko mélodiques sur le 15).
    #[test]
    fn generate_click_smf_sons_et_pitches() {
        // Métronome GM : canal 9, cloche 34 (accent) / clic 33 (normal)
        let smf = generate_click_smf(120.0, 4, 4.0, true, 0);
        let evs = parse_smf_notes(&smf);
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0], (9, 34, 127));
        assert_eq!(evs[1], (9, 33, 120));
        // Woodblock : canal 15, pitch 72
        let smf = generate_click_smf(120.0, 4, 1.0, true, 1);
        let evs = parse_smf_notes(&smf);
        assert_eq!(evs[0], (15, 72, 127));
        // Taiko : canal 15, pitch 55
        let smf = generate_click_smf(120.0, 4, 1.0, true, 3);
        let evs = parse_smf_notes(&smf);
        assert_eq!(evs[0], (15, 55, 127));
    }

    /// TRANSPOSITION GLOBALE (12/10/2026) : la transposition d'une piste
    /// décale TOUTES les notes du SMF rendu (canal mélodique), sans toucher
    /// la percussion (canal 9).
    #[test]
    fn generate_smf_fmt0_applique_la_transposition_des_pistes() {
        let notes_arrays = vec![vec![60u8, 64, 67]]; // C4 E4 G4
        let beats = vec![4.0];
        let mk = |semi: i32| {
            RenderCfg::builder()
                .tempo(120.0).pattern("rock").groove("ternaire").sig("4/4")
                .seed(Some(0))
                .tracks(vec![
                    TrackCfg::melodic(0, 51, 100).transpose(semi),
                    TrackCfg::melodic(2, 33, 100),
                    TrackCfg::drums(9, 1, 90),
                ])
                .build()
        };
        let smf0 = generate_smf_fmt0(&notes_arrays, &beats, &mk(0), &std::collections::HashMap::new());
        let smf12 = generate_smf_fmt0(&notes_arrays, &beats, &mk(12), &std::collections::HashMap::new());
        let lead = |smf: &[u8]| -> Vec<u8> {
            parse_smf_notes(smf).iter().filter(|(c, _, _)| *c == 0).map(|(_, p, _)| *p).collect()
        };
        let (l0, l12) = (lead(&smf0), lead(&smf12));
        assert!(!l0.is_empty(), "le lead doit produire des notes");
        assert_eq!(l0.len(), l12.len());
        for (a, b) in l0.iter().zip(l12.iter()) {
            assert_eq!(*a as i32 + 12, *b as i32, "chaque note du lead doit monter de 12");
        }
        let drums = |smf: &[u8]| -> Vec<u8> {
            parse_smf_notes(smf).iter().filter(|(c, _, _)| *c == 9).map(|(_, p, _)| *p).collect()
        };
        assert_eq!(drums(&smf0), drums(&smf12), "la percussion ne doit jamais être transposée");
    }

    /// TRANSPOSITION : `generate_notes` décale toutes les notes d'une piste
    /// mélodique — c'est le CHOKE POINT de tous les chemins (affichage
    /// /render-notes, WAV, MIDI, exports, pré-écoutes), et JAMAIS la percussion.
    #[test]
    fn generate_notes_applique_la_transposition_des_pistes() {
        let notes_arrays = vec![vec![60u8, 64, 67]];
        let beats = vec![4.0];
        let mk = |semi: i32| {
            RenderCfg::builder()
                .tempo(120.0).pattern("rock").groove("ternaire").sig("4/4").seed(Some(0))
                .tracks(vec![
                    TrackCfg::melodic(0, 51, 100).transpose(semi),
                    TrackCfg::melodic(2, 33, 100),
                    TrackCfg::drums(9, 1, 90),
                ])
                .build()
        };
        let lead = |v: &[CustomNote]| -> Vec<u8> {
            v.iter().filter(|n| n.channel == 0).map(|n| n.pitch).collect()
        };
        let (n0, n12) = (generate_notes(&notes_arrays, &beats, &mk(0)), generate_notes(&notes_arrays, &beats, &mk(12)));
        let (l0, l12) = (lead(&n0), lead(&n12));
        assert!(!l0.is_empty(), "le lead doit produire des notes");
        assert_eq!(l0.len(), l12.len());
        for (a, b) in l0.iter().zip(l12.iter()) {
            assert_eq!(*a as i32 + 12, *b as i32, "chaque note du lead doit monter de 12");
        }
        let drums = |v: &[CustomNote]| -> Vec<u8> {
            v.iter().filter(|n| n.channel == 9).map(|n| n.pitch).collect()
        };
        assert_eq!(drums(&n0), drums(&n12), "la percussion ne doit jamais être transposée");
    }

    /// PERCUS : une piste percussion sur un canal ≠ 9 (ex. « Percus » canal
    /// 1 de coolre.json) reçoit automatiquement les notes du générateur
    /// percus — cycle de 8 mesures ternaire/binaire (bongos, congas,
    /// cabasa, cowbell, vibraslap, agogo), comme la drums reggae. Le SMF
    /// redirige ces notes vers le canal drums natif 9 (le kit sonne).
    #[test]
    fn percus_piste_automatique_sur_canal_drums_non_9() {
        let cfg = RenderCfg {
            tempo_map: Vec::new(),
            tempo: 104.0, pattern: "reggae".into(), groove: "ternaire".into(), walking: false, sig: "4/4".into(), lead_inst: 51,
            seed: Some(0),
            structure: Vec::new(),
            reggae: Default::default(), salsa: Default::default(), jazz: Default::default(), mode: None, kit: None, kits: Default::default(), tonality: None,
            diatonic_ext: false,
            use432: false,
            tracks: vec![
                TrackCfg { channel: 0, program: 16, volume: 114, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: 2, program: 32, volume: 109, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: 9, program: 1, volume: 127, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                // Piste PERCUS (comme coolre.json) : drums sur le canal 1.
                TrackCfg { channel: 1, program: 0, volume: 80, mute: false, drums: true, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ],
        };
        // 8 mesures de Cmaj (4 temps) = un cycle de percus complet.
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let percus: Vec<_> = out.iter().filter(|n| n.channel == 1).collect();
        // Le cycle génère des percussions (la m2 est vide, les fills allégés).
        assert!(percus.len() >= 5, "des coups de percus attendus, got {}", percus.len());
        // Instrumentarium percus GM (56..=74) — jamais une note mélodique.
        assert!(percus.iter().all(|n| (56..=74).contains(&n.pitch)), "pitchs percus GM");
        // Le SMF redirige les notes de la piste drums vers le canal 9 :
        // aucune note sur le canal 1, des notes percus sur le canal 9.
        let smf = generate_smf_fmt0(&notes_arrays, &beats, &cfg, &std::collections::HashMap::new());
        let evs = parse_smf_notes(&smf);
        assert!(evs.iter().all(|&(ch, _, _)| ch != 1),
            "aucune note ne doit rester sur le canal percus 1 (redirigée vers 9)");
        assert!(evs.iter().any(|&(ch, p, _)| ch == 9 && (56..=74).contains(&p)),
            "des notes percus doivent sonner sur le canal drums 9");
    }

    // ── Mix main + clic (mode « clic dans le rendu ») ──

    /// mix_wavs : somme main + clic×gain, clamp 16-bit, troncature à la
    /// plus courte des deux.
    #[test]
    fn mix_wavs_melange_et_clamp() {
        let spec = hound::WavSpec {
            channels: 1, sample_rate: 44100, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut main: Vec<u8> = Vec::new();
        {
            let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut main), spec).unwrap();
            for v in [100i16, 32000, -32000, 0] {
                w.write_sample(v).unwrap();
            }
            w.finalize().unwrap();
        }
        let mut click: Vec<u8> = Vec::new();
        {
            let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut click), spec).unwrap();
            for v in [100i16, 32000, -32000, 0] {
                w.write_sample(v).unwrap();
            }
            w.finalize().unwrap();
        }
        let out = mix_wavs(&main, &click, 0.5).unwrap();
        let mut r = hound::WavReader::new(std::io::Cursor::new(&out)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|x| x.ok()).collect();
        assert_eq!(s.len(), 4);
        assert_eq!(s[0], 150); // 100 + 100×0,5
        assert_eq!(s[1], 32767); // clamp haut (32000 + 16000)
        assert_eq!(s[2], -32768); // clamp bas (−32000 − 16000)
        assert_eq!(s[3], 0);
        // Gain 0 → identique au main
        let out = mix_wavs(&main, &click, 0.0).unwrap();
        let mut r = hound::WavReader::new(std::io::Cursor::new(&out)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|x| x.ok()).collect();
        assert_eq!(s[0], 100);
    }

    /// SMF custom (PianoRoll) : TOUTE piste drums sur un canal ≠ 9 (ex.
    /// « Percus » canal 1, kit drums canal 5) voit ses notes redirigées
    /// vers le canal drums natif 9 — le kit sonne quel que soit le canal
    /// de saisie. Une piste drums MUTÉE est silencieuse (notes filtrées).
    #[test]
    fn smf_custom_redirige_les_pistes_drums_vers_le_canal_9() {
        let tracks = vec![
            TrackCfg { channel: 0, program: 51, volume: 60, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            TrackCfg { channel: 1, program: 0,  volume: 80, mute: false, drums: true,  bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            TrackCfg { channel: 5, program: 1,  volume: 90, mute: false, drums: true,  bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            TrackCfg { channel: 9, program: 1,  volume: 90, mute: false, drums: true,  bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
        ];
        let notes = vec![
            CustomNote::note(0, 0.0, 60, 2.0, 100),
            CustomNote::note(1, 0.0, 64, 0.5, 90),
            CustomNote::note(1, 0.5, 67, 0.5, 90),
            CustomNote::note(5, 1.0, 72, 0.5, 80),
        ];
        let smf = generate_smf_from_custom(&notes, &tracks, 120.0, false);
        let evs = parse_smf_notes(&smf);
        // Aucune note ne reste sur les canaux drums de saisie (1, 5).
        assert!(evs.iter().all(|&(ch, _, _)| ch != 1 && ch != 5),
            "les notes drums (canaux 1/5) doivent être redirigées vers 9 : {evs:?}");
        // Les notes drums (3 coups : 2 percus canal 1 + 1 kit canal 5)
        // sonnent sur le canal 9.
        let drums9: Vec<_> = evs.iter().filter(|&&(ch, _, _)| ch == 9).collect();
        assert_eq!(drums9.len(), 3, "les 3 coups drums doivent sonner sur le canal 9");
        let pitches9: std::collections::BTreeSet<u8> =
            drums9.iter().map(|&&(_, p, _)| p).collect();
        assert_eq!(pitches9, std::collections::BTreeSet::from([64, 67, 72]),
            "tous les coups drums (percus + kit) doivent arriver sur le canal 9");
        // La note mélodique (canal 0) reste sur son canal.
        assert!(evs.iter().any(|&(ch, p, _)| ch == 0 && p == 60),
            "la note lead canal 0 doit rester sur le canal 0");

        // Piste drums MUTÉE : ses notes sont filtrées (silence).
        let mut muted = tracks.clone();
        muted[1].mute = true; // piste Percus canal 1 muette
        let smf2 = generate_smf_from_custom(&notes, &muted, 120.0, false);
        let evs2 = parse_smf_notes(&smf2);
        assert!(!evs2.iter().any(|&(ch, p, _)| ch == 9 && p == 64),
            "une piste drums muette ne doit pas sonner");
    }

    /// BANQUE PAR PISTE : CC0 (MSB) et CC32 (LSB) écrits AVANT le program
    /// change, sur le canal de SORTIE. Une piste drums saisie sur le canal 1
    /// doit écrire sa banque sur le canal 9 (celui des notes redirigées).
    #[test]
    fn smf_bank_select_par_piste() {
        // Chemins RÉELS du rendu : le builder `bank()` normalise 1-based →
        // 0-based (8 → 7, 3 → 2).
        let tracks = vec![
            TrackCfg::melodic(0, 51, 60).bank(8, 3),
            TrackCfg::melodic(1, 0, 80).percus(true).bank(8, 0),
        ];
        let notes = vec![
            CustomNote::note(0, 0.0, 60, 1.0, 100),
            CustomNote::note(1, 0.0, 64, 0.5, 90),
        ];
        let smf = generate_smf_from_custom(&notes, &tracks, 120.0, false);
        let has = |ch: u8, ctl: u8, val: u8| {
            let status = 0xB0u8 | ch;
            smf.windows(3).any(|w| w[0] == status && w[1] == ctl && w[2] == val)
        };
        assert!(has(0, 0, 7), "CC0 MSB 8 (1-based) → 7 attendu sur le canal 0");
        assert!(has(0, 32, 2), "CC32 LSB 3 (1-based) → 2 attendu sur le canal 0");
        assert!(has(9, 0, 7), "CC0 de la piste drums canal 1 doit viser le canal 9");
        assert!(!has(1, 0, 7), "aucune banque sur le canal drums de saisie 1");
    }

    /// SMF classique (generate_smf_fmt0) : toute piste drums canal ≠ 9 de
    /// la config (ex. piste « Percus » canal 1 ou kit canal 5) est
    /// redirigée vers le canal 9 — aucune note drums hors canal 9 dans le
    /// fichier final.
    #[test]
    fn smf_fmt0_redirige_toute_piste_drums_non_9() {
        // RenderCfg construit à la main (cfg_test vit dans tests_courtes) :
        // pattern reggae + une piste drums sur un canal arbitraire (5).
        let mut cfg = RenderCfg {
            tempo_map: Vec::new(),
            tempo: 120.0, pattern: "reggae".into(), groove: "ternaire".into(), walking: true, sig: "4/4".into(), lead_inst: 51,
            seed: Some(7),
            structure: Vec::new(),
            reggae: Default::default(), salsa: Default::default(), jazz: Default::default(), mode: None, kit: None, kits: Default::default(), tonality: None,
            diatonic_ext: false,
            use432: false,
            tracks: vec![
                TrackCfg { channel: CH_LEAD, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_BASS, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_STR, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_DRUMS, program: 1, volume: 100, mute: false, drums: true, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_ACC, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: 5, program: 0, volume: 80, mute: false, drums: true, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ],
        };
        let _ = &mut cfg;
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let smf = generate_smf_fmt0(&notes_arrays, &beats, &cfg, &std::collections::HashMap::new());
        let evs = parse_smf_notes(&smf);
        // Aucune note sur le canal drums de saisie 5, des notes sur le 9.
        assert!(evs.iter().all(|&(ch, _, _)| ch != 5),
            "aucune note drums ne doit rester sur le canal 5 : {evs:?}");
        assert!(evs.iter().any(|&(ch, _, _)| ch == 9),
            "des notes drums doivent sonner sur le canal 9");
    }
}

#[cfg(test)]
mod tests_courtes {
    use super::*;

    fn cfg_test() -> RenderCfg {
        // Builder : seuls les champs UTILES au test sont nommés, le reste
        // garde les défauts cohérents (voir `RenderCfgBuilder`).
        RenderCfg::builder()
            .tempo(120.0).pattern("rock").groove("ternaire").walking(true)
            .sig("4/4").lead_inst(51)
            .seed(Some(0)) // déterministe pour les tests
            .tracks(vec![
                TrackCfg { channel: CH_LEAD, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_BASS, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_STR, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_DRUMS, program: 1, volume: 100, mute: false, drums: true, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_ACC, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ])
            .build()
    }

    /// Correctif 27/09/2026 : un accord PLUS LONG qu'une mesure (ex. 8 temps
    /// en 4/4 = 2 mesures) doit recevoir de la batterie sur TOUTES ses
    /// mesures — pas seulement la première (le lead, lui, couvrait déjà
    /// toute la durée).
    #[test]
    fn accord_de_plusieurs_mesures_couvre_toutes_les_mesures() {
        let cfg = RenderCfg::builder()
            .tempo(120.0).pattern("reggae").groove("binaire").sig("4/4")
            .seed(Some(7))
            .tracks(vec![
                TrackCfg { channel: CH_DRUMS, program: 1, volume: 100, mute: false, drums: true, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ])
            .build();
        // Un seul accord de 8 temps (= 2 mesures en 4/4).
        let notes = vec![vec![60u8, 64, 67]];
        let beats = vec![8.0];
        let out = generate_notes(&notes, &beats, &cfg);
        let mes: std::collections::BTreeSet<i64> = out
            .iter()
            .filter(|n| n.channel == CH_DRUMS)
            .map(|n| (n.start_time / 4.0).floor() as i64)
            .collect();
        assert!(mes.contains(&0), "mesure 0 jouée");
        assert!(mes.contains(&1), "mesure 1 jouée (accord de 2 mesures) : {mes:?}");
    }

    /// Accordage A=432 (Eric 22/09/2026) : le SMF rendu contient la séquence
    /// RPN « Channel Fine Tuning » (CC 101/100/6/38) sur les canaux MÉLODIQUES,
    /// JAMAIS sur le kit de batterie (canal 9), et rien quand l'option est
    /// éteinte.
    #[test]
    fn accordage_432_rpn_dans_le_smf() {
        let notes_arrays = vec![vec![60u8, 64, 67]];
        let beats = vec![4.0f64];

        let mut cfg = cfg_test();
        cfg.use432 = false;
        let off = generate_smf_fmt0(&notes_arrays, &beats, &cfg, &std::collections::HashMap::new());
        assert!(!off.windows(2).any(|w| w[0] == 0xB0 && w[1] == 101), "440 : aucun RPN attendu");

        cfg.use432 = true;
        let on = generate_smf_fmt0(&notes_arrays, &beats, &cfg, &std::collections::HashMap::new());
        let msb = ((FINE_TUNING_432 >> 7) & 0x7F) as u8;
        let lsb = (FINE_TUNING_432 & 0x7F) as u8;
        let has = |smf: &[u8], ch: u8, ctl: u8, val: u8|
            smf.windows(3).any(|w| w[0] == 0xB0 | ch && w[1] == ctl && w[2] == val);
        for ch in [CH_LEAD, CH_BASS, CH_STR, CH_ACC] {
            assert!(has(&on, ch, 101, 0), "ch {ch}: RPN MSB");
            assert!(has(&on, ch, 100, 1), "ch {ch}: RPN LSB");
            assert!(has(&on, ch, 6, msb), "ch {ch}: data entry MSB");
            assert!(has(&on, ch, 38, lsb), "ch {ch}: data entry LSB");
            assert!(has(&on, ch, 101, 127), "ch {ch}: RPN null");
        }
        // Le kit de batterie n'est jamais accordé.
        assert!(!has(&on, CH_DRUMS, 100, 1), "canal 9 ne doit pas être accordé");
    }

    /// Notation 8: (croche = 0,5 temps) : lead plaqué, basse tenue bc, drums
    /// au temps 0 — et AUCUNE note ne déborde de la durée de l'accord.
    #[test]
    fn accord_8_croche_complet() {
        let cfg = cfg_test();
        let notes_arrays = vec![vec![48, 60, 64, 67]]; // basse C2 + C E G
        let out = generate_notes(&notes_arrays, &[0.5], &cfg);

        assert!(out.iter().any(|n| n.channel == CH_LEAD), "lead doit jouer sur une croche");
        assert!(out.iter().any(|n| n.channel == CH_DRUMS), "drums doivent jouer sur une croche");
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        assert_eq!(basses.len(), 1, "une seule note de basse");
        assert!((basses[0].duration - 0.5).abs() < 1e-9, "basse tenue sur toute la croche");
        assert!(out.iter().all(|n| n.start_time + n.duration <= 0.5 + 1e-9),
            "aucune note ne doit déborder de l'accord (8:)");
    }

    /// Notation 6: (triolet de noire ≈ 0,667 temps) : idem, sans débordement.
    #[test]
    fn accord_6_triolet_noire_complet() {
        let cfg = cfg_test();
        let notes_arrays = vec![vec![48, 60, 64, 67]];
        let out = generate_notes(&notes_arrays, &[2.0 / 3.0], &cfg);

        assert!(out.iter().any(|n| n.channel == CH_LEAD), "lead doit jouer");
        assert!(out.iter().any(|n| n.channel == CH_DRUMS), "drums doivent jouer");
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        assert_eq!(basses.len(), 1);
        assert!((basses[0].duration - 2.0 / 3.0).abs() < 1e-9);
        assert!(out.iter().all(|n| n.start_time + n.duration <= 2.0 / 3.0 + 1e-9),
            "aucune note ne doit déborder de l'accord (6:)");
    }

    /// Notation 12: (triolet de croche = 0,333 temps) : idem.
    #[test]
    fn accord_12_triolet_croche_complet() {
        let cfg = cfg_test();
        let notes_arrays = vec![vec![48, 60, 64, 67]];
        let out = generate_notes(&notes_arrays, &[1.0 / 3.0], &cfg);

        assert!(out.iter().any(|n| n.channel == CH_LEAD), "lead doit jouer");
        assert!(out.iter().any(|n| n.channel == CH_DRUMS), "drums doivent jouer");
        assert!(out.iter().all(|n| n.start_time + n.duration <= 1.0 / 3.0 + 1e-9),
            "aucune note ne doit déborder de l'accord (12:)");
    }

    /// Walking bass sur un RUN d'accords identiques (multiplication
    /// « 1:Fm7x8 ») : la fondamentale n'est ancrée qu'au début du run — elle
    /// ne revient PAS à chaque début de mesure ; la règle normale
    /// (fondamentale au temps 1) reprend quand un accord différent arrive.
    #[test]
    fn walking_run_multiplication_sans_fondamentale_a_chaque_mesure() {
        let cfg = cfg_test(); // walking: true
        // 3 × Fm7 (basse F=41, chord tones Ab C Eb → clamp 36/39/44) puis
        // Cm7 (basse C=36) — l'accord change → règle normale.
        let notes_arrays = vec![
            vec![41, 44, 48, 51],
            vec![41, 44, 48, 51],
            vec![41, 44, 48, 51],
            vec![36, 39, 43, 46],
        ];
        let beats = vec![4.0, 4.0, 4.0, 4.0];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        // 3 mesures × 4 notes + 1 mesure × 4 notes = 16 notes de walking,
        // + 1 note sourde (phénomène toutes les 2 mesures, dans le run Fm7).
        let is_dead = |n: &&CustomNote| (n.duration - crate::reggae::ReggaeVars::default().bass_ghost_dur).abs() < 1e-9;
        let walking_notes: Vec<_> = basses.iter().filter(|n| n.pitch >= 20 && !is_dead(n)).collect();
        assert_eq!(walking_notes.len(), 16, "4 mesures × 4 notes de walking");
        let dead: Vec<_> = basses.iter().filter(|n| is_dead(n)).collect();
        assert_eq!(dead.len(), 1, "une note sourde toutes les 2 mesures");
        assert!((dead[0].duration - crate::reggae::ReggaeVars::default().bass_ghost_dur).abs() < 1e-9, "note sourde très courte");
        let note_at = |beat: f64| -> u8 {
            basses.iter().find(|n| (n.start_time - beat).abs() < 1e-9).unwrap().pitch
        };
        assert_eq!(note_at(0.0), 41, "fondamentale ancrée au début du run");
        assert_ne!(note_at(4.0), 41, "pas de fondamentale au début de la 2e mesure du run");
        assert_ne!(note_at(8.0), 41, "pas de fondamentale au début de la 3e mesure du run");
        assert_eq!(note_at(12.0), 36, "accord différent → la règle normale revient (fondamentale)");
    }

    /// Walking bass : un accord isolé (run de 1) garde le comportement
    /// historique — 4 notes par mesure, fondamentale au temps 1.
    #[test]
    fn walking_run_1_accord_garde_le_comportement_historique() {
        let cfg = cfg_test();
        let notes_arrays = vec![vec![48, 60, 64, 67]]; // Cmaj
        let out = generate_notes(&notes_arrays, &[4.0], &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        assert_eq!(basses.len(), 4);
        assert_eq!(basses[0].pitch, 48, "la fondamentale reste au temps 1");
        assert_eq!(basses[0].start_time, 0.0);
        // Les 4 notes sont espacées d'1 temps
        for (i, n) in basses.iter().enumerate() {
            assert!((n.start_time - i as f64).abs() < 1e-9);
        }
    }

    /// Walking bass sur accords à 2 TEMPS (2:Em 2:C) : la ligne doit
    /// couvrir la durée RÉELLE du run (2 notes par accord de 2 temps) —
    /// AUCUNE note ne doit déborder sur l'accord suivant (bug « deux notes
    /// superposées » : l'ancien code générait 4 notes par accord quelle que
    /// soit sa durée).
    #[test]
    fn walking_accord_2_temps_pas_de_superposition() {
        let cfg = cfg_test(); // walking: true
        // Em (E2=28 + E3 G3 B3) puis C (C2=24 + C3 E3 G3) — 2 temps chacun.
        let notes_arrays = vec![
            vec![28, 40, 43, 47],
            vec![24, 36, 40, 43],
        ];
        let beats = vec![2.0, 2.0];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        // 2 notes par accord = 4 notes de basse (pas de dead : 1re mesure
        // d'un run de 1 accord).
        assert_eq!(basses.len(), 4, "2 notes par accord de 2 temps, got {}", basses.len());
        // Positions : 0, 1 (Em) puis 2, 3 (C) — une note par temps.
        let mut starts: Vec<f64> = basses.iter().map(|n| n.start_time).collect();
        starts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for (i, s) in starts.iter().enumerate() {
            assert!((s - i as f64).abs() < 1e-9, "note {i} à la position {s}");
        }
        assert_eq!(basses[0].pitch, 28, "fondamentale Em au temps 1");
        // Aucune superposition : chaque note finit avant (ou pile à) la suivante.
        for (i, n) in basses.iter().enumerate() {
            for m in basses.iter().skip(i + 1) {
                assert!(n.start_time + n.duration <= m.start_time + 1e-6
                    || m.start_time + m.duration <= n.start_time + 1e-6,
                    "superposition : note {i} chevauche une autre");
            }
        }
        // Aucune note ne déborde de la grille (4 temps au total).
        assert!(out.iter().all(|n| n.start_time + n.duration <= 4.0 + 1e-6),
            "aucune note ne doit déborder de la grille");
    }

    /// Walking bass sur un RUN d'accords de 2 temps (2:Emx4 = 8 temps) :
    /// la ligne couvre les 8 temps (fondamentale au début, approche à la
    /// fin), aucune note ne déborde ni ne chevauche.
    #[test]
    fn walking_run_2_temps_multiplie_sans_superposition() {
        let cfg = cfg_test(); // walking: true
        // 4 × Em (E2=28 + E3 G3 B3) — 2 temps chacun = 8 temps au total.
        let notes_arrays = vec![vec![28, 40, 43, 47]; 4];
        let beats = vec![2.0; 4];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        let is_dead = |n: &&CustomNote| (n.duration - crate::reggae::ReggaeVars::default().bass_ghost_dur).abs() < 1e-9;
        let walking: Vec<_> = basses.iter().filter(|n| !is_dead(n)).collect();
        // 8 temps = 8 notes de walking (une par temps) + éventuellement 1 ghost
        // (mesure 2 du run : une mesure sur deux).
        assert_eq!(walking.len(), 8, "8 notes pour 8 temps, got {}", walking.len());
        assert_eq!(walking[0].pitch, 28, "fondamentale ancrée au début du run");
        // Aucune superposition, aucune note hors de la grille (8 temps).
        let mut sorted: Vec<_> = walking.iter().collect();
        sorted.sort_by(|a, b| a.start_time.partial_cmp(&b.start_time).unwrap());
        for w in sorted.windows(2) {
            assert!(w[0].start_time + w[0].duration <= w[1].start_time + 1e-6,
                "legato sans chevauchement");
        }
        for n in &walking {
            assert!(n.start_time + n.duration <= 8.0 + 1e-6,
                "note à {} ne doit pas déborder de la grille", n.start_time);
            assert!(n.pitch >= 22 && n.pitch <= 42, "tessiture basse");
        }
    }

    /// Walking bass sur un accord d'1 TEMPS (4:Em) : une seule note, la
    /// fondamentale — aucun débordement sur l'accord suivant.
    #[test]
    fn walking_accord_1_temps_fondamentale_seule() {
        let cfg = cfg_test(); // walking: true
        // 4:Em (1 temps) puis 4:C (1 temps).
        let notes_arrays = vec![
            vec![28, 40, 43, 47],
            vec![24, 36, 40, 43],
        ];
        let beats = vec![1.0, 1.0];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        // 1 note par accord (pas de dead : 1re mesure d'un run de 1).
        assert_eq!(basses.len(), 2, "1 note par accord d'1 temps, got {}", basses.len());
        assert_eq!(basses[0].pitch, 28, "fondamentale Em");
        assert_eq!(basses[1].pitch, 24, "fondamentale C");
        assert!((basses[0].start_time - 0.0).abs() < 1e-9);
        assert!((basses[1].start_time - 1.0).abs() < 1e-9);
        for n in &basses {
            assert!(n.start_time + n.duration <= 2.0 + 1e-6,
                "pas de débordement (note à {})", n.start_time);
        }
    }

    /// Note sourde du walking : une note très grave et très courte, placée
    /// 1 triolet de croche (1/3 de temps) avant une noire, une mesure sur
    /// deux (toutes les 2 mesures) — jamais sur la 1re mesure d'un run.
    #[test]
    fn walking_note_sourde_toutes_les_2_mesures() {
        let cfg = cfg_test(); // walking: true
        // Run de 4 mesures identiques (1:Cmajx4) : sourdes attendues aux
        // mesures 2 et 4 uniquement (une toutes les 2 mesures).
        let notes_arrays = vec![
            vec![48, 60, 64, 67],
            vec![48, 60, 64, 67],
            vec![48, 60, 64, 67],
            vec![48, 60, 64, 67],
        ];
        let beats = vec![4.0, 4.0, 4.0, 4.0];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        // 16 notes de walking + 2 notes sourdes (durée 0.125 = ghost note)
        let is_dead = |n: &&CustomNote| (n.duration - crate::reggae::ReggaeVars::default().bass_ghost_dur).abs() < 1e-9;
        assert_eq!(basses.iter().filter(|n| n.pitch >= 20 && !is_dead(n)).count(), 16);
        let dead: Vec<_> = basses.iter().filter(|n| is_dead(n)).collect();
        assert_eq!(dead.len(), 2, "une note sourde toutes les 2 mesures (mesures 2 et 4)");
        for d in &dead {
            assert!((d.duration - crate::reggae::ReggaeVars::default().bass_ghost_dur).abs() < 1e-9, "note sourde très courte");
            // Vélocité FORTE : la ghost se frappe (claquement) mais reste
            // sourde grâce à sa durée très courte et sa hauteur grave.
            assert_eq!(d.velocity, sc(100, crate::reggae::ReggaeVars::default().bass_ghost_vel.min(127) as u8), "vélocité de la ghost");
            // Hauteur dans la tessiture basse (octave sous la ligne, clampée).
            assert!(d.pitch >= crate::walking::MIN_NOTE && d.pitch <= crate::walking::MAX_NOTE, "tessiture basse");
            // La noire visée est 1 triolet de croche APRÈS la note sourde :
            // elle tombe sur un temps entier (noire) de la grille.
            let noire = d.start_time + DEAD_NOTE_OFFSET;
            assert!((noire - noire.round()).abs() < 1e-9, "1 triolet de croche avant une noire");
            let mi = (noire as u32) / 4; // index de mesure (0-based)
            assert!(mi == 1 || mi == 3, "mesures 2 et 4 uniquement");
            // Aucune note de basse ne chevauche la ghost : la note précédente
            // est raccourcie pour finir avant elle (la noire suivante attaque nette).
            for n in basses.iter().filter(|n| !is_dead(n)) {
                assert!(n.start_time + n.duration <= d.start_time + 1e-6
                    || n.start_time >= d.start_time + d.duration - 1e-6,
                    "chevauchement ghost/note de walking");
            }
            // Règle d'Eric : la note précédant la ghost n'est pas une noire
            // pleine — durée = noire − 1 triolet de croches (2/3 de temps),
            // elle s'arrête pile quand la ghost commence.
            let prev = basses.iter().find(|n|
                (n.start_time - (d.start_time - DEAD_NOTE_PREV_DURATION)).abs() < 1e-6);
            assert!(prev.is_some(), "note précédant la ghost présente");
            assert!((prev.unwrap().duration - DEAD_NOTE_PREV_DURATION).abs() < 1e-9,
                "durée = 2/3 (noire − 1 triolet de croches)");
        }
        // Aucune note sourde avant la 1re mesure du run ni hors du run.
        assert!(basses.iter().all(|n| !is_dead(n)
            || n.start_time >= 4.0 - DEAD_NOTE_OFFSET));
    }

    /// Piano GM (program 0) sur les nappes : accords PLAQUÉS façon comping
    /// — majoritairement sur le temps 1, sinon autre temps ou 3e triolet de
    /// croche (t + 2/3, comme la ghost mais indépendant). GÉNÉRATEUR-HÔTE :
    /// les mesures de FILL font respirer le piano (pas de plaqué) et les
    /// débuts de phrase forcent le plaqué au temps 1. Déterministe.
    /// Les paramètres de GHOST de la basse (ReggaeVars — demande Eric
    /// 24/09/2026) pilotent densité, durée et vélocité des notes sourdes :
    /// 0 = aucune, 1 = toutes les mesures, 3 = une sur trois. Défauts
    /// inchangés (2 / 127 / 0.125) → aucun impact sur les rendus existants.
    #[test]
    fn walking_ghost_densite_et_nuance_parametrables() {
        let notes_arrays = vec![
            vec![48, 60, 64, 67], vec![48, 60, 64, 67],
            vec![48, 60, 64, 67], vec![48, 60, 64, 67],
        ];
        let beats = vec![4.0, 4.0, 4.0, 4.0];
        let compte = |vars_fn: fn(&mut crate::reggae::ReggaeVars)| {
            let mut cfg = cfg_test();
            vars_fn(&mut cfg.reggae);
            let dur = cfg.reggae.bass_ghost_dur;
            generate_notes(&notes_arrays, &beats, &cfg)
                .iter()
                .filter(|n| n.channel == CH_BASS && (n.duration - dur).abs() < 1e-9)
                .count()
        };
        assert_eq!(compte(|_| {}), 2, "défaut : une ghost toutes les 2 mesures");
        assert_eq!(compte(|v| v.bass_ghost_every = 0), 0, "0 = aucune ghost");
        assert!(compte(|v| v.bass_ghost_every = 1) >= 3, "1 = (quasi) toutes les mesures");
        assert_eq!(compte(|v| v.bass_ghost_every = 3), 1, "3 = une sur trois");

        // Durée et vélocité réglées : la ghost est identifiable à sa durée et
        // porte la vélocité demandée.
        let mut cfg = cfg_test();
        cfg.reggae.bass_ghost_dur = 0.25;
        cfg.reggae.bass_ghost_vel = 64;
        cfg.reggae.bass_ghost_every = 1;
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let ghosts: Vec<_> = out.iter()
            .filter(|n| n.channel == CH_BASS && (n.duration - 0.25).abs() < 1e-9)
            .collect();
        assert!(ghosts.len() >= 3, "ghosts toutes les mesures : {}", ghosts.len());
        for g in ghosts {
            assert_eq!(g.velocity, sc(100, 64), "vélocité réglée appliquée");
        }
    }

    #[test]
    fn nappes_piano_plaquent_en_comping() {
        let mut cfg = cfg_test();
        for t in &mut cfg.tracks {
            if t.channel == CH_STR { t.program = 0; } // piano GM
        }
        cfg.seed = Some(42); // déterministe
        // 40 mesures identiques : un plaqué par accord, positions valides,
        // majorité sur le temps 1, durée courte (plaqué piano).
        let notes_arrays = vec![vec![48, 60, 64, 67]; 40];
        let beats = vec![4.0; 40];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let nappes: Vec<_> = out.iter().filter(|n| n.channel == CH_STR).collect();
        let mut starts: Vec<f64> = nappes.iter()
            .map(|n| (n.start_time * 1000.0).round() / 1000.0).collect();
        starts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        starts.dedup();
        // Générateur-hôte : un plaqué par accord SAUF sur les mesures de
        // FILL (le pianiste respire pendant la descente de la drums) ;
        // l'espacement (règle 1) peut en sauter d'autres. Le host a son
        // propre seed STABLE (mix64 du seed d'origine — jamais muté).
        let host_seed = crate::render::mix64(42);
        let n_fill = (0..40).filter(|&m| crate::host::host_events(host_seed, m).fill).count();
        assert!(starts.len() >= 30 && starts.len() <= 40 - n_fill,
            "plaqués plausibles ({} sur 40, {} fills)", starts.len(), n_fill);
        // Lien événementiel : AUCUN plaqué dont la mesure D'APPARTENANCE est
        // un fill. (Un PICKUP a sa position dans la mesure précédente mais
        // appartient à l'accord de la mesure suivante.)
        let appartient = |s: f64| -> u32 {
            let pos = s % 4.0;
            if (pos - (4.0 - 1.0 / 3.0)).abs() < 0.01 {
                (s / 4.0).floor() as u32 + 1 // pickup → mesure suivante
            } else {
                (s / 4.0).floor() as u32
            }
        };
        for &s in &starts {
            assert!(!crate::host::host_events(host_seed, appartient(s)).fill,
                "pas de plaqué pendant un fill (mes {})", appartient(s));
        }
        // Début de phrase (m % 8 == 0) : plaqué au temps 1 GARANTI (repère
        // fort du host — la drums marque le coup, le piano plaque).
        for m in (0..40).step_by(8) {
            let s = m as f64 * 4.0;
            assert!(starts.iter().any(|x| (x - s).abs() < 1e-6),
                "plaqué au temps 1 en début de phrase (mes {m})");
        }
        let t1 = starts.iter().filter(|s| (**s % 4.0).abs() < 1e-6).count();
        assert!(t1 > starts.len() / 2, "le temps 1 reste dominant ({t1}/{})", starts.len());
        // Règle 1 : jamais deux plaqués trop proches (espacement ≥ 2 temps).
        for w in starts.windows(2) {
            assert!(w[1] - w[0] >= crate::render::PIANO_MIN_GAP - 1e-6,
                "espacement minimal entre plaqués : {} -> {}", w[0], w[1]);
        }
        for n in &nappes {
            let pos = n.start_time % 4.0;
            let ok = (pos - pos.round()).abs() < 1e-9
                || {
                    let t = pos.floor();
                    (pos - (t + 2.0 / 3.0)).abs() < 1e-9
                };
            assert!(ok, "position rythmique valide : {pos}");
            assert!(n.start_time >= 0.0, "pas de note avant le début");
            // Durée : sec (0.5), maintenu 1.5, ou pickup maintenu 4/3.
            assert!(n.duration > 0.0 && n.duration <= 2.0, "durée de plaqué plausible");
        }
    }

    /// Règle 2 : avant un changement d'accord, la walking joue déjà l'accord
    /// suivant dès le 3e temps → le pianiste ne plaque PAS en 2e partie de
    /// mesure (pos ≥ 2.0) quand la mesure est suivie d'un accord DIFFÉRENT —
    /// sauf le PICKUP (1 triolet de croche avant le temps 1, position 3.667
    /// de la mesure précédente) qui joue l'accord de la mesure courante.
    #[test]
    fn nappes_piano_pas_de_plaque_en_2e_partie_avant_changement() {
        let mut cfg = cfg_test();
        for t in &mut cfg.tracks {
            if t.channel == CH_STR { t.program = 0; } // piano GM
        }
        // Alternance Cmaj / Fmaj : chaque accord (sauf le dernier) est suivi
        // d'un accord différent → plaqués normaux limités à la 1re moitié.
        let notes_arrays = vec![
            vec![48, 60, 64, 67], vec![41, 44, 48, 51],
            vec![48, 60, 64, 67], vec![41, 44, 48, 51],
            vec![48, 60, 64, 67], vec![41, 44, 48, 51],
            vec![48, 60, 64, 67], vec![41, 44, 48, 51],
            vec![48, 60, 64, 67], vec![41, 44, 48, 51],
            vec![48, 60, 64, 67], vec![41, 44, 48, 51],
        ];
        let beats = vec![4.0; 12];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let nappes: Vec<_> = out.iter().filter(|n| n.channel == CH_STR).collect();
        assert!(!nappes.is_empty());
        // Les chord tones joués sont les voicings REGROUPÉS (registre médian).
        // ⚠️ Les deux voicings peuvent PARTAGER des hauteurs (C4 dans Cmaj et
        // Gmaj/B) : la reconnaissance se fait sur l'ENSEMBLE des hauteurs du
        // plaqué (notes simultanées), pas note à note.
        let mut cmaj = voicing_regroupe(&[60, 64, 67]);
        let mut gmaj = voicing_regroupe(&[44, 48, 51]);
        cmaj.sort_unstable();
        gmaj.sort_unstable();
        // Regrouper les notes simultanées en ACCORDS (clé = position exacte).
        let mut groupes: Vec<(f64, Vec<u8>)> = Vec::new();
        for n in nappes.iter().filter(|n| n.start_time < 44.0) {
            match groupes.iter_mut().find(|(k, _)| (k - n.start_time).abs() < 1e-9) {
                Some((_, ps)) => ps.push(n.pitch),
                None => groupes.push((n.start_time, vec![n.pitch])),
            }
        }
        // Dernier accord (44.0-48.0) : pas d'accord suivant → exempté.
        for (start, mut pitches) in groupes {
            let mesure = (start / 4.0).floor() as usize;
            let pos = start % 4.0;
            pitches.sort_unstable();
            let (attendu, suivant) = if mesure % 2 == 0 {
                (&cmaj, &gmaj)
            } else {
                (&gmaj, &cmaj)
            };
            if &pitches == attendu {
                // Plaqué normal de cette mesure : pas de 2e partie avant
                // un changement d'accord.
                assert!(pos < 2.0,
                    "plaqué normal en 2e partie avant changement (mesure {mesure}, pos {pos})");
            } else {
                // Pickup : joue l'accord de la mesure suivante, placé 1
                // triolet de croche avant son temps 1.
                assert_eq!(&pitches, suivant, "accord inattendu au plaqué {start}");
                assert!((pos - (3.0 + 2.0 / 3.0)).abs() < 1e-6,
                    "pickup à 1 triolet avant le temps 1 (pos {pos})");
            }
        }
    }

    /// Nappes NON-piano : l'ancien comportement (notes tenues) est conservé.
    #[test]
    fn nappes_non_piano_restent_tenues() {
        let cfg = cfg_test(); // piste nappes program 1 (pas piano)
        let notes_arrays = vec![vec![48, 60, 64, 67], vec![41, 44, 48, 51]];
        let beats = vec![4.0, 4.0];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let nappes: Vec<_> = out.iter().filter(|n| n.channel == CH_STR).collect();
        assert_eq!(nappes.len(), 6, "3 chord tones × 2 accords");
        assert!(nappes.iter().all(|n| (n.duration - 4.0).abs() < 1e-9),
            "nappes tenues sur toute la durée");
        assert!(nappes.iter().all(|n| (n.start_time % 4.0).abs() < 1e-9),
            "plaquées au temps 1");
    }

    /// Seed aléatoire GLOBAL : varie d'un appel à l'autre (d'où la variété
    /// des rendus) ; avec `cfg.seed = Some(n)` le rendu est strictement
    /// déterministe (tests, cohérence PianoRoll ↔ audio côté frontend).
    #[test]
    fn seed_aleatoire_varie_et_seed_fixe_deterministe() {
        // Aléatoire : sur 3 appels, au moins 2 valeurs distinctes.
        let a = random_seed();
        let b = random_seed();
        let c = random_seed();
        assert!(a != b || b != c, "le seed aléatoire doit varier ({a}, {b}, {c})");

        // Déterministe : même seed → mêmes notes (walking + comping piano).
        let mut cfg = cfg_test();
        for t in &mut cfg.tracks {
            if t.channel == CH_STR { t.program = 0; } // piano GM
        }
        cfg.seed = Some(42);
        let notes_arrays = vec![vec![48, 60, 64, 67], vec![41, 44, 48, 51]];
        let beats = vec![4.0, 4.0];
        let n1 = generate_notes(&notes_arrays, &beats, &cfg);
        let n2 = generate_notes(&notes_arrays, &beats, &cfg);
        assert_eq!(n1.len(), n2.len(), "même seed → même nombre de notes");
        for (x, y) in n1.iter().zip(n2.iter()) {
            assert_eq!(x.start_time, y.start_time);
            assert_eq!(x.pitch, y.pitch);
            assert_eq!(x.duration, y.duration);
        }
    }

    /// JAZZ : les pistes LEAD et ACCENT restent VIERGES (règle Eric) — le
    /// style laisse la walking bass, le comping piano et la drums jouer.
    #[test]
    fn jazz_lead_et_accent_vierges() {
        let mut cfg = cfg_test();
        cfg.pattern = "jazz".into();
        cfg.seed = Some(42);
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        assert!(out.iter().all(|n| n.channel != CH_LEAD && n.channel != CH_ACC),
            "aucune note lead ni accent en jazz");
        // Les autres pistes jouent bien (basse, nappes, drums).
        assert!(out.iter().any(|n| n.channel == CH_BASS), "basse présente");
        assert!(out.iter().any(|n| n.channel == CH_DRUMS), "drums présentes");
        // Hors jazz, l'accent 2&4 et le lead restent générés.
        let mut cfg2 = cfg_test();
        cfg2.seed = Some(42);
        let out2 = generate_notes(&notes_arrays, &beats, &cfg2);
        assert!(out2.iter().any(|n| n.channel == CH_ACC), "accent 2&4 en rock");
        assert!(out2.iter().any(|n| n.channel == CH_LEAD), "lead en rock");
    }

    /// Pattern JAZZ : les drums suivent la structure 8 mesures de référence
    /// (WalkingBassline.json) — ride 59 sur les 4 temps, pedal HH 44 sur 2&4,
    /// snare comping UNIQUEMENT sur contretemps/triolets, crash + kick au
    /// début des phrases de 8 mesures, durées en tiers. Le JEU (densité du
    /// comping, ornements du ride) varie avec le seed.
    #[test]
    fn drums_jazz_pattern_8_mesures() {
        let mut cfg = cfg_test();
        cfg.pattern = "jazz".into();
        cfg.seed = Some(42); // déterministe
        // 8 mesures : cycle complet généré.
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let drums: Vec<_> = out.iter().filter(|n| n.channel == CH_DRUMS).collect();
        assert!(!drums.is_empty(), "les drums jazz doivent jouer");
        // Ride 59 sur les 4 temps de la 1re mesure (0, 1, 2, 3 ± jitter).
        for t in 0..4 {
            assert!(drums.iter().any(|n| n.pitch == 59 && (n.start_time - t as f64).abs() < 0.1),
                "ride au temps {}", t + 1);
        }
        // Pedal HH 44 aux temps 2 et 4.
        assert!(drums.iter().any(|n| n.pitch == 44 && (n.start_time - 1.0).abs() < 0.1),
            "pedal HH temps 2");
        assert!(drums.iter().any(|n| n.pitch == 44 && (n.start_time - 3.0).abs() < 0.1),
            "pedal HH temps 4");
        // Snare comping : uniquement sur contretemps/triolets (jamais les temps).
        let snare_pos: Vec<i32> = drums.iter().filter(|n| n.pitch == 38)
            .map(|n| ((n.start_time % 4.0) * 12.0).round() as i32 % 12).collect();
        assert!(!snare_pos.is_empty(), "le snare comping doit jouer");
        assert!(snare_pos.iter().all(|r| matches!(r, 1 | 2 | 4 | 5 | 7 | 8 | 10 | 11)),
            "snare comping sur contretemps uniquement : {snare_pos:?}");
        // Début de phrase (mes 2 du cycle, abs 8.0) : kick bomb à 10.67 et
        // crash à 11.0 (± jitter).
        assert!(drums.iter().any(|n| n.pitch == 49 && (n.start_time - 11.0).abs() < 0.1),
            "crash début de phrase");
        assert!(drums.iter().any(|n| n.pitch == 36 && (n.start_time - 10.67).abs() < 0.15),
            "kick bomb début de phrase");
        // 16 mesures → le cycle se répète, aucun coup hors bornes (jitter inclus).
        let notes_arrays = vec![vec![48, 60, 64, 67]; 16];
        let beats = vec![4.0; 16];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let drums: Vec<_> = out.iter().filter(|n| n.channel == CH_DRUMS).collect();
        assert!(drums.iter().all(|n| n.start_time >= -0.05 && n.start_time + n.duration <= 64.5 + 1e-9),
            "aucun coup hors bornes (jitter inclus)");
    }

    /// Les drums varient avec le seed (humanisation) — comme la walking et
    /// le comping piano.
    #[test]
    fn drums_varient_avec_le_seed() {
        let mut cfg = cfg_test();
        cfg.pattern = "jazz".into();
        let notes_arrays = vec![vec![48, 60, 64, 67]; 4];
        let beats = vec![4.0; 4];
        cfg.seed = Some(1);
        let d1 = generate_notes(&notes_arrays, &beats, &cfg);
        cfg.seed = Some(2);
        let d2 = generate_notes(&notes_arrays, &beats, &cfg);
        let sig = |d: &[CustomNote]| -> Vec<(i64, u8, u8)> {
            d.iter().filter(|n| n.channel == CH_DRUMS)
                .map(|n| ((n.start_time * 1000.0) as i64, n.pitch, n.velocity))
                .collect()
        };
        assert_ne!(sig(&d1), sig(&d2), "les drums doivent varier avec le seed");
    }

    /// Pompe LEAD en REGGAE : positionnée sur le 3e triolet (t + 2/3) comme
    /// dans R.json (canal 0, positions 0.667/1.667/2.667/3.667), durée 1/12 —
    /// au lieu du contretemps 1/2 (durée 1/16) des autres styles.
    #[test]
    fn lead_pompe_reggae_sur_3e_triolet() {
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        let notes_arrays = vec![vec![48, 60, 64, 67]; 2];
        let beats = vec![4.0, 4.0];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let leads: Vec<_> = out.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert_eq!(leads.len(), 24, "2 mesures × 4 temps × 3 chord tones");
        // Position DANS le temps = 2/3 (3e triolet), quel que soit le temps.
        assert!(leads.iter().all(|n| (n.start_time % 1.0 - 2.0 / 3.0).abs() < 1e-9),
            "pompe sur le 3e triolet");
        assert!(leads.iter().all(|n| (n.duration - 1.0 / 12.0).abs() < 1e-9),
            "durée 1/12 (R.json)");
        // Autres styles — BINAIRE : contretemps 1/2 et durée 1/16 ; TERNAIRE :
        // 3e triolet (le groove agit désormais sur TOUS les styles).
        let mut cfg2 = cfg_test(); // rock
        cfg2.groove = "binaire".into();
        let out2 = generate_notes(&notes_arrays, &beats, &cfg2);
        let leads2: Vec<_> = out2.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(leads2.iter().any(|n| (n.start_time % 1.0 - 0.5).abs() < 1e-9),
            "rock binaire : contretemps 1/2 présent");
        let mut cfg3 = cfg_test(); // rock ternaire
        cfg3.groove = "ternaire".into();
        let out3 = generate_notes(&notes_arrays, &beats, &cfg3);
        let leads3: Vec<_> = out3.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(leads3.iter().any(|n| (n.start_time % 1.0 - 2.0 / 3.0).abs() < 1e-9),
            "rock ternaire : le lead doit swinguer (3e triolet présent)");
    }

    /// ANNEXE — reconnaissance des annotations `** …` du champ d'édition.
    #[test]
    fn annotations_musicales_reconnues() {
        assert_eq!(annot_kind("FILL DRUMS"), AnnotKind::Fill);
        assert_eq!(annot_kind("fill"), AnnotKind::Fill);
        assert_eq!(annot_kind("Roll toms"), AnnotKind::Fill);
        assert_eq!(annot_kind("BREAK"), AnnotKind::Break);
        assert_eq!(annot_kind("stop"), AnnotKind::Break);
        assert_eq!(annot_kind("tacet"), AnnotKind::Break);
        // Paroles libres → ignorées (le générateur ne doit rien déclencher).
        assert_eq!(annot_kind("Bébé je t'aime"), AnnotKind::None);
        assert_eq!(annot_kind(""), AnnotKind::None);
        // MOT ENTIER : « ROLL » ne matche pas « ROLLING STONE ».
        assert_eq!(annot_kind("Rolling Stone"), AnnotKind::None);
        assert_eq!(annot_kind("Whiter Shade"), AnnotKind::None);
    }

    /// ANNEXE — vocabulaire ÉTENDU (noyau + jeu/instrumentation, règle
    /// Eric 11/09/2026) : reconnaissance mot entier, insensible à la casse
    /// ET aux accents.
    #[test]
    fn annotations_etendues_reconnues() {
        assert_eq!(annot_kind("DRUMS ONLY"), AnnotKind::DrumsOnly);
        assert_eq!(annot_kind("Batterie seule"), AnnotKind::DrumsOnly);
        assert_eq!(annot_kind("NO DRUMS"), AnnotKind::NoDrums);
        assert_eq!(annot_kind("Sans batt"), AnnotKind::NoDrums);
        assert_eq!(annot_kind("BUILD"), AnnotKind::Build);
        assert_eq!(annot_kind("build-up"), AnnotKind::Build);
        assert_eq!(annot_kind("Montée"), AnnotKind::Build);
        assert_eq!(annot_kind("crescendo"), AnnotKind::Build);
        assert_eq!(annot_kind("DROP"), AnnotKind::Drop);
        assert_eq!(annot_kind("shot"), AnnotKind::Shot);
        assert_eq!(annot_kind("SOLO"), AnnotKind::Solo);
        assert_eq!(annot_kind("Vamp"), AnnotKind::Vamp);
        assert_eq!(annot_kind("STAB"), AnnotKind::Stab);
        assert_eq!(annot_kind("Riff couplet"), AnnotKind::Riff);
        // Le plus spécifique l'emporte : « DRUMS ONLY » n'est pas un BREAK.
        assert_ne!(annot_kind("DRUMS ONLY"), AnnotKind::Break);
    }

    /// STRUCTURE — drapeaux ÉTENDUS par mesure + helpers d'effet.
    #[test]
    fn struct_flags_annotations_etendues() {
        let mut cfg = cfg_test();
        cfg.structure = vec![
            StructEv { beat: 4.0, mark: Some("DRUMS ONLY".into()), tag: None, ..Default::default() }, // m1
            StructEv { beat: 8.0, mark: Some("NO DRUMS".into()), tag: None, ..Default::default() },   // m2
            StructEv { beat: 12.0, mark: Some("BUILD".into()), tag: None, ..Default::default() },     // m3
            StructEv { beat: 16.0, mark: Some("SHOT".into()), tag: None, ..Default::default() },      // m4
            StructEv { beat: 20.0, mark: Some("SOLO".into()), tag: None, ..Default::default() },      // m5
            StructEv { beat: 24.0, mark: Some("STAB".into()), tag: None, ..Default::default() },      // m6
        ];
        let f1 = cfg.struct_flags(1, 4.0);
        assert!(f1.drums_only && f1.melodic_muted() && !f1.drums_muted());
        let f2 = cfg.struct_flags(2, 4.0);
        assert!(f2.no_drums && f2.drums_muted() && !f2.melodic_muted());
        assert!(cfg.struct_flags(3, 4.0).build);
        let f4 = cfg.struct_flags(4, 4.0);
        assert!(f4.shot && f4.melodic_muted() && f4.drums_muted());
        assert!(cfg.struct_flags(5, 4.0).solo);
        assert!(cfg.struct_flags(6, 4.0).stab);
        // Une annotation inconnue reste inerte.
        assert_eq!(cfg.struct_flags(7, 4.0), StructFlags::default());
    }

    /// NOUVEAUTES — `annot_kind` reconnaît NO SKANK, NO BASS et NAPPES.
    #[test]
    fn annot_kind_no_skank_no_bass_nappes() {
        assert_eq!(annot_kind("NO SKANK"), AnnotKind::NoSkank);
        assert_eq!(annot_kind("no skank"), AnnotKind::NoSkank);
        assert_eq!(annot_kind("** NO SKANK"), AnnotKind::NoSkank);
        assert_eq!(annot_kind("NO BASS"), AnnotKind::NoBass);
        assert_eq!(annot_kind("** No Bass"), AnnotKind::NoBass);
        assert_eq!(annot_kind("NAPPES"), AnnotKind::Nappes);
        assert_eq!(annot_kind("NAPPES PAD"), AnnotKind::Nappes);
        // Variantes underscore / tiret (mêmes précautions que le frontend).
        assert_eq!(annot_kind("NO_SKANK"), AnnotKind::NoSkank);
        assert_eq!(annot_kind("NO-SKANK"), AnnotKind::NoSkank);
        assert_eq!(annot_kind("NO_BASS"), AnnotKind::NoBass);
        assert_eq!(annot_kind("NAPPES_PAD"), AnnotKind::Nappes);
        // « NO BASS » n'est pas confondu avec « NO DRUMS ».
        assert_ne!(annot_kind("NO BASS"), AnnotKind::NoDrums);
    }

    /// NOUVEAUTES — drapeaux par mesure + catalogue.
    #[test]
    fn struct_flags_no_skank_no_bass_nappes() {
        let mut cfg = cfg_test();
        cfg.structure = vec![
            StructEv { beat: 4.0, mark: Some("NO SKANK".into()), tag: None, ..Default::default() },
            StructEv { beat: 8.0, mark: Some("NO BASS".into()), tag: None, ..Default::default() },
            StructEv { beat: 12.0, end_beat: Some(16.0), mark: Some("NAPPES".into()), tag: None, ..Default::default() },
        ];
        assert!(cfg.struct_flags(1, 4.0).no_skank);
        assert!(cfg.struct_flags(2, 4.0).no_bass);
        let f = cfg.struct_flags(3, 4.0);
        assert!(f.nappes && !f.melodic_muted() && !f.drums_muted());
        // Aucune de ces annotations ne coupe le MÉLODIQUE entier.
        assert!(!cfg.struct_flags(1, 4.0).melodic_muted());
        assert!(!cfg.struct_flags(2, 4.0).melodic_muted());
        // Programme du son tenu : violons par défaut, Pad 2 (warm) avec « PAD ».
        assert_eq!(nappes_tag_program(&cfg.structure), Some(NAPPES_PROG_VIOLONS));
        let pad = vec![StructEv { beat: 0.0, mark: Some("NAPPES PAD".into()), ..Default::default() }];
        assert_eq!(nappes_tag_program(&pad), Some(NAPPES_PROG_PAD));
        assert_eq!(nappes_tag_program(&[]), None);
    }

    /// NOUVEAUTES — le générateur coupe la pompe du lead (NO SKANK) et la
    /// basse (NO BASS) sur leur plage, SANS toucher au reste.
    #[test]
    fn generate_notes_no_skank_no_bass_coupent_les_pistes() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let mut cfg = cfg_test();
        cfg.structure = vec![
            StructEv { beat: 4.0, mark: Some("NO SKANK".into()), tag: None, ..Default::default() }, // m1
            StructEv { beat: 8.0, mark: Some("NO BASS".into()), tag: None, ..Default::default() },  // m2
        ];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let in_bar = |ch: u8, b0: f64| {
            out.iter().any(|n| n.channel == ch && n.start_time >= b0 && n.start_time < b0 + 4.0)
        };
        // Lead coupé en m1, présent en m0.
        assert!(in_bar(CH_LEAD, 0.0), "lead présent avant la balise");
        assert!(!in_bar(CH_LEAD, 4.0), "NO SKANK : pompe du lead coupée (m1)");
        // Accent coupé aussi sur la plage (règle Eric 06/10).
        assert!(in_bar(CH_ACC, 0.0), "accent présent avant la balise");
        assert!(!in_bar(CH_ACC, 4.0), "NO SKANK : canal Accent coupé (m1)");
        // Basse coupée en m2, présente en m3 (run d'accords identiques filtré
        // mesure par mesure).
        assert!(!in_bar(CH_BASS, 8.0), "NO BASS : basse coupée (m2)");
        assert!(in_bar(CH_BASS, 12.0), "basse présente après la balise (m3)");
    }

    /// NO SKANK coupe la POMPE mais PRÉSERVE un éventuel RIFF (canal lead).
    #[test]
    fn no_skank_coupe_la_pompe_mais_garde_le_riff() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 4];
        let beats = vec![4.0; 4];
        let lead_count = |structure: Vec<StructEv>| {
            let mut cfg = cfg_test();
            cfg.reggae.riff_human = 0;
            cfg.structure = structure;
            generate_notes(&notes_arrays, &beats, &cfg)
                .iter()
                .filter(|n| n.channel == CH_LEAD)
                .count()
        };
        // NO SKANK seul sur toute la plage : aucune note lead (pompe coupée).
        let sans = lead_count(vec![StructEv {
            beat: 0.0, end_beat: Some(16.0), mark: Some("NO SKANK".into()), tag: None, ..Default::default()
        }]);
        assert_eq!(sans, 0, "NO SKANK : la pompe est coupée");
        // NO SKANK + RIFF : le motif reste joué sur le canal lead.
        let avec = lead_count(vec![
            StructEv { beat: 0.0, end_beat: Some(16.0), mark: Some("NO SKANK".into()), tag: None, ..Default::default() },
            StructEv { beat: 0.0, mark: Some("RIFF".into()), tag: None, ..Default::default() },
        ]);
        assert!(avec > 0, "NO SKANK : le RIFF doit rester (obtenu {avec})");
    }

    /// NOUVEAUTES — la balise `<NAPPES>` force la piste Nappes (canal 3)
    /// même si ELLE EST ABSENTE, avec un son TENU (durée = accord) dans sa
    /// plage uniquement.
    #[test]
    fn generate_notes_nappes_force_la_piste_meme_absente() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 4];
        let beats = vec![4.0; 4];
        let mut cfg = cfg_test();
        cfg.tracks.retain(|t| t.channel != CH_STR); // piste Nappes SUPPRIMÉE
        // Sans balise : aucune note nappes.
        let out0 = generate_notes(&notes_arrays, &beats, &cfg);
        assert!(!out0.iter().any(|n| n.channel == CH_STR), "sans balise : nappes muettes");
        // <NAPPES> sur la plage m1..m3 : notes TENUES sur CH_STR.
        cfg.structure = vec![StructEv {
            beat: 4.0, end_beat: Some(12.0), mark: Some("NAPPES".into()), tag: None, ..Default::default()
        }];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let nappes: Vec<&CustomNote> = out.iter().filter(|n| n.channel == CH_STR).collect();
        assert!(!nappes.is_empty(), "balise <NAPPES> : nappes attendues");
        assert!(nappes.iter().all(|n| n.start_time >= 4.0 && n.start_time < 12.0),
            "nappes uniquement dans la plage");
        assert!(nappes.iter().any(|n| (n.duration - 4.0).abs() < 1e-9),
            "accord TENU sur la mesure");
        // Même sur une piste Nappes PIANO (program 0), `<NAPPES>` reste
        // LEGATO (accord tenu) — jamais le comping plaqué/espacé.
        let mut cfg2 = cfg_test();
        for t in cfg2.tracks.iter_mut() {
            if t.channel == CH_STR { t.program = 0; }
        }
        cfg2.structure = vec![StructEv {
            beat: 4.0, end_beat: Some(12.0), mark: Some("NAPPES".into()), tag: None, ..Default::default()
        }];
        let out2 = generate_notes(&notes_arrays, &beats, &cfg2);
        let n2: Vec<&CustomNote> = out2
            .iter()
            .filter(|n| n.channel == CH_STR && n.start_time >= 4.0 && n.start_time < 12.0)
            .collect();
        assert!(!n2.is_empty(), "NAPPES piano : nappes attendues");
        assert!(n2.iter().all(|n| (n.duration - 4.0).abs() < 1e-9),
            "NAPPES : accords TENUS (legato) même en piste piano");
    }

    /// NOUVEAUTES — conduite de voix des nappes : chaque note est placée à
    /// l'octave la plus proche du voicing précédent (renversement choisi).
    #[test]
    fn pad_voicing_conduite_de_voix() {
        let c = voicing_regroupe(&[60, 64, 67]); // C E G
        assert_eq!(pad_voicing(&c, None), c, "sans précédent : inchangé");
        assert_eq!(pad_voicing(&[], Some(&[48])), Vec::<u8>::new());
        let prev = vec![48u8, 52, 55];
        let v = pad_voicing(&c, Some(&prev));
        assert_eq!(v.len(), 3);
        for pc in [0u8, 4, 7] {
            assert!(v.iter().any(|&p| p % 12 == pc), "classe {pc} absente");
        }
        assert!(v.iter().all(|&p| (48..=84).contains(&p)), "hors fenêtre de registre");
        // Le voicing conduit colle au précédent : distance nulle ici.
        assert_eq!(v, vec![48u8, 52, 55], "renversement au plus près du précédent");
    }

    /// STRUCTURE — DROP = retour PLEIN : annule les réductions de la mesure.
    #[test]
    fn drop_annule_les_reductions() {
        let mut cfg = cfg_test();
        cfg.structure = vec![
            StructEv { beat: 0.0, mark: Some("BREAK".into()), tag: None, ..Default::default() },
            StructEv { beat: 0.0, mark: Some("DROP".into()), tag: None, ..Default::default() },
        ];
        let f = cfg.struct_flags(0, 4.0);
        assert!(f.drop && !f.brk && !f.melodic_muted() && !f.drums_muted());
    }

    /// STRUCTURE — le générateur réagit au vocabulaire ÉTENDU : DRUMS ONLY
    /// (mélodique muet), NO DRUMS (batterie muette), SHOT (crash + silence),
    /// BUILD (densification).
    #[test]
    fn generate_notes_reagit_aux_annotations_etendues() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.groove = "binaire".into();
        cfg.structure = vec![
            StructEv { beat: 0.0, mark: Some("DRUMS ONLY".into()), tag: None, ..Default::default() }, // m0
            StructEv { beat: 4.0, mark: Some("NO DRUMS".into()), tag: None, ..Default::default() },   // m1
            StructEv { beat: 8.0, mark: Some("SHOT".into()), tag: None, ..Default::default() },       // m2
            StructEv { beat: 12.0, mark: Some("BUILD".into()), tag: None, ..Default::default() },     // m3
        ];
        let out = generate_notes(&notes_arrays, &beats, &cfg);

        // m0 DRUMS ONLY : batterie présente, mélodique muet.
        assert!(out.iter().any(|n| n.channel == CH_DRUMS
            && n.start_time >= 0.0 && n.start_time < 4.0), "drums only : batterie attendue");
        assert!(!out.iter().any(|n| [CH_LEAD, CH_ACC, CH_BASS, CH_STR].contains(&n.channel)
            && n.start_time >= 0.0 && n.start_time < 4.0), "drums only : mélodique muet");
        // m1 NO DRUMS : mélodique présent, batterie muette.
        assert!(out.iter().any(|n| n.channel == CH_BASS
            && n.start_time >= 4.0 && n.start_time < 8.0), "no drums : basse attendue");
        assert!(!out.iter().any(|n| n.channel == CH_DRUMS
            && n.start_time >= 4.0 && n.start_time < 8.0), "no drums : batterie muette");
        // m2 SHOT : SEUL le crash (49) survit sur la mesure.
        assert!(out.iter().any(|n| n.channel == CH_DRUMS && n.pitch == 49
            && n.start_time >= 8.0 && n.start_time < 12.0), "shot : crash attendu");
        assert!(out.iter().filter(|n| n.start_time >= 8.0 && n.start_time < 12.0)
            .all(|n| n.channel == CH_DRUMS && n.pitch == 49), "shot : silence autour du crash");
        // m3 BUILD : densification — au moins 3 caisse claire (38).
        let snares = out.iter().filter(|n| n.channel == CH_DRUMS && n.pitch == 38
            && n.start_time >= 12.0 && n.start_time < 16.0).count();
        assert!(snares >= 3, "build : densification attendue (obtenu {snares})");
    }

    /// STRUCTURE — jeu/instrumentation : SOLO coupe le comping, VAMP coupe
    /// le lead, STAB émet un accord court unique, RIFF répète une cellule.
    #[test]
    fn generate_notes_jeu_instrumentation() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 6];
        let beats = vec![4.0; 6];
        let mut cfg = cfg_test(); // rock, comping piano par défaut (strings)
        cfg.structure = vec![
            StructEv { beat: 0.0, mark: Some("SOLO".into()), tag: None, ..Default::default() },  // m0
            StructEv { beat: 4.0, mark: Some("VAMP".into()), tag: None, ..Default::default() },  // m1
            StructEv { beat: 8.0, mark: Some("STAB".into()), tag: None, ..Default::default() },  // m2
            StructEv { beat: 12.0, mark: Some("RIFF".into()), tag: None, ..Default::default() }, // m3
        ];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let in_bar = |ch: u8, b0: f64| out.iter().any(|n| n.channel == ch && n.start_time >= b0 && n.start_time < b0 + 4.0);

        // SOLO : comping (CH_STR) absent, lead présent.
        assert!(!in_bar(CH_STR, 0.0), "solo : comping coupé");
        assert!(in_bar(CH_LEAD, 0.0), "solo : lead présent");
        // VAMP : lead absent, comping présent.
        assert!(!in_bar(CH_LEAD, 4.0), "vamp : lead coupé");
        assert!(in_bar(CH_STR, 4.0), "vamp : comping présent");
        // STAB : un accord court sur CH_ACC au temps 1 de la mesure 2.
        assert!(out.iter().any(|n| n.channel == CH_ACC && (n.start_time - 8.0).abs() < 1e-9
            && n.duration <= 0.25), "stab : accord court au temps 1 (m2)");
        // RIFF : cellule répétée au lead sur la mesure 3 (croches).
        let riff_leads = out.iter().filter(|n| n.channel == CH_LEAD
            && n.start_time >= 12.0 && n.start_time < 16.0).count();
        assert!(riff_leads >= 4, "riff : cellule répétée attendue (obtenu {riff_leads})");
    }

    /// GIMIC — figure PURE, exactement l'exemple d'Eric (mesure 59 de
    /// sansTitreTest.json : Dm → F3/A3, D4/F4, D4/F4, A3) en BINAIRE, et
    /// SWINGUÉE en TERNAIRE (les contretemps passent sur le 3e triolet).
    #[test]
    fn gimic_figure_adapte_a_l_accord() {
        let fig = gimic_figure(50, &[53, 57], 4.0, 0, true); // Dm, binaire
        assert_eq!(
            fig,
            vec![(1.0, 53), (1.0, 57), (1.5, 62), (1.5, 65), (2.5, 62), (2.5, 65), (3.0, 57)],
            "la figure doit reproduire l'exemple de la mesure 59 (Dm)"
        );
        // Autre accord → mêmes POSITIONS, hauteurs transposées (adaptation).
        let fig2 = gimic_figure(45, &[48, 52], 4.0, 0, true); // Am : basse A2 + C3 E3
        assert_eq!(fig2.iter().map(|&(p, _)| p).collect::<Vec<_>>(),
                   fig.iter().map(|&(p, _)| p).collect::<Vec<_>>(),
                   "positions identiques quel que soit l'accord");
        assert_eq!(fig2.iter().map(|&(_, n)| n).collect::<Vec<_>>(),
                   vec![48, 52, 57, 60, 57, 60, 52]);
        // Signature 3/4 : positions en fractions de mesure → 3/4 des valeurs.
        let fig3 = gimic_figure(50, &[53, 57], 3.0, 0, true);
        assert_eq!(fig3[0].0, 0.75);
        // Accord d'UNE note (basse seule) : la figure dégénère sans panique.
        let fig4 = gimic_figure(50, &[], 4.0, 0, true);
        assert_eq!(fig4.len(), 7);
        // PLUSIEURS figures (demande Eric) : rythme identique, conduite des
        // voix et OCTAVES différentes.
        let positions: Vec<f64> = fig.iter().map(|&(p, _)| p).collect();
        let mut figures: Vec<Vec<(f64, u8)>> = Vec::new();
        for v in 0..4u8 {
            let f = gimic_figure(50, &[53, 57], 4.0, v, true);
            assert_eq!(f.iter().map(|&(p, _)| p).collect::<Vec<_>>(), positions,
                       "variante {v} : même cellule rythmique");
            if v > 0 {
                assert_ne!(f.iter().map(|&(_, n)| n).collect::<Vec<_>>(),
                           fig.iter().map(|&(_, n)| n).collect::<Vec<_>>(),
                           "variante {v} : hauteurs différentes de la référence");
            }
            figures.push(f);
        }
        // L'octave VARIE d'une figure à l'autre (registre médian plus haut).
        let mid = |f: &Vec<(f64, u8)>| f.iter().map(|&(_, n)| n as i32).sum::<i32>() / f.len() as i32;
        assert!(mid(&figures[1]) > mid(&figures[0]), "la variante 1 doit monter d'une octave");
        assert!(mid(&figures[2]) < mid(&figures[0]), "la variante 2 doit être plus basse");
        // Tirage par mesure : `variety` = 1 → toujours la référence ; 4 → variété.
        assert!(gimic_cell(7, 12, 1) == 0, "variety=1 : figure de référence");
        let seen: std::collections::HashSet<u8> =
            (0..16).map(|m| gimic_cell(7, m, 4)).collect();
        assert!(seen.len() >= 3, "plusieurs figures attendues au fil des mesures : {seen:?}");
    }

    /// STYLES LOCAUX — reconnaissance des balises (mots entiers, casse).
    #[test]
    fn annot_kind_styles_locaux() {
        use AnnotKind::*;
        assert_eq!(annot_kind("REGGAE"), StyleReggae);
        assert_eq!(annot_kind("reggae"), StyleReggae);
        assert_eq!(annot_kind("REGGAE DRUMS"), StyleReggaeDrums);
        assert_eq!(annot_kind("REGGAE BASSE"), StyleReggaeBass);
        assert_eq!(annot_kind("REGGAE BASS"), StyleReggaeBass);
        assert_eq!(annot_kind("JAZZ"), StyleJazz);
        assert_eq!(annot_kind("JAZZ DRUMS"), StyleJazzDrums);
        assert_eq!(annot_kind("JAZZ BASSE"), StyleJazzBass);
        assert_eq!(annot_kind("SALSA"), StyleSalsa);
        assert_eq!(annot_kind("SALSA DRUMS"), StyleSalsaDrums);
        assert_eq!(annot_kind("SALSA BASSE"), StyleSalsaBass);
        // Pas de confusion : « REGGAE COOL » reste le style global.
        assert_eq!(annot_kind("REGGAE COOL"), StyleReggae);
        assert_eq!(annot_kind("Bossa nova"), None);
    }

    /// PARSEUR RÉSILIENT MUTE / ONLY — synonymes et ordre libre.
    #[test]
    fn annot_kind_mute_only_resilient() {
        use AnnotKind::*;
        for m in [
            "DRUMS ONLY", "ONLY DRUMS", "BATTERIE SEULE", "SEULEMENT BATTERIE",
            "UNIQUEMENT BATTERIE",
        ] {
            assert_eq!(annot_kind(m), DrumsOnly, "{m}");
        }
        assert_eq!(annot_kind("PERCUS ONLY"), OnlyPercus);
        assert_eq!(annot_kind("ONLY PERCUS"), OnlyPercus);
        for m in [
            "NO DRUMS", "SANS BATTERIE", "SANS BATT", "DRUMS OFF", "MUTE DRUMS",
            "BATTERIE MUTE", "COUPE BATTERIE", "CUT DRUMS",
        ] {
            assert_eq!(annot_kind(m), NoDrums, "{m}");
        }
        for m in ["NO BASS", "SANS BASSE", "BASS OFF", "MUTE BASS", "COUPE BASSE"] {
            assert_eq!(annot_kind(m), NoBass, "{m}");
        }
        for m in ["NO SKANK", "SANS SKANK", "SKANK OFF", "MUTE SKANK"] {
            assert_eq!(annot_kind(m), NoSkank, "{m}");
        }
        // Non-régression : les annotations existantes restent reconnues.
        assert_eq!(annot_kind("FILL"), Fill);
        assert_eq!(annot_kind("BREAK CYMBAL"), BreakCymbal);
        assert_eq!(annot_kind("WALKING BASS"), Wb);
        assert_eq!(annot_kind("NAPPES PAD"), Nappes);
        assert_eq!(annot_kind("bébé je t'aime"), None);
    }

    /// VARIANTES T / B DES STYLES LOCAUX — T = ternaire, B (ou rien) =
    /// binaire par défaut (règle Eric 20/10/2026).
    #[test]
    fn style_tags_tb_grooves() {
        let mut cfg = cfg_test();
        let mut f = |mark: &str| {
            cfg.structure = vec![StructEv {
                beat: 0.0, tag: None, mark: Some(mark.into()), end_beat: Some(8.0), depth: 0,
            }];
            cfg.struct_flags(0, 4.0)
        };
        let f_t = f("REGGAE T");
        assert_eq!(f_t.style, Some(StyleKind::Reggae));
        assert_eq!(f_t.style_ternaire, Some(true));
        let f_b = f("REGGAE B");
        assert_eq!(f_b.style_ternaire, Some(false));
        let f_def = f("SALSA");
        assert_eq!(f_def.style, Some(StyleKind::Salsa));
        assert_eq!(f_def.style_ternaire, Some(false), "défaut = binaire");
        let f_dt = f("JAZZ DRUMS T");
        assert_eq!(f_dt.style_drums, Some(StyleKind::Jazz));
        assert_eq!(f_dt.style_drums_ternaire, Some(true));
        let f_bb = f("REGGAE BASSE B");
        assert_eq!(f_bb.style_bass, Some(StyleKind::Reggae));
        assert_eq!(f_bb.style_bass_ternaire, Some(false));
        let f_jt = f("JAZZ T");
        assert_eq!(f_jt.style, Some(StyleKind::Jazz));
        assert_eq!(f_jt.style_ternaire, Some(true));
    }

    /// ISOLATIONS — `<BASS ONLY>`, `<SKANK ONLY>`, `<ONLY LEAD>`… : le
    /// parseur les reconnaît et la génération ne laisse QUE l'instrument visé.
    #[test]
    fn only_tags_isolent_les_instruments() {
        use AnnotKind::{OnlyAccent, OnlyBass, OnlyLead, OnlyNappes, OnlySkank};
        assert_eq!(annot_kind("BASS ONLY"), OnlyBass);
        assert_eq!(annot_kind("ONLY BASS"), OnlyBass);
        assert_eq!(annot_kind("BASSE SEULE"), OnlyBass);
        assert_eq!(annot_kind("SKANK ONLY"), OnlySkank);
        assert_eq!(annot_kind("ONLY SKANK"), OnlySkank);
        assert_eq!(annot_kind("LEAD ONLY"), OnlyLead);
        assert_eq!(annot_kind("ONLY LEAD"), OnlyLead);
        assert_eq!(annot_kind("NAPPES ONLY"), OnlyNappes);
        assert_eq!(annot_kind("ONLY NAPPES"), OnlyNappes);
        assert_eq!(annot_kind("ACCENT ONLY"), OnlyAccent);

        let notes_arrays = vec![vec![36, 48, 52, 55], vec![41, 53, 57, 60]];
        let beats = vec![4.0; 2];
        let mk = |mark: &str| {
            let mut c = cfg_test();
            c.pattern = "reggae".into();
            c.walking = false;
            c.seed = Some(4242);
            c.reggae.fill_rate = 0;
            c.reggae.breath_rate = 0;
            // Piste PERCUS (canal 1) : nécessaire pour <PERCUS ONLY>.
            c.tracks.push(TrackCfg {
                channel: 1, program: 0, volume: 80, mute: false, drums: true,
                bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
            });
            c.structure = vec![StructEv {
                beat: 0.0, tag: None, mark: Some(mark.into()), end_beat: Some(8.0), depth: 0,
            }];
            generate_notes(&notes_arrays, &beats, &c)
        };
        let canaux = |mark: &str| -> std::collections::BTreeSet<u8> {
            mk(mark).iter().map(|n| n.channel).collect()
        };
        assert_eq!(canaux("BASS ONLY"), [CH_BASS].into_iter().collect(), "BASS ONLY");
        assert_eq!(canaux("SKANK ONLY"), [CH_LEAD].into_iter().collect(), "SKANK ONLY");
        assert_eq!(canaux("LEAD ONLY"), [CH_LEAD].into_iter().collect(), "LEAD ONLY");
        assert_eq!(canaux("NAPPES ONLY"), [CH_STR].into_iter().collect(), "NAPPES ONLY");
        assert_eq!(canaux("PERCUS ONLY"), [1u8].into_iter().collect(), "PERCUS ONLY");
        assert_eq!(canaux("ACCENT ONLY"), [CH_ACC].into_iter().collect(), "ACCENT ONLY");
    }

    /// DRUMS ONLY strictement batterie : les percussions sont muettes.
    #[test]
    fn drums_only_strictement_batterie() {
        let notes_arrays = vec![vec![36, 48, 52, 55]; 2];
        let beats = vec![4.0; 2];
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.walking = false;
        cfg.seed = Some(4242);
        cfg.reggae.fill_rate = 0;
        cfg.reggae.breath_rate = 0;
        cfg.tracks.push(TrackCfg {
            channel: 1, program: 0, volume: 80, mute: false, drums: true,
            bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
        });
        cfg.structure = vec![StructEv {
            beat: 0.0, tag: None, mark: Some("DRUMS ONLY".into()),
            end_beat: Some(8.0), depth: 0,
        }];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        assert!(out.iter().any(|n| n.channel == CH_DRUMS), "batterie présente");
        assert!(!out.iter().any(|n| n.channel == 1), "percus muettes (strict)");
        assert!(!out.iter().any(|n| [CH_LEAD, CH_BASS, CH_STR, CH_ACC].contains(&n.channel)),
            "mélodique muet");
    }

    /// `<LEAD ON>` annule un `<CUT LEAD>` externe (tag interne).
    #[test]
    fn on_tags_annulent_les_mutes() {
        let notes_arrays = vec![vec![36, 48, 52, 55]; 4];
        let beats = vec![4.0; 4];
        let mut cfg = cfg_test();
        cfg.pattern = "rock".into();
        cfg.walking = false;
        cfg.seed = Some(4242);
        cfg.structure = vec![
            StructEv { beat: 0.0, tag: None, mark: Some("CUT LEAD".into()), end_beat: Some(16.0), depth: 0 },
            StructEv { beat: 4.0, tag: None, mark: Some("LEAD ON".into()), end_beat: Some(8.0), depth: 1 },
        ];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let lead = |m: usize| out.iter().filter(|n| n.channel == CH_LEAD
            && n.start_time >= m as f64 * 4.0 && n.start_time < (m as f64 + 1.0) * 4.0).count();
        assert_eq!(lead(0), 0, "m0 : CUT LEAD");
        assert!(lead(1) >= 2, "m1 : LEAD ON réactive — {}", lead(1));
        assert_eq!(lead(2), 0, "m2 : CUT LEAD reprend");
        assert_eq!(lead(3), 0, "m3 : CUT LEAD reprend");
    }

    /// Transposition locale `** Transpo +4` : mélodique +4, drums inchangés.
    #[test]
    fn transpo_locale_hors_drums() {
        let notes_arrays = vec![vec![36, 48, 52, 55]; 2];
        let beats = vec![4.0; 2];
        let mk = |structure: Vec<StructEv>| {
            let mut c = cfg_test();
            c.pattern = "rock".into();
            c.walking = false;
            c.seed = Some(4242);
            c.structure = structure;
            generate_notes(&notes_arrays, &beats, &c)
        };
        let base = mk(vec![]);
        let transpo = mk(vec![StructEv {
            beat: 0.0, tag: None, mark: Some("TRANSPO +4".into()),
            end_beat: Some(8.0), depth: 0,
        }]);
        let pitches = |out: &[CustomNote], ch: u8| -> Vec<u8> {
            let mut v: Vec<u8> = out.iter().filter(|n| n.channel == ch).map(|n| n.pitch).collect();
            v.sort_unstable(); v
        };
        for ch in [CH_LEAD, CH_BASS, CH_STR, CH_ACC] {
            let b = pitches(&base, ch);
            let t = pitches(&transpo, ch);
            let attendu: Vec<u8> = b.iter().map(|&p| (p as i32 + 4).clamp(0, 127) as u8).collect();
            assert_eq!(t, attendu, "canal {ch} transposé de +4");
        }
        let drums_base: Vec<(u64, u8)> = base.iter().filter(|n| n.channel == CH_DRUMS)
            .map(|n| (n.start_time.to_bits(), n.pitch)).collect();
        let drums_t: Vec<(u64, u8)> = transpo.iter().filter(|n| n.channel == CH_DRUMS)
            .map(|n| (n.start_time.to_bits(), n.pitch)).collect();
        assert_eq!(drums_base, drums_t, "batterie NON transposée");
    }

    /// Dynamique globale : DOUX baisse les vélocités, FORT les monte,
    /// CRESC les fait monter au fil de la plage.
    #[test]
    fn dynamique_globale_des_notes() {
        let notes_arrays = vec![vec![36, 48, 52, 55]; 4];
        let beats = vec![4.0; 4];
        let mk = |mark: Option<&str>| {
            let mut c = cfg_test();
            c.pattern = "reggae".into();
            c.walking = false;
            c.seed = Some(4242);
            c.reggae.fill_rate = 0;
            c.reggae.breath_rate = 0;
            if let Some(m) = mark {
                c.structure = vec![StructEv {
                    beat: 0.0, tag: None, mark: Some(m.into()),
                    end_beat: Some(16.0), depth: 0,
                }];
            }
            generate_notes(&notes_arrays, &beats, &c)
        };
        let avg = |out: &[CustomNote]| -> f64 {
            let v: Vec<f64> = out.iter().map(|n| n.velocity as f64).collect();
            v.iter().sum::<f64>() / v.len().max(1) as f64
        };
        let base = mk(None);
        let doux = mk(Some("DOUX"));
        let fort = mk(Some("FORT"));
        assert!(avg(&doux) < avg(&base), "DOUX : {} < {}", avg(&doux), avg(&base));
        assert!(avg(&fort) > avg(&base), "FORT : {} > {}", avg(&fort), avg(&base));
        let cresc = mk(Some("CRESC"));
        let m0: Vec<&CustomNote> = cresc.iter().filter(|n| n.start_time < 4.0).collect();
        let m3: Vec<&CustomNote> = cresc.iter().filter(|n| n.start_time >= 12.0 && n.start_time < 16.0).collect();
        let a0 = m0.iter().map(|n| n.velocity as f64).sum::<f64>() / m0.len().max(1) as f64;
        let a3 = m3.iter().map(|n| n.velocity as f64).sum::<f64>() / m3.len().max(1) as f64;
        assert!(a3 > a0, "CRESC : m3 {} > m0 {}", a3, a0);
    }

    /// MODES MUSICAUX — gammes, balises de section et sélecteur global.
    #[test]
    fn modes_musicaux_gammes_et_balises() {
        assert_eq!(Mode::parse("DORIEN"), Some(Mode::Dorian));
        assert_eq!(Mode::parse("dorian"), Some(Mode::Dorian));
        assert_eq!(Mode::parse("MIXOLYDIEN"), Some(Mode::Mixolydian));
        assert_eq!(Mode::parse("ÉOLIEN"), Some(Mode::Aeolian));
        assert_eq!(Mode::parse("locrian"), Some(Mode::Locrian));
        assert_eq!(Mode::parse("blabla"), None);

        // Dorien : 6e MAJEURE (9) et pas de 7e majeure (11).
        let d = mode_scale_mask(0, Mode::Dorian);
        assert!(d[9] && !d[11], "Dorien : 6e M, pas de 7e M");
        // Mixolydien : 7e mineure (10), pas de 7e majeure (11).
        let mx = mode_scale_mask(0, Mode::Mixolydian);
        assert!(mx[10] && !mx[11], "Mixolydien : b7");
        // Phrygien : b2 (1).
        assert!(mode_scale_mask(0, Mode::Phrygian)[1]);
        // Lydien : #4 (6), pas de 4 juste (5).
        let ly = mode_scale_mask(0, Mode::Lydian);
        assert!(ly[6] && !ly[5], "Lydien : #4");

        assert_eq!(annot_kind("DORIEN"), AnnotKind::ModeDorian);
        assert_eq!(annot_kind("PHRYGIEN"), AnnotKind::ModePhrygian);
        let mut cfg = cfg_test();
        cfg.structure = vec![StructEv {
            beat: 0.0, tag: None, mark: Some("DORIEN".into()),
            end_beat: Some(8.0), depth: 0,
        }];
        assert_eq!(cfg.struct_flags(0, 4.0).mode, Some(Mode::Dorian));
        cfg.mode = Some(Mode::Mixolydian);
        cfg.structure.clear();
        assert_eq!(cfg.struct_flags(0, 4.0).mode, None, "pas de balise → mode global");
    }

    /// SECTIONS — reconnaissance des types et profils de densité.
    #[test]
    fn sections_profils_de_densite() {
        assert_eq!(section_kind_of("Intro"), SectionKind::Intro);
        assert_eq!(section_kind_of("Introduction"), SectionKind::Intro);
        assert_eq!(section_kind_of("Couplet"), SectionKind::Verse);
        assert_eq!(section_kind_of("Verse 2"), SectionKind::Verse);
        assert_eq!(section_kind_of("Refrain"), SectionKind::Chorus);
        assert_eq!(section_kind_of("Chorus"), SectionKind::Chorus);
        assert_eq!(section_kind_of("Pont"), SectionKind::Bridge);
        assert_eq!(section_kind_of("Partie A"), SectionKind::Solo);
        assert_eq!(section_kind_of("Final"), SectionKind::Final);
        assert_eq!(section_kind_of("Outro"), SectionKind::Final);
        assert_eq!(section_kind_of("Changement"), SectionKind::Transition);
        assert_eq!(section_kind_of("Pré-couplet"), SectionKind::Transition);
        assert_eq!(section_kind_of("Interlude"), SectionKind::Interlude);
        assert_eq!(section_kind_of("Blabla"), SectionKind::Unknown);

        let notes_arrays = vec![vec![36, 48, 52, 55]; 4];
        let beats = vec![4.0; 4];
        let mk = |pattern: &str, section: Option<&str>| {
            let mut c = cfg_test();
            c.pattern = pattern.into();
            c.walking = false;
            c.seed = Some(4242);
            c.reggae.fill_rate = 0;
            c.reggae.breath_rate = 0;
            c.tracks.push(TrackCfg {
                channel: 1, program: 0, volume: 80, mute: false, drums: true,
                bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
            });
            if let Some(name) = section {
                c.structure = vec![StructEv {
                    beat: 0.0, tag: Some(name.into()), mark: None,
                    end_beat: Some(16.0), depth: 0,
                }];
            }
            generate_notes(&notes_arrays, &beats, &c)
        };
        let count = |out: &[CustomNote], ch: u8| out.iter().filter(|n| n.channel == ch).count();
        let base = mk("reggae", None);
        let intro = mk("reggae", Some("Intro"));
        let fin = mk("reggae", Some("Final"));
        assert!(count(&intro, CH_LEAD) < count(&base, CH_LEAD), "Intro : lead allégé");
        assert!(count(&intro, CH_ACC) < count(&base, CH_ACC), "Intro : accent allégé");
        assert!(count(&fin, 1) < count(&base, 1), "Final : percus allégée");

        // SALSA : jamais filtrée par les profils de section (fidélité).
        let salsa_base = mk("salsa", None);
        let salsa_final = mk("salsa", Some("Final"));
        assert_eq!(
            count(&salsa_final, CH_LEAD), count(&salsa_base, CH_LEAD),
            "salsa : le montuno ne doit pas être allégé par la section"
        );
    }

    /// MUTES PAR INSTRUMENT — `<CUT LEAD>`, `<CUT PERCUS>`, `<CUT NAPPES>`,
    /// `<CUT ACCENT>`… le parseur doit être COMPLET (retour Eric 20/10/2026).
    #[test]
    fn mute_tags_tous_les_instruments() {
        use AnnotKind::{NoAccent, NoBass, NoDrums, NoLead, NoNappes, NoPercus, NoSkank};
        assert_eq!(annot_kind("CUT LEAD"), NoLead);
        assert_eq!(annot_kind("MUTE LEAD"), NoLead);
        assert_eq!(annot_kind("SANS LEAD"), NoLead);
        assert_eq!(annot_kind("COUPE LEAD"), NoLead);
        assert_eq!(annot_kind("LEAD OFF"), NoLead);
        assert_eq!(annot_kind("CUT PERCUS"), NoPercus);
        assert_eq!(annot_kind("MUTE PERCUS"), NoPercus);
        assert_eq!(annot_kind("CUT NAPPES"), NoNappes);
        assert_eq!(annot_kind("SANS NAPPES"), NoNappes);
        assert_eq!(annot_kind("CUT ACCENT"), NoAccent);
        assert_eq!(annot_kind("MUTE ACCENT"), NoAccent);
        assert_eq!(annot_kind("CUT DRUMS"), NoDrums);
        assert_eq!(annot_kind("CUT BASS"), NoBass);
        assert_eq!(annot_kind("CUT SKANK"), NoSkank);

        let notes_arrays = vec![vec![36, 48, 52, 55], vec![41, 53, 57, 60]];
        let beats = vec![4.0; 2];
        let mk = |mark: &str| {
            let mut c = cfg_test();
            c.pattern = "reggae".into();
            c.walking = false;
            c.seed = Some(4242);
            c.reggae.fill_rate = 0;
            c.reggae.breath_rate = 0;
            c.tracks.push(TrackCfg {
                channel: 1, program: 0, volume: 80, mute: false, drums: true,
                bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
            });
            c.structure = vec![StructEv {
                beat: 0.0, tag: None, mark: Some(mark.into()), end_beat: Some(8.0), depth: 0,
            }];
            generate_notes(&notes_arrays, &beats, &c)
        };
        let canaux = |mark: &str| -> std::collections::BTreeSet<u8> {
            mk(mark).iter().map(|n| n.channel).collect()
        };
        assert!(!canaux("CUT LEAD").contains(&CH_LEAD), "CUT LEAD");
        assert!(canaux("CUT LEAD").contains(&CH_BASS), "CUT LEAD garde la basse");
        assert!(!canaux("CUT PERCUS").contains(&1u8), "CUT PERCUS");
        assert!(!canaux("CUT NAPPES").contains(&CH_STR), "CUT NAPPES");
        assert!(!canaux("CUT ACCENT").contains(&CH_ACC), "CUT ACCENT");
        assert!(!canaux("CUT BASS").contains(&CH_BASS), "CUT BASS");
        assert!(!canaux("CUT DRUMS").contains(&CH_DRUMS), "CUT DRUMS");
        assert!(!canaux("CUT SKANK").contains(&CH_LEAD), "CUT SKANK");
    }

    /// <JAZZ> IMPLIQUE LE WALKING BASS (plus besoin de <WB>) ; <JAZZ DRUMS>
    /// ne le déclenche pas.
    #[test]
    fn jazz_style_implique_walking() {
        let notes_arrays = vec![vec![50, 53, 57, 60]; 4]; // Dm7 × 4
        let beats = vec![4.0; 4];
        let mk = |mark: &str| {
            let mut c = cfg_test();
            c.pattern = "rock".into();
            c.walking = false;
            c.seed = Some(4242);
            c.reggae.fill_rate = 0;
            c.reggae.breath_rate = 0;
            c.structure = vec![StructEv {
                beat: 0.0, tag: None, mark: Some(mark.into()), end_beat: Some(16.0), depth: 0,
            }];
            generate_notes(&notes_arrays, &beats, &c)
        };
        let count = |out: &[CustomNote], m: usize| {
            let lo = m as f64 * 4.0;
            let hi = lo + 4.0;
            out.iter()
                .filter(|n| n.channel == CH_BASS && n.start_time >= lo - 1e-9 && n.start_time < hi - 1e-9)
                .count()
        };
        let jazz = mk("JAZZ");
        for m in 0..4 {
            assert!(count(&jazz, m) >= 3, "<JAZZ> : walking attendu m{m} — {}", count(&jazz, m));
        }
        let jazz_bass = mk("JAZZ BASSE");
        for m in 0..4 {
            assert!(count(&jazz_bass, m) >= 3, "<JAZZ BASSE> : walking attendu m{m}");
        }
        let jazz_drums = mk("JAZZ DRUMS");
        for m in 0..4 {
            assert_eq!(count(&jazz_drums, m), 1, "<JAZZ DRUMS> : pas de walking m{m}");
        }
    }

    /// GÉNÉRATION PAR STYLE LOCAL — `<REGGAE DRUMS>`, `<REGGAE BASSE>` et
    /// `<REGGAE>` changent les instruments visés, sans toucher aux autres.
    #[test]
    fn style_local_drums_basse_all() {
        let notes_arrays = vec![
            vec![36, 48, 52, 55, 59], // Cm7
            vec![41, 53, 57, 60, 64], // F7
            vec![43, 55, 59, 62, 65], // Gm7
            vec![36, 48, 52, 55, 59], // Cm7
        ];
        let beats = vec![4.0; 4];
        let mk = |pattern: &str, structure: Vec<StructEv>| {
            let mut c = cfg_test();
            c.pattern = pattern.into();
            c.walking = false;
            c.seed = Some(4242);
            c.reggae.fill_rate = 0;
            c.reggae.breath_rate = 0;
            c.structure = structure;
            generate_notes(&notes_arrays, &beats, &c)
        };
        let pitches = |out: &[CustomNote], ch: u8, m: usize| -> Vec<u8> {
            let lo = m as f64 * 4.0;
            let hi = lo + 4.0;
            out.iter()
                .filter(|n| n.channel == ch && n.start_time >= lo - 1e-9 && n.start_time < hi - 1e-9)
                .map(|n| n.pitch)
                .collect()
        };
        let bass_count = |out: &[CustomNote], m: usize| -> usize {
            let lo = m as f64 * 4.0;
            let hi = lo + 4.0;
            out.iter()
                .filter(|n| n.channel == CH_BASS && n.start_time >= lo - 1e-9 && n.start_time < hi - 1e-9)
                .count()
        };

        // Références de SIGNATURE (pas d'égalité au seed près : le flux de
        // seed avance selon l'instrument, les variations diffèrent).
        let rock = mk("rock", vec![]);
        let reggae = mk("reggae", vec![]);
        let rock_drums: Vec<u8> = (0..2).flat_map(|m| pitches(&rock, CH_DRUMS, m)).collect();
        let reggae_drums: Vec<u8> = (0..2).flat_map(|m| pitches(&reggae, CH_DRUMS, m)).collect();
        assert!(rock_drums.contains(&38), "rock : caisse claire 38");
        assert!(!rock_drums.contains(&37), "rock : pas de rim 37");
        assert!(reggae_drums.contains(&36) && reggae_drums.contains(&37), "reggae : kick + rim");
        assert!(bass_count(&reggae, 0) >= 2, "reggae : basse active");

        // <REGGAE DRUMS> sur m0-m1 : batterie reggae, basse inchangée (tenue).
        let drums_tag = mk("rock", vec![StructEv {
            beat: 0.0, tag: None, mark: Some("REGGAE DRUMS".into()), end_beat: Some(8.0), depth: 0,
        }]);
        let tag_drums: Vec<u8> = (0..2).flat_map(|m| pitches(&drums_tag, CH_DRUMS, m)).collect();
        assert!(tag_drums.contains(&36) && tag_drums.contains(&37), "drums taguées = reggae");
        // La caisse claire 38 existe aussi en reggae (ghosts) : on ne
        // l'interdit pas ; c'est le RIM 37 qui signe le style.
        for m in 0..2 {
            assert_eq!(bass_count(&drums_tag, m), 1, "basse m{m} inchangée (tenue)");
        }

        // <REGGAE BASSE> sur m2-m3 : basse reggae, batterie rock.
        let bass_tag = mk("rock", vec![StructEv {
            beat: 8.0, tag: None, mark: Some("REGGAE BASSE".into()), end_beat: Some(16.0), depth: 0,
        }]);
        for m in 2..4 {
            assert!(bass_count(&bass_tag, m) >= 2, "basse m{m} = ligne reggae");
            let d = pitches(&bass_tag, CH_DRUMS, m);
            assert!(d.contains(&38) && !d.contains(&37), "drums m{m} restent rock");
        }

        // <REGGAE> sur tout : batterie reggae + basse reggae + lead skank.
        let all_tag = mk("rock", vec![StructEv {
            beat: 0.0, tag: None, mark: Some("REGGAE".into()), end_beat: Some(16.0), depth: 0,
        }]);
        let all_drums: Vec<u8> = (0..4).flat_map(|m| pitches(&all_tag, CH_DRUMS, m)).collect();
        assert!(all_drums.contains(&36) && all_drums.contains(&37), "<REGGAE> : batterie reggae");
        for m in 0..4 {
            assert!(bass_count(&all_tag, m) >= 2, "<REGGAE> : basse reggae m{m}");
        }
        assert!(!pitches(&all_tag, CH_LEAD, 0).is_empty(), "<REGGAE> : lead présent");
    }

    /// GIMIC — le vocabulaire d'annotations est reconnu (mots entiers, casse).
    #[test]
    fn annot_kind_gimic() {
        assert_eq!(annot_kind("GIMIC"), AnnotKind::Gimic);
        assert_eq!(annot_kind("** gimic"), AnnotKind::Gimic);
        assert_eq!(annot_kind("Gimmick piano"), AnnotKind::Gimic);
        assert_eq!(annot_kind("STAB"), AnnotKind::Stab, "pas de confusion entre annotations");
        assert_eq!(annot_kind("Bébé je t'aime"), AnnotKind::None, "paroles = ignoré");
        // WB / WALKING BASS.
        assert_eq!(annot_kind("WB"), AnnotKind::Wb);
        assert_eq!(annot_kind("WALKING"), AnnotKind::Wb);
        assert_eq!(annot_kind("WALKING BASS"), AnnotKind::Wb);
        assert_eq!(annot_kind("Wannabee"), AnnotKind::None, "mot entier seulement");
    }

    /// WB / WALKING BASS — l'annotation LOCALE (`** WB`) active la ligne de
    /// walking sur SA mesure même si le walking global est OFF.
    #[test]
    fn generate_notes_wb_localise() {
        // 4 accords DIFFÉRENTS (run = 1 par mesure) → localité nette.
        let notes_arrays = vec![
            vec![48, 60, 64], vec![53, 65, 69], vec![55, 67, 71], vec![45, 57, 60],
        ];
        let beats = vec![4.0; 4];
        let mut cfg = cfg_test();
        cfg.walking = false;
        cfg.structure = vec![StructEv {
            beat: 8.0, tag: None, mark: Some("WB".into()), end_beat: None, depth: 0,
        }];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let b = |m: usize| -> usize {
            out.iter()
                .filter(|n| {
                    n.channel == CH_BASS
                        && n.start_time >= m as f64 * 4.0
                        && n.start_time < (m as f64 + 1.0) * 4.0
                })
                .count()
        };
        assert_eq!(b(0), 1, "mes 1 : note tenue (walking OFF)");
        assert_eq!(b(1), 1, "mes 2 : note tenue");
        assert!(b(2) >= 4, "mes 3 : ligne de walking (WB) — {}", b(2));
        assert_eq!(b(3), 1, "mes 4 : note tenue");
    }

    /// WB EN PLAGE — RÉGRESSION 18/10/2026 : sur un RUN d'accords
    /// identiques (ex. `1:Fm7x4`), la ligne de walking ne doit PAS déborder
    /// de la plage `<WB>…</WB>` sur les mesures HORS plage. Elle est générée
    /// par SEGMENTS contigus.
    #[test]
    fn generate_notes_wb_plage_ne_deborde_pas_sur_le_run() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 4]; // 4 mesures de Cm7
        let beats = vec![4.0; 4];
        let mut cfg = cfg_test();
        cfg.walking = false;
        // <WB> couvre les mesures 1 et 2 (beats 4..12).
        cfg.structure = vec![StructEv {
            beat: 4.0, tag: None, mark: Some("WB".into()), end_beat: Some(12.0), depth: 0,
        }];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let b = |m: usize| -> Vec<f64> {
            out.iter()
                .filter(|n| {
                    n.channel == CH_BASS
                        && n.start_time >= m as f64 * 4.0
                        && n.start_time < (m as f64 + 1.0) * 4.0
                })
                .map(|n| n.start_time)
                .collect()
        };
        assert_eq!(b(0).len(), 1, "mes 0 HORS plage : une seule note tenue — {:?}", b(0));
        assert!(b(1).len() >= 4, "mes 1 DANS plage : walking — {:?}", b(1));
        assert!(b(2).len() >= 4, "mes 2 DANS plage : walking — {:?}", b(2));
        assert_eq!(b(3).len(), 1, "mes 3 HORS plage : une seule note tenue — {:?}", b(3));
        // Aucune note de walking après la fin de la plage (mesure 3).
        assert!(
            !b(3).iter().any(|&t| (t - 12.0).abs() > 1e-9),
            "la ligne ne doit pas reprendre en mesure 3 : {:?}", b(3)
        );
    }

    /// RÉGRESSION 18/10/2026 : quand <WB> ne couvre que le DÉBUT d'un run
    /// d'accords répétés, la basse ne doit PAS être coupée sur les mesures
    /// restantes (reggae et salsa génèrent leur ligne au début du run, qui
    /// était ici occupé par le walking).
    #[test]
    fn basse_apres_walking_pas_coupee_sur_run() {
        for pattern in ["reggae", "salsa", "rock"] {
            let notes_arrays = vec![vec![43, 55, 58, 62]; 4]; // Gm × 4
            let beats = vec![4.0; 4];
            let mut cfg = cfg_test();
            cfg.pattern = pattern.into();
            cfg.walking = false;
            cfg.reggae.fill_rate = 0;
            cfg.reggae.breath_rate = 0;
            cfg.structure = vec![StructEv {
                beat: 0.0, tag: None, mark: Some("WB".into()), end_beat: Some(8.0), depth: 0,
            }];
            let out = generate_notes(&notes_arrays, &beats, &cfg);
            let b = |m: usize| -> usize {
                out.iter()
                    .filter(|n| {
                        n.channel == CH_BASS
                            && n.start_time >= m as f64 * 4.0
                            && n.start_time < (m as f64 + 1.0) * 4.0
                    })
                    .count()
            };
            assert!(b(0) >= 4, "{pattern} : walking en m0 — {}", b(0));
            assert!(b(1) >= 4, "{pattern} : walking en m1 — {}", b(1));
            assert!(b(2) >= 1, "{pattern} : basse PRÉSENTE en m2 après le walking — {}", b(2));
            assert!(b(3) >= 1, "{pattern} : basse PRÉSENTE en m3 après le walking — {}", b(3));
        }
    }

    /// WB SUR ACCORD RÉPÉTÉ — la ligne doit couvrir TOUT le segment de
    /// mesures contiguës (pas une mesure à la fois) : la fondamentale n'est
    /// ancrée qu'au DÉBUT du segment, pas à chaque barre.
    #[test]
    fn walking_plage_accord_repete_couvre_tout_le_segment() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 4]; // Cm7 × 4 mesures
        let beats = vec![4.0; 4];
        let mut cfg = cfg_test();
        cfg.walking = false;
        cfg.seed = Some(4242);
        // Pas de FILL/BREATH ni de ghost : on veut la ligne nue.
        cfg.reggae.fill_rate = 0;
        cfg.reggae.breath_rate = 0;
        cfg.reggae.bass_ghost_every = 0;
        cfg.structure = vec![StructEv {
            beat: 4.0, tag: None, mark: Some("WB".into()), end_beat: Some(16.0), depth: 0,
        }];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let b = |m: usize| -> Vec<(f64, u8)> {
            let mut v: Vec<(f64, u8)> = out
                .iter()
                .filter(|n| {
                    n.channel == CH_BASS
                        && n.start_time >= m as f64 * 4.0
                        && n.start_time < (m as f64 + 1.0) * 4.0
                })
                .map(|n| (n.start_time, n.pitch))
                .collect();
            v.sort_by(|a, c| a.0.partial_cmp(&c.0).unwrap());
            v
        };
        assert_eq!(b(0).len(), 1, "m0 hors plage : note tenue");
        assert_eq!(b(1).len(), 4, "m1 : 4 notes de walking");
        assert_eq!(b(2).len(), 4, "m2 : 4 notes de walking (segment continu)");
        assert_eq!(b(3).len(), 4, "m3 : 4 notes de walking (fin du segment)");
        assert_eq!(b(1)[0].1, 48, "fondamentale ancrée au DÉBUT du segment");
        assert_ne!(b(2)[0].1, 48, "m2 ne réattaque PAS la fondamentale");
        assert_ne!(b(3)[0].1, 48, "m3 ne réattaque PAS la fondamentale");
    }

    /// GIMIC — la figure est écrite sur la piste PIANO (canal 5), seulement
    /// là où l'annotation est posée, et seulement si la piste existe/joue.
    #[test]
    fn generate_notes_gimic_piano() {
        let notes_arrays = vec![vec![50, 53, 57]; 2]; // 2 mesures de Dm
        let beats = vec![4.0; 2];
        let mut cfg = cfg_test();
        cfg.reggae.gimic_variety = 1; // figure de référence (attendu exact)
        cfg.groove = "binaire".into(); // positions de référence (croches droites)
        cfg.tracks.push(TrackCfg {
            channel: CH_PIANO, program: 0, volume: 100, mute: false, drums: false,
            bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
        });
        // Sans annotation : AUCUNE note sur le canal Piano.
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        assert!(!out.iter().any(|n| n.channel == CH_PIANO), "sans annotation : rien");
        // Mesure 1 annotée GIMIC : la figure exacte, sur la 1re mesure seule.
        cfg.structure = vec![StructEv { beat: 4.0, mark: Some("GIMIC".into()), tag: None,
                                          end_beat: None, depth: 0 }];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let mut gim: Vec<(f64, u8)> = out.iter().filter(|n| n.channel == CH_PIANO)
            .map(|n| (n.start_time, n.pitch)).collect();
        gim.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(gim, vec![(5.0, 53), (5.0, 57), (5.5, 62), (5.5, 65),
                             (6.5, 62), (6.5, 65), (7.0, 57)],
                   "gimic attendu sur la mesure annotée (transposé de +1 mesure)");
        assert!(out.iter().filter(|n| n.channel == CH_PIANO).all(|n| n.duration <= 0.25),
                "figure staccato");
        // PLUSIEURS figures : même cellule rythmique, hauteurs (et octaves)
        // différentes selon la mesure.
        cfg.tracks.last_mut().unwrap().mute = false;
        cfg.reggae.gimic_variety = 4;
        let out4 = generate_notes(&notes_arrays, &beats, &cfg);
        let mut gim4: Vec<(f64, u8)> = out4.iter().filter(|n| n.channel == CH_PIANO)
            .map(|n| (n.start_time, n.pitch)).collect();
        gim4.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(gim4.iter().map(|&(p, _)| p).collect::<Vec<_>>(),
                   vec![5.0, 5.0, 5.5, 5.5, 6.5, 6.5, 7.0], "mêmes positions rythmiques");
        assert_ne!(gim4.iter().map(|&(_, n)| n).collect::<Vec<_>>(),
                   gim.iter().map(|&(_, n)| n).collect::<Vec<_>>(),
                   "les hauteurs varient d'une figure à l'autre");
        // Piste muette : plus rien.
        cfg.tracks.last_mut().unwrap().mute = true;
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        assert!(!out.iter().any(|n| n.channel == CH_PIANO), "piste muette : silence");
    }

    /// GROOVE — GIMIC et RIFF suivent le TYPE RYTHMIQUE du contexte (demande
    /// Eric 18/09/2026) : en TERNAIRE leurs contretemps sont SWINGUÉS sur le
    /// 3e triolet (2/3 de temps), en BINAIRE ils restent sur la croche (1/2).
    #[test]
    fn gimic_et_riff_respectent_le_groove() {
        let notes_arrays = vec![vec![50, 53, 57]; 2]; // 2 mesures de Dm
        let beats = vec![4.0; 2];
        let mk = |groove: &str, mark: &str| {
            let mut cfg = cfg_test();
            cfg.reggae.gimic_variety = 1;
            // Humanisation OFF : ce test vérifie la GRILLE du groove (positions
            // exactes) — l'humanisation décale exprès les attaques.
            cfg.reggae.riff_human = 0;
            cfg.groove = groove.into();
            cfg.tracks.push(TrackCfg {
                channel: CH_PIANO, program: 0, volume: 100, mute: false,
                drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default(),
            });
            cfg.structure = vec![StructEv { beat: 4.0, mark: Some(mark.into()), tag: None,
                                              end_beat: None, depth: 0 }];
            cfg
        };
        let approx = |got: &[f64], want: &[f64], msg: &str| {
            assert_eq!(got.len(), want.len(), "{msg} : {got:?} ≠ {want:?}");
            for (x, y) in got.iter().zip(want) {
                assert!((x - y).abs() < 1e-3, "{msg} : {got:?} ≠ {want:?}");
            }
        };
        // GIMIC (canal Piano) — mesure 2 (annotation posée à 4.0).
        let gim = |groove: &str| -> Vec<f64> {
            let out = generate_notes(&notes_arrays, &beats, &mk(groove, "GIMIC"));
            let mut v: Vec<f64> = out.iter().filter(|n| n.channel == CH_PIANO)
                .map(|n| n.start_time).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v.dedup();
            v
        };
        approx(&gim("binaire"), &[5.0, 5.5, 6.5, 7.0], "GIMIC binaire (croches)");
        approx(&gim("ternaire"), &[5.0, 5.0 + 2.0 / 3.0, 6.0 + 2.0 / 3.0, 7.0],
               "GIMIC ternaire (contretemps sur le 3e triolet)");
        // RIFF (canal Lead) — mesure 2 : toutes les attaques tombent sur la
        // GRILLE du groove (croches en binaire, tiers de temps en ternaire).
        let riff = |groove: &str| -> Vec<f64> {
            let out = generate_notes(&notes_arrays, &beats, &mk(groove, "RIFF"));
            let mut v: Vec<f64> = out.iter()
                .filter(|n| n.channel == CH_LEAD && n.start_time >= 4.0 && n.start_time < 8.0)
                .map(|n| n.start_time).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v.dedup();
            v
        };
        let sur_grille = |v: &[f64], pas: f64, msg: &str| {
            for x in v {
                let q = x / pas;
                assert!((q - q.round()).abs() < 1e-3, "{msg} : {x} hors grille ({v:?})");
            }
        };
        let rb = riff("binaire");
        let rt = riff("ternaire");
        assert!(!rb.is_empty() && !rt.is_empty(), "le riff doit jouer");
        sur_grille(&rb, 0.25, "riff binaire (doubles-croches)");
        sur_grille(&rt, 1.0 / 3.0, "riff ternaire (triolets/croches swinguées)");
        for x in &rt {
            let f = x - x.floor();
            assert!(f.abs() < 1e-3 || (f - 1.0 / 3.0).abs() < 1e-3 || (f - 2.0 / 3.0).abs() < 1e-3,
                "riff ternaire : {x} hors des temps/tierces de temps");
        }
    }

    /// STRUCTURE — drapeaux par mesure (balises + annotations).
    #[test]
    fn struct_flags_balises_et_annotations() {
        let mut cfg = cfg_test();
        cfg.structure = vec![
            StructEv { beat: 8.0, tag: Some("Couplet".into()), mark: None, ..Default::default() },   // mesure 2
            StructEv { beat: 24.0, mark: Some("FILL DRUMS".into()), tag: None, ..Default::default() }, // mesure 6
            StructEv { beat: 32.0, mark: Some("BREAK".into()), tag: None, ..Default::default() },     // mesure 8
        ];
        // Mesure 1 : dernière avant le Couplet → fin de section + fill.
        let m1 = cfg.struct_flags(1, 4.0);
        assert!(m1.section_end && m1.fill && !m1.section_start);
        // Mesure 2 : début de section.
        let m2 = cfg.struct_flags(2, 4.0);
        assert!(m2.section_start && !m2.section_end);
        // Mesure 6 : annotation FILL.
        assert!(cfg.struct_flags(6, 4.0).fill);
        // Mesure 8 : annotation BREAK.
        assert!(cfg.struct_flags(8, 4.0).brk);
        // Mesure 4 : rien.
        assert_eq!(cfg.struct_flags(4, 4.0), StructFlags::default());
    }

    /// APPRENTISSAGE — mapping mesure → SECTION (balise) : la balise la plus
    /// récente avant la mesure ; `None` avant la première balise.
    #[test]
    fn section_name_at_par_mesure() {
        let st = vec![
            StructEv { beat: 0.0, tag: Some("Intro".into()), ..Default::default() },
            StructEv { beat: 8.0, tag: Some("Couplet".into()), ..Default::default() },
            StructEv { beat: 24.0, tag: Some("Refrain".into()), ..Default::default() },
        ];
        assert_eq!(section_name_at(&st, 0, 4.0), Some("Intro"));
        assert_eq!(section_name_at(&st, 1, 4.0), Some("Intro"));
        assert_eq!(section_name_at(&st, 2, 4.0), Some("Couplet"));
        assert_eq!(section_name_at(&st, 5, 4.0), Some("Couplet"));
        assert_eq!(section_name_at(&st, 6, 4.0), Some("Refrain"));
        // Avant la première balise → None.
        let st2 = vec![StructEv { beat: 8.0, tag: Some("Couplet".into()), ..Default::default() }];
        assert_eq!(section_name_at(&st2, 0, 4.0), None);
        assert_eq!(section_name_at(&st2, 2, 4.0), Some("Couplet"));
        // Vide / bpb nul → None.
        assert_eq!(section_name_at(&[], 0, 4.0), None);
        assert_eq!(section_name_at(&st, 0, 0.0), None);
    }

    /// STRUCTURE — le générateur réagit : crash sur l'attaque de section,
    /// fill de transition en fin de section, et BREAK = instruments taisent
    /// (sauf la batterie).
    #[test]
    fn generate_notes_reagit_a_la_structure() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.groove = "binaire".into();
        // Variante de fill fixée à la référence (motif de toms) pour ce test.
        cfg.reggae.fill_variety = 1;
        // Balise au début de la mesure 4 + fill sur la mesure 2 + break m6.
        cfg.structure = vec![
            StructEv { beat: 8.0, mark: Some("FILL DRUMS".into()), tag: None, ..Default::default() },
            StructEv { beat: 16.0, tag: Some("Refrain".into()), mark: None, ..Default::default() },
            StructEv { beat: 24.0, mark: Some("BREAK".into()), tag: None, ..Default::default() },
        ];
        let out = generate_notes(&notes_arrays, &beats, &cfg);

        // Crash (49) au temps 0 de la mesure 4 (beat 16).
        assert!(out.iter().any(|n| n.channel == CH_DRUMS && n.pitch == 49
            && (n.start_time - 16.0).abs() < 1e-9), "crash de section attendu au beat 16");
        // Fill : au moins un tom (45/47/48/50) sur la mesure 2 (beats 8-12).
        assert!(out.iter().any(|n| n.channel == CH_DRUMS && [45, 47, 48, 50].contains(&n.pitch)
            && n.start_time >= 8.0 && n.start_time < 12.0), "fill de toms attendu sur la mesure 2");
        // BREAK mesure 6 (beats 24-28) : ni lead ni accent ni basse — SAUF
        // la RELANCE diatonique du dernier demi-temps (la tonalité est
        // détectée sur les accords → le générateur l'utilise).
        assert!(!out.iter().any(|n| n.start_time >= 24.0 && n.start_time < 27.5
            && [CH_LEAD, CH_ACC, CH_BASS].contains(&n.channel)), "break : instruments muets");
        assert!(out.iter().any(|n| n.channel == CH_LEAD && (n.start_time - 27.5).abs() < 1e-9),
            "relance diatonique sur le dernier demi-temps du BREAK");
    }

    /// REGGAE — longueur FIXE des accords plaqués Lead & Accent (demande
    /// Eric 10/09) : 1/16 de temps en BINAIRE (skank staccato de
    /// TheyWill_175), 1/12 de temps en TERNAIRE (pompe de MyBeautyFull_123).
    /// Aucune note Lead/Accent reggae ne doit dépasser cette longueur — ni
    /// la pompe, ni les appuis, ni le coup sec 2&4, ni le « sur le temps ».
    #[test]
    fn lead_et_accent_reggae_longueur_fixe() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];

        // BINAIRE : 1/16 de temps (0,0625) sur TOUTES les notes Lead/Accent.
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.groove = "binaire".into();
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        for ch in [CH_LEAD, CH_ACC] {
            let ns: Vec<_> = out.iter().filter(|n| n.channel == ch).collect();
            assert!(!ns.is_empty(), "canal {ch} : des notes reggae doivent jouer");
            assert!(ns.iter().all(|n| (n.duration - 1.0 / 16.0).abs() < 1e-9),
                "canal {ch} binaire : durée fixe 1/16 de temps attendue");
        }

        // TERNAIRE : 1/12 de temps (0,0833).
        let mut cfg2 = cfg_test();
        cfg2.pattern = "reggae".into();
        let out2 = generate_notes(&notes_arrays, &beats, &cfg2);
        for ch in [CH_LEAD, CH_ACC] {
            let ns: Vec<_> = out2.iter().filter(|n| n.channel == ch).collect();
            assert!(!ns.is_empty(), "canal {ch} : des notes reggae doivent jouer");
            assert!(ns.iter().all(|n| (n.duration - 1.0 / 12.0).abs() < 1e-9),
                "canal {ch} ternaire : durée fixe 1/12 de temps attendue");
        }
    }

    /// REGGAE : la pompe lead est transposée UNE OCTAVE PLUS BAS (demande
    /// Eric — binaire ET ternaire) ; les autres styles gardent l'octave.
    #[test]
    fn lead_pompe_reggae_transposee_une_octave_en_bas() {
        let notes_arrays = vec![vec![48, 60, 64, 67]; 2];
        let beats = vec![4.0, 4.0];

        // Ternaire (défaut) : toutes les notes lead = accord − 12
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let leads: Vec<_> = out.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(!leads.is_empty(), "la pompe lead reggae doit jouer");
        let expected: Vec<u8> = vec![36, 48, 52, 55]; // 48/60/64/67 − 12
        for n in &leads {
            assert!(expected.contains(&n.pitch),
                "ternaire : pitch {} devrait être un accord transposé ({:?})", n.pitch, expected);
        }

        // Binaire : idem
        let mut cfg2 = cfg_test();
        cfg2.pattern = "reggae".into();
        cfg2.groove = "binaire".into();
        let out2 = generate_notes(&notes_arrays, &beats, &cfg2);
        let leads2: Vec<_> = out2.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(!leads2.is_empty(), "la pompe lead reggae binaire doit jouer");
        for n in &leads2 {
            assert!(expected.contains(&n.pitch),
                "binaire : pitch {} devrait être un accord transposé ({:?})", n.pitch, expected);
        }

        // ROCK : octave d'origine conservée
        let cfg3 = cfg_test(); // rock
        let out3 = generate_notes(&notes_arrays, &beats, &cfg3);
        let leads3: Vec<_> = out3.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(!leads3.is_empty(), "la pompe lead rock doit jouer");
        let original: Vec<u8> = vec![48, 60, 64, 67];
        for n in &leads3 {
            assert!(original.contains(&n.pitch),
                "rock : pitch {} devrait rester dans l'octave d'origine ({:?})", n.pitch, original);
        }
    }

    /// ACCORDS PLAQUÉS : le LEAD aussi joue le voicing REGROUPÉ (registre
    /// médian) dans tous les styles — sauf le skank REGGAE, qui garde son
    /// registre grave historique (transposé −12, R.json).
    #[test]
    fn lead_voicing_regroupe_sauf_reggae() {
        let beats = vec![4.0, 4.0];
        // CM7 plaqué au grave (basse C2 + C3-E3-G3-B3 = 48-59).
        let notes_arrays = vec![vec![36, 48, 52, 55, 59]; 2];
        let attendu = voicing_regroupe(&[48, 52, 55, 59]); // C4-E4-G4-B4
        let rock = generate_notes(&notes_arrays, &beats, &cfg_test());
        let pitches: Vec<u8> = rock.iter()
            .filter(|n| n.channel == CH_LEAD).map(|n| n.pitch).collect();
        assert!(!pitches.is_empty(), "la pompe lead doit jouer");
        assert!(pitches.iter().all(|p| attendu.contains(p)),
            "lead regroupé ({:?}) attendu dans {attendu:?}", pitches);
        // REGGAE : le skank garde le registre grave (voicing brut − 12).
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        let reggae = generate_notes(&notes_arrays, &beats, &cfg);
        let pr: Vec<u8> = reggae.iter()
            .filter(|n| n.channel == CH_LEAD).map(|n| n.pitch).collect();
        assert!(!pr.is_empty());
        assert!(pr.iter().all(|p| *p < VOICING_ROOT_LOW), "skank reggae grave : {pr:?}");
        // B13 étalé (13e à G#5 = 80) : le lead reste dans le registre borné.
        let b13 = vec![vec![35, 59, 63, 66, 69, 73, 80]; 2];
        let out = generate_notes(&b13, &beats, &cfg_test());
        let p13: Vec<u8> = out.iter()
            .filter(|n| n.channel == CH_LEAD).map(|n| n.pitch).collect();
        assert!(!p13.is_empty());
        assert!(p13.iter().all(|p| *p <= VOICING_ROOT_LOW + 11 + VOICING_AMBITUS_MAX as u8),
            "lead B13 hors registre : {p13:?}");
    }

    /// Basse REGGAE v2 : les NOTES viennent de la ligne de walking (accord
    /// complet + approches), jouées selon le RYTHME extrait de R.json — temps
    /// 3 (drop) toujours joué, positions en triolets, rythme qui VARIE d'une
    /// mesure à l'autre.
    #[test]
    fn basse_reggae_ligne_walking_rythme_varie() {
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.walking = false;
        // 8 mesures de Cmaj : la basse joue selon le rythme reggae, notes de
        // la ligne de walking (tessiture [22, 42]).
        let notes_arrays = vec![vec![36, 48, 52, 55]; 8];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let bass: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        // Au moins 2 notes par mesure (drop + temps 1) : 8 mesures → ≥ 16.
        assert!(bass.len() >= 16, "≥ 2 notes/mesure, got {}", bass.len());
        // Le temps 3 (pos 2.0) est joué dans CHAQUE mesure.
        for m in 0..8 {
            assert!(bass.iter().any(|n| (n.start_time - (m as f64 * 4.0 + 2.0)).abs() < 0.01),
                "temps 3 (drop) joué, mesure {m}");
        }
        // Positions en triolets valides (0, 1/3 ou 2/3 dans le temps) et
        // notes dans la tessiture.
        for n in &bass {
            let pos = n.start_time % 1.0;
            let ok = pos.abs() < 1e-6
                || (pos - 1.0 / 3.0).abs() < 1e-6
                || (pos - 2.0 / 3.0).abs() < 1e-6;
            assert!(ok, "position triolet valide : {pos}");
            assert!(n.pitch >= 22 && n.pitch <= 42, "tessiture : {}", n.pitch);
            assert!(n.duration > 0.0 && n.duration <= 1.0 + 1e-9);
        }
        // Diversité : le rythme varie d'une mesure à l'autre (≥ 3 signatures
        // distinctes sur 8 mesures).
        let mut sigs = std::collections::HashSet::new();
        for m in 0..8 {
            let mut v: Vec<(i64, u8)> = bass.iter()
                .filter(|n| (m as f64 * 4.0) <= n.start_time && n.start_time < ((m + 1) as f64 * 4.0))
                .map(|n| ((n.start_time * 1000.0) as i64, n.pitch))
                .collect();
            v.sort_unstable();
            sigs.insert(v);
        }
        assert!(sigs.len() >= 3, "rythme varié entre mesures ({} signatures)", sigs.len());
        // Legato : au moins une note tient 1 temps plein (le drop tenu).
        assert!(bass.iter().any(|n| (n.duration - 1.0).abs() < 1e-9),
            "legato 1 temps présent (drop tenu)");
        // Aucun chevauchement : chaque note finit avant la suivante.
        let mut sorted: Vec<_> = bass.iter().collect();
        sorted.sort_by(|a, b| a.start_time.partial_cmp(&b.start_time).unwrap());
        for w in sorted.windows(2) {
            assert!(w[0].start_time + w[0].duration <= w[1].start_time + 1e-6,
                "legato sans chevauchement");
        }
    }

    /// GÉNÉRATEUR-HÔTE — la BASSE est branchée sur les événements comme la
    /// drums et le piano : pendant un FILL elle se pose (fondamentale tenue
    /// sur la mesure entière), sur un BREATH elle s'allège (temps 1 et 3
    /// seulement), en début de phrase elle attaque franche au temps 1.
    #[test]
    fn basse_branchee_sur_les_evenements_du_host() {
        let mut cfg = cfg_test();
        cfg.seed = Some(42);
        // 16 mesures identiques : cherchons les événements par mesure.
        let notes_arrays = vec![vec![48, 60, 64, 67]; 16];
        let beats = vec![4.0; 16];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        let host_seed = crate::render::mix64(42);

        // FILL / BREATH : la WALKING CONTINUE (plus de réduction à une note
        // tenue ni à 2 notes) — Eric 18/10/2026.
        let mut fill_ok = false;
        for m in 0..16u32 {
            if !crate::host::host_events(host_seed, m).fill { continue; }
            let lo = m as f64 * 4.0;
            let mes: Vec<_> = basses.iter()
                .filter(|n| n.start_time >= lo - 1e-6 && n.start_time < lo + 4.0 - 1e-6)
                .collect();
            assert_eq!(mes.len(), 4, "4 notes de walking pendant un fill (mes {m})");
            assert!((mes[0].start_time - lo).abs() < 1e-6, "au temps 1 (mes {m})");
            fill_ok = true;
        }
        assert!(fill_ok, "au moins un fill avec le seed 42");

        let mut breath_ok = false;
        for m in 0..16u32 {
            if !crate::host::host_events(host_seed, m).breath { continue; }
            let lo = m as f64 * 4.0;
            let mes: Vec<_> = basses.iter()
                .filter(|n| n.start_time >= lo - 1e-6 && n.start_time < lo + 4.0 - 1e-6)
                .collect();
            assert_eq!(mes.len(), 4, "4 notes de walking sur un breath (mes {m})");
            assert!((mes[0].start_time - lo).abs() < 1e-6, "t1 présent (mes {m})");
            breath_ok = true;
        }
        assert!(breath_ok, "au moins un breath avec le seed 42");

        // PHRASE_START (m % 8 == 0) : la vélocité du temps 1 dépasse la
        // normale (attaque franche) — 15 de plus, clampée à 127.
        let v_norm = sc(cfg.tracks.iter().find(|t| t.channel == CH_BASS).unwrap().volume, 127);
        let m0 = basses.iter()
            .find(|n| (n.start_time - 0.0).abs() < 1e-6).unwrap();
        assert_eq!(m0.velocity as i16, (v_norm as i16 + 15).min(127),
            "attaque franche au temps 1 du début de phrase");
    }
    /// des triolets de croches aux CROCHES — pompe lead sur le contretemps
    /// (t + 0.5), basse sur la grille 8ème (le drop reste au temps 3),
    /// drums en positions 0-7. L'Accent 2&4 ne change pas.
    #[test]
    fn reggae_binaire_lead_basse_drums() {
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.groove = "binaire".into();
        cfg.seed = Some(42);
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);

        // Lead : pompe sur le contretemps 8ème (pos % 1 ≈ 0.5), jamais 2/3
        // ni sur les temps — MÊME la version longue (appui, durée 0.5)
        // reste en contretemps (règle Eric : la Lead ne quitte jamais le
        // contretemps).
        let leads: Vec<_> = out.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(!leads.is_empty());
        assert!(leads.iter().all(|n| {
            let p = (n.start_time % 1.0).abs();
            (p - 0.5).abs() < 1e-9
        }), "pompe binaire au contretemps (t + 0.5), appuis compris");

        // Drums : le drop kick+rim au temps 3 (2.0) de chaque mesure, et
        // AUCUN coup sur une position ternaire — distance CIRCULAIRE à la
        // grille 8ème {0, 0.5} < 0.03 (jitter ±1/48), l'écart ternaire
        // (1/3 ≈ 0.333) reste très au-dessus.
        let sur_grille_8e = |t: f64| -> bool {
            let p = t % 1.0;
            let d = (p - 0.0).abs().min((p - 0.5).abs()).min(1.0 - p);
            d < 0.03
        };
        let drums: Vec<_> = out.iter().filter(|n| n.channel == CH_DRUMS).collect();
        for m in 0..8 {
            let t = m as f64 * 4.0 + 2.0;
            assert!(drums.iter().any(|n| n.pitch == 36 && (n.start_time - t).abs() < 0.1),
                "kick drop mes {}", m + 1);
        }
        // Batterie : grille 8ème + ORNEMENTS de charley en DOUBLES-CROCHES
        // (16es) → on tolère les positions {0, 0.25, 0.5, 0.75} (jamais 1/3).
        let sur_grille_16e = |t: f64| -> bool {
            let p = t % 1.0;
            [0.0, 0.25, 0.5, 0.75].iter().any(|&g| {
                let x = (p - g).abs() % 1.0;
                x.min(1.0 - x) < 0.03
            })
        };
        assert!(drums.iter().all(|n| sur_grille_16e(n.start_time)),
            "drums binaires sur la grille 16ème (8es + ornements 16es)");

        // Basse : positions sur la grille 8ème (jamais 1/3 ni 2/3).
        let basses: Vec<_> = out.iter().filter(|n| n.channel == CH_BASS).collect();
        assert!(basses.iter().all(|n| sur_grille_8e(n.start_time)),
            "basse binaire sur la grille 8ème");
        // Accent 2&4 : inchangé (temps 2 et 4 = positions 1.0 et 3.0).
        let acc: Vec<_> = out.iter().filter(|n| n.channel == CH_ACC).collect();
        assert!(acc.iter().any(|n| (n.start_time % 4.0 - 1.0).abs() < 1e-6));
        assert!(acc.iter().any(|n| (n.start_time % 4.0 - 3.0).abs() < 1e-6));
    }

    /// Règle Eric : les appuis Lead/Accent (accords plaqués TENUS 1 temps)
    /// ne doivent JAMAIS être simultanés ni trop proches — un seul kind par
    /// mesure, ≥ 2 mesures (8 temps) entre deux appuis émis.
    #[test]
    fn appuis_lead_accent_jamais_simultanes_ni_proches() {
        for seed in [0u64, 7, 42, 123] {
            let mut cfg = cfg_test();
            cfg.seed = Some(seed);
            // 32 mesures de Cmaj (4 temps).
            let notes_arrays = vec![vec![48, 60, 64, 67]; 32];
            let beats = vec![4.0; 32];
            let out = generate_notes(&notes_arrays, &beats, &cfg);
            // Appuis : Lead (canal 0, durée 0.5 — 1 demi-temps, contretemps)
            // ou Accent tenu (canal 4, temps 2 → pos % 4 ≈ 1, durée 1.0).
            // (L'événement Accent « sur le temps » — pos % 4 ≈ 0 — n'est
            // pas un appui : non contraint.)
            let is_appui = |n: &&CustomNote| {
                (n.channel == CH_LEAD && n.duration >= 0.45)
                    || (n.channel == CH_ACC && n.duration >= 0.9
                        && (n.start_time % 4.0 - 1.0).abs() < 1e-6)
            };
            let mut appuis: Vec<f64> = out.iter().filter(is_appui).map(|n| n.start_time).collect();
            appuis.sort_by(|a, b| a.partial_cmp(b).unwrap());
            appuis.dedup(); // un accord plaqué = 3 notes au même temps
            // Espacement : jamais deux appuis à moins de 8 temps (2 mesures)
            // ni simultanés.
            for w in appuis.windows(2) {
                assert!(w[1] - w[0] >= 8.0 - 1e-6,
                    "appuis trop proches (seed {seed}) : {} puis {}", w[0], w[1]);
            }
            // Jamais d'appui Lead ET Accent dans la même mesure.
            for m in 0..32u32 {
                let lo = m as f64 * 4.0;
                let mut mes: Vec<f64> = out.iter().filter(is_appui)
                    .filter(|n| n.start_time >= lo - 1e-6 && n.start_time < lo + 4.0 - 1e-6)
                    .map(|n| n.start_time)
                    .collect();
                mes.sort_by(|a, b| a.partial_cmp(b).unwrap());
                mes.dedup();
                assert!(mes.len() <= 1, "un seul appui par mesure (seed {seed}, mes {m})");
            }
        }
    }

    /// Règle Eric : l'événement Accent « sur le temps » (accord posé sur
    /// le temps 1, durée 1 temps) n'arrive pas plus d'1 fois toutes les
    /// 8 mesures — au plus 1 par cycle de phrase.
    #[test]
    fn accent_sur_temps_max_1_par_8_mesures() {
        for seed in [0u64, 7, 42, 123, 999] {
            let mut cfg = cfg_test();
            cfg.seed = Some(seed);
            // 64 mesures = 8 cycles de 8.
            let notes_arrays = vec![vec![48, 60, 64, 67]; 64];
            let beats = vec![4.0; 64];
            let out = generate_notes(&notes_arrays, &beats, &cfg);
            // Événement « sur le temps » : canal 4, durée ≥ 0.9, pos % 4 ≈ 0.
            let mut sur_temps: Vec<f64> = out.iter()
                .filter(|n| n.channel == CH_ACC && n.duration >= 0.9 && (n.start_time % 4.0).abs() < 1e-6)
                .map(|n| n.start_time)
                .collect();
            sur_temps.sort_by(|a, b| a.partial_cmp(b).unwrap());
            sur_temps.dedup(); // un accord plaqué = 3 notes au même temps
            assert!(!sur_temps.is_empty(), "l'événement doit arriver (seed {seed})");
            // Au plus 1 par bloc de 8 mesures.
            for cycle in 0..8u32 {
                let lo = cycle as f64 * 32.0;
                let n = sur_temps.iter().filter(|&&t| t >= lo - 1e-6 && t < lo + 32.0 - 1e-6).count();
                assert!(n <= 1, "max 1 événement sur-temps par 8 mesures (seed {seed}, cycle {cycle}) : {n}");
            }
        }
    }

    /// Les trois événements d'arrangement existent : appui Lead, appui
    /// Accent et événement Accent « sur le temps » apparaissent au fil des
    /// seeds (la variété vient du hash de la mesure).
    #[test]
    fn appuis_et_sur_temps_apparaissent() {
        let mut lead = false;
        let mut accent = false;
        let mut sur_temps = false;
        for seed in 0..12u64 {
            let mut cfg = cfg_test();
            cfg.seed = Some(seed);
            let notes_arrays = vec![vec![48, 60, 64, 67]; 32];
            let beats = vec![4.0; 32];
            let out = generate_notes(&notes_arrays, &beats, &cfg);
            lead |= out.iter().any(|n| n.channel == CH_LEAD && n.duration >= 0.45);
            accent |= out.iter().any(|n| n.channel == CH_ACC && n.duration >= 0.9
                && (n.start_time % 4.0 - 1.0).abs() < 1e-6);
            sur_temps |= out.iter().any(|n| n.channel == CH_ACC && n.duration >= 0.9
                && (n.start_time % 4.0).abs() < 1e-6);
        }
        assert!(lead, "au moins un appui Lead sur les seeds testés");
        assert!(accent, "au moins un appui Accent sur les seeds testés");
        assert!(sur_temps, "au moins un événement Accent sur le temps");
    }

    /// Pattern REGGAE : les drums suivent la structure one-drop de
    /// référence (R.json / MyBeautyFull_123.json) — KICK+RIM+HH sur le
    /// temps 3 de CHAQUE mesure, charley dont la RYTHMIQUE varie avec le
    /// seed, ghost snare discrets sur contretemps, crash au début du cycle.
    #[test]
    fn drums_reggae_pattern_8_mesures() {
        let mut cfg = cfg_test();
        cfg.pattern = "reggae".into();
        cfg.seed = Some(42); // déterministe
        // 8 mesures : cycle complet généré.
        let notes_arrays = vec![vec![48, 60, 64, 67]; 8];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let drums: Vec<_> = out.iter().filter(|n| n.channel == CH_DRUMS).collect();
        assert!(!drums.is_empty(), "les drums reggae doivent jouer");
        // Le « drop » KICK 36 + RIM 37 au temps 3 (2.0 ± jitter) de CHAQUE
        // mesure — c'est le socle one-drop, invariant.
        for m in 0..8 {
            let t = m as f64 * 4.0 + 2.0;
            assert!(drums.iter().any(|n| n.pitch == 36 && (n.start_time - t).abs() < 0.1),
                "kick du drop mes {}", m + 1);
            assert!(drums.iter().any(|n| n.pitch == 37 && (n.start_time - t).abs() < 0.1),
                "rim du drop mes {}", m + 1);
            assert!(drums.iter().any(|n| n.pitch == 42 && (n.start_time - t).abs() < 0.1),
                "HH du drop mes {}", m + 1);
        }
        // Crash 49 au temps 1 de la 1re mesure du cycle (0.0 ± jitter).
        assert!(drums.iter().any(|n| n.pitch == 49 && n.start_time.abs() < 0.1),
            "crash début de cycle");
        // Ghost snare (38) : discret (vel ≤ 39) et jamais sur les temps.
        let ghosts: Vec<_> = drums.iter().filter(|n| n.pitch == 38).collect();
        assert!(ghosts.iter().all(|n| n.velocity <= 39), "ghost snare discret");
        assert!(ghosts.iter().all(|n| {
            let r = ((n.start_time % 4.0) * 12.0).round() as i32 % 12;
            matches!(r, 1 | 2 | 4 | 5 | 7 | 8 | 10 | 11)
        }), "ghost snare sur contretemps uniquement");
        // 16 mesures → le cycle se répète, aucun coup hors bornes (jitter inclus).
        let notes_arrays = vec![vec![48, 60, 64, 67]; 16];
        let beats = vec![4.0; 16];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        let drums: Vec<_> = out.iter().filter(|n| n.channel == CH_DRUMS).collect();
        assert!(drums.iter().all(|n| n.start_time >= -0.05 && n.start_time + n.duration <= 64.5 + 1e-9),
            "aucun coup hors bornes (jitter inclus)");
    }

    /// Notation 3: (1,333 temps) : le lead skank joue (1 attaque), drums au
    /// temps 0, et le lead ne déborde pas (le contretemps 0,5 est dans l'accord).
    #[test]
    fn accord_3_tiers_de_mesure_lead_et_drums() {
        let cfg = cfg_test();
        let notes_arrays = vec![vec![48, 60, 64, 67]];
        let out = generate_notes(&notes_arrays, &[4.0 / 3.0], &cfg);

        let leads: Vec<_> = out.iter().filter(|n| n.channel == CH_LEAD).collect();
        assert!(!leads.is_empty(), "lead doit jouer");
        assert!(leads.iter().all(|n| n.start_time + n.duration <= 4.0 / 3.0 + 1e-9),
            "le lead ne doit pas déborder de l'accord (3:)");
        assert!(out.iter().any(|n| n.channel == CH_DRUMS), "drums doivent jouer");
    }

    // ─── TONALITÉ (assistant d'harmonie → générateur de figures) ───

    /// Gammes de la tonalité + appartenance + approche diatonique.
    #[test]
    fn tonality_gammes_et_approche() {
        let c_maj = Tonality { tonic: 0, minor: false };
        assert_eq!(c_maj.scale_pcs(), [0, 2, 4, 5, 7, 9, 11]);
        let a_min = Tonality { tonic: 9, minor: true };
        assert_eq!(a_min.scale_pcs(), [9, 11, 0, 2, 4, 5, 7]);
        assert!(c_maj.contains(64), "E est dans C majeur");
        assert!(!c_maj.contains(66), "F# n'y est pas");
        // Approche : la note de la gamme juste SOUS la cible.
        assert_eq!(c_maj.step_below(65), Some(64), "F → E");
        assert_eq!(c_maj.step_below(62), Some(60), "D → C");
        assert_eq!(c_maj.step_below(24), None, "trop grave pour approcher");
    }

    /// `detect_key_tonality` (tonique + mode) est la source de `detect_key`
    /// (masque) : les deux doivent rester cohérents.
    #[test]
    fn detect_key_tonality_coherent_avec_le_masque() {
        // Un accord SEUL pose sa tonalité : Fm7 (F Ab C Eb) → F mineur.
        let fm7 = vec![vec![41u8, 44, 48, 51]];
        assert_eq!(detect_key_tonality(&fm7), Some((5, true)), "Fm7 → F mineur");
        // Le masque de `detect_key` correspond EXACTEMENT à cette tonalité.
        let (tonic, minor) = detect_key_tonality(&fm7).unwrap();
        let mask = detect_key(&fm7).expect("masque détecté");
        assert_eq!(mask, Tonality { tonic, minor }.scale_mask());
        // Séquence : cohérence également (même scoring que l'ancien `detect_key`).
        let seq = vec![vec![41u8, 44, 48, 51], vec![36, 39, 43, 46]];
        let (t2, m2) = detect_key_tonality(&seq).expect("tonalité de la séquence");
        assert_eq!(detect_key(&seq).unwrap(), Tonality { tonic: t2, minor: m2 }.scale_mask());
        // Séquence vide : aucune tonalité.
        assert_eq!(detect_key_tonality(&[]), None);
        assert_eq!(detect_key(&[]), None);
        // scale_mask : 7 notes à true.
        let m = Tonality { tonic: 0, minor: false }.scale_mask();
        assert_eq!(m.iter().filter(|v| **v).count(), 7);
        assert!(m[0] && m[2] && m[4] && m[5] && m[7] && m[9] && m[11]);
        assert!(!m[1] && !m[3] && !m[6] && !m[8] && !m[10]);
    }

    /// CARTE DES TONALITÉS : le morceau peut MODULER — la tonalité est
    /// détectée PAR SECTION (accords réellement joués dans la section).
    #[test]
    fn keymap_detecte_les_modulations_par_section() {
        // Mesures 0-1 : Do majeur (C E G) · mesures 2-3 : Ré mineur (D F A).
        let notes_arrays = vec![
            vec![60u8, 64, 67], vec![60, 64, 67],
            vec![50, 53, 57], vec![50, 53, 57],
        ];
        let beats = vec![4.0; 4];
        let mut cfg = cfg_test();
        cfg.structure = vec![
            StructEv { beat: 0.0, tag: Some("Couplet".into()), ..Default::default() },
            StructEv { beat: 8.0, tag: Some("Refrain".into()), ..Default::default() },
        ];
        let km = KeyMap::build(&notes_arrays, &beats, &cfg, 4.0);
        let c_maj = Some(Tonality { tonic: 0, minor: false });
        let d_min = Some(Tonality { tonic: 2, minor: true });
        assert_eq!(km.at(0), c_maj, "1re section en Do majeur");
        assert_eq!(km.at(1), c_maj);
        assert_eq!(km.at(2), d_min, "2e section : la modulation est vue");
        assert_eq!(km.at(3), d_min);
    }

    /// Sans structure (ou structure sans modulation) : la carte est TRIVIALE
    /// (tonalité globale — assistant d'harmonie ou détection interne).
    #[test]
    fn keymap_triviale_sans_modulation() {
        let notes_arrays = vec![vec![60u8, 64, 67], vec![60, 64, 67]];
        let beats = vec![4.0; 2];
        let mut cfg = cfg_test();
        cfg.tonality = Some(Tonality { tonic: 0, minor: false });
        // Aucune structure → tonalité globale partout.
        let km = KeyMap::build(&notes_arrays, &beats, &cfg, 4.0);
        assert!(km.segs.is_empty(), "aucun segment sans structure");
        assert_eq!(km.at(0), Some(Tonality { tonic: 0, minor: false }));
        assert_eq!(km.at(99), Some(Tonality { tonic: 0, minor: false }));
        // Structure dont les sections détectent la MÊME tonalité → trivial.
        cfg.structure = vec![
            StructEv { beat: 0.0, tag: Some("Couplet".into()), ..Default::default() },
            StructEv { beat: 4.0, tag: Some("Refrain".into()), ..Default::default() },
        ];
        let km2 = KeyMap::build(&notes_arrays, &beats, &cfg, 4.0);
        assert!(km2.segs.len() <= 1, "pas de changement de tonalité : {:?}", km2.segs);
        assert_eq!(km2.at(1), Some(Tonality { tonic: 0, minor: false }));
    }

    /// WALKING BASS : la ligne suit la tonalité de SA SECTION — les approches
    /// s'adaptent quand le morceau module (au lieu d'une seule gamme globale).
    #[test]
    fn walking_bass_suit_la_tonalite_de_la_section() {        // Section 1 : Do majeur (C E G) · section 2 : Lab majeur (Ab C Eb),
        // HORS de la tonalité globale annoncée (Do majeur).
        let notes_arrays = vec![
            vec![60u8, 64, 67], vec![60, 64, 67],
            vec![56, 60, 63], vec![56, 60, 63],
        ];
        let beats = vec![4.0; 4];
        let mk = |structure: Vec<StructEv>| {
            let mut cfg = cfg_test();
            cfg.structure = structure;
            // Tonalité GLOBALE (assistant d'harmonie) : Do majeur — sans
            // détection par section, la 2e partie resterait en Do majeur.
            cfg.tonality = Some(Tonality { tonic: 0, minor: false });
            cfg
        };
        let bass_of = |ns: &[CustomNote], from: f64| ns.iter()
            .filter(|n| n.channel == CH_BASS && n.start_time >= from)
            .map(|n| n.pitch)
            .collect::<Vec<_>>();

        let avec = generate_notes(&notes_arrays, &beats, &mk(vec![
            StructEv { beat: 0.0, tag: Some("Couplet".into()), ..Default::default() },
            StructEv { beat: 8.0, tag: Some("Refrain".into()), ..Default::default() },
        ]));
        let s2 = bass_of(&avec, 8.0);
        assert!(!s2.is_empty(), "la section 2 doit avoir une ligne de basse");
        // La ligne ENTIÈRE de la 2e section est dans la gamme de SA section
        // (notes de l'accord ET approche diatonique).
        let ab_maj = Tonality { tonic: 8, minor: false };
        assert!(s2.iter().all(|p| ab_maj.contains(*p)),
            "la basse de la 2e section reste en Lab majeur : {s2:?}");

        // Sans structure : la tonalité globale (Do majeur) s'applique → une
        // note d'approche sort de Lab majeur (la gamme ne borne plus pareil).
        let sans = generate_notes(&notes_arrays, &beats, &mk(Vec::new()));
        let s2_sans = bass_of(&sans, 8.0);
        assert!(s2_sans.iter().any(|p| !ab_maj.contains(*p)),
            "sans la modulation, l'approche vient de la gamme globale : {s2_sans:?}");
        assert_ne!(s2, s2_sans, "la modulation change la ligne de basse");
    }

    /// EXTENSIONS DIATONIQUES (option commutable) : 9e de la gamme ajoutée au
    /// voicing (au-dessus), puis 6e quand la 9e est déjà prise, jamais de
    /// doublon, rien si la tonalité est inconnue.
    #[test]
    fn diatonic_extension_choisit_9e_puis_6e() {
        let c_maj = Some(Tonality { tonic: 0, minor: false });
        // C E G en Do majeur → 9e = D (pc 2), placée AU-DESSUS (D5 = 74).
        assert_eq!(diatonic_extension(&[60, 64, 67], 60, c_maj), Some(74));
        // 9e DÉJÀ dans l'accord → on prend la 6e (A), toujours au-dessus.
        assert_eq!(diatonic_extension(&[60, 64, 67, 74], 60, c_maj), Some(81));
        // Tonalité inconnue → aucune extension.
        assert_eq!(diatonic_extension(&[60, 64, 67], 60, None), None);
        // Accord chromatique saturant la gamme → aucune extension possible.
        assert_eq!(diatonic_extension(&[60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71], 60, c_maj), None);
        // L'extension est TOUJOURS une note de la gamme.
        let ext = diatonic_extension(&[62, 65, 69], 62, Some(Tonality { tonic: 2, minor: true })).unwrap();
        assert!(Tonality { tonic: 2, minor: true }.contains(ext), "Dm en Ré mineur → extension en gamme");
    }

    /// VOICING d'harmonie : l'option COMMUTE entre approche standard (accord
    /// seul) et enrichissement diatonique.
    #[test]
    fn harmony_voicing_commutable() {
        let c_maj = Some(Tonality { tonic: 0, minor: false });
        assert_eq!(harmony_voicing(&[60, 64, 67], 60, c_maj, false), vec![60, 64, 67]);
        assert_eq!(harmony_voicing(&[60, 64, 67], 60, c_maj, true), vec![60, 64, 67, 74]);
        // Option active mais tonalité inconnue → aucun enrichissement.
        assert_eq!(harmony_voicing(&[60, 64, 67], 60, None, true), vec![60, 64, 67]);
    }

    /// VOICING « REGROUPÉ » (demande Eric 18/09/2026) : les notes des accords
    /// plaqués restent dans un registre MÉDIAN — ni écrasées dans le grave
    /// (CM7 = C E G B), ni étalées vers l'aigu (B13 → 13e à G#5).
    #[test]
    fn voicing_regroupe_registre_median() {
        // CM7 plaqué une octave trop bas (C3-E3-G3-B3, MIDI 48-59) → remonté
        // dans la fenêtre : C4-E4-G4-B4.
        assert_eq!(voicing_regroupe(&[48, 52, 55, 59]), vec![60, 64, 67, 71]);
        // B13 : empilement d'origine = B3 → G#5 (ambitus 21, « trop haut ») →
        // RE-EMPILEMENT COMPACT (ambitus 10) ; l'ordre des degrés de l'accord
        // est conservé dans le retour (GIMIC s'appuie dessus).
        assert_eq!(
            voicing_regroupe(&[59, 63, 66, 69, 73, 80]),
            vec![59, 63, 66, 69, 61, 68]
        );
        // Accords de 9e : l'ambitus de 14 (9e M) est CONSERVÉ (position
        // classique fondamentale en bas, 9e au sommet).
        assert_eq!(voicing_regroupe(&[50, 53, 57, 60, 64]), vec![62, 65, 69, 72, 76]);
        // La fondamentale est toujours dans [G3..F#4] et le voicing borné.
        for root in 0..12u8 {
            for chord in [
                vec![root + 36],
                vec![root + 36, root + 40, root + 43],
                vec![root + 36, root + 40, root + 43, root + 47],
                vec![root + 36, root + 40, root + 43, root + 47, root + 50, root + 57],
            ] {
                let v = voicing_regroupe(&chord);
                assert_eq!(v.len(), chord.len(), "aucune note perdue ni ajoutée");
                assert_eq!(v[0] % 12, root % 12, "le 1er degré reste la fondamentale");
                assert!(
                    v[0] >= VOICING_ROOT_LOW && v[0] <= VOICING_ROOT_LOW + 11,
                    "fondamentale dans la fenêtre médiane : {v:?}"
                );
                let span = *v.iter().max().unwrap() - *v.iter().min().unwrap();
                assert!(span <= VOICING_AMBITUS_MAX as u8, "ambitus borné : {v:?}");
                assert!(*v.iter().max().unwrap() <= VOICING_ROOT_LOW + 11 + VOICING_AMBITUS_MAX as u8);
            }
        }
    }

    /// INTÉGRATION : la suite d'accords de la demande (CM7 Dm9 Em7 FM7 G7 Am9
    /// B13 CM7) donne des plaqués d'harmonie (comping/nappes + Accent) tous
    /// dans le registre médian — plus de B13 étalé sur presque deux octaves.
    #[test]
    fn voicing_regroupe_suite_accords_registre_median() {
        let mut cfg = cfg_test();
        for t in &mut cfg.tracks {
            if t.channel == CH_STR { t.program = 0; } // piano GM (comping)
        }
        // Accords tels que le frontend les envoie (basse octave 2 = 36+pc,
        // chord tones empilés à partir de la fondamentale).
        let notes_arrays = vec![
            vec![36, 48, 52, 55, 59],        // CM7
            vec![38, 50, 53, 57, 60, 64],    // Dm9
            vec![40, 52, 55, 59, 62],        // Em7
            vec![41, 53, 57, 60, 64],        // FM7
            vec![43, 55, 59, 62, 65],        // G7
            vec![45, 57, 60, 64, 67, 71],    // Am9
            vec![35, 59, 63, 66, 69, 73, 80], // B13 (13e à G#5 dans l'ancien voicing)
            vec![36, 48, 52, 55, 59],        // CM7
        ];
        let beats = vec![4.0; 8];
        let out = generate_notes(&notes_arrays, &beats, &cfg);
        for n in out.iter().filter(|n| n.channel == CH_STR || n.channel == CH_ACC) {
            assert!(
                n.pitch >= VOICING_ROOT_LOW && n.pitch <= VOICING_ROOT_LOW + 11 + VOICING_AMBITUS_MAX as u8,
                "harmonie hors du registre médian : pitch {} ({:?})",
                n.pitch,
                n
            );
        }
    }

    /// INTÉGRATION : l'option fait bien varier les instruments d'HARMONIE
    /// (nappes ici) et seule la 9e/6e diatonique est ajoutée.
    #[test]
    fn diatonic_ext_ajoute_la_9e_aux_nappes() {
        let notes_arrays = vec![vec![48u8, 60, 64, 67]];
        let beats = vec![4.0];
        let mk = |ext: bool, ton: Option<Tonality>| {
            let mut cfg = cfg_test();
            cfg.diatonic_ext = ext;
            cfg.tonality = ton;
            cfg
        };
        let str_notes = |ns: &[CustomNote]| ns.iter()
            .filter(|n| n.channel == CH_STR)
            .map(|n| n.pitch)
            .collect::<Vec<_>>();
        let standard = generate_notes(&notes_arrays, &beats, &mk(false, Some(Tonality { tonic: 0, minor: false })));
        let enrichi = generate_notes(&notes_arrays, &beats, &mk(true, Some(Tonality { tonic: 0, minor: false })));
        let s0 = str_notes(&standard);
        let s1 = str_notes(&enrichi);
        assert_eq!(s0.len() + 1, s1.len(), "exactement UNE note ajoutée par accord : {s0:?} → {s1:?}");
        assert!(s1.contains(&74) && !s0.contains(&74), "la 9e (D) enrichit le voicing");
        // Toutes les notes d'harmonie restent dans la tonalité.
        let c_maj = Tonality { tonic: 0, minor: false };
        assert!(s1.iter().all(|p| c_maj.contains(*p)), "{s1:?} hors gamme");
        // Le générateur DÉTECTE la tonalité si l'assistant n'en fournit pas.
        let detecte = generate_notes(&notes_arrays, &beats, &mk(true, None));
        assert_eq!(str_notes(&detecte), s1, "même résultat avec la tonalité détectée");
    }

    /// Réserve de notes du RIFF : accord seul sans tonalité, accord + degrés de
    /// la gamme avec tonalité (triés, sans doublon, dans le registre).
    #[test]
    fn riff_pool_accord_puis_gamme() {
        let chord = [60u8, 64, 67];
        assert_eq!(riff_pool(&chord, None), vec![60, 64, 67]);
        let pool = riff_pool(&chord, Some(Tonality { tonic: 0, minor: false }));
        assert!(pool.len() > chord.len(), "la gamme enrichit la réserve : {pool:?}");
        assert!(pool.contains(&62), "D (degré de C majeur) disponible");
        let mut sorted = pool.clone();
        sorted.sort_unstable();
        assert_eq!(pool, sorted, "réserve triée du grave à l'aigu");
    }

    /// RIFF : sans tonalité, uniquement les notes de l'accord ; avec, il puise
    /// aussi dans la gamme — sans jamais en sortir.
    #[test]
    fn riff_diatonique_avec_tonalite() {
        let grid = vec![vec![60u8, 64, 67]];
        let beats = vec![4.0];
        let mk = |ton: Option<Tonality>| RenderCfg::builder()
            .walking(false)
            .seed(Some(7))
            .structure(vec![StructEv { beat: 0.0, mark: Some("RIFF".into()), ..Default::default() }])
            .tonality(ton)
            .tracks(vec![
                TrackCfg { channel: CH_LEAD, program: 51, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ])
            .build();
        let pcs = |ns: &[CustomNote]| {
            let mut v: Vec<u8> = ns.iter().filter(|n| n.channel == CH_LEAD).map(|n| n.pitch % 12).collect();
            v.sort_unstable();
            v.dedup();
            v
        };

        // Sans tonalité FOURNIE : la tonalité est DÉTECTÉE sur les accords du
        // morceau (C majeur ici) → la réserve est élargie de la même façon
        // (demande Eric : la ou les tonalités du morceau servent au
        // générateur, même sans assistant d'harmonie).
        let c_maj = Tonality { tonic: 0, minor: false };
        let sans = generate_notes(&grid, &beats, &mk(None));
        assert!(
            sans.iter().all(|n| n.channel != CH_LEAD || c_maj.contains(n.pitch)),
            "la tonalité détectée borne le riff → {:?}",
            sans.iter().filter(|n| n.channel == CH_LEAD).map(|n| n.pitch).collect::<Vec<_>>()
        );
        assert_eq!(sans.iter().filter(|n| n.channel == CH_LEAD).count(), 8);

        let avec = generate_notes(&grid, &beats, &mk(Some(Tonality { tonic: 0, minor: false })));
        // SOURCE UNIQUE de tonalité : fournie par l'assistant ou détectée,
        // le riff produit EXACTEMENT les mêmes notes.
        let notes_of = |ns: &[CustomNote]| ns.iter()
            .filter(|n| n.channel == CH_LEAD)
            .map(|n| (n.start_time, n.pitch))
            .collect::<Vec<_>>();
        assert_eq!(notes_of(&sans), notes_of(&avec));
        let p = pcs(&avec);
        assert!(p.len() > 3, "la gamme ouvre la réserve : {p:?}");
        let scale = Tonality { tonic: 0, minor: false };
        assert!(avec.iter().all(|n| n.channel != CH_LEAD || scale.contains(n.pitch)),
            "le riff reste DANS la tonalité");
        // Le riff joue toujours 2 croches par temps.
        assert_eq!(avec.iter().filter(|n| n.channel == CH_LEAD).count(), 8);
    }

    /// BREAK + tonalité : approche diatonique sur le dernier demi-temps vers
    /// l'accord suivant. La tonalité vient de l'assistant d'harmonie OU de la
    /// DÉTECTION sur les accords (modulations comprises) : dans les deux cas
    /// la relance est posée, et elle reste DIATONIQUE.
    #[test]
    fn break_avec_tonalite_ajoute_une_approche() {
        let grid = vec![vec![60u8, 64, 67], vec![65, 69, 72]];
        let beats = vec![4.0, 4.0];
        let mk = |ton: Option<Tonality>| RenderCfg::builder()
            .walking(false)
            .seed(Some(3))
            .structure(vec![StructEv { beat: 0.0, mark: Some("BREAK".into()), ..Default::default() }])
            .tonality(ton)
            .tracks(vec![
                TrackCfg { channel: CH_LEAD, program: 51, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ])
            .build();
        // Sans tonalité FOURNIE : la tonalité est DÉTECTÉE sur les accords
        // du morceau → la relance est quand même posée (demande Eric : la ou
        // les tonalités du morceau servent au générateur).
        let sans = generate_notes(&grid, &beats, &mk(None));
        let sans_pickups: Vec<&CustomNote> = sans.iter()
            .filter(|n| n.channel == CH_LEAD && (n.start_time - 3.5).abs() < 1e-9)
            .collect();
        assert_eq!(sans_pickups.len(), 1,
            "relance DIATONIQUE sur la tonalité détectée : {:?}",
            sans.iter().filter(|n| n.channel == CH_LEAD && n.start_time < 4.0)
                .map(|n| (n.start_time, n.pitch)).collect::<Vec<_>>());
        // L'approche reste une note de la gamme détectée (C majeur ici).
        assert!(Tonality { tonic: 0, minor: false }.contains(sans_pickups[0].pitch));

        let avec = generate_notes(&grid, &beats, &mk(Some(Tonality { tonic: 0, minor: false })));
        let pickups: Vec<&CustomNote> = avec.iter()
            .filter(|n| n.channel == CH_LEAD && (n.start_time - 3.5).abs() < 1e-9)
            .collect();
        assert_eq!(pickups.len(), 1, "une approche sur le dernier demi-temps : {:?}",
            avec.iter().filter(|n| n.channel == CH_LEAD && n.start_time < 4.0).map(|n| n.start_time).collect::<Vec<_>>());
        assert_eq!(pickups[0].pitch, 64, "F (accord suivant) → E, note de C majeur");
        assert!(pickups[0].duration >= 0.5 - 1e-9);
    }
}

#[cfg(test)]
mod tests_triolets {
    use super::*;

    fn cfg_tt() -> RenderCfg {
        RenderCfg {
            tempo_map: Vec::new(),
            tempo: 120.0, pattern: "rock".into(), groove: "ternaire".into(), walking: false, sig: "4/4".into(), lead_inst: 51,
            seed: Some(0),
            structure: Vec::new(),
            reggae: Default::default(), salsa: Default::default(), jazz: Default::default(), mode: None, kit: None, kits: Default::default(), tonality: None,
            diatonic_ext: false,
            use432: false,
            tracks: vec![
                TrackCfg { channel: CH_LEAD, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_BASS, program: 1, volume: 100, mute: false, drums: false, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
                TrackCfg { channel: CH_DRUMS, program: 1, volume: 100, mute: false, drums: true, bank_msb: 0, bank_lsb: 0, transpose: 0, fx: Default::default() },
            ],
        }
    }

    /// Parse un SMF et renvoie les ticks absolus des note-on d'un canal donné.
    fn smf_ticks(smf: &[u8], canal: u8) -> Vec<u32> {
        let mut out = Vec::new();
        let mut i = 0;
        assert_eq!(&smf[i..i + 4], b"MThd");
        i += 4;
        let hlen = u32::from_be_bytes(smf[i..i + 4].try_into().unwrap()) as usize;
        i += 4 + hlen;
        while i + 4 <= smf.len() {
            assert_eq!(&smf[i..i + 4], b"MTrk");
            i += 4;
            let tlen = u32::from_be_bytes(smf[i..i + 4].try_into().unwrap()) as usize;
            i += 4;
            let end = i + tlen;
            let mut tick = 0u32;
            let mut running: Option<u8> = None;
            while i < end {
                // delta-time VLQ
                let mut delta = 0u32;
                loop {
                    let b = smf[i];
                    i += 1;
                    delta = (delta << 7) | (b & 0x7f) as u32;
                    if b & 0x80 == 0 { break; }
                }
                tick += delta;
                let mut status = smf[i];
                if status & 0x80 == 0 {
                    status = running.expect("running status sans statut initial");
                } else {
                    i += 1;
                }
                match status {
                    0x80..=0xef => {
                        let nbytes = match status & 0xf0 {
                            0xc0 | 0xd0 => 1, // program change / channel pressure
                            _ => 2,
                        };
                        let ch = status & 0x0f;
                        let d2 = if nbytes == 2 { smf[i + 1] } else { 0 };
                        i += nbytes;
                        running = Some(status);
                        if status & 0xf0 == 0x90 && d2 > 0 && ch == canal {
                            out.push(tick);
                        }
                    }
                    0xff => {
                        i += 1; // type de meta event
                        let mut mlen = 0u32;
                        loop {
                            let b = smf[i];
                            i += 1;
                            mlen = (mlen << 7) | (b & 0x7f) as u32;
                            if b & 0x80 == 0 { break; }
                        }
                        i += mlen as usize;
                    }
                    _ => {
                        // sysex (0xf0/0xf7) : sauter par longueur VLQ
                        let mut slen = 0u32;
                        loop {
                            let b = smf[i];
                            i += 1;
                            slen = (slen << 7) | (b & 0x7f) as u32;
                            if b & 0x80 == 0 { break; }
                        }
                        i += slen as usize;
                    }
                }
            }
        }
        out
    }

    /// 3:Cx3 sur 2 mesures = 6 accords de 4/3 temps. Les attaques de basse
    /// doivent tomber pile sur les ticks 0, 384, 768, 1152, 1536, 1920
    /// (une mesure de 4 temps = 1152 ticks à 288 tpb ; 4/3 × 288 = 384).
    /// La troncature donnait 383/767 (dérive de 1 tick par frontière) —
    /// l'arrondi (round) des conversions beats→ticks corrige la dérive.
    #[test]
    fn triolets_couvrent_exactement_deux_mesures() {
        let cfg = cfg_tt();
        let notes_arrays = vec![vec![48, 60, 64, 67]; 6];
        let beats: Vec<f64> = vec![4.0 / 3.0; 6];
        let smf = generate_smf_fmt0(&notes_arrays, &beats, &cfg, &std::collections::HashMap::new());
        let ticks = smf_ticks(&smf, CH_BASS);
        assert_eq!(ticks, vec![0, 384, 768, 1152, 1536, 1920],
            "les triolets 3: doivent couvrir exactement 2 mesures de 4 temps");
    }

    /// GROOVE ternaire/binaire sur TOUS les styles (demande Eric 13/09) : la
    /// pompe lead passe du contretemps 8ème (t+0,5) au 3e triolet (t+2/3) et
    /// le hi-hat joue un SHUFFLE (1er + 3e triolet) — pour rock/pop/bossa/
    /// onedrop aussi, plus seulement reggae/jazz.
    #[test]
    fn groove_ternaire_tous_les_styles() {
        let notes = vec![vec![48u8, 60, 64, 67]]; // basse + C E G
        let beats = vec![4.0];
        for pat in ["rock", "pop", "bossa", "onedrop"] {
            let mut tern = cfg_tt();
            tern.pattern = pat.into();
            tern.groove = "ternaire".into();
            let mut bin = cfg_tt();
            bin.pattern = pat.into();
            bin.groove = "binaire".into();
            let n_t = generate_notes(&notes, &beats, &tern);
            let n_b = generate_notes(&notes, &beats, &bin);
            let frac = |t: f64| t - t.floor();
            // Lead : le groove fait swinguer les contretemps du style
            // (rock et bossa en ont ; pop/onedrop jouent sur le temps).
            let has = |v: &Vec<CustomNote>, off: f64| v.iter().any(|n| n.channel == CH_LEAD
                && (frac(n.start_time) - off).abs() < 1e-6);
            if pat == "rock" || pat == "bossa" {
                assert!(has(&n_t, 2.0 / 3.0), "{pat} ternaire : lead swingué (3e triolet) attendu");
                assert!(has(&n_b, 0.5), "{pat} binaire : lead au contretemps attendu");
            }
            // Hi-hat : shuffle ternaire (1er triolet) présent, absent en binaire.
            let has_tri = |v: &Vec<CustomNote>| v.iter().any(|n| n.channel == CH_DRUMS
                && n.pitch == HH && (frac(n.start_time) - 1.0 / 3.0).abs() < 1e-6);
            assert!(has_tri(&n_t), "{pat} ternaire : le hi-hat doit jouer le 1er triolet");
            assert!(!has_tri(&n_b), "{pat} binaire : pas de triolet au hi-hat");
            assert_ne!(n_t.len(), n_b.len(), "{pat} : le groove doit changer le rendu");
        }
    }

    /// BREAK et BREAK CYMBAL : plusieurs variantes tirées par mesure/seed.
    #[test]
    fn break_variantes_par_seed() {
        use std::collections::HashSet;
        let mut b: HashSet<String> = HashSet::new();
        let mut c: HashSet<String> = HashSet::new();
        for s in 0..16u64 {
            b.insert(format!("{:?}", break_variant(s, 3, 5)));
            c.insert(format!("{:?}", break_cymbal_variant(s, 3, 4)));
        }
        assert!(b.len() >= 3, "variantes de BREAK attendues, obtenu {}", b.len());
        assert!(c.len() >= 3, "variantes de BREAK CYMBAL attendues, obtenu {}", c.len());
        // Chaque variante de break-cymbales : UN SEUL coup de cymbale (49).
        for s in 0..16u64 {
            let v = break_cymbal_variant(s, 3, 4);
            assert_eq!(v.iter().filter(|(_, p, _)| *p == 49).count(), 1);
        }
    }

    /// Le RIFF VIT : d'une mesure (ou d'une phrase) à l'autre, le motif tiré
    /// dans la banque change (demande Eric 14/09, étendue le 18/09).
    #[test]
    fn riff_variantes_par_seed() {
        use std::collections::HashSet;
        let notes = vec![vec![48u8, 52, 55, 59]; 16];
        let beats = vec![4.0; 16];
        let mut cfg = cfg_tt();
        cfg.reggae.riff_variety = 8;
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(64.0), ..Default::default() }];
        let out = generate_notes(&notes, &beats, &cfg);
        // Motif = suite (offset, pitch) de chaque mesure.
        let mut motifs: HashSet<Vec<(i64, u8)>> = HashSet::new();
        for m in 0..16usize {
            let b0 = m as f64 * 4.0;
            let mut v: Vec<(i64, u8)> = out.iter()
                .filter(|n| n.channel == CH_LEAD && n.start_time >= b0 && n.start_time < b0 + 4.0)
                .map(|n| (((n.start_time - b0) * 12.0).round() as i64, n.pitch))
                .collect();
            v.sort();
            motifs.insert(v);
        }
        assert!(motifs.len() >= 3, "le riff doit varier au fil des mesures : {motifs:?}");
    }

    /// A5 — la RÉSERVE du RIFF suit le voicing REGROUPÉ (registre médian,
    /// le même que la pompe) : plus de riff écrasé dans le grave de l'accord
    /// brut ; les pas restent dans la réserve (à ±1 octave près).
    #[test]
    fn riff_reserve_alignee_sur_le_voicing_regroupe() {
        let c_maj = Tonality { tonic: 0, minor: false };
        // Réserve : voicing regroupé (C4-E4-G4-B4 = 60-71) + gamme de Do.
        let pool = riff_pool(&[48, 52, 55, 59], Some(c_maj));
        assert_eq!(pool.first(), Some(&60), "la réserve part de la fondamentale regroupée");
        assert_eq!(pool.iter().filter(|&&p| p == 60).count(), 1, "pas de doublon");
        assert!(pool.contains(&62) && pool.contains(&64) && pool.contains(&67));
        // Sans tonalité : uniquement le voicing.
        assert_eq!(riff_pool(&[48, 52, 55, 59], None), vec![60, 64, 67, 71]);
        // Rendu : les pas du riff vivent dans cette réserve (± 1 octave).
        let notes = vec![vec![36u8, 48, 52, 55, 59]; 4];
        let beats = vec![4.0; 4];
        let mut cfg = cfg_tt();
        cfg.tonality = Some(c_maj);
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(16.0), ..Default::default() }];
        let out = generate_notes(&notes, &beats, &cfg);
        let ps: Vec<u8> = out.iter().filter(|n| n.channel == CH_LEAD).map(|n| n.pitch).collect();
        assert!(!ps.is_empty(), "le riff doit jouer");
        for &p in &ps {
            let p = p as i32;
            let ok = [0, -12, 12].iter().any(|d| pool.contains(&((p + d).clamp(24, 108) as u8)));
            assert!(ok, "pitch {p} hors réserve du voicing regroupé : {ps:?}");
        }
    }

    /// A2 — les phrases couvrent PLUSIEURS mesures : sur une plage RIFF de
    /// 4 mesures à accord constant, une phrase de 2 mesures est écrite une
    /// seule fois (aucune mesure ne reste vide, pas de redite par mesure).
    #[test]
    fn riff_phrase_de_deux_mesures_sur_une_plage() {
        let notes = vec![vec![48u8, 52, 55, 59]; 4];
        let beats = vec![4.0; 4];
        let mut cfg = cfg_tt();
        cfg.reggae.riff_variety = 8;
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(16.0), ..Default::default() }];
        // Capacité de la phrase : 4 mesures possibles sur la plage.
        let starts: Vec<f64> = vec![0.0, 4.0, 8.0, 12.0];
        assert_eq!(riff_caps(&notes, &starts, &cfg, 4.0, 0), 4);
        let out = generate_notes(&notes, &beats, &cfg);
        // Chaque mesure de la plage reçoit des notes (les phrases s'enchaînent).
        for m in 0..4usize {
            let b0 = m as f64 * 4.0;
            let n = out.iter().filter(|n| n.channel == CH_LEAD
                && n.start_time >= b0 && n.start_time < b0 + 4.0).count();
            assert!(n >= 2, "mesure {m} sans riff ({n} notes)");
        }
        // Hors de la plage : plus rien.
        assert!(!out.iter().any(|n| n.channel == CH_LEAD && n.start_time >= 16.0));
    }

    /// Capacité bornée par la structure : l'annotation doit couvrir TOUTE la
    /// phrase (et un BREAK coupe la plage).
    #[test]
    fn riff_caps_borne_par_annotation_et_break() {
        let notes = vec![vec![48u8, 52, 55, 59]; 6];
        let starts: Vec<f64> = (0..6).map(|i| i as f64 * 4.0).collect();
        let mut cfg = cfg_tt();
        // Une seule mesure annotée → 1.
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(4.0), ..Default::default() }];
        assert_eq!(riff_caps(&notes, &starts, &cfg, 4.0, 0), 1);
        // Plage de 3 mesures → 2 (la plus grande puissance de 2 qui tient).
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(12.0), ..Default::default() }];
        assert_eq!(riff_caps(&notes, &starts, &cfg, 4.0, 0), 2);
        // Plage de 4 mesures → 4.
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(16.0), ..Default::default() }];
        assert_eq!(riff_caps(&notes, &starts, &cfg, 4.0, 0), 4);
        // Un BREAK sur la 2e mesure coupe la phrase à 1.
        cfg.structure.push(StructEv { beat: 4.0, mark: Some("BREAK".into()),
                                       end_beat: Some(8.0), ..Default::default() });
        assert_eq!(riff_caps(&notes, &starts, &cfg, 4.0, 0), 1);
    }

    /// A4 — contexte : FILL / BUILD → phrase ALLÉGÉE ; fin de plage (ou fin de
    /// phrase) → MONTÉE en crescendo.
    #[test]
    fn riff_allege_en_build_et_montee_finale() {
        let notes = vec![vec![48u8, 52, 55, 59]; 2];
        let beats = vec![4.0; 2];
        let lead_in = |cfg: &RenderCfg, m: usize| -> Vec<CustomNote> {
            let b0 = m as f64 * 4.0;
            generate_notes(&notes, &beats, cfg).into_iter()
                .filter(|n| n.channel == CH_LEAD && n.start_time >= b0 && n.start_time < b0 + 4.0)
                .collect()
        };
        // BUILD (montée/densification) : le lead s'allège (≤ 4 notes).
        let mut cfg = cfg_tt();
        cfg.reggae.riff_variety = 8;
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(4.0), ..Default::default() },
                              StructEv { beat: 0.0, mark: Some("BUILD".into()),
                                          end_beat: Some(4.0), ..Default::default() }];
        let alle: Vec<CustomNote> = lead_in(&cfg, 0)
            .into_iter().filter(|n| n.start_time < 3.5).collect();
        assert!(!alle.is_empty() && alle.len() <= 4,
            "phrase allégée attendue en BUILD ({} notes)", alle.len());
        // Fin de plage (mesure seule, suivie d'un accord SANS riff) : la
        // phrase est une MONTÉE — hauteurs croissantes et vélocités croissantes.
        let mut cfg2 = cfg_tt();
        cfg2.reggae.riff_variety = 8;
        cfg2.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                           end_beat: Some(4.0), ..Default::default() }];
        let montee: Vec<CustomNote> = lead_in(&cfg2, 0);
        assert!(montee.len() >= 4, "montée attendue : {} notes", montee.len());
        let mut ps: Vec<u8> = montee.iter().map(|n| n.pitch).collect();
        let mut vs: Vec<u8> = montee.iter().map(|n| n.velocity).collect();
        ps.sort_unstable();
        vs.sort_unstable();
        assert!(ps.last().unwrap() - ps.first().unwrap() >= 5,
            "montée : ambitus trop court {ps:?}");
        assert!(vs.last() > vs.first(), "crescendo attendu : {vs:?}");
    }

    /// A3 — APPROCHE : quand l'accord suivant DIFFÈRE, le dernier demi-temps
    /// libre reçoit une note qui l'amène (degré diatonique sous la fondamentale
    /// de l'accord suivant, dans le registre du riff).
    #[test]
    fn riff_approche_vers_l_accord_suivant() {
        let notes = vec![vec![36u8, 48, 52, 55, 59], vec![41, 53, 57, 60, 64]]; // CM7 → FM7
        let beats = vec![4.0; 2];
        let mut cfg = cfg_tt();
        cfg.tonality = Some(Tonality { tonic: 0, minor: false });
        cfg.reggae.riff_variety = 1;
        // Une seule mesure de RIFF, en contexte ALLÉGÉ pour connaître la phrase
        // tirée (la 1re phrase allégée : fondamentale + quinte, puis l'approche).
        cfg.structure = vec![StructEv { beat: 0.0, mark: Some("RIFF".into()),
                                          end_beat: Some(4.0), ..Default::default() },
                              StructEv { beat: 0.0, mark: Some("BUILD".into()),
                                          end_beat: Some(4.0), ..Default::default() }];
        let out = generate_notes(&notes, &beats, &cfg);
        let approche: Vec<&CustomNote> = out.iter()
            .filter(|n| n.channel == CH_LEAD && (n.start_time - 3.5).abs() < 1e-9).collect();
        assert_eq!(approche.len(), 1, "une approche sur le dernier demi-temps");
        // Cible : fondamentale du voicing de FM7 (65 = F4) → E (64) en Do majeur.
        assert_eq!(approche[0].pitch, 64, "degré diatonique sous la cible");
        assert!(approche[0].velocity > 100, "approche accentuée");
        // Sans changement d'accord : pas d'approche (la plage continue).
        let notes2 = vec![vec![36u8, 48, 52, 55, 59]; 2];
        let out2 = generate_notes(&notes2, &beats, &cfg);
        assert!(!out2.iter().any(|n| n.channel == CH_LEAD && (n.start_time - 3.5).abs() < 1e-9),
            "pas d'approche quand l'accord ne change pas");
    }


    /// Chaque STYLE a SA rythmique de lead (demande Eric 13/09) : le skank
    /// reggae (contretemps) ne doit plus être joué par rock/pop/bossa/onedrop.
    #[test]
    fn lead_rythme_par_style() {
        let notes = vec![vec![48u8, 60, 64, 67]];
        let beats = vec![4.0];
        let lead_offsets = |pat: &str, g: &str| -> Vec<i64> {
            let mut cfg = cfg_tt();
            cfg.pattern = pat.into();
            cfg.groove = g.into();
            let n = generate_notes(&notes, &beats, &cfg);
            let mut v: Vec<i64> = n.iter().filter(|x| x.channel == CH_LEAD)
                .map(|x| ((x.start_time % 1.0) * 12.0).round() as i64).collect();
            v.sort(); v.dedup(); v
        };
        // REGGAE binaire : skank sur le contretemps (6/12) — pas sur le temps.
        assert_eq!(lead_offsets("reggae", "binaire"), vec![6]);
        // ROCK binaire : temps (0) + contretemps (6) — guitare rythmique.
        let rock = lead_offsets("rock", "binaire");
        assert!(rock.contains(&0) && rock.contains(&6), "rock : croches (0 et 6/12), obtenu {rock:?}");
        // POP : plaqué sur le temps uniquement.
        assert_eq!(lead_offsets("pop", "binaire"), vec![0]);
        // ONEDROP : skank sur le temps.
        assert_eq!(lead_offsets("onedrop", "binaire"), vec![0]);
        // JAZZ : lead vierge.
        assert!(lead_offsets("jazz", "binaire").is_empty());
    }

    /// BREAK CYMBAL (`** BREAK2` / `** BREAK CYMBAL` / `** PÊCHE`) : caisse
    /// claire + crash sur 2 temps, puis la mesure SUIVANTE reprend sans
    /// AUCUNE cymbale (ni « pêche »).
    #[test]
    fn break_cymbal_snare_crash_puis_sans_cymbales() {
        let mut cfg = cfg_tt();
        cfg.pattern = "reggae".into();
        cfg.structure = vec![StructEv { beat: 4.0, mark: Some("BREAK2".into()), tag: None, ..Default::default() }];
        let notes = vec![vec![48u8, 60, 64, 67]; 3];
        let beats = vec![4.0; 3];
        let out = generate_notes(&notes, &beats, &cfg);
        // Mesure 1 (le break) : UN SEUL crash + caisse claire, aux temps.
        let m1: Vec<u8> = out.iter()
            .filter(|n| n.channel == CH_DRUMS && n.start_time >= 4.0 && n.start_time < 8.0)
            .map(|n| n.pitch).collect();
        assert!(m1.iter().all(|&p| p == 38 || p == 49), "que snare + crash, obtenu {m1:?}");
        assert_eq!(m1.iter().filter(|&&p| p == 49).count(), 1, "UN SEUL coup de cymbale, obtenu {m1:?}");
        assert!(m1.iter().filter(|&&p| p == 38).count() >= 1, "caisse claire attendue, obtenu {m1:?}");
        // Mesure 2 (la reprise) : AUCUNE cymbale.
        const CYMBALS: [u8; 10] = [42, 44, 46, 49, 51, 52, 53, 55, 57, 59];
        let has_cymbal = out.iter().any(|n| n.channel == CH_DRUMS
            && n.start_time >= 8.0 && n.start_time < 12.0 && CYMBALS.contains(&n.pitch));
        assert!(!has_cymbal, "la reprise doit être sans cymbales");
    }

    /// Variantes reconnues du break cymbales (+ le BREAK simple reste Break).
    #[test]
    fn break_cymbal_variantes_reconnues() {
        assert_eq!(annot_kind("BREAK2"), AnnotKind::BreakCymbal);
        assert_eq!(annot_kind("break cymbal"), AnnotKind::BreakCymbal);
        assert_eq!(annot_kind("CYMBAL BREAK"), AnnotKind::BreakCymbal);
        assert_eq!(annot_kind("PÊCHE"), AnnotKind::BreakCymbal); // accents MAJUSCULES
        assert_eq!(annot_kind("break toms"), AnnotKind::Break);
        assert_eq!(annot_kind("BREAK"), AnnotKind::Break);
    }

    /// Drapeaux : break_cymbal sur SA mesure, no_cymbals sur la SUIVANTE.
    #[test]
    fn struct_flags_break_cymbal_et_depouille() {
        let mut cfg = cfg_tt();
        cfg.structure = vec![StructEv { beat: 4.0, mark: Some("BREAK2".into()), tag: None, ..Default::default() }];
        let f1 = cfg.struct_flags(1, 4.0);
        assert!(f1.break_cymbal && !f1.no_cymbals);
        let f2 = cfg.struct_flags(2, 4.0);
        assert!(f2.no_cymbals && !f2.break_cymbal);
        assert_eq!(cfg.struct_flags(0, 4.0), StructFlags::default());
        assert_eq!(cfg.struct_flags(3, 4.0), StructFlags::default());
    }

    /// GARDE-FOU des constructeurs de `TrackCfg` (refacto 24/09/2026).
    ///
    /// Le premier assert compare les **débug** complets : `melodic` doit poser
    /// TOUS les champs (un champ ajouté à la struct casse le test tant qu'il
    /// n'est pas traité dans le constructeur). Les suivants vérifient que
    /// chaque setter ne touche QUE son champ.
    #[test]
    fn constructeurs_trackcfg_posent_tous_les_champs() {
        let attendu = TrackCfg {
            channel: 3, program: 48, volume: 60, mute: false, drums: false,
            bank_msb: 0, bank_lsb: 0, transpose: 0, fx: crate::dsp::Fx::default(),
        };
        assert_eq!(format!("{:?}", TrackCfg::melodic(3, 48, 60)), format!("{attendu:?}"));

        // `drums` = `melodic` + le drapeau percussion.
        let d = TrackCfg::drums(1, 0, 80);
        assert_eq!(format!("{:?}", d), format!("{:?}", TrackCfg::melodic(1, 0, 80).percus(true)));
        assert!(d.drums && d.channel == 1 && d.program == 0 && d.volume == 80 && !d.mute);

        // Chaînage : chaque setter ne touche que son champ.
        let chaine = TrackCfg::melodic(5, 4, 70)
            .percus(true)
            .mute(true)
            .bank(128, 1)
            .transpose(12)
            .fx(crate::dsp::Fx { reverb: 40, ..Default::default() });
        assert_eq!((chaine.channel, chaine.program, chaine.volume), (5, 4, 70));
        assert!(chaine.drums && chaine.mute);
        // `bank()` reçoit les valeurs 1-based du sélecteur de kit et les
        // décrémente pour MIDI : 128 → 127, 1 → 0.
        assert_eq!((chaine.bank_msb, chaine.bank_lsb), (127, 0));
        assert_eq!(chaine.transpose, 12);
        assert_ne!(chaine.fx, crate::dsp::Fx::default());
        assert_eq!(chaine.fx.reverb, 40);
        assert_eq!(chaine.fx.chorus, 0);
    }

    /// TRANSPOSITION GLOBALE d'une piste (12/10/2026) : `transpose_of` renvoie
    /// le décalage d'une piste mélodique, et 0 pour la percussion / l'inconnu.
    #[test]
    fn transpose_of_pistes_melodiques_et_percussion() {
        let tracks = vec![
            TrackCfg::melodic(0, 51, 60).transpose(12),
            TrackCfg::melodic(2, 33, 70).transpose(-7),
            TrackCfg::drums(1, 0, 80).transpose(24),   // percussion : ignorée
            TrackCfg::melodic(9, 1, 90).transpose(5),  // canal 9 : ignoré
        ];
        assert_eq!(transpose_of(&tracks, 0), 12);
        assert_eq!(transpose_of(&tracks, 2), -7);
        assert_eq!(transpose_of(&tracks, 1), 0, "percus jamais transposée");
        assert_eq!(transpose_of(&tracks, 9), 0, "canal 9 (kit) jamais transposé");
        assert_eq!(transpose_of(&tracks, 7), 0, "piste absente → 0");
        // Hors plage → bornée (le setter comme transpose_of clamment −36..+36).
        assert_eq!(transpose_of(&vec![TrackCfg::melodic(4, 1, 60).transpose(99)], 4), 36);
    }

    /// `apply_transpose` décale les notes des pistes mélodiques, laisse la
    /// percussion intacte, et borne le pitch à 0..127.
    #[test]
    fn apply_transpose_decale_clamp_et_ignore_percussion() {
        let tracks = vec![
            TrackCfg::melodic(0, 51, 60).transpose(12),
            TrackCfg::melodic(2, 33, 70).transpose(-36),
            TrackCfg::drums(1, 0, 80).transpose(12),
        ];
        let mut notes = vec![
            CustomNote::note(0, 0.0, 60, 1.0, 100),   // lead → 72
            CustomNote::note(2, 0.0, 24, 1.0, 100),   // bass −36 → 0 (clamp)
            CustomNote::note(1, 0.0, 36, 1.0, 100),   // percus → inchangé
            CustomNote::note(0, 1.0, 120, 1.0, 100),  // lead → 127 (clamp)
        ];
        apply_transpose(&mut notes, &tracks);
        assert_eq!(notes[0].pitch, 72);
        assert_eq!(notes[1].pitch, 0);
        assert_eq!(notes[2].pitch, 36);
        assert_eq!(notes[3].pitch, 127);
    }
}

#[cfg(test)]
mod automation_smf_tests {
    use super::*;
    use crate::types::{AutomationCurve, AutomationPoint, TrackAutomation};
    use std::collections::HashMap;

    fn curve(points: Vec<(f32, f32)>, enabled: bool) -> AutomationCurve {
        AutomationCurve { enabled, points: points.into_iter().map(|(beat, value)| AutomationPoint { beat, value, interp: None }).collect() }
    }

    #[test]
    fn injecte_pitch_bend_et_cc11_quand_les_courbes_sont_actives() {
        let mut evs = Vec::new();
        let mut map: HashMap<String, TrackAutomation> = HashMap::new();
        map.insert("1".to_string(), TrackAutomation {
            pitch: Some(curve(vec![(0.0, 0.0), (4.0, 12.0)], true)),
            volume: Some(curve(vec![(0.0, 0.0), (4.0, 127.0)], true)),
        });
        push_automation_events(&mut evs, &map, 480, 4.0);
        assert!(evs.iter().any(|e| e.bytes[0] & 0xF0 == 0xE0), "pitch-bend attendu");
        assert!(evs.iter().any(|e| e.bytes[0] & 0xF0 == 0xB0 && e.bytes[1] == 11), "CC11 attendu");
        assert!(evs.iter().any(|e| e.bytes[0] & 0xF0 == 0xB0 && e.bytes[1] == 6 && e.bytes[2] == 12), "RPN plage ±12 attendu");
    }

    #[test]
    fn aucune_courbe_active_aucun_evenement() {
        let mut evs = Vec::new();
        let mut map: HashMap<String, TrackAutomation> = HashMap::new();
        map.insert("1".to_string(), TrackAutomation {
            pitch: Some(curve(vec![(0.0, 3.0)], false)),
            volume: None,
        });
        push_automation_events(&mut evs, &map, 480, 4.0);
        assert!(evs.is_empty(), "courbe inactive = aucun événement");
    }
}
