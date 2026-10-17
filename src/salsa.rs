//! Générateur du style SALSA (demande Eric 18/10/2026).
//!
//! Le style est dérivé du projet `~/ChordZIC/grilles/Salsa.json` (joué en
//! Bossa puis basculé en Salsa) : batterie timbales/caisse claire, clave
//! 2-3 ou 3-2, tumbao de congas, bongos, maracas, campana, montuno de piano
//! et basse syncopée. Tout est tiré par (seed, mesure absolue) — donc
//! reproductible — et réglable par `SalsaVars` (panneau « Variabilité
//! salsa »).
//!
//! Positions et durées sont exprimées en DOUBLES-CROCHES (16 par mesure),
//! comme les grilles relevées.

/// Paramètres de variabilité du style salsa. `Default` = comportement de
/// référence (proche du projet Salsa.json).
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct SalsaVars {
    // ── Structure de phrase ─────────────────────────────────────────────
    /// % de FILL sur les mesures 3 et 6.
    pub fill_rate: u32,
    /// % de « breath » (mesure allégée) sur les mesures 4-5.
    pub breath_rate: u32,

    // ── Clave ───────────────────────────────────────────────────────────
    /// Sens de la clave : 0 = 2-3, 1 = 3-2.
    pub clave_32: u32,
    /// % de présence de la clave (woodblock 75).
    pub clave_rate: u32,

    // ── Batterie ────────────────────────────────────────────────────────
    /// Nombre de variantes de charley (1..=5).
    pub hh_variety: u32,
    /// % de caisse claire sur le temps 4 (marcha).
    pub snare_rate: u32,
    /// % de grosse caisse sur le socle (temps 1, 1&, 3).
    pub kick_rate: u32,
    /// % de timbales au temps 4 (fill court).
    pub timbale_rate: u32,
    /// % de ride-bell sur les repères.
    pub ride_bell_rate: u32,

    // ── Percussions ─────────────────────────────────────────────────────
    /// % de congas (tumbao).
    pub conga_rate: u32,
    /// % de bongos.
    pub bongo_rate: u32,
    /// Densité des maracas (0..=100).
    pub maracas_density: u32,
    /// % de campana (cowbell 56).
    pub cowbell_rate: u32,

    // ── Montuno / basse ─────────────────────────────────────────────────
    /// Densité du montuno de piano (0..=100).
    pub montuno_density: u32,
    /// Nombre de variantes de montuno (1..=6).
    pub montuno_variety: u32,
    /// Variété de la basse (0..=200) — 100 = référence.
    pub bass_variety: u32,
    /// % de notes sourdes (ghost) de basse.
    pub bass_ghost_rate: u32,
}

impl Default for SalsaVars {
    fn default() -> Self {
        Self {
            fill_rate: 25,
            breath_rate: 50,
            clave_32: 0,
            clave_rate: 100,
            hh_variety: 5,
            snare_rate: 100,
            kick_rate: 100,
            timbale_rate: 40,
            ride_bell_rate: 30,
            conga_rate: 70,
            bongo_rate: 50,
            maracas_density: 70,
            cowbell_rate: 60,
            montuno_density: 100,
            montuno_variety: 1,
            bass_variety: 100,
            bass_ghost_rate: 0,
        }
    }
}

/// Défaut de référence (comportement initial du générateur salsa).
pub const HISTORICAL: SalsaVars = SalsaVars {
    fill_rate: 25,
    breath_rate: 50,
    clave_32: 0,
    clave_rate: 100,
    hh_variety: 5,
    snare_rate: 100,
    kick_rate: 100,
    timbale_rate: 40,
    ride_bell_rate: 30,
    conga_rate: 70,
    bongo_rate: 50,
    maracas_density: 70,
    cowbell_rate: 60,
    montuno_density: 100,
    montuno_variety: 1,
    bass_variety: 100,
    bass_ghost_rate: 0,
};

/// Groupes d'affichage, dans l'ordre des onglets de l'UI.
pub const GROUPS: [&str; 6] = ["Structure", "Clave", "Batterie", "Percussions", "Montuno", "Basse"];

/// Métadonnée d'un paramètre (libellé, groupe, bornes, pas, unité, aide).
#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldInfo {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub unit: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<&'static str>,
}

/// Catalogue des métadonnées d'UI (source unique pour le frontend).
pub fn fields_catalog() -> Vec<FieldInfo> {
    let f = |key, label, group, min, max, step, unit, hint| FieldInfo {
        key, label, group, min, max, step, unit, hint,
    };
    vec![
        f("fill_rate", "Fréquence des fills", "Structure", 0.0, 100.0, 1.0, "%", Some("Mesures 3 & 6 — timbales et toms, le piano respire")),
        f("breath_rate", "Respirations", "Structure", 0.0, 100.0, 1.0, "%", Some("Mesures 4-5 allégées")),
        f("clave_32", "Clave 3-2 (1) / 2-3 (0)", "Clave", 0.0, 1.0, 1.0, "", Some("Sens de la clave sur le cycle de 2 mesures")),
        f("clave_rate", "Présence de la clave", "Clave", 0.0, 100.0, 1.0, "%", Some("Woodblock 75 — le repère rythmique du morceau")),
        f("hh_variety", "Variantes de charley", "Batterie", 1.0, 5.0, 1.0, "var.", None),
        f("snare_rate", "Caisse claire (temps 4)", "Batterie", 0.0, 100.0, 1.0, "%", Some("La « marcha » du temps 4")),
        f("kick_rate", "Grosse caisse", "Batterie", 0.0, 100.0, 1.0, "%", Some("Socle temps 1, 1&, 3")),
        f("timbale_rate", "Timbales au temps 4", "Batterie", 0.0, 100.0, 1.0, "%", None),
        f("ride_bell_rate", "Ride-bell", "Batterie", 0.0, 100.0, 1.0, "%", None),
        f("conga_rate", "Congas (tumbao)", "Percussions", 0.0, 100.0, 1.0, "%", None),
        f("bongo_rate", "Bongos", "Percussions", 0.0, 100.0, 1.0, "%", None),
        f("maracas_density", "Densité des maracas", "Percussions", 0.0, 100.0, 1.0, "%", Some("100 = croches continues, 0 = silence")),
        f("cowbell_rate", "Campana (cowbell)", "Percussions", 0.0, 100.0, 1.0, "%", None),
        f("montuno_density", "Densité du montuno", "Montuno", 0.0, 100.0, 1.0, "%", Some("Part des pas du motif de piano joués")),
        f("montuno_variety", "Variantes de montuno", "Montuno", 1.0, 3.0, 1.0, "var.", Some("1 = placement de référence de Salsa.json (syncopes inchangées) ; 2-3 = couleur harmonique seulement")),
        f("bass_variety", "Variété de la basse", "Basse", 0.0, 200.0, 1.0, "%", Some("100 = référence Salsa.json · plus haut = plus libre")),
        f("bass_ghost_rate", "Notes sourdes de basse", "Basse", 0.0, 100.0, 1.0, "%", None),
    ]
}

/// Presets proposés au frontend.
pub const PRESETS: &[(&str, &str, SalsaVars)] = &[
    ("sobre", "Sobre", SalsaVars {
        fill_rate: 8, breath_rate: 25, clave_32: 0, clave_rate: 100,
        hh_variety: 2, snare_rate: 100, kick_rate: 100, timbale_rate: 15,
        ride_bell_rate: 10, conga_rate: 50, bongo_rate: 25, maracas_density: 45,
        cowbell_rate: 35, montuno_density: 60, montuno_variety: 1,
        bass_variety: 70, bass_ghost_rate: 10,
    }),
    ("historique", "Référence", HISTORICAL),
    ("varie", "Varié", SalsaVars {
        fill_rate: 45, breath_rate: 65, clave_32: 0, clave_rate: 100,
        hh_variety: 5, snare_rate: 100, kick_rate: 100, timbale_rate: 65,
        ride_bell_rate: 55, conga_rate: 90, bongo_rate: 80, maracas_density: 90,
        cowbell_rate: 80, montuno_density: 85, montuno_variety: 2,
        bass_variety: 150, bass_ghost_rate: 50,
    }),
    ("max", "Max", SalsaVars {
        fill_rate: 70, breath_rate: 85, clave_32: 0, clave_rate: 100,
        hh_variety: 5, snare_rate: 100, kick_rate: 100, timbale_rate: 90,
        ride_bell_rate: 80, conga_rate: 100, bongo_rate: 100, maracas_density: 100,
        cowbell_rate: 100, montuno_density: 100, montuno_variety: 3,
        bass_variety: 200, bass_ghost_rate: 80,
    }),
];

fn mes_hash(seed: u64, mes_abs: u32) -> u64 {
    crate::render::mix64(
        seed.wrapping_add((mes_abs as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
    )
}

/// Événements de structure pour la salsa (mêmes repères que les autres
/// styles, mais taux réglables séparément).
fn ev(seed: u64, mes_abs: u32, vars: &SalsaVars) -> crate::host::HostEvents {
    crate::host::host_events_rates(seed, mes_abs, vars.fill_rate, vars.breath_rate)
}

/// CLave de SON sur le cycle de 2 mesures (2-3 ou 3-2), en 16es.
/// Retour : positions relatives à la mesure (0..15).
pub fn salsa_clave(mes_abs: u32, vars: &SalsaVars) -> Vec<u8> {
    let bar = (mes_abs % 2) as usize;
    if vars.clave_32 % 2 == 1 {
        // 3-2 : mesure 1 = 1, 2&, 3 ; mesure 2 = 2&, 4
        if bar == 0 { vec![0, 4, 8] } else { vec![6, 12] }
    } else {
        // 2-3 : mesure 1 = 1, 2&, 4 ; mesure 2 = 2, 3
        if bar == 0 { vec![0, 6, 12] } else { vec![4, 8] }
    }
}

/// Coups de BATTERIE salsa (canal 9) d'une mesure — positions en 16es,
/// format (pos, pitch, vel, durée_en_16es).
pub fn salsa_drums(seed: u64, mes_abs: u32, vars: &SalsaVars) -> Vec<(u8, u8, u8, u8)> {
    let m = (mes_abs % 8) as u8;
    let h = mes_hash(seed, mes_abs);
    let ev = ev(seed, mes_abs, vars);
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // ── Socle ───────────────────────────────────────────────────────────
    // Charley : croches, les temps forts appuyés (variantes par seed).
    if h % 100 < 100 {
        let variant = (h >> 8) % vars.hh_variety.clamp(1, 5) as u64;
        for beat in 0..4u8 {
            out.push((beat * 4, 42, 100, 2));
            if variant != 0 {
                out.push((beat * 4 + 2, 42, 62, 2));
            }
        }
        if variant >= 3 {
            // Ornement en doubles-croches (mesures paires).
            if m % 2 == 0 {
                out.push((7, 42, 45, 1));
                out.push((15, 42, 45, 1));
            }
        }
    }

    // Grosse caisse : RYTHME FIGÉ sur les 8 premières mesures de Salsa.json
    // (Eric 18/10/2026) — mesures PAIRES 0/6/12, mesures IMPAIRES 6/12 (16es).
    // Durée 1/2 temps, vélocité 100 ; aucune réduction sur les respirations.
    if (h >> 16) % 100 < vars.kick_rate as u64 {
        if m % 2 == 0 {
            out.push((0, 36, 100, 2));
        }
        out.push((6, 36, 100, 2));
        out.push((12, 36, 100, 2));
    }

    // Caisse claire « marcha » sur le temps 4.
    if (h >> 24) % 100 < vars.snare_rate as u64 {
        out.push((12, 38, 100, 4));
    }

    // Rim / side stick sur 1 et 3 (clave batterie).
    out.push((0, 37, 100, 2));
    out.push((8, 37, 100, 2));
    if !ev.breath && (h >> 32) % 100 < 40 {
        out.push((2, 37, 88, 1));
    }

    // E-snare doux sur le « et » de 1 et de 3.
    out.push((4, 40, 62, 1));
    if !ev.breath {
        out.push((6, 40, 62, 1));
        out.push((14, 40, 67, 1));
    }

    // ── Timbales : fin de mesure (temps 4) sur les mesures 3/7 ou FILL ──
    let timb = (h >> 40) % 100 < vars.timbale_rate as u64;
    if timb && (m == 3 || m == 7 || ev.fill) {
        out.push((12, 65, 100, 4));
        out.push((14, 65, 90, 2));
    }

    // ── Ride-bell sur les repères de phrase ────────────────────────────
    if ev.phrase_start && (h >> 48) % 100 < vars.ride_bell_rate as u64 {
        out.push((0, 53, 100, 4));
    }

    // ── FILL : descente de toms + crash ────────────────────────────────
    if ev.fill {
        let variant = ((h >> 56) % 3) as u8;
        let (toms, crash): (&[u8], bool) = match variant {
            0 => (&[50, 48, 47, 45], true),
            1 => (&[47, 45, 43], true),
            _ => (&[50, 47, 43], false),
        };
        let start = 12u8.saturating_sub(toms.len() as u8);
        for (k, &p) in toms.iter().enumerate() {
            out.push((start + k as u8, p, 100, 1));
        }
        if crash {
            out.push((0, 49, 110, 4));
        }
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// Coups de PERCUSSIONS salsa (piste Percus, canal 1) — 16es.
/// Congas (tumbao), bongos, claves, campana, maracas.
pub fn salsa_percus(seed: u64, mes_abs: u32, vars: &SalsaVars) -> Vec<(u8, u8, u8, u8)> {
    let h = mes_hash(seed, mes_abs);
    let ev = ev(seed, mes_abs, vars);
    let mut out: Vec<(u8, u8, u8, u8)> = Vec::new();

    // ── Maracas : croches continues ────────────────────────────────────
    if vars.maracas_density > 0 && (h >> 8) % 100 < vars.maracas_density as u64 {
        for k in 0..8u8 {
            let vel = if k % 2 == 0 { 66 } else { 50 };
            out.push((k * 2, 70, vel, 1));
        }
    }

    // ── Clave (woodblock 75) ───────────────────────────────────────────
    if (h >> 16) % 100 < vars.clave_rate as u64 {
        for p in salsa_clave(mes_abs, vars) {
            out.push((p, 75, 100, 2));
        }
    }

    // ── Congas — tumbao ────────────────────────────────────────────────
    if (h >> 24) % 100 < vars.conga_rate as u64 {
        out.push((0, 64, 100, 2));   // low conga (temps 1)
        out.push((6, 63, 90, 2));    // open hi conga (2&)
        out.push((10, 63, 88, 2));   // open hi conga (3&)
        if !ev.breath {
            out.push((14, 62, 80, 1)); // mute hi conga
        }
    }

    // ── Bongos ─────────────────────────────────────────────────────────
    if (h >> 32) % 100 < vars.bongo_rate as u64 {
        out.push((2, 60, 85, 1));
        out.push((6, 61, 80, 1));
        out.push((10, 60, 85, 1));
        if !ev.breath {
            out.push((14, 61, 80, 1));
        }
    }

    // ── Campana (cowbell 56) ───────────────────────────────────────────
    if (h >> 40) % 100 < vars.cowbell_rate as u64 {
        out.push((0, 56, 95, 2));
        if !ev.breath && (h >> 48) % 2 == 0 {
            out.push((8, 56, 90, 2));
        }
    }

    out.sort_by_key(|&(p, _, _, _)| p);
    out
}

/// Positions (16es) et durées (16es) de la BASSE salsa pour une mesure.
///
/// ⚠️ RYTHME FIGÉ sur les 8 premières mesures de `Salsa.json` (Eric,
/// 18/10/2026) : aucune variation par seed. Cycle de 4 mesures :
///  - mesures 0/4 (pattern A) : 0 (1 t.), 1.5 (1/2 t.), 2.5 (1/2 t.),
///    3.5 (2 t., TENUE AU-DELÀ de la barre) ;
///  - mesures 1/5 (B) : 1.5 (1 t.), 3 (1.5 t.) ;
///  - mesures 2/6 (C) : 1.5 (1 t.), 3 (2 t.) ;
///  - mesures 3/7 (D) : 1.5 (1.5 t.), 3 (1 t.).
/// Les durées sont celles du relevé : elles peuvent franchir la barre et
/// s'arrêtent exactement sur la note suivante.
pub fn salsa_bass_positions(_seed: u64, mes_abs: u32, vars: &SalsaVars) -> Vec<(u8, u8)> {
    let m = mes_abs % 8;
    let mut out: Vec<(u8, u8)> = match m {
        0 | 4 => vec![(0, 4), (6, 2), (10, 2), (14, 8)],
        1 | 5 => vec![(6, 4), (12, 6)],
        2 | 6 => vec![(6, 4), (12, 8)],
        _ => vec![(6, 6), (12, 4)],
    };
    // Note sourde OPTIONNELLE (défaut 0) — seulement dans le motif A, avant
    // le temps 4 (elle ne déplace aucune note du relevé).
    if vars.bass_ghost_rate > 0 && m % 4 == 0
        && (mes_hash(vars.bass_ghost_rate as u64, mes_abs) % 100) < vars.bass_ghost_rate as u64
    {
        out.push((13, 1));
    }
    out.sort_by_key(|&(p, _)| p);
    out
}

/// Nature d'un pas de montuno : quelles notes de l'accord jouer.
/// Dérivé de l'analyse de la piste Lead de `Salsa.json` (8 mesures).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MontunoKind {
    /// Fondamentale DOUBLÉE À L'OCTAVE (R + R+12) — l'ancre du montuno.
    RootOctave,
    /// Tierce + quinte (la « réponse » supérieure).
    Upper,
    /// Septième à l'octave (7e + 7e+12), couleur de l'accord.
    SeventhOctave,
    /// Accord complet : R + tierce + quinte + R à l'octave.
    Full,
    /// Accord complet + 9e à l'octave (Dm9 de Salsa.json).
    Full9,
    /// Tierce seule.
    Third,
    /// Quinte seule.
    Fifth,
    /// Fondamentale + quinte.
    RootFifth,
    /// Tierce + quinte + 7e Majeure (couleur chromatique, Am(M7)).
    UpperM7,
    /// Septième seule (au grave).
    Seventh,
    /// Sensible doublée à l'octave (G#3/G#4 → Am).
    LeadingOctave,
    /// Fondamentale + tierce + fondamentale à l'octave (fin de A).
    RootThirdOctave,
}

/// Un pas de montuno : position et durée en 16es, nature harmonique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MontunoStep {
    pub pos: u8,
    pub dur: u8,
    pub kind: MontunoKind,
}

/// Motif de MONTUNO de piano (canal Lead) — positions et durées en 16es.
///
/// ⚠️ Ce n'est PAS un accord plaqué à chaque pas : le montuno de salsa
/// alterne des APPELS (fondamentale doublée à l'octave, 7e ou sensible à
/// l'octave) et des RÉPONSES (tierce+quinte), avec des accords complets
/// syncopés. Motif relevé sur les 8 premières mesures de `Salsa.json`.
///
/// `minor` = accord mineur (tierce mineure) ; `seventh` = l'accord porte
/// une septième (m7/M7) → couleur disponible. La densité retire des pas
/// secondaires (jamais l'ancre de temps 1).
pub fn salsa_montuno(
    seed: u64,
    mes_abs: u32,
    vars: &SalsaVars,
    minor: bool,
    seventh: bool,
) -> Vec<MontunoStep> {
    use MontunoKind::*;
    let m = mes_abs as usize;
    // Variantes (positions en 16es). A/B = cycle de 2 mesures (Am des
    // mesures 0-1) ; C = Dm (mesure 2) ; D = Em (mesure 3).
    const A: &[(u8, u8, MontunoKind)] = &[
        (0, 4, RootOctave),
        (4, 4, Upper),
        (6, 2, SeventhOctave),
        (10, 2, UpperM7),
        (14, 2, RootThirdOctave),
    ];
    const B: &[(u8, u8, MontunoKind)] = &[
        (2, 2, Seventh),
        (4, 2, Upper),
        (6, 2, LeadingOctave),
        (10, 4, Full),
    ];
    const C: &[(u8, u8, MontunoKind)] = &[
        (0, 4, RootOctave),
        (2, 2, Third),
        (4, 4, RootFifth),
        (6, 2, SeventhOctave),
        (10, 4, Full9),
    ];
    const D: &[(u8, u8, MontunoKind)] = &[
        (2, 4, RootOctave),
        (4, 2, Upper),
        (8, 2, Third),
        (10, 4, RootOctave),
        (12, 4, Upper),
    ];
    // Variante A' (mesure 4) : tierce puis quinte séparées.
    const A2: &[(u8, u8, MontunoKind)] = &[
        (0, 4, RootOctave),
        (2, 2, Third),
        (4, 2, Fifth),
        (6, 2, SeventhOctave),
        (10, 2, LeadingOctave),
        (14, 2, Full),
    ];
    const D2: &[(u8, u8, MontunoKind)] = &[
        (2, 4, RootOctave),
        (4, 2, Upper),
        (8, 2, Third),
        (10, 4, RootOctave),
        (12, 4, Upper),
    ];

    let variety = vars.montuno_variety.clamp(1, 3) as usize;
    // PLACEMENT DE RÉFÉRENCE — cycle de 8 mesures de Salsa.json :
    // m0=A, m1=B, m2=C, m3=D, m4=A2, m5=B, m6=C, m7=D2.
    // Eric (18/10/2026) : le style salsa n'a pas beaucoup d'appels-réponses
    // différents → les SYNCOPES restent FIDÈLES au fichier. Les variantes
    // ne changent QUE la couleur harmonique (9e, accord final), jamais les
    // positions.
    let mut base: Vec<(u8, u8, MontunoKind)> = match m % 8 {
        0 => A.to_vec(),
        1 => B.to_vec(),
        2 => C.to_vec(),
        3 => D.to_vec(),
        4 => A2.to_vec(),
        5 => B.to_vec(),
        6 => C.to_vec(),
        _ => D2.to_vec(),
    };
    // Couleur : 2 = 9e sur les accords complets ; 3 = + accord final enrichi.
    if variety >= 2 {
        for st in base.iter_mut() {
            if st.2 == Full {
                st.2 = Full9;
            }
        }
    }
    if variety >= 3 && m % 8 == 3 {
        if let Some(last) = base.last_mut() {
            if last.2 == Upper { last.2 = Full; }
        }
    }
    // Accords MAJEURS : la septième majeure remplace la mineure ; pas de
    // sensible (elle n'a de sens que comme approche d'un mineur).
    if !minor {
        for st in base.iter_mut() {
            match st.2 {
                SeventhOctave => st.2 = SeventhOctave, // couleur M7 gérée au rendu
                LeadingOctave => st.2 = Seventh,
                _ => {}
            }
        }
    }
    if !seventh {
        base.retain(|st| !matches!(st.2, SeventhOctave | Seventh | UpperM7 | Full9));
        if base.is_empty() {
            base.push((0, 4, RootOctave));
        }
    }
    // Densité : retire des pas SECONDAIRES (jamais l'ancre pos 0/2).
    if vars.montuno_density < 100 {
        let keep = vars.montuno_density as u64;
        base.retain(|&(p, _, kind)| {
            // Les ANCRES ne sont jamais retirées (fondamentale à l'octave,
            // accord complet) : le montuno garde son appel caractéristique.
            p <= 2
                || matches!(kind, RootOctave | Full | Full9)
                || (mes_hash(seed ^ p as u64, mes_abs) % 100) < keep
        });
    }
    base.into_iter()
        .map(|(pos, dur, kind)| MontunoStep { pos, dur, kind })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_complet_et_coherent() {
        let cat = fields_catalog();
        let attendus: Vec<&str> = vec![
            "fill_rate", "breath_rate", "clave_32", "clave_rate", "hh_variety",
            "snare_rate", "kick_rate", "timbale_rate", "ride_bell_rate",
            "conga_rate", "bongo_rate", "maracas_density", "cowbell_rate",
            "montuno_density", "montuno_variety", "bass_variety", "bass_ghost_rate",
        ];
        let mut keys: Vec<&str> = cat.iter().map(|f| f.key).collect();
        let mut att = attendus.clone();
        keys.sort_unstable();
        att.sort_unstable();
        assert_eq!(keys, att);
        for f in cat {
            assert!(GROUPS.contains(&f.group), "groupe inconnu : {}", f.group);
        }
    }

    #[test]
    fn clave_deux_mesures() {
        let vars = SalsaVars::default();
        assert_eq!(salsa_clave(0, &vars), vec![0, 6, 12]);
        assert_eq!(salsa_clave(1, &vars), vec![4, 8]);
        let vars32 = SalsaVars { clave_32: 1, ..SalsaVars::default() };
        assert_eq!(salsa_clave(0, &vars32), vec![0, 4, 8]);
        assert_eq!(salsa_clave(1, &vars32), vec![6, 12]);
    }

    #[test]
    fn batterie_salsa_socle() {
        let vars = SalsaVars::default();
        for seed in 0..10u64 {
            let hits = salsa_drums(seed, 0, &vars);
            assert!(hits.iter().any(|&(p, pp, _, _)| p == 0 && pp == 36), "kick temps 1");
            assert!(hits.iter().any(|&(p, pp, _, _)| p == 12 && pp == 38), "snare temps 4");
            assert!(hits.iter().any(|&(_, pp, _, _)| pp == 37), "rim présente");
            assert!(hits.iter().any(|&(_, pp, _, _)| pp == 42), "charley présent");
        }
    }

    #[test]
    fn percus_salsa_presente() {
        let vars = SalsaVars::default();
        let hits = salsa_percus(3, 0, &vars);
        assert!(hits.iter().any(|&(_, pp, _, _)| pp == 75), "clave");
        assert!(hits.iter().any(|&(_, pp, _, _)| pp == 64), "conga");
        assert!(hits.iter().any(|&(_, pp, _, _)| pp == 70), "maracas");
    }

    #[test]
    fn montuno_et_basse_deterministes() {
        let vars = SalsaVars::default();
        assert_eq!(salsa_montuno(7, 3, &vars, true, true), salsa_montuno(7, 3, &vars, true, true));
        assert_eq!(salsa_bass_positions(7, 3, &vars), salsa_bass_positions(7, 3, &vars));
        let m = salsa_montuno(7, 0, &vars, true, true);
        assert!(
            m.iter().any(|s| s.pos == 0 && s.kind == MontunoKind::RootOctave),
            "le montuno ANCRE la fondamentale doublée à l'octave"
        );
        assert!(
            m.iter().any(|s| s.kind == MontunoKind::Upper || s.kind == MontunoKind::Third),
            "la réponse (tierce/quinte) est présente"
        );
    }

    /// PLACEMENT DE RÉFÉRENCE — les syncopes du montuno sont EXACTEMENT
    /// celles des 8 premières mesures de `Salsa.json` (Am Am Dm Em ×2).
    /// Eric (18/10/2026) : rester fidèle au fichier ; les variantes ne
    /// déplacent jamais les appuis.
    #[test]
    fn montuno_placement_fidele_a_salsa_json() {
        let vars = SalsaVars::default();
        let attendu: [&[u8]; 8] = [
            &[0, 4, 6, 10, 14], // Am (A)
            &[2, 4, 6, 10],     // Am (B)
            &[0, 2, 4, 6, 10],  // Dm (C)
            &[2, 4, 8, 10, 12], // Em (D)
            &[0, 2, 4, 6, 10, 14], // Am (A2)
            &[2, 4, 6, 10],     // Am (B)
            &[0, 2, 4, 6, 10],  // Dm (C)
            &[2, 4, 8, 10, 12], // Em (D2)
        ];
        for m in 0..8u32 {
            let steps = salsa_montuno(4242, m, &vars, true, true);
            let pos: Vec<u8> = steps.iter().map(|s| s.pos).collect();
            assert_eq!(pos, attendu[m as usize], "placement du montuno, mesure {m}");
        }
        // La variété ne change PAS les positions (couleur seulement).
        let v3 = SalsaVars { montuno_variety: 3, ..SalsaVars::default() };
        for m in 0..8u32 {
            let a: Vec<u8> = salsa_montuno(4242, m, &vars, true, true).iter().map(|s| s.pos).collect();
            let b: Vec<u8> = salsa_montuno(4242, m, &v3, true, true).iter().map(|s| s.pos).collect();
            assert_eq!(a, b, "variété 3 : positions inchangées (mesure {m})");
        }
    }

    /// PLACEMENT DE LA BASSE — rythme FIGÉ sur les 8 premières mesures de
    /// Salsa.json (positions ET durées en 16es, tenues comprises).
    #[test]
    fn basse_placement_fidele_a_salsa_json() {
        let vars = SalsaVars::default();
        let attendu: [&[(u8, u8)]; 8] = [
            &[(0, 4), (6, 2), (10, 2), (14, 8)],
            &[(6, 4), (12, 6)],
            &[(6, 4), (12, 8)],
            &[(6, 6), (12, 4)],
            &[(0, 4), (6, 2), (10, 2), (14, 8)],
            &[(6, 4), (12, 6)],
            &[(6, 4), (12, 8)],
            &[(6, 6), (12, 4)],
        ];
        for m in 0..8u32 {
            assert_eq!(
                salsa_bass_positions(4242, m, &vars), attendu[m as usize].to_vec(),
                "placement de la basse, mesure {m}"
            );
        }
        // Le seed ne change RIEN au rythme (figé).
        for m in 0..8u32 {
            assert_eq!(
                salsa_bass_positions(1, m, &vars), salsa_bass_positions(999, m, &vars),
                "rythme de basse indépendant du seed (mesure {m})"
            );
        }
    }

    /// GROSSE CAISSE — rythme FIGÉ sur Salsa.json : mesures paires 0/6/12,
    /// mesures impaires 6/12 (16es), durée 1/2 temps.
    #[test]
    fn grosse_caisse_placement_fidele_a_salsa_json() {
        let vars = SalsaVars::default();
        for m in 0..8u32 {
            let kicks: Vec<(u8, u8)> = salsa_drums(4242, m, &vars)
                .into_iter()
                .filter(|&(_, p, _, _)| p == 36)
                .map(|(pos, _, _, dur)| (pos, dur))
                .collect();
            let attendu: Vec<(u8, u8)> = if m % 2 == 0 {
                vec![(0, 2), (6, 2), (12, 2)]
            } else {
                vec![(6, 2), (12, 2)]
            };
            assert_eq!(kicks, attendu, "grosse caisse, mesure {m}");
        }
    }

    #[test]
    fn les_taux_sont_respectes() {
        let vars = SalsaVars { maracas_density: 0, cowbell_rate: 0, conga_rate: 0, bongo_rate: 0, clave_rate: 0, ..SalsaVars::default() };
        let hits = salsa_percus(1, 0, &vars);
        assert!(hits.is_empty(), "toutes les percussions coupées → aucun coup");
    }
}
