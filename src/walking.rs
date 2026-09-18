/// Walking Bass — génération de lignes de basse walking pour l'accompagnement
/// jazz/rock.  Au lieu d'une note tenue (root) sur toute la durée de l'accord,
/// on génère 4 notes par mesure (une note par temps) qui enchaînent
/// harmonieusement vers l'accord suivant.
///
/// Principe musical :
/// - Temps 1 : fondamentale de l'accord (ancrage harmonique)
/// - Temps 2 : chord tone (tierce ou quinte) — mineur influence le choix
/// - Temps 3 : chord tone différent du temps 2 (évite la répétition)
/// - Temps 4 : note d'approche vers la fondamentale de l'accord suivant
///
/// Tessiture : MIN_NOTE (22 = C1) à MAX_NOTE (42 = E2), soit environ
/// une octave et demie dans le grave.  Les notes hors tessiture sont
/// ramenées par octave.
/// Note MIDI la plus grave autorisée pour la walking bass (C1).
pub const MIN_NOTE: u8 = 22;
/// Note MIDI la plus aiguë autorisée (E2).
pub const MAX_NOTE: u8 = 42;

// ── Note sourde (dead note) du walking bass ───────────────────────────
// Effet de groove : pendant que la ligne de walking joue une note à chaque
// temps, une note très grave et très courte est placée 1 triolet de croche
// (1/3 de temps) AVANT une noire de la mesure. Le phénomène apparaît une
// mesure sur deux (toutes les 2 mesures), jamais sur la première mesure
// d'un run. La noire visée varie avec le seed (rendu déterministe).
//
// La hauteur n'est PAS fixe : c'est la note de la ligne jouée à la noire
// visée, transposée d'une OCTAVE plus bas (clampée dans la tessiture
// [MIN_NOTE, MAX_NOTE]) — un pitch fixe ultra-grave (C-1 ≈ 16 Hz) est
// inaudible et hors plage du soundfont. Douce et très courte, elle sonne
// comme une corde étouffée (ghost note).
pub const DEAD_NOTE_OCTAVE_DOWN: u8 = 12;    // Transposition : note de la ligne − 1 octave
pub const DEAD_NOTE_DURATION: f64 = 0.125;   // Très courte (triple-croche ≈ 36 ticks @288)
pub const DEAD_NOTE_OFFSET: f64 = 1.0 / 3.0; // 1 triolet de croche (96 ticks @288) avant la noire
pub const DEAD_NOTE_VEL: u8 = 127;           // Vélocité MAXIMALE : la ghost claque au même niveau que les notes de walking — elle ne peut pas être plus forte en MIDI ; le caractère « sourd » vient de la durée très courte + la hauteur grave
// Règle (Eric) : avant chaque ghost, le bassiste LÂCHE la note précédente
// un peu plus tôt — elle ne peut pas être une noire pleine. Durée fixe :
// 1 noire − 1 triolet de croches = 2/3 de temps (192 ticks @288). La note
// s'arrête pile quand la ghost commence → contraste accentué.
pub const DEAD_NOTE_PREV_DURATION: f64 = 2.0 / 3.0;

/// Hauteur de la ghost note : la note de la ligne jouée à la noire visée,
/// transposée d'une OCTAVE plus bas et clampée dans la tessiture. Quand la
/// note est déjà grave (≤ 33), le clamp la remonte à l'identique : la ghost
/// partage alors le pitch de la noire (inoffensif en rendu, géré en live par
/// la garde `dead_fired_beat`).
pub fn dead_pitch_of(note: u8) -> u8 {
    bass_clamp(note.saturating_sub(DEAD_NOTE_OCTAVE_DOWN))
}

/// Index (0..4) de la noire visée par la ghost dans sa mesure — déterministe
/// via seed + index de mesure (le phénomène apparaît toutes les 2 mesures,
/// la noire visée varie d'un rendu à l'autre avec le seed aléatoire).
pub fn dead_target(seed: u64, measure_idx: usize) -> usize {
    ((seed + measure_idx as u64) % 4) as usize
}

/// Maintient une note MIDI dans la tessiture basse [MIN_NOTE, MAX_NOTE].
/// Transpose d'une octave vers le bas ou le haut si nécessaire.
///
/// # Exemples
/// - 48 (C3) → 36 (C2) : descend d'une octave
/// - 12 (C0) → 24 (C1) : monte d'une octave
/// - 36 (C2) → 36 (C2) : déjà dans la tessiture
pub fn bass_clamp(n: u8) -> u8 {
    if n < MIN_NOTE {
        n + 12
    } else if n > MAX_NOTE {
        n - 12
    } else {
        n
    }
}

/// Détermine si un accord est **mineur** en analysant les intervalles
/// entre la fondamentale et les notes de l'accord.
///
/// Critère : présence d'une tierce mineure (3 demi-tons) **sans** tierce
/// majeure (4 demi-tons).  Un accord augmenté (#5) n'est pas considéré
/// mineur car sa tierce est majeure.
///
/// Les intervalles sont calculés en **modulo 12** (pitch classes) : les
/// notes réelles peuvent être à l'octave de la fondamentale (ex. basse E2
/// = 28 et accord E3/G3/B3 = 40/43/47 pour Em) — la tierce mineure G
/// (15 demi-tons → 3) est détectée quelle que soit l'octave.
///
/// # Paramètres
/// - `midi_notes` : notes MIDI de l'accord (sans la basse) — au moins [root, ...]
///
/// # Exemples
/// - Cmaj  (C E G)  → false (tierce majeure présente)
/// - Cmin  (C Eb G) → true  (tierce mineure présente, pas de majeure)
/// - Vide/1 note    → false (pas assez d'info)
pub fn is_minor(midi_notes: &[u8]) -> bool {
    if midi_notes.len() < 2 {
        return false;
    }
    let root = midi_notes[0]; // fondamentale de l'accord (première note après la basse)
    let mut has_minor = false;
    let mut has_major = false;
    for &n in midi_notes {
        // Intervalle en demi-tons depuis la fondamentale (modulo 12 — les
        // octaves ne comptent pas : basse en octave 2, accord en octave 3).
        let interval = ((n as i16 - root as i16).rem_euclid(12)) as u8;
        match interval {
            3 => has_minor = true,  // tierce mineure
            4 => has_major = true,  // tierce majeure
            _ => {}
        }
    }
    // Mineur si on a une tierce mineure et pas de tierce majeure
    has_minor && !has_major
}

/// Génère 4 notes de walking bass pour une mesure à 4 temps.
///
/// Conservée comme référence historique et testée (équivalence bars=1 avec
/// `generate_walking_line`) ; la génération courante passe par
/// `generate_walking_line` (gère les runs d'accords identiques).
#[allow(dead_code)]
///
/// # Algorithme
/// 1. **Temps 1** : toujours la fondamentale de l'accord courant (ancrage rythmique)
/// 2. **Temps 2** : chord tone (tierce/quinte).  Si mineur, 50% de chance de
///    jouer la tierce mineure (root+2) ou la septième (root-10), sinon aléatoire.
/// 3. **Temps 3** : chord tone **différent** du temps 2.  Si tout est identique,
///    utilise root+7 (quinte).
/// 4. **Temps 4** : note d'approche vers la fondamentale de l'accord suivant :
///    - 50% : approche chromatique (1 demi-ton au-dessus ou en dessous)
///    - 17% : approche dominante (quinte au-dessus, soit +7 demi-tons)
///    - 17% : approche sous-dominante (quarte au-dessus, soit +5 demi-tons)
///    - 16% : chord tone le plus proche (diatonique)
///
/// Le comportement pseudo-aléatoire est déterministe (basé sur `seed`),
/// ce qui garantit la reproductibilité.
///
/// # Paramètres
/// - `chord_notes` : [bass_root, ...notes de l'accord...] — la première note
///   est utilisée comme fondamentale de la walking line.
/// - `next_root` : fondamentale du prochain accord (pour l'approche temps 4)
/// - `seed`   : germe déterministe pour la variation (incrémenté à chaque accord)
/// - `minor`  : true si l'accord est mineur (influence le temps 2)
pub fn generate_walking_bass(
    chord_notes: &[u8],
    next_root: u8,
    seed: u64,
    minor: bool,
) -> [u8; 4] {
    // Note fondamentale de l'accord courant (premier élément du tableau)
    let root = chord_notes[0];

    // Extraire les chord tones (notes 1..N) et les placer autour de la
    // fondamentale (septième/neuvième EN DESSOUS — même logique que
    // `place_tone` de la ligne : les deux fonctions restent identiques pour
    // bars=1).
    let chord_tones: Vec<u8> = if chord_notes.len() > 1 {
        chord_notes[1..]
            .iter()
            .map(|&n| place_tone(root, n))
            .collect()
    } else {
        // Si pas de chord tones, utiliser la quinte (root - 5 demi-tons)
        vec![root.saturating_sub(5)]
    };

    // Dédupliquer et trier pour un accès prédictible par index
    let mut tones: Vec<u8> = chord_tones.clone();
    tones.sort();
    tones.dedup();

    // ─── Temps 1 : fondamentale ──────────────────────────────────
    // Ancrage harmonique — toujours root.
    let b1 = root;

    // ─── Temps 2 : chord tone ─────────────────────────────────────
    // Si mineur, 50% de chance d'utiliser la tierce mineure (root+2)
    // ou la septième mineure (root-10).
    let b2 = if minor {
        // Choix réparti par seed%3 (pas de blocs de seeds consécutifs dans
        // la même branche — la ligne reste vivante sur un run) :
        // 0 → tierce mineure (root+3) · 1 → septième mineure (root-2) ·
        // 2 → chord tone aléatoire. Si le choix tombe sur la fondamentale
        // (b1), on bascule sur l'autre intervalle — pas de doublon dans la
        // mesure. (L'ancien root+2/root-10 était FAUX : un ton entier au
        // lieu de la tierce, ex. G pour Fm7 au lieu d'Ab.)
        match seed % 3 {
            0 => {
                let t = bass_clamp(root + 3);
                if t != root { t } else { bass_clamp(root.wrapping_sub(2)) }
            }
            1 => {
                let t = bass_clamp(root.wrapping_sub(2));
                if t != root { t } else { bass_clamp(root + 3) }
            }
            _ => pick_other(&tones, seed, root)
                .unwrap_or_else(|| tones[seed as usize % tones.len()]),
        }
    } else {
        // Majeur → chord tone aléatoire (fondamentale évitée quand possible)
        pick_other(&tones, seed, root)
            .unwrap_or_else(|| tones[seed as usize % tones.len()])
    };

    // ─── Temps 3 : chord tone différent du temps 2 (et de la fondamentale
    // quand possible) — les doublons sont ÉVITÉS mais pas interdits : si
    // l'évitement n'a pas d'alternative naturelle, on garde le doublon
    // plutôt qu'un repli forcé.
    let filtered: Vec<u8> = tones
        .iter()
        .filter(|&&n| n != b2 && n != b1)
        .copied()
        .collect();
    let b3 = if filtered.is_empty() {
        let f2: Vec<u8> = tones.iter().filter(|&&n| n != b2).copied().collect();
        if f2.is_empty() {
            tones[(seed.wrapping_add(7) as usize) % tones.len()] // doublon accepté
        } else {
            f2[(seed.wrapping_add(7) as usize) % f2.len()]
        }
    } else {
        // Seed décalée de 7 pour éviter la corrélation avec le temps 2
        filtered[(seed.wrapping_add(7) as usize) % filtered.len()]
    };

    // ─── Temps 4 : note d'approche vers next_root ───────────────
    // Stratégie d'approche déterminée par seed :
    let b4 = match (seed % 100) as u8 {
        0..=49 => {
            // Approche chromatique (50%) — un demi-ton au-dessus ou en dessous
            let dir = if seed % 2 == 0 { 1i8 } else { -1i8 };
            let mut app = (next_root as i16 + dir as i16) as u8;
            // Si hors tessiture, inverser la direction
            if app < MIN_NOTE || app > MAX_NOTE {
                app = (next_root as i16 - dir as i16) as u8;
            }
            // Ajustement octave si toujours hors limites
            if app < MIN_NOTE {
                app = next_root + 12;
            }
            if app > MAX_NOTE {
                app = next_root - 12;
            }
            app
        }
        50..=67 => {
            // Approche dominante (17%) — quinte au-dessus de next_root
            let mut app = next_root + 7;
            if app > MAX_NOTE {
                app -= 12;
            }
            app
        }
        68..=85 => {
            // Approche sous-dominante (17%) — quarte au-dessus = quinte en dessous
            let mut app = next_root.wrapping_sub(5);
            if app < MIN_NOTE {
                app += 12;
            }
            app
        }
        _ => {
            // Approche diatonique (16%) — chord tone le plus proche de next_root
            tones
                .iter()
                .min_by_key(|&&t| {
                    let diff = if t > next_root {
                        t - next_root
                    } else {
                        next_root - t
                    };
                    diff
                })
                .copied()
                .unwrap_or(next_root)
        }
    };

    [b1, b2, b3, b4]
}

// ────────────────────────────────────────────────────────────────────────
// Ligne de walking continue sur un RUN d'accords identiques (xN)
// ────────────────────────────────────────────────────────────────────────

/// Chord tones de l'accord (notes après la basse), dédupliqués, triés,
/// placés dans la tessiture basse AUTOUR de la fondamentale : la septième et
/// la neuvième+ sont choisies EN DESSOUS de la fondamentale (position de
/// walking bass classique), la tierce et la quinte dans l'octave la plus
/// proche. Repli : quinte sous la fondamentale.
fn chord_tones(chord_notes: &[u8], root: u8) -> Vec<u8> {
    let mut tones: Vec<u8> = if chord_notes.len() > 1 {
        chord_notes[1..].iter().map(|&n| place_tone(root, n)).collect()
    } else {
        vec![root.saturating_sub(5)]
    };
    tones.sort();
    tones.dedup();
    tones
}

/// Place une note d'accord dans l'octave appropriée PAR RAPPORT À LA
/// FONDAMENTALE (`root`) :
/// - septième (9-11 demi-tons) et neuvième+ (1-2 demi-tons) → EN DESSOUS de
///   la fondamentale (la note la plus grave possible sans quitter la
///   tessiture) ;
/// - tierce (3-4) et quinte (5-7) → l'octave la plus proche de la
///   fondamentale.
/// La note reste dans [MIN_NOTE, MAX_NOTE].
fn place_tone(root: u8, note: u8) -> u8 {
    let interval = ((note % 12) + 12 - (root % 12)) % 12;
    let base = (root / 12) * 12 + (note % 12);
    let cands: Vec<i16> = [base as i16 - 12, base as i16, base as i16 + 12]
        .into_iter()
        .filter(|&n| n >= MIN_NOTE as i16 && n <= MAX_NOTE as i16)
        .collect();
    if matches!(interval, 1 | 2 | 9 | 10 | 11) {
        // Septième / neuvième : en dessous de la fondamentale
        cands
            .iter()
            .filter(|&&n| (n as u8) < root)
            .max()
            .map(|&n| n as u8)
            .or_else(|| cands.first().map(|&n| n as u8))
            .unwrap_or(root)
    } else {
        // Tierce / quinte / sixte : l'octave la plus proche de la fondamentale
        cands
            .iter()
            .min_by_key(|&&n| (n - root as i16).abs())
            .map(|&n| n as u8)
            .unwrap_or(root)
    }
}

/// Tous les candidats d'un chord tone dans la tessiture (t, t±12) — le
/// mouvement conjoint peut passer par l'octave voisine.
fn tone_candidates(tones: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &t in tones {
        for cand in [t as i16, t as i16 - 12, t as i16 + 12] {
            if cand >= MIN_NOTE as i16 && cand <= MAX_NOTE as i16 {
                out.push(cand as u8);
            }
        }
    }
    out
}

/// Pitch classes de la gamme (majeure ou mineure naturelle) pour une
/// tonique donnée — `[bool; 12]` indexé par pitch class (C=0…B=11).
fn scale_notes(tonic: u8, minor: bool) -> [bool; 12] {
    // Majeure : 0 2 4 5 7 9 11 · Mineure naturelle : 0 2 3 5 7 8 10
    let intervals: &[u8] = if minor { &[0, 2, 3, 5, 7, 8, 10] } else { &[0, 2, 4, 5, 7, 9, 11] };
    let mut s = [false; 12];
    for &i in intervals {
        s[(tonic as usize + i as usize) % 12] = true;
    }
    s
}

/// Détecte la TONALITÉ (tonique + mode) d'une séquence d'accords à partir de
/// leurs notes : pour chaque candidat (12 toniques × majeure/mineure), score =
/// nombre de notes d'accords appartenant à la gamme (les fondamentales
/// comptent double — elles définissent l'harmonie). La gamme au meilleur score
/// gagne. Tie-break : en cas d'égalité, la gamme dont la TONIQUE est une
/// fondamentale fréquente de la séquence gagne (la tonalité est souvent posée
/// par les racines des accords — Fm7→Cm7 donne F mineur, cohérent) ; sinon le
/// mode MAJEUR gagne (évalué d'abord). Retourne None si la séquence est vide.
///
/// Renvoie `(tonique, mineur)` — c'est la SOURCE UNIQUE de la tonalité côté
/// générateur : `detect_key` en dérive le masque de gamme, et les générateurs
/// mélodiques (walking, riff, relance de BREAK) s'en servent par section
/// (modulations) via `render::KeyMap`.
pub fn detect_key_tonality(notes_arrays: &[Vec<u8>]) -> Option<(u8, bool)> {
    if notes_arrays.is_empty() {
        return None;
    }
    // Fréquence des fondamentales (pitch classes) pour le tie-break.
    let mut root_counts = [0u32; 12];
    for arr in notes_arrays {
        if let Some(&r) = arr.first() {
            root_counts[(r % 12) as usize] += 1;
        }
    }
    let mut best: Option<((u8, bool), u32, u32)> = None;
    // Majeures d'abord, puis mineures — le mode majeur gagne les égalités.
    for minor in [false, true] {
        for tonic in 0..12u8 {
            let scale = scale_notes(tonic, minor);
            let mut score: u32 = 0;
            for arr in notes_arrays {
                for (i, &n) in arr.iter().enumerate() {
                    if scale[(n % 12) as usize] {
                        score += if i == 0 { 2 } else { 1 };
                    }
                }
            }
            let root_count = root_counts[tonic as usize];
            let better = match best {
                None => true,
                Some((_, s, rc)) => score > s || (score == s && root_count > rc),
            };
            if better {
                best = Some(((tonic, minor), score, root_count));
            }
        }
    }
    best.map(|(k, _, _)| k)
}

/// Détecte la tonalité d'une séquence d'accords et renvoie son MASQUE de
/// gamme (`[bool; 12]` indexé par pitch class) — enveloppe de
/// `detect_key_tonality` (comportement historique inchangé).
#[cfg(test)]
pub fn detect_key(notes_arrays: &[Vec<u8>]) -> Option<[bool; 12]> {
    detect_key_tonality(notes_arrays).map(|(tonic, minor)| scale_notes(tonic, minor))
}

/// Note MIDI réelle (dans la tessiture, la plus proche de `target`) pour un
/// pitch class donné — résout l'octave autour de la cible.
fn nearest_midi(pc: u8, target: u8) -> u8 {
    let mut best = target;
    let mut best_d = u16::MAX;
    let oct = (target / 12) as i16;
    for o in [oct - 1, oct, oct + 1] {
        let n = o * 12 + pc as i16;
        if n < MIN_NOTE as i16 || n > MAX_NOTE as i16 {
            continue;
        }
        let d = (n - target as i16).unsigned_abs();
        if d < best_d {
            best_d = d;
            best = n as u8;
        }
    }
    best
}

/// Approche DIATONIQUE : la note de la gamme adjacente à `target` (1 pas de
/// gamme au-dessus ou en dessous — montée/descente de gamme), direction par
/// seed, en évitant `avoid` (la note du temps 3 : pas de doublon dans la
/// mesure). Repli : `target` si la gamme ne contient rien d'adjacent.
fn approach_diatonic(target: u8, seed: u64, scale: &[bool; 12], avoid: Option<u8>) -> u8 {
    let pc = target % 12;
    let mut above: Option<u8> = None;
    let mut below: Option<u8> = None;
    for step in 1..=11u8 {
        if above.is_none() && scale[((pc + step) % 12) as usize] {
            above = Some((pc + step) % 12);
        }
        if below.is_none() && scale[((pc + 12 - step) % 12) as usize] {
            below = Some((pc + 12 - step) % 12);
        }
        if above.is_some() && below.is_some() {
            break;
        }
    }
    let a = above.map(|p| nearest_midi(p, target));
    let b = below.map(|p| nearest_midi(p, target));
    match (a, b) {
        (Some(a), Some(b)) => {
            if seed % 2 == 0 {
                if Some(a) != avoid { a } else { b }
            } else {
                if Some(b) != avoid { b } else { a }
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => target,
    }
}

/// Chord tone le plus proche de `target` (mouvement conjoint), en évitant
/// les notes de `avoid` tant qu'un autre candidat existe.
fn closest_tone(tones: &[u8], target: u8, avoid: &[u8]) -> Option<u8> {
    let cands = tone_candidates(tones);
    let mut best: Option<u8> = None;
    let mut best_d = i16::MAX;
    for &c in &cands {
        if avoid.contains(&c) {
            continue;
        }
        let d = (c as i16 - target as i16).abs();
        if d < best_d {
            best_d = d;
            best = Some(c);
        }
    }
    best.or_else(|| cands.first().copied())
}

/// Chord tone (par seed) ≠ `avoid` si possible — logique du temps 2.
fn pick_other(tones: &[u8], seed: u64, avoid: u8) -> Option<u8> {
    if tones.is_empty() {
        return None;
    }
    let start = (seed as usize) % tones.len();
    for k in 0..tones.len() {
        let t = tones[(start + k) % tones.len()];
        if t != avoid {
            return Some(t);
        }
    }
    None
}

/// Temps 2 : chord tone — mineur : tierce/septième selon seed (même logique
/// que `generate_walking_bass`), sinon chord tone ≠ `avoid`.
fn second_tone(tones: &[u8], seed: u64, minor: bool, root: u8, avoid: u8) -> u8 {
    if minor {
        // Répartition seed%3 (voir generate_walking_bass) : tierce mineure
        // (root+3) / septième mineure (root-2) / chord tone — si le choix
        // tombe sur la note à éviter (b1), on bascule sur l'autre intervalle.
        match seed % 3 {
            0 => {
                let t = bass_clamp(root + 3);
                if t != avoid { t } else { bass_clamp(root.wrapping_sub(2)) }
            }
            1 => {
                let t = bass_clamp(root.wrapping_sub(2));
                if t != avoid { t } else { bass_clamp(root + 3) }
            }
            _ => pick_other(tones, seed, avoid)
                .unwrap_or_else(|| tones[seed as usize % tones.len()]),
        }
    } else {
        pick_other(tones, seed, avoid)
            .unwrap_or_else(|| tones[seed as usize % tones.len()])
    }
}

/// Temps 3 : chord tone ≠ `avoid` (b2) et ≠ `avoid2` (b1) QUAND C'EST
/// POSSIBLE — les doublons sont évités mais pas interdits (repli doux, pas
/// de note forcée).
fn third_tone(tones: &[u8], seed: u64, avoid: u8, avoid2: u8) -> u8 {
    let filtered: Vec<u8> = tones
        .iter()
        .filter(|&&n| n != avoid && n != avoid2)
        .copied()
        .collect();
    if filtered.is_empty() {
        let f2: Vec<u8> = tones.iter().filter(|&&n| n != avoid).copied().collect();
        if f2.is_empty() {
            tones[seed as usize % tones.len()] // doublon accepté
        } else {
            f2[(seed as usize) % f2.len()]
        }
    } else {
        filtered[(seed as usize) % filtered.len()]
    }
}

/// Note d'approche vers `next_root` (temps 4) — logique extraite de
/// `generate_walking_bass` (chromatique / dominante / sous-dominante /
/// diatonique selon seed). Si une gamme est fournie (`scale`), l'approche
/// est DIATONIQUE : la note adjacente de la gamme (montée ou descente).
fn approach_note(next_root: u8, seed: u64, tones: &[u8], scale: Option<&[bool; 12]>, avoid: Option<u8>) -> u8 {
    if let Some(scale) = scale {
        return approach_diatonic(next_root, seed, scale, avoid);
    }
    match (seed % 100) as u8 {
        0..=49 => {
            let dir = if seed % 2 == 0 { 1i8 } else { -1i8 };
            let mut app = (next_root as i16 + dir as i16) as u8;
            if app < MIN_NOTE || app > MAX_NOTE {
                app = (next_root as i16 - dir as i16) as u8;
            }
            if app < MIN_NOTE {
                app = next_root + 12;
            }
            if app > MAX_NOTE {
                app = next_root - 12;
            }
            app
        }
        50..=67 => {
            let mut app = next_root + 7;
            if app > MAX_NOTE {
                app -= 12;
            }
            app
        }
        68..=85 => {
            let mut app = next_root.wrapping_sub(5);
            if app < MIN_NOTE {
                app += 12;
            }
            app
        }
        _ => tones
            .iter()
            .min_by_key(|&&t| {
                let diff = if t > next_root { t - next_root } else { next_root - t };
                diff
            })
            .copied()
            .unwrap_or(next_root),
    }
}

/// Génère une ligne de walking bass continue sur `bars` mesures d'un MÊME
/// accord (multiplication, ex: `1:Fm7x8` = 8 mesures de Fm7).
///
/// Le raisonnement de la walking bass s'ÉTEND sur `bars × 4` temps (32 pour
/// un x8) au lieu de 4 : la règle normale — fondamentale ancrée au temps 1,
/// approche au temps 4 — s'applique au DÉBUT du run (1re mesure) et à la FIN
/// (le temps 4 de la dernière mesure approche la fondamentale de l'accord
/// suivant). PENDANT la multiplication, la ligne continue en chord tones
/// (mouvement conjoint) : la fondamentale n'est plus ANCRÉE à chaque début
/// de mesure — mais elle n'est pas interdite pour autant (c'est la note la
/// plus importante de l'accord) : elle fait partie des chord tones candidats
/// et peut réapparaître naturellement quand le mouvement conjoint la choisit.
///
/// `chord_notes` doit contenir la basse PUIS TOUTES les notes de l'accord
/// (tierce, quinte, septième, neuvième…) : le vocabulaire de la ligne est
/// d'autant plus riche — la quinte et la septième sont des chord tones
/// candidats comme les autres.
///
/// `scale` (facultatif) : la gamme de la tonalité détectée (voir
/// `detect_key`) — les temps 4 deviennent des approches DIATONIQUES
/// (montées/descentes de gamme) au lieu de notes chromatiques.
///
/// `bars == 1` avec `scale == None` produit exactement la même sortie que
/// `generate_walking_bass` (mêmes seeds, mêmes règles) — historique préservé.
pub fn generate_walking_line(
    chord_notes: &[u8],
    next_root: u8,
    bars: usize,
    seed: u64,
    minor: bool,
    scale: Option<[bool; 12]>,
) -> Vec<u8> {
    let root = chord_notes[0];
    let mut tones = chord_tones(chord_notes, root);
    // Pendant un RUN (bars > 1), la fondamentale rejoint les chord tones
    // candidats : elle peut réapparaître naturellement dans la ligne. Pour
    // bars == 1, on garde l'ensemble historique (équivalence exacte avec
    // `generate_walking_bass`).
    if bars > 1 && !tones.contains(&root) {
        tones.push(root);
        tones.sort();
    }
    let mut out: Vec<u8> = Vec::with_capacity(bars * 4);
    let mut s = seed;
    for m in 0..bars {
        // Temps 1 : fondamentale à la PREMIÈRE mesure du run seulement ;
        // ensuite la ligne continue (chord tone proche de la note précédente,
        // jamais identique si possible — mouvement conjoint).
        let b1 = if m == 0 {
            root
        } else {
            let prev = *out.last().unwrap();
            closest_tone(&tones, prev, &[prev]).unwrap_or(root)
        };
        let b2 = second_tone(&tones, s, minor, root, b1);
        let b3 = third_tone(&tones, s.wrapping_add(7), b2, b1);
        let b4 = if m == bars - 1 {
            // Dernière mesure : approche vers l'accord suivant (règle normale).
            approach_note(next_root, s, &tones, scale.as_ref(), Some(b3))
        } else {
            // Mesures internes : le temps 1 de la mesure suivante est un
            // chord tone proche de b3, et le temps 4 l'approche — diatonique
            // si la tonalité est connue (montée/descente de gamme), sinon
            // chord tone de liaison.
            let next_b1 = closest_tone(&tones, b3, &[b3]).unwrap_or(b3);
            match scale {
                Some(scale) => approach_diatonic(next_b1, s, &scale, Some(b3)),
                None => closest_tone(&tones, next_b1, &[b2, next_b1]).unwrap_or(next_b1),
            }
        };
        out.extend_from_slice(&[b1, b2, b3, b4]);
        s = s.wrapping_add(1);
    }
    out
}

/// Génère une ligne de walking bass couvrant `total_beats` TEMPS (une note
/// par temps), quelle que soit la durée des accords : un accord de 2 temps
/// (notation `2:Em`) reçoit 2 notes, un accord d'1 temps (`4:Em`) en reçoit
/// 1, un run `2:Emx4` (8 temps) en reçoit 8.
///
/// Règle générale : la fondamentale est ancrée au premier temps, l'approche
/// vers l'accord suivant au DERNIER temps, les temps intermédiaires sont
/// des chord tones en mouvement conjoint (jamais deux fois la même note
/// consécutive). C'est l'équivalent TEMPS de `generate_walking_line` — qui
/// suppose des mesures complètes de 4 temps.
///
/// Quand `total_beats` est un multiple de 4, la sortie est EXACTEMENT celle
/// de `generate_walking_line` (bars = total_beats / 4) : équivalence
/// historique préservée pour les mesures complètes (et les runs qui en sont
/// la somme, ex. `2:Emx4` = 8 temps = 2 mesures).
pub fn generate_walking_line_beats(
    chord_notes: &[u8],
    next_root: u8,
    total_beats: usize,
    seed: u64,
    minor: bool,
    scale: Option<[bool; 12]>,
) -> Vec<u8> {
    let n = total_beats.max(1);
    if n % 4 == 0 {
        // Mesures complètes (ou somme de mesures) : comportement historique.
        return generate_walking_line(chord_notes, next_root, n / 4, seed, minor, scale);
    }
    let root = chord_notes[0];
    let mut tones = chord_tones(chord_notes, root);
    if !tones.contains(&root) {
        tones.push(root);
        tones.sort();
    }
    // 1 temps : la fondamentale seule (pas la place de marcher).
    if n == 1 {
        return vec![root];
    }
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let b1 = root;
    out.push(b1);
    if n == 2 {
        // 2 temps : fondamentale puis approche vers l'accord suivant.
        out.push(approach_note(next_root, seed, &tones, scale.as_ref(), Some(b1)));
        return out;
    }
    let b2 = second_tone(&tones, seed, minor, root, b1);
    out.push(b2);
    if n == 3 {
        out.push(approach_note(next_root, seed, &tones, scale.as_ref(), Some(b2)));
        return out;
    }
    out.push(third_tone(&tones, seed.wrapping_add(7), b2, b1));
    // Temps intermédiaires : chord tones en mouvement conjoint (jamais la
    // même note deux fois de suite), comme les débuts de mesure internes de
    // `generate_walking_line`.
    let mut prev = *out.last().unwrap();
    while out.len() < n - 1 {
        let next = closest_tone(&tones, prev, &[prev]).unwrap_or(root);
        out.push(next);
        prev = next;
    }
    // Dernier temps : approche vers la fondamentale de l'accord suivant.
    out.push(approach_note(next_root, seed, &tones, scale.as_ref(), Some(prev)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bass_clamp() {
        assert_eq!(bass_clamp(36), 36); // C2, déjà dans la tessiture
        assert_eq!(bass_clamp(48), 36); // C3 → C2 (descend d'une octave)
        assert_eq!(bass_clamp(12), 24); // C0 → C1 (monte d'une octave)
        assert_eq!(bass_clamp(22), 22); // limite basse
        assert_eq!(bass_clamp(42), 42); // limite haute
        assert_eq!(bass_clamp(21), 33); // en dessous → +12
        assert_eq!(bass_clamp(43), 31); // au dessus → -12
    }

    #[test]
    fn test_is_minor_major() {
        // Cmaj: C E G → C=48, E=52, G=55 → tierce majeure 52-48=4
        assert!(!is_minor(&[48, 52, 55]));
        // Cmin: C Eb G → C=48, Eb=51, G=55 → tierce mineure 51-48=3
        assert!(is_minor(&[48, 51, 55]));
        // Accord vide → pas mineur
        assert!(!is_minor(&[]));
        // Une seule note → pas mineur (besoin d'au moins 2 pour comparer)
        assert!(!is_minor(&[48]));
    }

    #[test]
    fn test_is_minor_octaves_reelles() {
        // Octaves RÉELLES du frontend : basse en octave 2, accord en octave
        // 3 (chordToNoteNames). Em = E2(28) + E3(40) G3(43) B3(47) : la tierce
        // mineure G est à 15 demi-tons (modulo 12 → 3) — détectée malgré l'octave.
        assert!(is_minor(&[28, 40, 43, 47]), "Em avec octaves réelles → mineur");
        // Fm7 = F2(29) + Ab3(44) C3(48) Eb3(51) : tierce mineure à 15 → 3.
        assert!(is_minor(&[29, 44, 48, 51]), "Fm7 avec octaves réelles → mineur");
        // C majeur = C2(24) + C3(36) E3(40) G3(43) : tierce majeure à 16 → 4.
        assert!(!is_minor(&[24, 36, 40, 43]), "C majeur avec octaves réelles → majeur");
        // La septième SOUS la fondamentale (39 pour root 41) ne crée pas de
        // fausse tierce : 10 demi-tons → 10 (ni 3 ni 4).
        assert!(is_minor(&[41, 39, 44, 48, 51]), "Fm7 avec septième en dessous → mineur");
    }

    #[test]
    fn test_generate_walking_bass_length() {
        // Cmaj: C=48, E=52, G=55 — doit produire exactement 4 notes
        let notes = generate_walking_bass(&[48, 52, 55], 53, 0, false);
        assert_eq!(notes.len(), 4);
    }

    #[test]
    fn test_generate_walking_bass_first_note_is_root() {
        // Le temps 1 doit toujours être la fondamentale
        let notes = generate_walking_bass(&[48, 52, 55], 53, 0, false);
        assert_eq!(notes[0], 48, "Le temps 1 doit être la fondamentale");
    }

    #[test]
    fn test_generate_walking_bass_minor_second_note() {
        // La 2e note d'un accord mineur avec seed=0 → la TIERCE MINEURE
        // (root+3), ramenée dans la tessiture : C(48) + 3 = 51 → 39 (Eb1).
        // (L'ancien root+2 donnait un TON entier — D — corrigé.)
        let notes = generate_walking_bass(&[48, 51, 55], 53, 0, true);
        assert_eq!(notes[1], 39); // Eb1 (tierce mineure, tessiture basse)
    }

    #[test]
    fn test_generate_walking_bass_minor_seventh_note() {
        // seed=25 → 25..=49 → septième mineure (root-2), clampée :
        // C(48) - 2 = 46 → 34 (Bb1).
        let notes = generate_walking_bass(&[48, 51, 55], 53, 25, true);
        assert_eq!(notes[1], 34); // Bb1 (septième mineure, tessiture basse)
    }

    #[test]
    fn test_generate_walking_bass_approche_chromatique() {
        // Cmaj → Fmaj (next_root=53).  seed=0 → approche chromatique.
        // 53+1=54 > MAX_NOTE(42) → direction inversée: 53-1=52 > 42 → 53-12=41
        let notes = generate_walking_bass(&[48, 52, 55], 53, 0, false);
        assert_eq!(notes[3], 41, "l'approche chromatique doit rester dans la tessiture");
    }

    #[test]
    fn test_bass_clamp_stability() {
        // Vérifier que clamp ne change pas une note déjà dans la tessiture
        for n in MIN_NOTE..=MAX_NOTE {
            assert_eq!(bass_clamp(n), n, "bass_clamp({n}) devrait être {n}");
        }
    }

    // ── generate_walking_line (runs d'accords identiques, xN) ──

    #[test]
    fn line_un_seul_bar_identique_a_generate_walking_bass() {
        // bars=1 doit produire EXACTEMENT la même ligne que l'ancienne
        // fonction (comportement historique préservé), pour plusieurs seeds.
        let chord = [48u8, 52, 55]; // Cmaj : C E G
        for seed in [0u64, 1, 7, 42, 99, 1234] {
            let a = generate_walking_bass(&chord, 53, seed, false);
            let b = generate_walking_line(&chord, 53, 1, seed, false, None);
            assert_eq!(a.to_vec(), b, "bars=1 seed={seed} doit être identique");
        }
        let min = [36u8, 39, 43]; // Cmin — fondamentale basse (root+2 reste dans la tessiture)
        for seed in [0u64, 13, 50, 77] {
            let a = generate_walking_bass(&min, 53, seed, true);
            let b = generate_walking_line(&min, 53, 1, seed, true, None);
            assert_eq!(a.to_vec(), b, "mineur bars=1 seed={seed} doit être identique");
        }
    }

    #[test]
    fn line_fondamentale_non_ancree_a_chaque_mesure_mais_autorisee() {
        // Fm7 : F=41, Ab=44, C3=48→36, Eb3=51→39. La fondamentale (41) est
        // ancrée au temps 1 de la 1re mesure du run ; elle n'est PAS ancrée
        // à chaque début de mesure (au moins une mesure interne commence
        // sans elle) MAIS elle n'est pas interdite : elle peut réapparaître
        // naturellement dans la ligne (mouvement conjoint).
        let chord = [41u8, 44, 48, 51];
        let mut all_internal_bar_starts_are_root = true;
        let mut found_elsewhere = false;
        for seed in 0..20u64 {
            let line = generate_walking_line(&chord, 36, 4, seed, true, None);
            assert_eq!(line.len(), 16, "4 mesures × 4 notes");
            assert_eq!(line[0], 41, "la fondamentale est ancrée au début du run");
            for m in 1..4 {
                if line[m * 4] != 41 {
                    all_internal_bar_starts_are_root = false;
                }
            }
            if line[1..].contains(&41) {
                found_elsewhere = true;
            }
        }
        assert!(
            !all_internal_bar_starts_are_root,
            "la fondamentale ne doit PAS être ancrée à chaque début de mesure du run"
        );
        assert!(
            found_elsewhere,
            "la fondamentale doit pouvoir réapparaître naturellement dans la ligne"
        );
    }

    #[test]
    fn line_fondamentale_autorisee_aussi_en_debut_de_mesure() {
        // La fondamentale n'est PAS obligatoire au temps 1 des mesures
        // internes, mais elle fait partie intégrante des possibilités, MÊME
        // en début de mesure : sur 200 seeds, elle est choisie au moins une
        // fois au temps 1 d'une mesure interne du run (mouvement conjoint).
        let chord = [41u8, 44, 48, 51];
        let mut found_at_bar_start = false;
        for seed in 0..200u64 {
            let line = generate_walking_line(&chord, 36, 4, seed, true, None);
            for m in 1..4 {
                if line[m * 4] == 41 {
                    found_at_bar_start = true;
                }
            }
        }
        assert!(
            found_at_bar_start,
            "la fondamentale doit pouvoir être choisie au temps 1 d'une mesure interne"
        );
    }

    #[test]
    fn line_approche_vers_l_accord_suivant_en_fin_de_run() {
        // 2 mesures de Fm7 puis Cm7 (root 36) : le temps 4 de la DERNIÈRE
        // mesure approche la fondamentale de l'accord suivant (règle normale
        // reprise). seed de départ 0 → mesure 1 (dernière) avec seed 1 →
        // approche chromatique -1 : 36-1 = 35.
        let chord = [41u8, 44, 48, 51];
        let line = generate_walking_line(&chord, 36, 2, 0, true, None);
        assert_eq!(line[7], 35, "le temps 4 de la dernière mesure approche le prochain accord");
        // Le temps 4 de la PREMIÈRE mesure (interne) reste un chord tone
        // (la ligne continue) : il n'est PAS l'approche de 36.
        assert_ne!(line[3], 35);
    }

    #[test]
    fn line_les_notes_restent_dans_la_tessiture() {
        let chord = [41u8, 44, 48, 51];
        for seed in 0..50u64 {
            let line = generate_walking_line(&chord, 36, 5, seed, true, None);
            for &n in &line {
                assert!(
                    n >= MIN_NOTE && n <= MAX_NOTE,
                    "note {n} hors tessiture (seed={seed})"
                );
            }
        }
    }

    // ── Tonalité (detect_key) + vocabulaire enrichi ──

    #[test]
    fn detect_key_fm7_cm7_donne_une_gamme_coherente() {
        // Fm7 → Cm7 (ii-V ou i-v) : la gamme détectée (F mineur naturel,
        // grâce au tie-break tonique = fondamentale fréquente) doit contenir
        // TOUTES les notes des deux accords.
        let seq = vec![
            vec![41u8, 44, 48, 51],
            vec![41u8, 44, 48, 51],
            vec![41u8, 44, 48, 51],
            vec![36u8, 39, 43, 46],
        ];
        let scale = detect_key(&seq).expect("une tonalité doit être détectée");
        // Fm7 : F(5) Ab(8) C(0) Eb(3) — Cm7 : C(0) Eb(3) G(7) Bb(10)
        for pc in [5u8, 8, 0, 3, 7, 10] {
            assert!(scale[pc as usize], "pitch class {pc} doit être dans la gamme");
        }
    }

    #[test]
    fn detect_key_am_dm_donne_la_gamme_de_la_tonalite() {
        // Am7 → Dm7 : A mineur et C majeur sont relatives (même gamme) — le
        // détecteur doit retourner une gamme contenant A et C.
        let seq = vec![vec![45u8, 48, 52, 55], vec![38u8, 41, 45, 48]];
        let scale = detect_key(&seq).expect("une tonalité doit être détectée");
        assert!(scale[9] && scale[0], "la gamme doit contenir A (9) et C (0)");
    }

    #[test]
    fn detect_key_sequence_vide_retourne_none() {
        assert_eq!(detect_key(&[]), None);
        // Un cluster dense matche toujours au moins une gamme (score > 0) :
        // le détecteur retourne la moins mauvaise, sans paniquer.
        let seq = vec![vec![40u8, 41, 42, 43]];
        assert!(detect_key(&seq).is_some());
    }

    #[test]
    fn ligne_utilise_la_quinte() {
        // Fm7 (F Ab C Eb) : la quinte est C (pitch class 0). Avec l'accord
        // COMPLET passé à la ligne, la quinte fait partie du vocabulaire et
        // apparaît dans la ligne (elle était quasi absente avant).
        let chord = [41u8, 44, 48, 51];
        let mut found_fifth = false;
        for seed in 0..30u64 {
            let line = generate_walking_line(&chord, 36, 4, seed, true, None);
            if line.iter().any(|&n| n % 12 == 0) {
                found_fifth = true;
            }
        }
        assert!(found_fifth, "la quinte (C) doit apparaître dans la ligne");
    }

    #[test]
    fn ligne_approches_diatoniques_dans_la_gamme() {
        // Avec la tonalité connue (Bb majeur), les temps 4 (approches) sont
        // des notes de la gamme : montées/descentes diatoniques.
        let chord = [41u8, 44, 48, 51];
        let bb = scale_notes(10, false);
        for seed in 0..30u64 {
            let line = generate_walking_line(&chord, 36, 4, seed, true, Some(bb));
            for (bi, &n) in line.iter().enumerate() {
                if bi % 4 == 3 {
                    assert!(
                        bb[(n % 12) as usize],
                        "approche {n} hors gamme (seed={seed} bi={bi})"
                    );
                }
            }
        }
    }

    // ── generate_walking_line_beats (durées ≠ 4 temps, ex. 2:Em) ──

    #[test]
    fn beats_multiple_de_4_identique_a_la_ligne_historique() {
        // total_beats multiple de 4 → MÊME sortie que generate_walking_line
        // (bars = total_beats/4) : équivalence préservée, plusieurs seeds.
        let chord = [41u8, 44, 48, 51];
        for seed in [0u64, 1, 7, 42, 99] {
            for bars in [1usize, 2, 4] {
                let a = generate_walking_line(&chord, 36, bars, seed, true, None);
                let b = generate_walking_line_beats(&chord, 36, bars * 4, seed, true, None);
                assert_eq!(a, b, "total_beats={} seed={seed} doit être identique", bars * 4);
            }
        }
    }

    #[test]
    fn beats_2_temps_fondamentale_puis_approche() {
        // 2:Em → 2 notes : fondamentale ancrée au temps 1, approche vers
        // l'accord suivant au temps 2 (jamais la fondamentale elle-même).
        let chord = [28u8, 40, 43, 47]; // Em : E2 + E3 G3 B3
        for seed in 0..50u64 {
            let line = generate_walking_line_beats(&chord, 24, 2, seed, true, None);
            assert_eq!(line.len(), 2, "2 notes pour 2 temps (seed={seed})");
            assert_eq!(line[0], 28, "fondamentale au temps 1 (seed={seed})");
            assert!(line[1] >= crate::walking::MIN_NOTE && line[1] <= crate::walking::MAX_NOTE,
                "tessiture (seed={seed})");
        }
    }

    #[test]
    fn beats_1_temps_fondamentale_seule() {
        // 4:Em (1 temps) : une seule note, la fondamentale.
        let chord = [28u8, 40, 43, 47];
        assert_eq!(generate_walking_line_beats(&chord, 24, 1, 0, true, None), vec![28]);
    }

    #[test]
    fn beats_run_2_temps_couvre_toute_la_duree() {
        // 2:Emx4 = 8 temps : 8 notes, fondamentale au début, approche à la
        // fin, toutes dans la tessiture.
        let chord = [28u8, 40, 43, 47];
        for seed in 0..30u64 {
            let line = generate_walking_line_beats(&chord, 24, 8, seed, true, None);
            assert_eq!(line.len(), 8, "8 notes pour 8 temps (seed={seed})");
            assert_eq!(line[0], 28, "fondamentale au début du run (seed={seed})");
            for &n in &line {
                assert!(n >= crate::walking::MIN_NOTE && n <= crate::walking::MAX_NOTE,
                    "note {n} hors tessiture (seed={seed})");
            }
        }
    }

    #[test]
    fn beats_jamais_deux_notes_consecutives_identiques() {
        // Sur les durées non multiples de 4 (2, 3, 5, 6, 7 temps), les chord
        // tones en mouvement conjoint ne répètent jamais la même note deux
        // fois de suite (l'APPROCHE finale peut la retomber — comportement
        // historique sans gamme, on ne teste pas la dernière paire).
        let chord = [28u8, 40, 43, 47];
        for n in [3usize, 5, 6, 7] {
            for seed in 0..100u64 {
                let line = generate_walking_line_beats(&chord, 24, n, seed, true, None);
                for w in line[..line.len() - 1].windows(2) {
                    assert_ne!(w[0], w[1], "notes consécutives identiques (n={n} seed={seed})");
                }
            }
        }
    }
}
