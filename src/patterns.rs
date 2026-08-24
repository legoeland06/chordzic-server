/// Patterns drums — constantes, identifiants et helpers partagés entre
/// le live (midi.rs) et le render (render.rs).
///
/// Chaque pattern définit les coups joués sur chaque temps et contretemps
/// pour un style musical spécifique : rock, reggae, jazz, pop, bossa, onedrop.
///
/// Les constantes GM (General MIDI) correspondent aux percussions standards
/// sur le canal 10 (index 9 en 0-based).

// ─── Identifiants de pattern ─────────────────────────────────────────
// Utilisés comme valeur atomique dans Live.pattern et pour les switchs
// dans drum_hit() (live) et generate_smf_fmt0() (render).
pub const PAT_ROCK: u8 = 0;     // Rock standard : kick snare kick snare
pub const PAT_REGGAE: u8 = 1;   // Reggae one-drop dérivé
pub const PAT_JAZZ: u8 = 2;     // Ride cymbal为主导, rimshot accents
pub const PAT_POP: u8 = 3;      // Pop : kick+snare+HH plus léger
pub const PAT_BOSSA: u8 = 4;    // Bossa nova : kick syncopé, snare léger
pub const PAT_ONEDROP: u8 = 5;  // One-drop reggae : kick et rimshot décalés

/// Convertit un nom de pattern textuel (en provenance du frontend) en
/// identifiant numérique.  Le défaut ("rock") est utilisé pour toute
/// chaîne non reconnue.
pub fn pat(s: &str) -> u8 {
    match s {
        "reggae" => PAT_REGGAE,
        "jazz" => PAT_JAZZ,
        "pop" => PAT_POP,
        "bossa" => PAT_BOSSA,
        "onedrop" => PAT_ONEDROP,
        _ => PAT_ROCK,
    }
}

// ─── Notes GM Drums ──────────────────────────────────────────────────
// Références General MIDI Level 1 — Drum Key Map.
// Utilisées via le canal 9 (10 en 1-based GM) qui est le kit drums.
pub const DRUM_KICK: u8 = 36;   // Kick (grosse caisse)
pub const DRUM_SNARE: u8 = 38;  // Snare (caisse claire acoustique)
pub const DRUM_RIM: u8 = 37;    // Rimshot (side stick / bord de caisse)
pub const DRUM_HH: u8 = 42;     // Hi-Hat fermée
pub const DRUM_HH_OPEN: u8 = 47; // Hi-Hat ouverte (note 46) est rarement utilisée dans les patterns de base
pub const DRUM_RIDE: u8 = 51;   // Ride cymbal (utilisé dans le jazz)

// ─── Pattern JAZZ — 8 mesures, fidèle à WalkingBassline.json ────────────
// Extrait de la piste drums (canal 9) de la grille de référence
// ~/Téléchargements/WalkingBassline.json (jazz, 119 BPM, 160 mesures) :
// cycle de 8 mesures répété, positions en TRIOLETS de croche (12 par
// mesure), vélocités et durées originales. Coups : ride 59/51, hi-hat
// pédale 44, snare comping 38 (vélocités 44/70/76/92), kick 36 (bombs),
// hi-hat ouverte 46, crash 49, toms 47/43, e-snare 40.
// Format : (mesure 0-7, position 0-11 en tiers, pitch, vélocité, durée en
// tiers de temps 1-3).
pub const JAZZ_PATTERN: &[(u8, u8, u8, u8, u8)] = &[
    (0, 0, 59, 76, 3),
    (0, 3, 44, 100, 3),
    (0, 3, 59, 76, 2),
    (0, 5, 59, 76, 1),
    (0, 6, 59, 76, 3),
    (0, 9, 44, 100, 3),
    (0, 9, 59, 76, 2),
    (0, 11, 38, 92, 1),
    (0, 11, 46, 100, 1),
    (0, 11, 59, 76, 1),
    (1, 0, 59, 76, 3),
    (1, 3, 46, 100, 3),
    (1, 3, 47, 100, 1),
    (1, 3, 59, 76, 3),
    (1, 6, 59, 76, 2),
    (1, 8, 59, 76, 1),
    (1, 9, 44, 100, 2),
    (1, 10, 38, 44, 1),
    (1, 11, 38, 44, 1),
    (1, 11, 59, 76, 1),
    (2, 0, 44, 100, 2),
    (2, 1, 38, 44, 1),
    (2, 2, 38, 70, 1),
    (2, 2, 59, 76, 1),
    (2, 3, 44, 100, 3),
    (2, 3, 59, 76, 3),
    (2, 5, 38, 76, 1),
    (2, 6, 59, 76, 3),
    (2, 8, 36, 100, 1),
    (2, 8, 44, 100, 1),
    (2, 9, 40, 76, 1),
    (2, 9, 49, 100, 2),
    (2, 9, 59, 76, 3),
    (2, 11, 44, 100, 1),
    (3, 0, 59, 76, 3),
    (3, 3, 44, 100, 3),
    (3, 3, 59, 76, 3),
    (3, 4, 38, 44, 1),
    (3, 5, 38, 44, 1),
    (3, 6, 59, 76, 3),
    (3, 7, 38, 44, 1),
    (3, 8, 38, 44, 1),
    (3, 9, 44, 100, 3),
    (3, 9, 59, 76, 3),
    (3, 11, 40, 100, 3),
    (3, 11, 51, 100, 3),
    (4, 0, 59, 76, 3),
    (4, 3, 44, 100, 3),
    (4, 3, 59, 76, 3),
    (4, 6, 59, 76, 3),
    (4, 7, 38, 44, 1),
    (4, 9, 59, 76, 3),
    (4, 10, 38, 44, 1),
    (4, 11, 44, 100, 3),
    (5, 0, 51, 100, 3),
    (5, 1, 38, 44, 1),
    (5, 2, 44, 100, 3),
    (5, 3, 51, 100, 3),
    (5, 4, 38, 44, 1),
    (5, 5, 44, 100, 3),
    (5, 6, 51, 100, 3),
    (5, 9, 44, 100, 3),
    (5, 9, 59, 76, 3),
    (6, 0, 36, 79, 2),
    (6, 0, 59, 76, 3),
    (6, 2, 36, 74, 1),
    (6, 3, 44, 100, 3),
    (6, 3, 59, 76, 3),
    (6, 6, 59, 76, 3),
    (6, 9, 44, 100, 3),
    (6, 9, 59, 76, 3),
    (7, 0, 59, 76, 3),
    (7, 3, 44, 100, 3),
    (7, 3, 59, 76, 3),
    (7, 6, 59, 76, 3),
    (7, 9, 44, 100, 3),
    (7, 9, 59, 76, 3),
];

// ─── Pattern REGGAE — 8 mesures, fidèle à R.json ────────────────────────
// Extrait de la piste drums (canal 9) de la grille de référence
// ~/Téléchargements/R.json (reggae, 123 BPM) — cycle de 8 mesures repéré
// vers la mesure 35 (mes 34-41), positions en TRIOLETS de croche,
// vélocités et durées originales. One-drop : HH sur temps + 3e triolets
// (ghost vel 24), KICK+RIM+HH sur le temps 3 (le « drop »), variantes avec
// pedal HH 44, HH ouverte 46, crash 49, ride-bell 53.
pub const REGGAE_PATTERN: &[(u8, u8, u8, u8, u8)] = &[
    (0, 0, 42, 60, 1),
    (0, 2, 42, 24, 1),
    (0, 3, 42, 60, 1),
    (0, 5, 42, 24, 1),
    (0, 6, 36, 120, 1),
    (0, 6, 37, 90, 1),
    (0, 6, 42, 65, 1),
    (0, 8, 42, 24, 1),
    (0, 9, 42, 60, 1),
    (0, 11, 42, 24, 1),
    (1, 0, 42, 60, 1),
    (1, 2, 42, 24, 1),
    (1, 3, 42, 60, 1),
    (1, 5, 42, 24, 1),
    (1, 6, 36, 120, 1),
    (1, 6, 37, 90, 1),
    (1, 6, 42, 65, 1),
    (1, 8, 42, 24, 1),
    (1, 9, 42, 60, 1),
    (1, 11, 42, 24, 1),
    (2, 0, 36, 100, 1),
    (2, 0, 42, 60, 3),
    (2, 3, 42, 60, 1),
    (2, 6, 36, 120, 1),
    (2, 6, 37, 90, 1),
    (2, 6, 42, 65, 1),
    (2, 8, 42, 24, 1),
    (2, 9, 46, 60, 1),
    (3, 0, 44, 9, 1),
    (3, 1, 42, 72, 1),
    (3, 3, 42, 63, 1),
    (3, 5, 42, 24, 1),
    (3, 6, 36, 120, 1),
    (3, 6, 37, 90, 1),
    (3, 6, 53, 62, 3),
    (3, 8, 42, 24, 1),
    (3, 9, 42, 52, 1),
    (3, 11, 46, 77, 1),
    (4, 0, 44, 5, 1),
    (4, 2, 42, 24, 1),
    (4, 3, 42, 60, 1),
    (4, 5, 42, 24, 1),
    (4, 6, 36, 120, 1),
    (4, 6, 37, 90, 1),
    (4, 6, 42, 65, 1),
    (4, 8, 42, 24, 1),
    (4, 9, 42, 60, 1),
    (4, 11, 42, 24, 1),
    (5, 0, 42, 60, 1),
    (5, 2, 42, 24, 1),
    (5, 3, 42, 60, 1),
    (5, 5, 42, 24, 1),
    (5, 6, 36, 120, 1),
    (5, 6, 37, 90, 1),
    (5, 6, 42, 65, 1),
    (5, 8, 42, 24, 1),
    (5, 9, 42, 60, 1),
    (5, 11, 42, 24, 1),
    (6, 0, 36, 100, 1),
    (6, 0, 49, 60, 1),
    (6, 3, 42, 60, 1),
    (6, 6, 36, 120, 1),
    (6, 6, 37, 90, 1),
    (6, 6, 42, 65, 1),
    (6, 8, 42, 24, 1),
    (6, 9, 42, 60, 1),
    (6, 11, 42, 38, 1),
    (7, 0, 42, 9, 1),
    (7, 1, 42, 72, 1),
    (7, 3, 42, 63, 1),
    (7, 5, 42, 24, 1),
    (7, 6, 36, 120, 1),
    (7, 6, 37, 90, 1),
    (7, 6, 46, 65, 1),
    (7, 8, 42, 24, 1),
    (7, 9, 44, 60, 1),
    (7, 11, 42, 24, 1),
    (7, 11, 53, 62, 2),
];

// ─── Basse REGGAE — « mise en place » extraite de R.json (canal 2) ──────
// La basse de la grille de référence joue principalement sur : le temps 1
// (41 % des mesures), le contretemps du temps 2 (1.667, 34 %), le temps 3
// (58 % — le « drop », le plus marqué), le 3e tiers du temps 3 (2.667) et le
// temps 4. Cycle de 4 mesures, positions en triolets. Notes harmoniques :
// fondamentale (rôle 0), octave (1) ou quinte (2) — toujours consonantes
// avec l'accord, ramenées dans la tessiture par `bass_clamp`.
// Format : (mesure 0-3, position en tiers, durée en tiers, rôle).
pub const REGGAE_BASS_PATTERN: &[(u8, u8, u8, u8)] = &[
    // Mesure 1 : temps 1 (fond, 2/3), and du temps 2 (octave), temps 3
    // (fond TENUE 1 temps — le drop), temps 4 (fond court).
    (0, 0, 2, 0),
    (0, 5, 1, 1),
    (0, 6, 3, 0),
    (0, 9, 1, 0),
    // Mesure 2 : temps 1 (fond court), temps 3 (fond tenue), and du temps 3
    // (octave), temps 4 (fond court).
    (1, 0, 1, 0),
    (1, 6, 3, 0),
    (1, 8, 1, 1),
    (1, 9, 1, 0),
    // Mesure 3 : temps 1 (fond, 2/3), and du temps 2 (quinte), temps 3 (fond tenue).
    (2, 0, 2, 0),
    (2, 5, 1, 2),
    (2, 6, 3, 0),
    // Mesure 4 : temps 1 (fond court), temps 3 (fond tenue), temps 4 (quinte tenue).
    (3, 0, 1, 0),
    (3, 6, 3, 0),
    (3, 9, 2, 1),
];

// ─── Vélocités de base HH ────────────────────────────────────────────
// Valeurs de vélocité de référence pour les hi-hats, utilisées comme
// niveau de base avant scaling par le volume du track.
pub const HH_BEAT: u8 = 80;   // HH sur les temps (fort)
pub const HH_8TH: u8 = 65;    // HH sur les contretemps en 8ème (plus doux)

/// Scale une vélocité par le volume d'un track et le master volume.
///
/// Formule : (vol * base) / 127, clampée à 127.
/// Cela permet de préserver les proportions relatives entre instruments
/// tout en respectant le niveau global choisi par l'utilisateur.
///
/// # Exemples
/// - sc(127, 100) = 100  (pas d'atténuation)
/// - sc(64, 100)  = 50   (moitié du volume)
/// - sc(0, 100)   = 0    (silence)
pub fn sc(vol: u8, base: u8) -> u8 {
    ((vol as u16 * base as u16) / 127).min(127) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pat() {
        assert_eq!(pat("rock"), PAT_ROCK);
        assert_eq!(pat("reggae"), PAT_REGGAE);
        assert_eq!(pat("jazz"), PAT_JAZZ);
        assert_eq!(pat("pop"), PAT_POP);
        assert_eq!(pat("bossa"), PAT_BOSSA);
        assert_eq!(pat("onedrop"), PAT_ONEDROP);
        assert_eq!(pat("inconnu"), PAT_ROCK); // fallback rock
    }

    #[test]
    fn test_sc() {
        // Volume max → vélocité = base
        assert_eq!(sc(127, 100), 100);
        // Moitié du volume → moitié de la vélocité
        assert_eq!(sc(64, 100), 50);
        // Volume nul → silence
        assert_eq!(sc(0, 100), 0);
        // Clamp à 127 si le résultat dépasse
        assert_eq!(sc(200, 100), 127);
    }
}
