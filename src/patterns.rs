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

// ─── Vélocités de base HH ────────────────────────────────────────────
// Valeurs de vélocité de référence pour les hi-hats, utilisées comme
// niveau de base avant scaling par le volume du track.
pub const HH_BEAT: u8 = 80;   // HH sur les temps (fort)
pub const HH_8TH: u8 = 65;    // HH sur les contretemps en 8ème (plus doux)

/// Hash déterministe par (seed, mesure) — mêmes coups pour un même seed.
/// (splitmix64 final, cf. mix64 dans render.rs — un seul tirage par mesure.)
fn mes_hash(seed: u64, mes_abs: u32) -> u64 {
    crate::render::mix64(
        seed.wrapping_add((mes_abs as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
    )
}

/// Positions des CONTRETEMPS (en tiers, 12/mesure) : les coups de comping
/// (snare jazz, ghost reggae) ne tombent JAMAIS sur les temps entiers
/// (0, 3, 6, 9) — c'est la règle du jeu qui les rend « discrets ».
const OFFBEATS: [u8; 8] = [1, 2, 4, 5, 7, 8, 10, 11];

/// Permutation déterministe (Fisher-Yates) des contretemps par seed — pour
/// tirer des coups de comping SANS doublon de position.
fn shuffled_offbeats(h: u64) -> [u8; 8] {
    let mut pos = OFFBEATS;
    let mut x = crate::render::mix64(h);
    for i in (1..8).rev() {
        let j = (x % (i as u64 + 1)) as usize;
        pos.swap(i, j);
        x = crate::render::mix64(x);
    }
    pos
}

/// Coups de drums JAZZ pour UNE mesure — générés par seed pour que le JEU
/// varie entre les rendus (rythmique de la ride, du snare comping, du
/// crash), pas seulement la vélocité. S'inspire de WalkingBassline.json
/// (ride 59 sur les temps + ornements triolets, HH pédale 44 sur 2&4,
/// snare comping 38 sur contretemps vel 44-92, kick bombs et crash au
/// début des phrases de 8 mesures, toms 47/43 et HH ouverte 46 en fills).
/// COORDONNÉ par le générateur-hôte (host_events) : une mesure de FILL
/// remplace le comping par un fill de toms, une mesure « breath » allège
/// le jeu — pendant que le piano respire (voir render.rs).
/// Format retour : (pos_tiers 0-11, pitch, vel, durée en tiers).
pub fn jazz_hits(seed: u64, host_seed: u64, mes_abs: u32) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events(host_seed, mes_abs);
    let h = mes_hash(seed, mes_abs);
    let r0 = h & 0xFF;         // ornement ride / variantes
    let r1 = (h >> 8) & 0xFF;  // densité du snare comping
    let r2 = (h >> 16) & 0xFF; // vélos du comping / crash extra
    let r3 = (h >> 24) & 0xFF; // variante HH pédale
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // ── Ride (59) : temps 1-4, tenu (durée 1 temps) — réduit au temps 1
    // pendant un FILL (la drums fait sa descente, le ride laisse respirer).
    out.push((0, 59, 76, 3));
    if !ev.fill {
        out.push((3, 59, 76, 3));
        out.push((6, 59, 76, 3));
        out.push((9, 59, 76, 3));
        if ev.breath {
            // Mesure allégée : aucun ornement de ride.
        } else {
            match r0 % 100 {
                0..=34 => {}                            // base seule (la plus fréquente)
                35..=54 => out.push((8, 59, 76, 1)),    // 3e triolet du temps 3
                55..=74 => out.push((11, 59, 76, 1)),   // 4e triolet (fin de mesure)
                75..=88 => {
                    out.push((8, 59, 76, 1));
                    out.push((11, 59, 76, 1));
                }
                89..=96 => out.push((2, 59, 76, 1)),    // 2e triolet du temps 1 (décalé)
                _ => out.retain(|&(p, pp, _, _)| pp != 59 || p == 6), // allégé : temps 3 seul
            }
        }
    }
    // Ride bell (51) : rare, sur les mesures 4 et 6 du cycle (m 3/5).
    if (m == 3 || m == 5) && r0 % 100 >= 70 && !ev.fill {
        out.push((11, 51, 100, 3));
    }

    // ── HH pédale (44) : temps 2 et 4 (backbeat charley) ──
    out.push((3, 44, 100, 3));
    out.push((9, 44, 100, 3));
    if r3 % 100 < 20 && !ev.breath {
        // Variante « 4 coups » (observée mes 2 de WalkingBassline) :
        // temps 1 court + 3e triolet t3 + 4e triolet.
        out.push((0, 44, 100, 2));
        out.push((8, 44, 100, 1));
        out.push((11, 44, 100, 1));
    }

    // ── Snare comping (38) : 0-4 coups sur contretemps, vélos 44 (ghost)
    // dominants, accents 76/92 rares — le JEU (densité + accents) varie
    // par seed. REMPLACÉ par le fill de toms sur une mesure de FILL,
    // réduit à 1 coup max sur une mesure « breath ». ──
    let dens = if ev.fill {
        0
    } else if ev.breath {
        1.min(match r1 % 100 {
            0..=29 => 2,
            30..=59 => 1,
            60..=79 => 3,
            80..=89 => 0,
            _ => 4,
        })
    } else {
        match r1 % 100 {
            0..=29 => 2,
            30..=59 => 1,
            60..=79 => 3,
            80..=89 => 0,
            _ => 4,
        }
    };
    if dens > 0 {
        let pos = shuffled_offbeats(h);
        for k in 0..dens {
            let vh = crate::render::mix64(
                h.wrapping_add((k as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            );
            let vr = (vh >> 8) & 0xFF;
            let vel = match vr % 100 {
                0..=69 => 44,            // ghost (dominant)
                70..=89 => 60 + (vr % 11) as u8, // 60-70 doux
                _ => 92,                 // accent (rare)
            };
            out.push((pos[k as usize], 38, vel, 1));
        }
    } else if ev.fill {
        // ── FILL de toms (coordonné par le host : le piano respire) :
        // descente 47 → 45 → 43 sur les 3 derniers triolets + kick bomb.
        out.push((8, 36, 100, 1));
        out.push((9, 47, 90, 1));
        out.push((10, 45, 90, 1));
        out.push((11, 43, 100, 1));
    }

    // ── Kick (36) — « bombs » : début de phrase (mes 2 du cycle) et
    // variante mes 6 (fidèle à WalkingBassline) ──
    if m == 2 {
        out.push((8, 36, 100, 1)); // 2.67 (le « et » du temps 3)
    }
    if m == 6 && !ev.fill {
        out.push((0, 36, 79, 2));
        out.push((2, 36, 74, 1));
    }

    // ── Crash (49) : temps 4 de la mes 2 (début de phrase) ; rare mes 6 ──
    if m == 2 {
        out.push((9, 49, 100, 2));
    }
    if m == 6 && r2 % 100 >= 75 && !ev.fill {
        out.push((9, 49, 90, 2));
    }

    // ── E-snare (40) : mes 2 (temps 4 doux) et mes 3 (temps 4 accent) ;
    // accent de fin de phrase sur phrase_end ──
    if m == 2 {
        out.push((9, 40, 76, 1));
    }
    if m == 3 && !ev.fill {
        out.push((9, 40, 100, 3));
    }
    if ev.phrase_end {
        out.push((9, 40, 95, 1)); // préparation de l'enchaînement
    }

    // ── HH ouverte (46) : mes 0 (fin de phrase) et mes 1 (temps 2) ──
    if m == 0 {
        out.push((11, 46, 100, 1));
    }
    if m == 1 {
        out.push((3, 46, 100, 3));
    }

    // ── Toms : mes 1 (47, temps 2) et mes 3 (43, temps 2) — fills rares ──
    if m == 1 {
        out.push((3, 47, 100, 1));
    }
    if m == 3 && !ev.fill {
        out.push((3, 43, 100, 1));
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// Coups de drums REGGAE pour UNE mesure — générés par seed. Le SOCLE
/// one-drop est FIXE (kick+rim+HH au temps 3, le « drop ») ; la RYTHMIQUE
/// DE LA CHARLEY varie par seed (5 variantes inspirées de
/// MyBeautyFull_123.json : base, 2e triolet fort, allégée, dense, ghost
/// t1) et des PERCUSSIONS DISCRÈTES colorent le pattern (ghost snare sur
/// contretemps, HH pédale/ouverte, ride-bell, china, splash, doubles
/// kicks en 2e moitié de cycle, crash au début du cycle).
/// COORDONNÉ par le générateur-hôte (host_events) : FILL → ghost snare
/// dense garanti + charley dense + kick ghost ; « breath » → charley
/// allégée garantie, pas de ghost ; fin de phrase → HH ouverte garantie.
/// Format retour : (pos_tiers 0-11, pitch, vel, durée en tiers).
pub fn reggae_hits(seed: u64, host_seed: u64, mes_abs: u32) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events(host_seed, mes_abs);
    let h = mes_hash(seed, mes_abs);
    let r0 = h & 0xFF;         // variante charley + kick ghost
    let r1 = (h >> 8) & 0xFF;  // HH pédale/ouverte + ride-bell
    let r2 = (h >> 16) & 0xFF; // ghost snare + china/splash
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // ── SOCLE one-drop : kick + rim + HH au temps 3 (TOUJOURS) ──
    out.push((6, 36, 120, 1));
    out.push((6, 37, 90, 1));
    out.push((6, 42, 65, 1));

    // ── Charley (42) : variante de RYTHMIQUE par seed — « breath » force
    // la variante allégée, FILL force la variante dense. ──
    let v = if ev.breath {
        70 // vC allégée
    } else if ev.fill {
        82 // vD dense
    } else {
        r0 % 100
    };
    match v {
        0..=49 => {
            // vA base : t1, ghosts 3e triolets, t2, t4 (R.json / MyBeautyFull)
            out.push((0, 42, 60, 1));
            out.push((2, 42, 24, 1));
            out.push((3, 42, 60, 1));
            out.push((5, 42, 24, 1));
            out.push((8, 42, 24, 1));
            out.push((9, 42, 60, 1));
            out.push((11, 42, 24, 1));
        }
        50..=64 => {
            // vB : 2e triolet du t1 FORT (72), t4 plus doux (38)
            out.push((0, 42, 60, 1));
            out.push((1, 42, 72, 1));
            out.push((3, 42, 60, 1));
            out.push((5, 42, 24, 1));
            out.push((8, 42, 24, 1));
            out.push((9, 42, 60, 1));
            out.push((11, 42, 38, 1));
        }
        65..=79 => {
            // vC allégée : pas de t1 (respiration)
            out.push((3, 42, 60, 1));
            out.push((5, 42, 24, 1));
            out.push((8, 42, 24, 1));
            out.push((9, 42, 60, 1));
            out.push((11, 42, 38, 1));
        }
        80..=89 => {
            // vD dense : ghost 2e triolet du t1 (24), pas de t4
            out.push((0, 42, 60, 1));
            out.push((2, 42, 24, 1));
            out.push((3, 42, 60, 1));
            out.push((4, 42, 24, 1));
            out.push((5, 42, 24, 1));
            out.push((8, 42, 24, 1));
        }
        _ => {
            // vE : ghost t1 (9) + 2e triolet fort (72) — très doux/dynamique
            out.push((0, 42, 9, 1));
            out.push((1, 42, 72, 1));
            out.push((3, 42, 24, 1));
            out.push((5, 42, 24, 1));
            out.push((8, 42, 24, 1));
            out.push((9, 42, 63, 1));
            out.push((11, 42, 38, 1));
        }
    }

    // ── HH pédale (44) : coups discrets (jamais sur le drop, déjà pris) ──
    if r1 % 100 < 40 {
        out.push((6, 44, 55, 1)); // avec le drop
    }
    if r1 % 100 < 15 {
        out.push((0, 44, 45, 1)); // temps 1
    }
    if r2 % 100 < 12 && !ev.fill {
        out.push((9, 44, 50, 1)); // temps 4
    }

    // ── HH ouverte (46) : fin de phrase GARANTIE (phrase_end), sinon rare ──
    if ev.phrase_end || r1 % 100 >= 80 {
        out.push((11, 46, 70, 1)); // 4e triolet (ouverte)
    }
    if r2 % 100 >= 88 {
        out.push((0, 46, 55, 1)); // temps 1
    }

    // ── Ghost snare (38) : PERCUSSIONS DISCRÈTES — 1-3 coups vel 24-39
    // sur contretemps, plus denses en 2e moitié de cycle (m ≥ 4), comme
    // le comping ghost de MyBeautyFull_123 (mes 4 : vel 24-32). FILL →
    // 3 coups GARANTIS ; « breath » → aucun. ──
    let (prob, max_n) = if ev.fill {
        (100, 3)
    } else if ev.breath {
        (0, 0)
    } else if m >= 4 {
        (55, 3)
    } else {
        (30, 2)
    };
    if r2 % 100 < prob && max_n > 0 {
        let pos = shuffled_offbeats(h);
        let n = 1 + (r2 % (max_n as u64)) as usize;
        for k in 0..n {
            let vh = crate::render::mix64(
                h.wrapping_add((k as u64 + 3).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            );
            let vel = 24 + ((vh >> 8) & 0x0F) as u8; // 24..39 — ghost
            out.push((pos[k], 38, vel, 1));
        }
    }

    // ── Kick ghost (doubles) : 2e moitié de cycle ; GARANTI sur FILL ──
    if ev.fill || (m >= 4 && r0 % 100 >= 70) {
        let kp = match r0 % 3 {
            0 => 0u8,
            1 => 2u8,
            _ => 5u8,
        };
        out.push((kp, 36, 70, 1));
    }

    // ── Couleurs rares : ride-bell (53), china (52), splash (55) ──
    if r1 % 100 >= 90 {
        out.push((6, 53, 62, 2)); // ride-bell avec le drop
    }
    if r2 % 100 < 8 {
        out.push((0, 52, 100, 1)); // china temps 1
    }
    if r2 % 100 >= 92 && m >= 4 && !ev.fill {
        out.push((9, 55, 60, 1)); // splash temps 4 (2e moitié)
    }

    // ── Crash (49) : temps 1 de la 1re mesure du cycle (repère) ──
    if m == 0 {
        out.push((0, 49, 60, 1));
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}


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

    // ─── jazz_hits / reggae_hits : génération par seed ─────────────────

    #[test]
    fn jazz_hits_socle_ride_et_contraintes() {
        // Ride 59 sur les 4 temps (sauf mesures de FILL : temps 1 seul),
        // HH pédale 44 sur 2&4, kick bombs mes 2, crash mes 2 — pour TOUTES
        // les mesures d'un cycle (déterministe).
        for m in 0..8u32 {
            let fill = crate::host::host_events(7, m).fill;
            let hits = jazz_hits(7, 7, m);
            // Ride sur les 4 temps (ou temps 1 seul pendant un fill)
            let temps: &[u8] = if fill { &[0] } else { &[0, 3, 6, 9] };
            for &t in temps {
                assert!(
                    hits.iter().any(|&(p, pp, _, _)| p == t && pp == 59),
                    "ride temps {t} manquant (mes {m})",
                );
            }
            if !fill {
                assert!(hits.iter().filter(|&&(_, pp, _, _)| pp == 59).count() >= 4,
                    "ride présent sur les 4 temps (mes {m})");
            }
            // HH pédale sur les temps 2 et 4 (positions 3 et 9)
            assert!(hits.iter().any(|&(p, pp, _, _)| p == 3 && pp == 44), "HHp temps 2 (mes {m})");
            assert!(hits.iter().any(|&(p, pp, _, _)| p == 9 && pp == 44), "HHp temps 4 (mes {m})");
            // Toutes les positions < 12 et vélos ≤ 127
            assert!(hits.iter().all(|&(p, _, v, d)| p < 12 && v <= 127 && d >= 1 && d <= 3));
        }
        // Début de phrase : mes 2 du cycle → kick + crash au temps 4
        let m2 = jazz_hits(7, 7, 2);
        assert!(m2.iter().any(|&(p, pp, _, _)| p == 8 && pp == 36), "kick bomb mes 2");
        assert!(m2.iter().any(|&(p, pp, _, _)| p == 9 && pp == 49), "crash mes 2");
        // Mes 6 : bombs de kick (fidèle WalkingBassline)
        let m6 = jazz_hits(7, 7, 6);
        assert!(m6.iter().any(|&(p, pp, _, _)| p == 0 && pp == 36), "kick mes 6");
        // Mes 0 : HH ouverte 46 en fin de phrase
        assert!(jazz_hits(7, 7, 0).iter().any(|&(p, pp, _, _)| p == 11 && pp == 46), "HH ouverte mes 0");
    }

    #[test]
    fn jazz_fill_remplace_le_comping_par_des_toms() {
        // Générateur-hôte : sur une mesure de FILL (trouvée parmi 200
        // seeds), le snare comping disparaît au profit d'un fill de toms
        // (47/45/43) + kick — et le ride est réduit au temps 1.
        let mut found = false;
        'outer: for seed in 0..200u64 {
            for m in 0..64u32 {
                if !crate::host::host_events(seed, m).fill { continue; }
                let hits = jazz_hits(seed, seed, m);
                assert!(hits.iter().all(|&(_, pp, _, _)| pp != 38),
                    "pas de snare comping pendant un fill");
                assert!(hits.iter().any(|&(p, pp, _, _)| matches!(pp, 47 | 45 | 43) && p >= 8),
                    "fill de toms en descente (fin de mesure)");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 8 && pp == 36),
                    "kick de fin de fill");
                // Ride réduit au temps 1 uniquement.
                assert!(hits.iter().filter(|&&(_, pp, _, _)| pp == 59).count() == 1,
                    "ride temps 1 seul pendant un fill");
                found = true;
                break 'outer;
            }
        }
        assert!(found, "au moins un fill trouvé parmi les seeds testés");
    }

    #[test]
    fn jazz_snare_comping_jamais_sur_les_temps() {
        // Le snare comping ne tombe JAMAIS sur les temps entiers (0,3,6,9)
        // — c'est ce qui fait le « jeu » jazz sur les contretemps.
        for seed in 0..50u64 {
            for m in 0..16u32 {
                for &(p, pp, _, _) in &jazz_hits(seed, seed, m) {
                    if pp == 38 {
                        assert!(
                            !matches!(p, 0 | 3 | 6 | 9),
                            "snare sur un temps (seed {seed}, mes {m}, pos {p})",
                        );
                        assert!(p < 12);
                    }
                }
            }
        }
    }

    #[test]
    fn jazz_hits_varient_avec_le_seed() {
        // Le JEU (rythmique) change avec le seed : pas seulement la vélocité.
        // Sur 8 mesures, deux seeds différents produisent des positions de
        // snare comping différentes au moins une fois.
        let mut differ = false;
        for m in 0..8u32 {
            let a: Vec<(u8, u8)> = jazz_hits(1, 1, m).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            let b: Vec<(u8, u8)> = jazz_hits(2, 2, m).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            if a != b {
                differ = true;
                break;
            }
        }
        assert!(differ, "deux seeds doivent produire des jeux de drums différents");
    }

    #[test]
    fn reggae_hits_socle_one_drop() {
        // Le socle one-drop est FIXE : kick + rim + HH au temps 3 (pos 6),
        // pour TOUTES les mesures et tous les seeds.
        for seed in 0..30u64 {
            for m in 0..16u32 {
                let hits = reggae_hits(seed, seed, m);
                assert!(hits.iter().any(|&(p, pp, v, _)| p == 6 && pp == 36 && v == 120), "kick drop (seed {seed}, mes {m})");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 6 && pp == 37), "rim drop (seed {seed}, mes {m})");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 6 && pp == 42), "HH drop (seed {seed}, mes {m})");
                // Charley 42 présente (au moins le drop)
                assert!(hits.iter().any(|&(_, pp, _, _)| pp == 42));
                // Positions et vélos valides
                assert!(hits.iter().all(|&(p, _, v, d)| p < 12 && v <= 127 && d >= 1 && d <= 3));
            }
        }
    }

    #[test]
    fn reggae_ghost_snare_jamais_sur_les_temps() {
        // Les ghost snare (percussions discrètes) restent sur les contretemps.
        for seed in 0..50u64 {
            for m in 0..16u32 {
                for &(p, pp, v, _) in &reggae_hits(seed, seed, m) {
                    if pp == 38 {
                        assert!(!matches!(p, 0 | 3 | 6 | 9), "ghost snare sur un temps");
                        assert!(v <= 39, "ghost snare discret (vel {v})");
                    }
                }
            }
        }
    }

    #[test]
    fn reggae_hits_varient_avec_le_seed() {
        // La RYTHMIQUE DE LA CHARLEY change avec le seed (variantes A-E).
        let mut differ = false;
        for m in 0..8u32 {
            let a: Vec<(u8, u8)> = reggae_hits(3, 3, m).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            let b: Vec<(u8, u8)> = reggae_hits(4, 4, m).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            if a != b {
                differ = true;
                break;
            }
        }
        assert!(differ, "deux seeds doivent produire des grooves reggae différents");
        // Le crash marque le début du cycle (mes 0).
        assert!(reggae_hits(3, 3, 0).iter().any(|&(p, pp, _, _)| p == 0 && pp == 49), "crash début de cycle");
    }
}
