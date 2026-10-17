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
pub const PAT_SALSA: u8 = 6;    // Salsa : clave, tumbao, montuno (18/10/2026)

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
        "salsa" => PAT_SALSA,
        _ => PAT_ROCK,
    }
}

/// Code du GROOVE rythmique : 0 = TERNAIRE (triolets de croches, la
/// décomposition reggae/jazz de référence), 1 = BINAIRE (croches — reggae
/// « skank », jazz rapide > 180 BPM). Toute valeur inconnue → ternaire.
pub fn groove_code(s: &str) -> u8 {
    if s == "binaire" { 1 } else { 0 }
}

// ─── Notes GM Drums ──────────────────────────────────────────────────
// Références General MIDI Level 1 — Drum Key Map.
// Utilisées via le canal 9 (10 en 1-based GM) qui est le kit drums.

// ─── Vélocités de base HH ────────────────────────────────────────────
// Valeurs de vélocité de référence pour les hi-hats, utilisées comme
// niveau de base avant scaling par le volume du track.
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

/// Coups de drums JAZZ TERNAIRES (triolets de croches, 12 positions/mesure)
/// pour UNE mesure — la décomposition de référence (WalkingBassline.json).
/// Ride 59 sur les 4 temps + ornements triolets, HH pédale 44 sur 2&4,
/// snare comping 38 sur contretemps vel 44-92, kick bombs et crash au
/// début des phrases de 8 mesures, toms 47/43 et HH ouverte 46 en fills.
/// COORDONNÉ par le générateur-hôte (host_events) : une mesure de FILL
/// remplace le comping par un fill de toms, une mesure « breath » allège
/// le jeu — pendant que le piano respire (voir render.rs).
/// Format retour : (pos_tiers 0-11, pitch, vel, durée en tiers).
fn jazz_hits_ternaire(seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::jazz::JazzVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events_rates(host_seed, mes_abs, vars.fill_rate, vars.breath_rate);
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
        if ev.breath || (r0 >> 8) % 5 >= vars.ride_variety.clamp(1, 5) as u64 {
            // Mesure allégée : aucun ornement de ride.
        } else if (r0 % 100) < vars.ride_ornament_rate as u64 {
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
    if (r3 >> 8) % 100 < vars.pedal_hh_rate as u64 {
        out.push((3, 44, 100, 3));
        out.push((9, 44, 100, 3));
    }
    if r3 % 100 < vars.pedal_variant_rate as u64 && !ev.breath {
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
    let dens = dens.min(vars.comping_density.min(4) as usize);
    if dens > 0 {
        let pos = shuffled_offbeats(h);
        for k in 0..dens {
            let vh = crate::render::mix64(
                h.wrapping_add((k as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            );
            let vr = (vh >> 8) & 0xFF;
            let vel = if (vr % 100) >= vars.comping_accent_rate as u64 {
                44 // ghost (dominant)
            } else if vr % 100 >= 70 {
                60 + (vr % 11) as u8 // 60-70 doux
            } else {
                92 // accent (rare)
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
    if m == 2 && (r2 >> 8) % 100 < vars.kick_bomb_rate as u64 {
        out.push((8, 36, 100, 1)); // 2.67 (le « et » du temps 3)
    }
    if m == 6 && !ev.fill && (r2 >> 8) % 100 < vars.kick_bomb_rate as u64 {
        out.push((0, 36, 79, 2));
        out.push((2, 36, 74, 1));
    }

    // ── Crash (49) : temps 4 de la mes 2 (début de phrase) ; rare mes 6 ──
    if m == 2 && (r2 >> 16) % 100 < vars.crash_rate as u64 {
        out.push((9, 49, 100, 2));
    }
    if m == 6 && r2 % 100 >= 75 && !ev.fill && (r2 >> 16) % 100 < vars.crash_rate as u64 {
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
    if m == 0 && (r3 >> 16) % 100 < vars.open_hh_rate as u64 {
        out.push((11, 46, 100, 1));
    }
    if m == 1 && (r3 >> 16) % 100 < vars.open_hh_rate as u64 {
        out.push((3, 46, 100, 3));
    }

    // ── Toms : mes 1 (47, temps 2) et mes 3 (43, temps 2) — fills rares ──
    if m == 1 && (r3 >> 24) % 100 < vars.tom_rate as u64 {
        out.push((3, 47, 100, 1));
    }
    if m == 3 && !ev.fill && (r3 >> 24) % 100 < vars.tom_rate as u64 {
        out.push((3, 43, 100, 1));
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// Coups de drums JAZZ BINAIRES (croches, 8 positions/mesure) pour UNE
/// mesure — le jazz « rapide » (> 180 BPM, auto-bascule du frontend).
/// Même logique que la version ternaire : ride 59 sur les 4 temps
/// (positions paires) + ornements sur contretemps, HH pédale 44 sur 2&4,
/// snare comping sur contretemps IMPAIRS {1,3,5,7}, kick bombs + crash
/// en tête de phrase, fills de toms / breath coordonnés par le host.
/// Format retour : (pos_croches 0-7, pitch, vel, durée en demis-temps).
fn jazz_hits_binaire(seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::jazz::JazzVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events_rates(host_seed, mes_abs, vars.fill_rate, vars.breath_rate);
    let h = mes_hash(seed, mes_abs);
    let r0 = h & 0xFF;         // ornement ride / variantes
    let r1 = (h >> 8) & 0xFF;  // densité du snare comping
    let r2 = (h >> 16) & 0xFF; // vélos du comping / crash extra
    let r3 = (h >> 24) & 0xFF; // variante HH pédale
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // ── Ride (59) : temps 1-4 (positions paires), tenu 1 temps (durée 2).
    out.push((0, 59, 76, 2));
    if !ev.fill {
        out.push((2, 59, 76, 2));
        out.push((4, 59, 76, 2));
        out.push((6, 59, 76, 2));
        if !ev.breath && (r0 >> 8) % 5 < vars.ride_variety.clamp(1, 5) as u64
            && (r0 % 100) < vars.ride_ornament_rate as u64 {
            match r0 % 100 {
                0..=34 => {}
                35..=54 => out.push((5, 59, 76, 1)),    // et3
                55..=74 => out.push((7, 59, 76, 1)),    // et4
                75..=88 => {
                    out.push((5, 59, 76, 1));
                    out.push((7, 59, 76, 1));
                }
                89..=96 => out.push((1, 59, 76, 1)),    // et1
                _ => out.retain(|&(p, pp, _, _)| pp != 59 || p == 4), // allégé : t3 seul
            }
        }
    }
    // Ride bell (51) : rare, m 3/5.
    if (m == 3 || m == 5) && r0 % 100 >= 70 && !ev.fill {
        out.push((7, 51, 100, 2));
    }

    // ── HH pédale (44) : temps 2 et 4 (positions 2 et 6) ──
    if (r3 >> 8) % 100 < vars.pedal_hh_rate as u64 {
        out.push((2, 44, 100, 2));
        out.push((6, 44, 100, 2));
    }
    if r3 % 100 < vars.pedal_variant_rate as u64 && !ev.breath {
        out.push((0, 44, 100, 1));
        out.push((5, 44, 100, 1));
        out.push((7, 44, 100, 1));
    }

    // ── Snare comping (38) : 0-4 coups sur contretemps IMPAIRS {1,3,5,7},
    // vélos 44 ghost dominants, accents 60-92 rares. FILL → 0 (toms),
    // breath → 1 max. ──
    let dens = if ev.fill {
        0
    } else {
        let d = match r1 % 100 {
            0..=29 => 2,
            30..=59 => 1,
            60..=79 => 3,
            80..=89 => 0,
            _ => 4,
        };
        if ev.breath { d.min(1) } else { d }
    };
    let dens = dens.min(vars.comping_density.min(4) as usize);
    if dens > 0 {
        // Les 4 contretemps binaires (positions impaires).
        let mut pos = [1u8, 3, 5, 7];
        let mut x = crate::render::mix64(h);
        for i in (1..4).rev() {
            let j = (x % (i as u64 + 1)) as usize;
            pos.swap(i, j);
            x = crate::render::mix64(x);
        }
        for k in 0..dens {
            let vh = crate::render::mix64(
                h.wrapping_add((k as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            );
            let vr = (vh >> 8) & 0xFF;
            let vel = if (vr % 100) >= vars.comping_accent_rate as u64 {
                44
            } else if vr % 100 >= 70 {
                60 + (vr % 11) as u8
            } else {
                92
            };
            out.push((pos[k], 38, vel, 1));
        }
    } else if ev.fill {
        // ── FILL de toms (coordonné : le piano respire) : descente sur les
        // 3 derniers 8èmes + kick. ──
        out.push((4, 36, 100, 1));
        out.push((5, 47, 90, 1));
        out.push((6, 45, 90, 1));
        out.push((7, 43, 100, 1));
    }

    // ── Kick (36) — bombs : mes 2 (et3) et mes 6 (fidèle WalkingBassline) ──
    if m == 2 && (r2 >> 8) % 100 < vars.kick_bomb_rate as u64 {
        out.push((5, 36, 100, 1)); // 2.5 (le « et » du temps 3)
    }
    if m == 6 && !ev.fill && (r2 >> 8) % 100 < vars.kick_bomb_rate as u64 {
        out.push((0, 36, 79, 1));
        out.push((1, 36, 74, 1));
    }

    // ── Crash (49) : temps 4 de la mes 2 ; rare mes 6 ──
    if m == 2 && (r2 >> 16) % 100 < vars.crash_rate as u64 {
        out.push((6, 49, 100, 1));
    }
    if m == 6 && r2 % 100 >= 75 && !ev.fill && (r2 >> 16) % 100 < vars.crash_rate as u64 {
        out.push((6, 49, 90, 1));
    }

    // ── E-snare (40) : mes 2 (t4 doux), mes 3 (t4 accent), phrase_end ──
    if m == 2 {
        out.push((6, 40, 76, 1));
    }
    if m == 3 && !ev.fill {
        out.push((6, 40, 100, 2));
    }
    if ev.phrase_end {
        out.push((6, 40, 95, 1));
    }

    // ── HH ouverte (46) : mes 0 (et4) et mes 1 (temps 2) ──
    if m == 0 && (r3 >> 16) % 100 < vars.open_hh_rate as u64 {
        out.push((7, 46, 100, 1));
    }
    if m == 1 && (r3 >> 16) % 100 < vars.open_hh_rate as u64 {
        out.push((2, 46, 100, 2));
    }

    // ── Toms : mes 1 (47, temps 2) et mes 3 (43, temps 2) ──
    if m == 1 && (r3 >> 24) % 100 < vars.tom_rate as u64 {
        out.push((2, 47, 100, 1));
    }
    if m == 3 && !ev.fill && (r3 >> 24) % 100 < vars.tom_rate as u64 {
        out.push((2, 43, 100, 1));
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// Coups de drums JAZZ pour UNE mesure — TERNAIRES (triolets de croches,
/// 12 positions/mesure) par défaut, BINAIRES (croches, 8 positions/mesure)
/// quand `binaire` (auto-bascule > 180 BPM / toggle du frontend). Le format
/// retour suit la subdivision du mode : (pos_sub, pitch, vel, durée_en_sub)
/// — diviser par 3 (ternaire) ou 2 (binaire) pour des temps.
pub fn jazz_hits(seed: u64, host_seed: u64, mes_abs: u32, binaire: bool) -> Vec<(u8, u8, u8, u8)> {
    jazz_hits_v(seed, host_seed, mes_abs, binaire, &crate::jazz::JazzVars::default())
}

/// Variante RÉGLABLE de `jazz_hits` : `JazzVars` pilote la densité du
/// comping, les ornements de ride, les fills, les bombs et les cymbales.
pub fn jazz_hits_v(
    seed: u64, host_seed: u64, mes_abs: u32, binaire: bool, vars: &crate::jazz::JazzVars,
) -> Vec<(u8, u8, u8, u8)> {
    if binaire {
        jazz_hits_binaire(seed, host_seed, mes_abs, vars)
    } else {
        jazz_hits_ternaire(seed, host_seed, mes_abs, vars)
    }
}

/// Coups de drums REGGAE TERNAIRES (triolets de croches, 12 positions/mesure)
/// pour UNE mesure — la décomposition de référence (R.json / MyBeautyFull).
/// Le SOCLE one-drop est FIXE (kick+rim+HH au temps 3, le « drop ») ; la
/// RYTHMIQUE DE LA CHARLEY varie par seed (5 variantes) et des PERCUSSIONS
/// DISCRÈTES colorent le pattern. COORDONNÉ par le générateur-hôte.
/// Format retour : (pos_tiers 0-11, pitch, vel, durée en tiers).
fn reggae_hits_ternaire(seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events_v(host_seed, mes_abs, vars);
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
        vars.pick_hat_variant(r0 % 100)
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
    if r1 % 100 < vars.pedal_drop_rate as u64 {
        out.push((6, 44, 55, 1)); // avec le drop
    }
    if r1 % 100 < vars.pedal_t1_rate as u64 {
        out.push((0, 44, 45, 1)); // temps 1
    }
    if r2 % 100 < vars.pedal_t4_rate as u64 && !ev.fill {
        out.push((9, 44, 50, 1)); // temps 4
    }

    // ── HH ouverte (46) : fin de phrase GARANTIE (phrase_end), sinon rare ──
    if ev.phrase_end || r1 % 100 < vars.open_end_rate as u64 {
        out.push((11, 46, 70, 1)); // 4e triolet (ouverte)
    }
    if r2 % 100 < vars.open_t1_rate as u64 {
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
        (vars.ghost_rate_b as u64, 3)
    } else {
        (vars.ghost_rate_a as u64, 2)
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
    if ev.fill || (m >= 4 && r0 % 100 >= vars.kick_ghost_rate as u64) {
        let kp = match r0 % 3 {
            0 => 0u8,
            1 => 2u8,
            _ => 5u8,
        };
        out.push((kp, 36, 70, 1));
    }

    // ── Couleurs rares : ride-bell (53), china (52), splash (55) ──
    if r1 % 100 < vars.ride_bell_rate as u64 {
        out.push((6, 53, 62, 2)); // ride-bell avec le drop
    }
    if r2 % 100 < vars.china_rate as u64 {
        out.push((0, 52, 100, 1)); // china temps 1
    }
    if r2 % 100 < vars.splash_rate as u64 && m >= 4 && !ev.fill {
        out.push((9, 55, 60, 1)); // splash temps 4 (2e moitié)
    }

    // ── Crash (49) : temps 1 de la 1re mesure du cycle (repère) ──
    if m == 0 {
        out.push((0, 49, 60, 1));
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}


/// Coups de drums REGGAE BINAIRES (croches, 8 positions/mesure) pour UNE
/// mesure — la décomposition « skank » (toggle Binaire/Ternaire). Même
/// logique que la version ternaire : socle one-drop FIXE (kick+rim+HH au
/// temps 3 = position 4), charley en CROCHES avec un CONTOUR DYNAMIQUE
/// (accents temps 2 et 4, ghosts sur les contretemps — cf. les grilles
/// relevées waitInVain.json / sansTitreder.json), 5 variantes adaptées,
/// percussions discrètes sur les contretemps impairs {1,3,5,7}, coordonné
/// par le générateur-hôte (fills/breath). Les ornements en DOUBLES-CROCHES
/// (16es) sont ajoutés à part par `reggae_hh16_ornaments`.
/// Format retour : (pos_croches 0-7, pitch, vel, durée en demis-temps).
fn reggae_hits_binaire(seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events_v(host_seed, mes_abs, vars);
    let h = mes_hash(seed, mes_abs);
    let r0 = h & 0xFF;         // variante charley + kick ghost
    let r1 = (h >> 8) & 0xFF;  // HH pédale/ouverte + ride-bell
    let r2 = (h >> 16) & 0xFF; // ghost snare + china/splash
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // ── SOCLE one-drop : kick + rim + HH au temps 3 (pos 4) ──
    out.push((4, 36, 120, 1));
    out.push((4, 37, 90, 1));
    out.push((4, 42, 72, 1));

    // ── Charley (42) en croches : variante par seed — « breath » force
    // l'allégée, FILL force la dense. Positions 0..7 = t1 et1 t2 et2 t3 et3 t4 et4.
    // DYNAMIQUE enrichie (grilles relevées) : ACCENTS sur les temps 2 et 4,
    // ghosts très doux sur les contretemps, le temps 3 = le drop (médium).
    let v = if ev.breath {
        70 // allégée
    } else if ev.fill {
        82 // dense
    } else {
        vars.pick_hat_variant(r0 % 100)
    };
    match v {
        0..=49 => {
            // vA base : croches, accent t2/t4 — jeu dynamique relevé
            out.push((0, 42, 34, 1));
            out.push((1, 42, 20, 1));
            out.push((2, 42, 92, 1)); // ACCENT t2
            out.push((3, 42, 30, 1));
            out.push((5, 42, 28, 1));
            out.push((6, 42, 88, 1)); // ACCENT t4
            out.push((7, 42, 42, 1));
        }
        50..=64 => {
            // vB : et1 FORT (74), accents légèrement adoucis
            out.push((0, 42, 40, 1));
            out.push((1, 42, 74, 1));
            out.push((2, 42, 90, 1));
            out.push((3, 42, 30, 1));
            out.push((5, 42, 26, 1));
            out.push((6, 42, 86, 1));
            out.push((7, 42, 44, 1));
        }
        65..=79 => {
            // vC allégée : pas de t1 (respiration)
            out.push((2, 42, 92, 1));
            out.push((3, 42, 28, 1));
            out.push((5, 42, 24, 1));
            out.push((6, 42, 84, 1));
            out.push((7, 42, 38, 1));
        }
        80..=89 => {
            // vD dense : ghosts et1/et2, pas de t4
            out.push((0, 42, 36, 1));
            out.push((1, 42, 22, 1));
            out.push((2, 42, 94, 1));
            out.push((3, 42, 30, 1));
            out.push((5, 42, 26, 1));
        }
        _ => {
            // vE : t1 très doux (12) + et1 FORT (76) — jeu très dynamique
            out.push((0, 42, 12, 1));
            out.push((1, 42, 76, 1));
            out.push((2, 42, 30, 1));
            out.push((3, 42, 26, 1));
            out.push((5, 42, 24, 1));
            out.push((6, 42, 86, 1));
            out.push((7, 42, 40, 1));
        }
    }

    // ── HH pédale (44) : coups discrets ──
    if r1 % 100 < vars.pedal_drop_rate as u64 {
        out.push((4, 44, 55, 1)); // avec le drop
    }
    if r1 % 100 < vars.pedal_t1_rate as u64 {
        out.push((0, 44, 45, 1)); // temps 1
    }
    if r2 % 100 < vars.pedal_t4_rate as u64 && !ev.fill {
        out.push((6, 44, 50, 1)); // temps 4
    }

    // ── HH ouverte (46) : fin de phrase GARANTIE, sinon rare ──
    if ev.phrase_end || r1 % 100 < vars.open_end_rate as u64 {
        out.push((7, 46, 70, 1)); // et4 (ouverte)
    }
    if r2 % 100 < vars.open_t1_rate as u64 {
        out.push((0, 46, 55, 1)); // temps 1
    }

    // ── Ghost snare (38) : percussions discrètes sur les contretemps
    // impairs {1,3,5,7} — FILL → 3 garanti, breath → aucun. ──
    let (prob, max_n) = if ev.fill {
        (100, 3)
    } else if ev.breath {
        (0, 0)
    } else if m >= 4 {
        (vars.ghost_rate_b as u64, 3)
    } else {
        (vars.ghost_rate_a as u64, 2)
    };
    if r2 % 100 < prob && max_n > 0 {
        // Les 4 contretemps binaires (positions impaires 1,3,5,7).
        let pos: [u8; 4] = [1, 3, 5, 7];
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
    if ev.fill || (m >= 4 && r0 % 100 >= vars.kick_ghost_rate as u64) {
        let kp = match r0 % 3 {
            0 => 0u8,
            1 => 1u8,
            _ => 3u8,
        };
        out.push((kp, 36, 70, 1));
    }

    // ── Couleurs rares : ride-bell (53), china (52), splash (55) ──
    if r1 % 100 < vars.ride_bell_rate as u64 {
        out.push((4, 53, 62, 1)); // ride-bell avec le drop
    }
    if r2 % 100 < vars.china_rate as u64 {
        out.push((0, 52, 100, 1)); // china temps 1
    }
    if r2 % 100 < vars.splash_rate as u64 && m >= 4 && !ev.fill {
        out.push((6, 55, 60, 1)); // splash temps 4 (2e moitié)
    }

    // ── Crash (49) : temps 1 de la 1re mesure du cycle (repère) ──
    if m == 0 {
        out.push((0, 49, 60, 1));
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// ORNEMENTS de charley en DOUBLES-CROCHES (16es) pour UNE mesure de reggae
/// BINAIRE — la « RICHESSE » des lignes relevées à la main (ex.
/// sansTitreder.json mes. 1 : des ghosts de charley 42 semés sur les 16es
/// avec des vélocités variées 10-45). Ils COMPLÈTENT les croches du socle et
/// des variantes SANS les remplacer : la variabilité reste intacte.
/// Tirage par seed (0-2 ornements), densifié sur FILL (3), retiré sur breath.
/// Format : (pos_16es 0-15, pitch, vel, durée en 16es). Le rendu divise par
/// 4.0 (grille 16es) — indépendant du `sub` 8es des hits principaux.
pub fn reggae_hh16_ornaments(
    seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::reggae::ReggaeVars,
) -> Vec<(u8, u8, u8, u8)> {
    let ev = crate::host::host_events_v(host_seed, mes_abs, vars);
    if ev.breath {
        return Vec::new(); // respiration : pas d'ornement
    }
    let h = mes_hash(seed, mes_abs);
    let r = (h >> 24) & 0xFF;
    let n = if ev.fill {
        3usize // fill : densifie
    } else if r % 100 < vars.hh16_rate as u64 {
        1 + ((r >> 8) % 2) as usize
    } else {
        0
    };
    // 16es « faibles » (contretemps de croche) : 1,3,5,7,9,11,13,15.
    const CAND: [u8; 8] = [1, 3, 5, 7, 9, 11, 13, 15];
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();
    for k in 0..n {
        let vh = crate::render::mix64(
            h.wrapping_add((k as u64 + 11).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
        );
        let pos = CAND[(vh % 8) as usize];
        if out.iter().any(|&(p, _, _, _)| p == pos) {
            continue; // pas de doublon sur la même 16e
        }
        let vel = 10 + ((vh >> 8) % 36) as u8; // 10..=45 — ghost
        out.push((pos, 42, vel, 1));
    }
    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

// ────────────────────────────────────────────────────────────────────────
// Piste PERCUS (bongos / congas / cabasa / cowbell / vibraslap / agogo)
// ────────────────────────────────────────────────────────────────────────
// Pattern de référence : la piste « Percus » (canal 1) de
// ChordZIC/grilles/coolre.json (créée à la main par Eric, collée mesure
// par mesure) — un cycle de 8 mesures strictement répété sur la grille
// reggae Fm Fm Fm9 Fm6 | Cmx3 Gm :
//
//   m0 : Cabasa 69 sur le 3e triolet du temps 3 (léger, skank)
//   m1 : mesure PLEINE — Cowbell 56 (t1 + 3e triolet t2), Cabasa 69
//        (t1 + t3 + 3e triolet t3), Hi Bongo 60 (t3 + 3e triolet t3),
//        parfois Low Agogo 74 au t2 (variante riche)
//   m2 : vide (respiration)
//   m3 : Low Bongo 61 au t3 + Open Hi Conga 63 au 3e triolet t3 (le drop)
//   m4 : Low Bongo 61 au t1 + au 3e triolet t1
//   m5 : = m3
//   m6 : Low Bongo 61 au t1 + au t2
//   m7 : Vibraslap 58 au t2, tenu 2 temps (traîne sur la mesure suivante)
//
// Variantes (déterministes par seed) : l'Agogo de la mesure pleine, et la
// touche « ride + vibraslap » (Ride Cymbal 2 au t1 + Vibraslap tenu) qui
// remplace parfois une mesure — comme dans la 2e moitié du fichier.
// Pendant un FILL/BREATH (générateur-hôte), la percussion se pose : un
// seul coup de Cabasa discret sur le contretemps du t3.
//
// Positions en unités de subdivision : 12/mesure (ternaire, triolets de
// croches) ou 8/mesure (binaire, croches) — même convention que
// reggae_hits/jazz_hits. Instrumentarium GM : 56 Cowbell, 58 Vibraslap,
// 59 Ride Cymbal 2, 60 Hi Bongo, 61 Low Bongo, 63 Open Hi Conga,
// 69 Cabasa, 74 Low Agogo.
pub fn percus_hits(seed: u64, host_seed: u64, mes_abs: u32, binaire: bool, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8, u8, u8)> {
    if binaire {
        percus_hits_binaire(seed, host_seed, mes_abs, vars)
    } else {
        percus_hits_ternaire(seed, host_seed, mes_abs, vars)
    }
}

/// Variante « ride + vibraslap » (remplace la mesure) : Ride Cymbal 2 au
/// temps 1 + Vibraslap au temps 2 tenu 2 temps — la couleur périodique de
/// la 2e moitié de coolre.json.
fn ride_vibraslap(binaire: bool) -> Vec<(u8, u8, u8, u8)> {
    if binaire {
        vec![(0, 59, 65, 1), (2, 58, 80, 4)]
    } else {
        vec![(0, 59, 65, 1), (6, 58, 80, 6)]
    }
}

/// Mesure ALLÉGÉE (fill/breath) : un seul Cabasa discret sur le
/// contretemps du temps 3 — la percussion se pose pendant que la drums
/// fait sa descente / la basse respire.
fn percus_light(binaire: bool) -> Vec<(u8, u8, u8, u8)> {
    if binaire {
        vec![(7, 69, 50, 1)]
    } else {
        vec![(11, 69, 50, 1)]
    }
}

/// VARIANTES de FILL de batterie — motifs (position en subdivision, pitch,
/// vélocité, durée) tirés PAR MESURE (seed). `variety` limite le nombre de
/// motifs actifs (1 = toujours le premier → variabilité minimale).
/// Positions : 12 par mesure en ternaire, 8 en binaire (comme les patterns).
/// Demande Eric 14/09 : « faire de même avec FILL ».
pub fn fill_variant(seed: u64, mes_abs: u32, binaire: bool, variety: u32) -> &'static [(u8, u8, u8, u8)] {
    const TER: [&[(u8, u8, u8, u8)]; 5] = [
        // vA — référence : descente de toms (chute caisse claire)
        &[(6, 50, 90, 1), (7, 48, 96, 1), (8, 47, 104, 1), (9, 45, 110, 1), (10, 43, 114, 1), (11, 38, 120, 1)],
        // vB — roulement de caisse claire (crescendo)
        &[(6, 38, 88, 1), (7, 38, 94, 1), (8, 38, 100, 1), (9, 38, 106, 1), (10, 38, 113, 1), (11, 38, 120, 1)],
        // vC — toms espacés + crash final
        &[(6, 50, 96, 1), (8, 47, 106, 1), (10, 45, 114, 1), (11, 49, 118, 2)],
        // vD — fill court (3 derniers triolets)
        &[(9, 47, 104, 1), (10, 45, 112, 1), (11, 38, 120, 1)],
        // vE — syncopé (kick + caisse claire)
        &[(6, 36, 100, 1), (8, 38, 110, 1), (10, 36, 106, 1), (11, 38, 122, 1)],
    ];
    const BIN: [&[(u8, u8, u8, u8)]; 5] = [
        &[(4, 50, 92, 1), (5, 47, 102, 1), (6, 45, 110, 1), (7, 38, 120, 1)],
        &[(4, 38, 90, 1), (5, 38, 98, 1), (6, 38, 108, 1), (7, 38, 120, 1)],
        &[(4, 50, 96, 1), (6, 47, 106, 1), (7, 49, 118, 2)],
        &[(5, 47, 104, 1), (6, 45, 112, 1), (7, 38, 120, 1)],
        &[(4, 36, 100, 1), (6, 38, 112, 1), (7, 38, 122, 1)],
    ];
    let table = if binaire { &BIN } else { &TER };
    let n = table.len() as u64;
    let v = (variety.clamp(1, n as u32)) as u64;
    let h = crate::render::mix64(seed ^ ((mes_abs as u64).wrapping_mul(0x2545_F491_4F6C_DD1D)));
    table[(h % v) as usize]
}

/// CRASH de SECTION : cymbale crash au temps 1 (début d'une nouvelle
/// section) — (pitch, vélocité, durée en unités de subdivision).
pub fn section_crash() -> (u8, u8, u8) {
    (49, 120, 4) // Crash Cymbal 1
}

/// BUILD (montée) — annotation `** BUILD` : densification rythmique sur la
/// mesure, caisse claire puis toms en crescendo (positions en unités de
/// subdivision — 12 par mesure en ternaire, 8 en binaire). Mêmes hits pour
/// tous les styles. Format : (position, pitch, vélocité, durée).
pub fn drum_build_hits(binaire: bool) -> Vec<(u8, u8, u8, u8)> {
    if binaire {
        vec![
            (2, 38, 72, 1),   // Snare
            (4, 38, 84, 1),   // Snare
            (5, 38, 96, 1),   // Snare
            (6, 50, 108, 1),  // High Tom
            (7, 38, 122, 1),  // Snare (chute)
        ]
    } else {
        vec![
            (3, 38, 70, 1),   // Snare
            (6, 38, 82, 1),   // Snare
            (7, 38, 94, 1),   // Snare
            (8, 50, 104, 1),  // High Tom
            (9, 47, 112, 1),  // Low-Mid Tom
            (10, 45, 118, 1), // Low Tom
            (11, 38, 124, 1), // Snare (chute)
        ]
    }
}

fn percus_hits_ternaire(seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events_v(host_seed, mes_abs, vars);
    let h = mes_hash(seed, mes_abs);
    let r0 = h & 0xFF;
    let r1 = (h >> 8) & 0xFF;
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // Fill / breath : la percussion se pose (Cabasa discret).
    if ev.fill || ev.breath {
        return percus_light(false);
    }
    // Touche périodique « ride + vibraslap » (~8 % des mesures).
    if r1 % 100 >= 92 {
        return ride_vibraslap(false);
    }

    match m {
        0 => out.push((11, 69, 70, 1)),
        1 => {
            // Mesure PLEINE (coolre.json) : cowbell + cabasa + bongos.
            out.push((0, 56, 90, 3));
            out.push((0, 69, 65, 3));
            out.push((5, 56, 75, 1));
            out.push((8, 69, 60, 3));
            out.push((9, 60, 80, 1));
            out.push((11, 60, 65, 1));
            out.push((11, 69, 55, 3));
            // Variante riche : Low Agogo 74 au t2 (comme la 1re mesure).
            if r0 % 100 < 15 {
                out.push((3, 74, 70, 3));
            }
        }
        2 => { /* vide — respiration */ }
        3 | 5 => {
            // Drop : Low Bongo t3 + Open Hi Conga au 3e triolet t3.
            out.push((9, 61, 75, 1));
            out.push((11, 63, 70, 1));
        }
        4 => {
            out.push((0, 61, 70, 1));
            out.push((2, 61, 60, 1));
        }
        6 => {
            out.push((0, 61, 70, 1));
            out.push((3, 61, 65, 1));
        }
        _ => {
            // m7 : Vibraslap au t2, tenu 2 temps (chevauche m0).
            out.push((6, 58, 80, 6));
        }
    }
    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

fn percus_hits_binaire(seed: u64, host_seed: u64, mes_abs: u32, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let ev = crate::host::host_events_v(host_seed, mes_abs, vars);
    let h = mes_hash(seed, mes_abs);
    let r0 = h & 0xFF;
    let r1 = (h >> 8) & 0xFF;
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // Fill / breath : la percussion se pose (Cabasa discret).
    if ev.fill || ev.breath {
        return percus_light(true);
    }
    // Touche périodique « ride + vibraslap » (~8 % des mesures).
    if r1 % 100 >= 92 {
        return ride_vibraslap(true);
    }

    match m {
        0 => out.push((7, 69, 70, 1)),
        1 => {
            // Mesure PLEINE (sur la grille 8ème : triolets → croches).
            out.push((0, 56, 90, 2));
            out.push((0, 69, 65, 2));
            out.push((3, 56, 75, 1));
            out.push((4, 69, 60, 2));
            out.push((4, 60, 80, 1));
            out.push((5, 60, 65, 1));
            out.push((5, 69, 55, 2));
            if r0 % 100 < 15 {
                out.push((2, 74, 70, 2));
            }
        }
        2 => { /* vide — respiration */ }
        3 | 5 => {
            out.push((4, 61, 75, 1));
            out.push((5, 63, 70, 1));
        }
        4 => {
            out.push((0, 61, 70, 1));
            out.push((1, 61, 60, 1));
        }
        6 => {
            out.push((0, 61, 70, 1));
            out.push((2, 61, 65, 1));
        }
        _ => {
            out.push((2, 58, 80, 4));
        }
    }
    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// Coups de drums REGGAE pour UNE mesure — TERNAIRES (triolets de croches,
/// 12 positions/mesure) par défaut, BINAIRES (croches, 8 positions/mesure)
/// quand `binaire` (toggle Binaire/Ternaire du frontend). Socle one-drop
/// FIXE, rythme de charley variable par seed, percussions discrètes,
/// coordonné par le générateur-hôte (fills/breath). Le format retour suit
/// la subdivision du mode : (pos_sub, pitch, vel, durée_en_sub) — diviser
/// par 3 (ternaire) ou 2 (binaire) pour des temps.
pub fn reggae_hits(seed: u64, host_seed: u64, mes_abs: u32, binaire: bool, vars: &crate::reggae::ReggaeVars) -> Vec<(u8, u8, u8, u8)> {
    if binaire {
        reggae_hits_binaire(seed, host_seed, mes_abs, vars)
    } else {
        reggae_hits_ternaire(seed, host_seed, mes_abs, vars)
    }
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
            let hits = jazz_hits(7, 7, m, false);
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
        let m2 = jazz_hits(7, 7, 2, false);
        assert!(m2.iter().any(|&(p, pp, _, _)| p == 8 && pp == 36), "kick bomb mes 2");
        assert!(m2.iter().any(|&(p, pp, _, _)| p == 9 && pp == 49), "crash mes 2");
        // Mes 6 : bombs de kick (fidèle WalkingBassline)
        let m6 = jazz_hits(7, 7, 6, false);
        assert!(m6.iter().any(|&(p, pp, _, _)| p == 0 && pp == 36), "kick mes 6");
        // Mes 0 : HH ouverte 46 en fin de phrase
        assert!(jazz_hits(7, 7, 0, false).iter().any(|&(p, pp, _, _)| p == 11 && pp == 46), "HH ouverte mes 0");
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
                let hits = jazz_hits(seed, seed, m, false);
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
                for &(p, pp, _, _) in &jazz_hits(seed, seed, m, false) {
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
    fn jazz_binaire_socle_et_contraintes() {
        // Version BINAIRE (croches) : ride sur les 4 temps (positions
        // paires 0,2,4,6), HHp sur 2&4, snare comping sur contretemps
        // IMPAIRS, toutes les positions < 8.
        for seed in 0..30u64 {
            for m in 0..16u32 {
                let hits = jazz_hits(seed, seed, m, true);
                // SOCLE : le ride joue toujours au temps 1 (p 0) ou au
                // temps 3 (p 4) — les variantes « allégé » et « fill » le
                // réduisent, jamais en dessous de ce socle.
                assert!(hits.iter().any(|&(p, pp, _, _)| pp == 59 && (p == 0 || p == 4)),
                    "ride socle t1/t3 manquant (seed {seed}, mes {m})");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 2 && pp == 44), "HHp temps 2");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 6 && pp == 44), "HHp temps 4");
                assert!(hits.iter().all(|&(p, _, v, d)| p < 8 && v <= 127 && d >= 1 && d <= 3));
                // Snare comping : jamais sur les temps (positions paires)
                for &(p, pp, _, _) in &hits {
                    if pp == 38 {
                        assert!(p % 2 == 1, "snare comping sur contretemps impair (pos {p})");
                    }
                }
            }
        }
        // Seed 7 (sans variante allégée ni fill sur un cycle) : ride sur
        // les 4 temps pairs, HHp sur 2&4.
        for m in 0..8u32 {
            let hits = jazz_hits(7, 7, m, true);
            for t in [0u8, 2, 4, 6] {
                assert!(hits.iter().any(|&(p, pp, _, _)| p == t && pp == 59),
                    "ride temps {t} manquant (mes {m})");
            }
        }
        // Début de phrase (mes 2) : kick + crash.
        let m2 = jazz_hits(7, 7, 2, true);
        assert!(m2.iter().any(|&(p, pp, _, _)| p == 5 && pp == 36), "kick bomb mes 2 (et3)");
        assert!(m2.iter().any(|&(p, pp, _, _)| p == 6 && pp == 49), "crash mes 2");
    }

    #[test]
    fn jazz_binaire_fill_et_variations() {
        // FILL binaire : toms en descente + kick, pas de snare comping,
        // ride réduit au temps 1 — coordonné par le générateur-hôte.
        let mut fill_ok = false;
        for seed in 0..300u64 {
            for m in 0..32u32 {
                if !crate::host::host_events(seed, m).fill { continue; }
                let hits = jazz_hits(seed, seed, m, true);
                assert!(hits.iter().all(|&(_, pp, _, _)| pp != 38), "pas de comping pendant un fill");
                assert!(hits.iter().any(|&(p, pp, _, _)| matches!(pp, 47 | 45 | 43) && p >= 5),
                    "fill de toms en descente");
                assert!(hits.iter().filter(|&&(_, pp, _, _)| pp == 59).count() == 1,
                    "ride temps 1 seul pendant un fill");
                fill_ok = true;
                break;
            }
        }
        assert!(fill_ok, "au moins un fill binaire trouvé");
        // Le JEU varie avec le seed (positions des coups, pas seulement vélos).
        let mut differ = false;
        for m in 0..8u32 {
            let a: Vec<(u8, u8)> = jazz_hits(9, 9, m, true).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            let b: Vec<(u8, u8)> = jazz_hits(10, 10, m, true).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            if a != b {
                differ = true;
                break;
            }
        }
        assert!(differ, "deux seeds doivent produire des jeux jazz binaires différents");
    }

    #[test]
    fn jazz_hits_varient_avec_le_seed() {
        // Le JEU (rythmique) change avec le seed : pas seulement la vélocité.
        // Sur 8 mesures, deux seeds différents produisent des positions de
        // snare comping différentes au moins une fois.
        let mut differ = false;
        for m in 0..8u32 {
            let a: Vec<(u8, u8)> = jazz_hits(1, 1, m, false).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            let b: Vec<(u8, u8)> = jazz_hits(2, 2, m, false).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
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
                let hits = reggae_hits(seed, seed, m, false, &crate::reggae::ReggaeVars::default());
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
                for &(p, pp, v, _) in &reggae_hits(seed, seed, m, false, &crate::reggae::ReggaeVars::default()) {
                    if pp == 38 {
                        assert!(!matches!(p, 0 | 3 | 6 | 9), "ghost snare sur un temps");
                        assert!(v <= 39, "ghost snare discret (vel {v})");
                    }
                }
            }
        }
    }

    #[test]
    fn reggae_binaire_socle_et_contraintes() {
        // Version BINAIRE (croches) : le drop est au temps 3 = position 4,
        // toutes les positions < 8, ghost snare sur contretemps impairs.
        for seed in 0..30u64 {
            for m in 0..16u32 {
                let hits = reggae_hits(seed, seed, m, true, &crate::reggae::ReggaeVars::default());
                assert!(hits.iter().any(|&(p, pp, v, _)| p == 4 && pp == 36 && v == 120),
                    "kick drop pos 4 (seed {seed}, mes {m})");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 4 && pp == 37), "rim drop pos 4");
                assert!(hits.iter().any(|&(p, pp, _, _)| p == 4 && pp == 42), "HH drop pos 4");
                assert!(hits.iter().all(|&(p, _, _, _)| p < 8), "positions en croches (0-7)");
                // Ghost snare : jamais sur les temps pairs (0,2,4,6)
                for &(p, pp, v, _) in &hits {
                    if pp == 38 {
                        assert!(p % 2 == 1, "ghost snare sur contretemps impair (pos {p})");
                        assert!(v <= 39, "ghost snare discret (vel {v})");
                    }
                }
            }
        }
        // Crash en tête de cycle (mes 0) et charley présente.
        assert!(reggae_hits(3, 3, 0, true, &crate::reggae::ReggaeVars::default()).iter().any(|&(p, pp, _, _)| p == 0 && pp == 49),
            "crash début de cycle (binaire)");
        assert!(reggae_hits(3, 3, 0, true, &crate::reggae::ReggaeVars::default()).iter().any(|&(_, pp, _, _)| pp == 42), "charley présente");
    }

    #[test]
    fn reggae_binaire_variations_de_jeu() {
        // Deux seeds → des grooves binaires différents (rythmique, pas
        // seulement la vélocité).
        let mut differ = false;
        for m in 0..8u32 {
            let a: Vec<(u8, u8)> = reggae_hits(5, 5, m, true, &crate::reggae::ReggaeVars::default()).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            let b: Vec<(u8, u8)> = reggae_hits(6, 6, m, true, &crate::reggae::ReggaeVars::default()).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            if a != b {
                differ = true;
                break;
            }
        }
        assert!(differ, "deux seeds doivent produire des grooves binaires différents");
    }

    #[test]
    fn reggae_binaire_fill_breath_coordonnes() {
        // Le générateur-hôte coordonne aussi la version binaire : fill →
        // ghost snare garanti, breath → charley allégée (pas de t1 = pos 0).
        let mut fill_ok = false;
        let mut breath_ok = false;
        for seed in 0..300u64 {
            for m in 0..32u32 {
                let ev = crate::host::host_events(seed, m);
                let hits = reggae_hits(seed, seed, m, true, &crate::reggae::ReggaeVars::default());
                if ev.fill && !fill_ok {
                    assert!(hits.iter().any(|&(_, pp, _, _)| pp == 38),
                        "fill binaire → ghost snare garanti");
                    fill_ok = true;
                }
                if ev.breath && !breath_ok {
                    assert!(!hits.iter().any(|&(p, pp, _, _)| p == 0 && pp == 42),
                        "breath binaire → charley allégée (pas de t1)");
                    breath_ok = true;
                }
            }
        }
        assert!(fill_ok && breath_ok, "fills et breath binaires trouvés parmi les seeds");
    }

    #[test]
    fn reggae_hits_varient_avec_le_seed() {
        // La RYTHMIQUE DE LA CHARLEY change avec le seed (variantes A-E).
        let mut differ = false;
        for m in 0..8u32 {
            let a: Vec<(u8, u8)> = reggae_hits(3, 3, m, false, &crate::reggae::ReggaeVars::default()).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            let b: Vec<(u8, u8)> = reggae_hits(4, 4, m, false, &crate::reggae::ReggaeVars::default()).iter().map(|&(p, pp, _, _)| (p, pp)).collect();
            if a != b {
                differ = true;
                break;
            }
        }
        assert!(differ, "deux seeds doivent produire des grooves reggae différents");
        // Le crash marque le début du cycle (mes 0).
        assert!(reggae_hits(3, 3, 0, false, &crate::reggae::ReggaeVars::default()).iter().any(|&(p, pp, _, _)| p == 0 && pp == 49), "crash début de cycle");
    }

    // ─── percus_hits : la piste « Percus » (bongos/congas/cabasa/…) ────

    #[test]
    fn percus_cycle_ternaire_suivant_coolre() {
        // Cycle de 8 mesures fidèle au pattern de coolre.json (seed neutre
        // pour éviter les variantes ride/agogo).
        let mut seed = 0u64;
        // Trouve un seed sans variante (r1 % 100 < 92) ni agogo sur les
        // mesures 0..7 — le SOCLE doit être stable.
        loop {
            let ok = (0..8u32).all(|m| {
                let ev = crate::host::host_events(seed, m);
                if ev.fill || ev.breath {
                    return false;
                }
                let hits = percus_hits(seed, seed, m, false, &crate::reggae::ReggaeVars::default());
                hits.iter().all(|&(_, pp, _, _)| pp != 59 && pp != 74)
            });
            if ok { break; }
            seed += 1;
        }
        for m in 0..8u32 {
            let hits = percus_hits(seed, seed, m, false, &crate::reggae::ReggaeVars::default());
            match m {
                0 => {
                    // Cabasa 69 au 3e triolet du t3.
                    assert_eq!(hits, vec![(11, 69, 70, 1)], "m0 : cabasa skank");
                }
                1 => {
                    // Mesure PLEINE : cowbell t1 + 3e triolet t2, cabasa t1
                    // + t3 + 3e triolet t3, hi bongo t3 + 3e triolet t3.
                    let pos: Vec<u8> = hits.iter().map(|&(p, _, _, _)| p).collect();
                    assert_eq!(pos, vec![0, 0, 5, 8, 9, 11, 11], "positions mesure pleine");
                    assert!(hits.iter().any(|&(_, pp, _, _)| pp == 56), "cowbell présent");
                    assert!(hits.iter().any(|&(_, pp, _, _)| pp == 60), "hi bongo présent");
                    assert!(hits.iter().any(|&(_, pp, _, _)| pp == 69), "cabasa présent");
                }
                2 => assert!(hits.is_empty(), "m2 : respiration (vide)"),
                3 | 5 => {
                    // Drop : low bongo t3 + open hi conga au 3e triolet t3.
                    assert_eq!(hits, vec![(9, 61, 75, 1), (11, 63, 70, 1)], "m{m} : drop bongo/conga");
                }
                4 => assert_eq!(hits, vec![(0, 61, 70, 1), (2, 61, 60, 1)], "m4 : bongos t1"),
                6 => assert_eq!(hits, vec![(0, 61, 70, 1), (3, 61, 65, 1)], "m6 : bongos t1+t2"),
                _ => assert_eq!(hits, vec![(6, 58, 80, 6)], "m7 : vibraslap tenu 2 temps"),
            }
        }
    }

    #[test]
    fn percus_cycle_binaire_croches() {
        // Version binaire : 8 positions/mesure, durées en croches — même
        // structure (triolets → contretemps 8ème).
        let mut seed = 0u64;
        loop {
            let ok = (0..8u32).all(|m| {
                let ev = crate::host::host_events(seed, m);
                if ev.fill || ev.breath {
                    return false;
                }
                percus_hits(seed, seed, m, true, &crate::reggae::ReggaeVars::default()).iter().all(|&(_, pp, _, _)| pp != 59 && pp != 74)
            });
            if ok { break; }
            seed += 1;
        }
        for m in 0..8u32 {
            let hits = percus_hits(seed, seed, m, true, &crate::reggae::ReggaeVars::default());
            assert!(hits.iter().all(|&(p, _, _, d)| p < 8 && d >= 1 && d <= 4),
                "positions < 8, durées ≤ 2 temps (m{m}) : {hits:?}");
            match m {
                0 => assert_eq!(hits, vec![(7, 69, 70, 1)], "m0 : cabasa contretemps t3"),
                1 => {
                    assert!(hits.iter().any(|&(p, pp, _, _)| p == 0 && pp == 56), "cowbell t1");
                    assert!(hits.iter().any(|&(p, pp, _, _)| p == 5 && pp == 60), "hi bongo contretemps t3");
                }
                2 => assert!(hits.is_empty(), "m2 vide"),
                3 | 5 => assert_eq!(hits, vec![(4, 61, 75, 1), (5, 63, 70, 1)]),
                4 => assert_eq!(hits, vec![(0, 61, 70, 1), (1, 61, 60, 1)]),
                6 => assert_eq!(hits, vec![(0, 61, 70, 1), (2, 61, 65, 1)]),
                _ => assert_eq!(hits, vec![(2, 58, 80, 4)], "m7 : vibraslap"),
            }
        }
    }

    #[test]
    fn percus_variantes_agogo_et_ride() {
        // L'Agogo de la mesure pleine et la touche « ride + vibraslap »
        // apparaissent avec certains seeds (variété comme coolre.json).
        let mut agogo = false;
        let mut ride = false;
        for seed in 0..200u64 {
            // Le hash interne dépend de la MESURE (mes_hash) — reproduire la
            // même valeur que percus_hits(seed, seed, 1, …).
            let h = crate::render::mix64(
                seed.wrapping_add((1u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            );
            let ev = crate::host::host_events(seed, 1);
            // Agogo : le seed déclenche la variante (r0 < 15) SANS être
            // court-circuité par un fill/breath ou la variante ride.
            if h & 0xFF < 15 && !ev.fill && !ev.breath && ((h >> 8) & 0xFF) % 100 < 92 {
                let m1 = percus_hits(seed, seed, 1, false, &crate::reggae::ReggaeVars::default());
                if m1.iter().any(|&(_, pp, _, _)| pp == 74) { agogo = true; }
            }
            // Ride : le seed déclenche la variante (r1 % 100 >= 92) hors
            // fill/breath (qui court-circuitent avant).
            if ((h >> 8) & 0xFF) % 100 >= 92 && !ev.fill && !ev.breath {
                let m = percus_hits(seed, seed, 1, false, &crate::reggae::ReggaeVars::default());
                if m.iter().any(|&(_, pp, _, _)| pp == 59) { ride = true; }
            }
        }
        assert!(agogo, "l'agogo doit apparaître sur certaines mesures pleines");
        assert!(ride, "la variante ride+vibraslap doit apparaître");
    }

    #[test]
    fn percus_fill_breath_allegees() {
        // Pendant un FILL ou un BREATH (générateur-hôte), la percussion se
        // pose : un seul Cabasa discret, quel que soit le seed.
        for seed in 0..50u64 {
            for m in 0..8u32 {
                let fill = crate::host::host_events(seed, m).fill;
                let breath = crate::host::host_events(seed, m).breath;
                if fill || breath {
                    let hits = percus_hits(seed, seed, m, false, &crate::reggae::ReggaeVars::default());
                    assert_eq!(hits, vec![(11, 69, 50, 1)], "fill/breath → cabasa seul (seed={seed} m={m})");
                }
            }
        }
    }
}
