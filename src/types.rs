//! Types de REQUÊTE partagés entre les modules de routes (render / play).
//!
//! Extraits de `main.rs` (découpage du 24/09/2026) : ils sont lus par
//! plusieurs domaines (rendu batch, lecture live, lecture Navig), donc ils
//! ne peuvent pas appartenir à un seul.

use serde::{Deserialize, Serialize};

use crate::midi::{ChordEv, TrackCfg as MidiTrackCfg};

/// Événement de STRUCTURE envoyé par le frontend : balise de section ou
/// annotation `** …`, positionné en temps (beats). Le générateur y place
/// ses transitions (fill, crash de section, break).
#[derive(Deserialize)]
pub(crate) struct StructEvReq {
    pub(crate) beat: f64,
    #[serde(default)]
    pub(crate) tag: Option<String>,
    #[serde(default)]
    pub(crate) mark: Option<String>,
    /// Fin de plage d'une annotation encadrante (`<DRUMS ONLY> … </…>`),
    /// en temps (exclusive). Absent = annotation ponctuelle (`** FILL`).
    #[serde(default)]
    pub(crate) end_beat: Option<f64>,
    /// Profondeur d'imbrication (0 = externe). La plus grande gagne.
    #[serde(default)]
    pub(crate) depth: u32,
}

/// Événement de TEMPO (`<TEMPO n>` du texte) — position en temps.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct TempoEvReq {
    pub(crate) beat: f64,
    pub(crate) bpm: f64,
}

/// Note personnalisée issue du PianoRoll frontend.
/// Utilisée pour remplacer les notes automatiques lors du rendu WAV.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct CustomNote {
    pub(crate) channel: u8,        // Canal MIDI (0=Lead, 2=Bass, 3=Nappes, 4=Accent, 9=Drums)
    pub(crate) start_time: f64,    // Position en beats
    pub(crate) pitch: u8,          // Note MIDI (0-127)
    pub(crate) duration: f64,      // Durée en beats
    pub(crate) velocity: u8,       // Vélocité (0-127)
}

#[derive(Deserialize)]
pub(crate) struct TonalityReq {
    /// Classe de hauteur de la tonique (0 = C).
    pub(crate) tonic: u8,
    /// Mode mineur (défaut : majeur).
    #[serde(default)]
    pub(crate) minor: bool,
    /// MODE musical choisi (`ionian`…`locrian`) — absent = mode par défaut
    /// de la tonalité (ionien si majeur, éolien si mineur).
    #[serde(default)]
    pub(crate) mode: Option<crate::render::Mode>,
}

/// Courbe de contrôle d'une piste MIDI (pitch-glissando ou volume).
///
/// `beat` en temps (beats), `value` en demi-tons (−12…+12) pour `pitch` et en
/// 0…127 (CC11 expression) pour `volume`. La courbe est interpolée linéairement
/// entre les points ; `enabled = false` = aucun effet.
#[derive(Deserialize, Clone, Debug, Default)]
pub(crate) struct AutomationPoint {
    pub(crate) beat: f32,
    pub(crate) value: f32,
    /// Forme d'interpolation VERS le point suivant : absent/linear, s,
    /// concave, convex, step (mêmes noms que le frontend).
    #[serde(default)]
    pub(crate) interp: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub(crate) struct AutomationCurve {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) points: Vec<AutomationPoint>,
}

/// Progression normalisée (0→1) d'un segment — MIROIR exact de
/// interpProgress() côté frontend (automation.ts).
fn automation_progress(t: f32, interp: Option<&str>) -> f32 {
    let u = t.clamp(0.0, 1.0);
    match interp.unwrap_or("linear") {
        "s" => u * u * (3.0 - 2.0 * u),
        "concave" => 1.0 - (1.0 - u) * (1.0 - u),
        "convex" => u * u,
        "step" => if u >= 1.0 { 1.0 } else { 0.0 },
        _ => u,
    }
}

impl AutomationCurve {
    /// Valeur interpolée au beat donné (None si la courbe est inactive).
    pub(crate) fn value_at(&self, beat: f32) -> Option<f32> {
        if !self.enabled || self.points.is_empty() { return None; }
        let first = &self.points[0];
        if beat <= first.beat { return Some(first.value); }
        let last = self.points.last().unwrap();
        if beat >= last.beat { return Some(last.value); }
        for w in self.points.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            if beat <= b.beat {
                let span = b.beat - a.beat;
                if span <= 0.0 { return Some(b.value); }
                let t = (beat - a.beat) / span;
                let f = automation_progress(t, a.interp.as_deref());
                return Some(a.value + (b.value - a.value) * f);
            }
        }
        Some(last.value)
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
pub(crate) struct TrackAutomation {
    #[serde(default)]
    pub(crate) pitch: Option<AutomationCurve>,
    #[serde(default)]
    pub(crate) volume: Option<AutomationCurve>,
}

#[derive(Deserialize)]
pub(crate) struct PlayReq {
    pub(crate) notes: Option<Vec<String>>,     // Notes à jouer immédiatement (pas de séquence)
    #[serde(default)]
    pub(crate) seq: Vec<ChordEv>,               // Séquence d'accords (nom préféré)
    #[serde(default)]
    pub(crate) sequence: Vec<ChordEv>,          // Séquence d'accords (alias, pour compatibilité)
    #[serde(default = "t120")]
    pub(crate) tempo: f64,                      // BPM (120 par défaut)
    #[serde(default)]
    pub(crate) click_in_render: bool,           // Clic intégré au rendu WAV (mode Navig)
    #[serde(default)]
    pub(crate) click_separate: bool,            // Clic séparé : réponse JSON {main_url, click_url}
    #[serde(default = "y")]
    pub(crate) drums: bool,                     // Drums activées
    #[serde(default = "y")]
    pub(crate) bass: bool,                      // Basse activée
    #[serde(default = "y")]
    pub(crate) arps: bool,                      // Arpèges/lead activés
    #[serde(default = "n")]
    pub(crate) nappes: bool,                    // Nappes activées
    #[serde(default = "s44")]
    pub(crate) sig: String,                     // Signature rythmique
    #[serde(default = "rk")]
    pub(crate) pattern: String,                 // Pattern drums
    /// GROOVE rythmique : "ternaire" (défaut — triolets de croches) ou
    /// "binaire" (croches — reggae skank, jazz rapide).
    #[serde(default = "ternaire")]
    pub(crate) groove: String,
    #[serde(default = "i51")]
    pub(crate) inst_val: u16,                   // Instrument lead (défaut = 51 = Synth Strings 1)
    pub(crate) loop_enabled: Option<bool>,      // Boucle activée ?
    pub(crate) tracks: Option<Vec<MidiTrackCfg>>, // Configuration des pistes
    pub(crate) walking: Option<bool>,           // Walking bass ?
    #[serde(default = "mv127")]
    pub(crate) master_vol: u8,                  // Volume master (0-127, défaut 127)
    #[serde(default)]
    pub(crate) seed: Option<u64>,               // Seed des choix musicaux (None = aléatoire)
    /// Désactive le CLIC serveur pour cette lecture (labo patterns : le clic
    /// est fourni par le client, aligné sur son propre flux MIDI).
    #[serde(default)]
    pub(crate) no_click: bool,
    /// COURBES DE CONTRÔLE (pitch/volume) par canal — optionnel.
    #[serde(default)]
    pub(crate) automation: std::collections::HashMap<String, TrackAutomation>,
    #[serde(default)]
    pub(crate) custom_notes: Vec<CustomNote>,    // Notes personnalisées du PianoRoll (optionnel)
    #[serde(default)]
    pub(crate) custom_channels: Vec<u8>,         // Canaux en mode PianoRoll (même vides) — les autres canaux jouent le mode classique
    #[serde(default)]
    pub(crate) structure: Vec<StructEvReq>,      // Structure (balises + annotations) — transitions du générateur
    #[serde(default)]
    pub(crate) reggae: crate::reggae::ReggaeVars, // Variabilité du style reggae (frontend 14/09)
    /// Variabilité du style SALSA (Eric 18/10/2026).
    #[serde(default)]
    pub(crate) salsa: crate::salsa::SalsaVars,
    /// Variabilité du style JAZZ (Eric 18/10/2026).
    #[serde(default)]
    pub(crate) jazz: crate::jazz::JazzVars,
    /// KIT DE BATTERIE PERSO (🥁) : nom du kit — la piste canal 9 est alors
    /// rendue avec les ÉCHANTILLONS du kit (v1.1) au lieu de FluidSynth.
    #[serde(default)]
    pub(crate) kit: Option<String>,
    /// KITS par canal (préférés au `kit` global) — multi-kit par piste de
    /// percussion (Eric 15/09/2026).
    #[serde(default)]
    pub(crate) kits: std::collections::HashMap<u8, String>,
    /// EXPORT MIDI — canal SOURCE d'UNE SEULE piste (boutons « par piste »).
    /// Absent = export MULTI-PISTES (SMF format 1, une piste par piste du
    /// projet). Eric 15/09/2026.
    #[serde(default)]
    pub(crate) midi_channel: Option<u8>,
    /// EXPORT MIDI — inclure aussi les pistes MUETTES (le mute ne concerne
    /// que la lecture ; défaut = false : on exporte ce qu'on entend).
    #[serde(default)]
    pub(crate) include_muted: bool,
    /// EXPORT MIDI — nom du morceau (piste conducteur + nom de fichier).
    #[serde(default)]
    pub(crate) filename: Option<String>,
    /// BANQUE DE SON utilisée pour CE rendu (chemin .sf2/.sf3). Absent =
    /// banque du serveur (find_soundfont). Permet au player d'utiliser la
    /// MÊME banque que le moteur live choisi par l'utilisateur.
    #[serde(default)]
    pub(crate) soundfont: Option<String>,
    /// BUS MASTER (piste master du mixeur) : compresseur + limiteur sur le WAV final.
    /// Absent = aucun traitement (comportement historique).
    #[serde(default)]
    pub(crate) master: Option<crate::dsp::MasterCfg>,
    /// CARTE DES TEMPI (`<TEMPO n>` multiples) : la DERNIÈRE balise en vigueur
    /// à une position s'applique. Vide = tempo unique du champ `tempo`.
    #[serde(default)]
    pub(crate) tempo_map: Vec<TempoEvReq>,
    /// TONALITÉ détectée par l'ASSISTANT D'HARMONIE (frontend) — `{ tonic:
    /// 0-11, minor: bool }`. Le générateur s'en sert pour les figures
    /// diatoniques (motif de RIFF, approche de BREAK). Eric 15/09/2026.
    #[serde(default)]
    pub(crate) tonality: Option<TonalityReq>,
    /// EXTENSIONS DIATONIQUES des accords (option commutable, Eric 18/09/2026) :
    /// quand la tonalité est connue, les instruments d'ACCORD (nappes, comping
    /// piano, appuis Lead/Accent, STAB) ajoutent la 9e (puis la 6e) de la
    /// gamme à leur voicing. `false` (défaut) = approche standard.
    #[serde(default)]
    pub(crate) diatonic_ext: bool,
    /// ACCORDAGE A=432 Hz (Eric 22/09/2026) : le RENDU FluidSynth applique un
    /// RPN « Channel Fine Tuning » (−31,77 cents) sur chaque canal mélodique →
    /// A = 432 Hz au lieu de 440. `false` (défaut) = 440 Hz.
    #[serde(default)]
    pub(crate) use432: bool,
    #[serde(default)]
    pub(crate) start_at: Option<f64>,            // Position de départ (beats) pour la lecture MIDI
    #[serde(default)]
    pub(crate) loop_start: Option<f64>,          // Locator gauche (beats) — intervalle de boucle [L, R[
    #[serde(default)]
    pub(crate) loop_end: Option<f64>,            // Locator droit (beats) — intervalle de boucle [L, R[
    /// Export de section [L, R[ : début en beats — le WAV rendu est coupé
    /// à partir de cette position (les notes avant ne sont pas exportées).
    #[serde(default)]
    pub(crate) section_start: Option<f64>,
    /// Export de section [L, R[ : fin en beats — le rendu s'arrête à cette
    /// position (les notes après ne sont pas jouées).
    #[serde(default)]
    pub(crate) section_end: Option<f64>,
    #[serde(default)]
    pub(crate) exclude_channel: Option<u8>,     // Canal EXCLU de la lecture (play-along REC)
    #[serde(default)]
    pub(crate) rec_after_beats: Option<f64>,    // Décompte REC : active l'enregistrement
                                     // après N beats (même horloge que la lecture)
    /// Métronome EXTERNE (metro1.2.py) pour un ENREGISTREMENT : le serveur
    /// démarre le script à l'instant EXACT du 1er temps du décompte (pré-roll
    /// compris) et ne joue PAS son propre clic — le métronome fait le
    /// décompte ET continue de cliquer pendant la prise.
    #[serde(default)]
    pub(crate) metro_rec: Option<MetroRecReq>,
    /// Moteur de rendu pour /render-wav : "fluidsynth" (défaut) | "sfz" | "vst3".
    #[serde(default)]
    pub(crate) engine: Option<String>,
    /// Instruments par canal pour le rendu non-FluidSynth.
    /// Format accepté : "chemin" (moteur = `engine` global) OU
    /// {"engine": "sfz"|"vst3", "path": "chemin"} (moteur par canal).
    /// Exemple : {"9": {"engine":"sfz", "path":"/chemin/ALL.sfz"}}.
    #[serde(default)]
    pub(crate) instruments: Option<std::collections::HashMap<u8, serde_json::Value>>,
    /// PISTES AUDIO (prises navigateur) à MIXER dans le rendu serveur.
    /// Chaque clip pointe un fichier de `~/ChordZIC/audio/`.
    #[serde(default)]
    pub(crate) audio_clips: Vec<AudioClipReq>,
}

/// Un clip audio à mixer côté serveur (fichier déjà uploadé).
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
pub(crate) struct AudioClipReq {
    pub file: String,
    #[serde(default)]
    pub start_sec: f64,
    #[serde(default)]
    pub src_start_sec: f64,
    #[serde(default)]
    pub duration_sec: f64,
    #[serde(default = "un")]
    pub volume: f32,
    #[serde(default)]
    pub pan: f32,
}

pub(crate) fn un() -> f32 { 1.0 }

/// Paramètres du métronome externe pour un enregistrement (voir PlayReq).
#[derive(serde::Deserialize, Serialize, Clone)]
pub(crate) struct MetroRecReq {
    /// Sortie audio du métronome (sink PipeWire ; vide/absent = défaut système).
    #[serde(default)]
    pub sink: Option<String>,
    /// Volume du clic (0-100, défaut 100).
    #[serde(default)]
    pub volume: Option<u8>,
    /// Fenêtre du script (visualiseur).
    #[serde(default)]
    pub visual: bool,
    /// Pré-roll avant le premier clic (ms) — temps de démarrage du script.
    #[serde(default)]
    pub preroll_ms: Option<u64>,
}

/// Réponse standardisée du serveur.
#[derive(Serialize)]
pub(crate) struct Rsp {
    pub(crate) status: String,
}

pub(crate) fn t120() -> f64 { 120.0 }

pub(crate) fn y() -> bool { true }

pub(crate) fn n() -> bool { false }

pub(crate) fn rk() -> String { "rock".to_string() }

pub(crate) fn ternaire() -> String { "ternaire".to_string() }

pub(crate) fn s44() -> String { "4/4".to_string() }

pub(crate) fn i51() -> u16 { 51 }

pub(crate) fn nv() -> u8 { 100 }

pub(crate) fn nd() -> u64 { 400 }

pub(crate) fn mv127() -> u8 { 127 }

#[cfg(test)]
mod automation_tests {
    use super::*;

    fn curve(interp: &str) -> AutomationCurve {
        AutomationCurve {
            enabled: true,
            points: vec![
                AutomationPoint { beat: 0.0, value: 0.0, interp: Some(interp.to_string()) },
                AutomationPoint { beat: 4.0, value: 100.0, interp: None },
            ],
        }
    }

    #[test]
    fn value_at_respecte_les_formes_d_interpolation() {
        assert!((curve("linear").value_at(1.0).unwrap() - 25.0).abs() < 1e-4);
        // S (smoothstep) : à t=0,25 → 0,15625 ×100
        assert!((curve("s").value_at(1.0).unwrap() - 15.625).abs() < 1e-3);
        // concave : 1-(1-0,25)^2 = 0,4375
        assert!((curve("concave").value_at(1.0).unwrap() - 43.75).abs() < 1e-3);
        // convexe : 0,25^2 = 0,0625
        assert!((curve("convex").value_at(1.0).unwrap() - 6.25).abs() < 1e-3);
        // palier : reste à 0 jusqu'à l'arrivée, puis 100
        assert_eq!(curve("step").value_at(3.9).unwrap(), 0.0);
        assert_eq!(curve("step").value_at(4.0).unwrap(), 100.0);
        // absent = linéaire
        let mut c = curve("linear");
        c.points[0].interp = None;
        assert!((c.value_at(2.0).unwrap() - 50.0).abs() < 1e-4);
    }
}
