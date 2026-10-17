//! Paramètres de VARIABILITÉ du style JAZZ (demande Eric 18/10/2026).
//!
//! Même principe que `reggae::ReggaeVars` : tous les réglages du générateur
//! jazz (densité du comping, ornements de ride, fills, bombs, cymbales,
//! percussions) sont regroupés ici, avec des défauts STRICTEMENT égaux au
//! comportement historique (aucune régression). Le frontend reçoit ce
//! catalogue par `GET /jazz-vars` et construit son panneau « Variabilité
//! jazz » à partir de là (source unique).
//!
//! Les taux sont des FRÉQUENCES en % (plus grand = plus de coups).

#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct JazzVars {
    // ── Structure de phrase (générateur-hôte) ───────────────────────────
    /// % de FILL sur les mesures 3 et 6.
    pub fill_rate: u32,
    /// % de « breath » (mesure allégée) sur les mesures 4-5.
    pub breath_rate: u32,

    // ── Ride / charley ──────────────────────────────────────────────────
    /// Nombre de variantes d'ornements de ride (1..=5). 1 = socle seul.
    pub ride_variety: u32,
    /// % d'ornements de ride (triolet/croche en plus des 4 temps).
    pub ride_ornament_rate: u32,
    /// Hi-hat pédale sur 2 & 4 (0 = aucune, 100 = toujours).
    pub pedal_hh_rate: u32,
    /// % de variante « 4 coups » de la pédale de charley.
    pub pedal_variant_rate: u32,
    /// % de hi-hat ouverte (46) aux repères de phrase.
    pub open_hh_rate: u32,

    // ── Comping caisse claire ───────────────────────────────────────────
    /// Nombre MAX de coups de comping par mesure (0..=4).
    pub comping_density: u32,
    /// % d'accents (vélocité 76-92) parmi les coups de comping.
    pub comping_accent_rate: u32,

    // ── Fûts / cymbales ─────────────────────────────────────────────────
    /// % de kicks « bombs » aux mesures 2 et 6 du cycle.
    pub kick_bomb_rate: u32,
    /// % de crash aux repères (mesure 2, rare mesure 6).
    pub crash_rate: u32,
    /// % de toms d'ornement (mesures 1 et 3).
    pub tom_rate: u32,
    /// Nombre de variantes de FILL de toms (1..=5).
    pub fill_variety: u32,

    // ── Percussions ─────────────────────────────────────────────────────
    /// Densité du jeu de percussions (0..=100) — piste Percus jazz.
    pub percus_density: u32,
}

impl Default for JazzVars {
    fn default() -> Self {
        Self {
            fill_rate: 25,
            breath_rate: 50,
            ride_variety: 5,
            ride_ornament_rate: 100,
            pedal_hh_rate: 100,
            pedal_variant_rate: 20,
            open_hh_rate: 100,
            comping_density: 4,
            comping_accent_rate: 30,
            kick_bomb_rate: 100,
            crash_rate: 100,
            tom_rate: 100,
            fill_variety: 5,
            percus_density: 60,
        }
    }
}

/// Défaut historique (comportement d'avant l'exposition des variables).
pub const HISTORICAL: JazzVars = JazzVars {
    fill_rate: 25,
    breath_rate: 50,
    ride_variety: 5,
    ride_ornament_rate: 100,
    pedal_hh_rate: 100,
    pedal_variant_rate: 20,
    open_hh_rate: 100,
    comping_density: 4,
    comping_accent_rate: 30,
    kick_bomb_rate: 100,
    crash_rate: 100,
    tom_rate: 100,
    fill_variety: 5,
    percus_density: 60,
};

/// Groupes d'affichage, dans l'ordre des onglets de l'UI.
pub const GROUPS: [&str; 5] = ["Structure", "Ride", "Comping", "Fûts", "Percussions"];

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
        f("fill_rate", "Fréquence des fills", "Structure", 0.0, 100.0, 1.0, "%", Some("Mesures 3 & 6 — la batterie remplit, le piano respire")),
        f("breath_rate", "Respirations", "Structure", 0.0, 100.0, 1.0, "%", Some("Mesures 4-5 allégées")),
        f("ride_variety", "Variantes de ride", "Ride", 1.0, 5.0, 1.0, "var.", Some("Nombre d'ornements de ride actifs (1 = socle seul)")),
        f("ride_ornament_rate", "Ornements de ride", "Ride", 0.0, 100.0, 1.0, "%", Some("Triolet/croche ajoutés aux 4 temps")),
        f("pedal_hh_rate", "Pédale charley 2 & 4", "Ride", 0.0, 100.0, 1.0, "%", Some("100 = toujours (socle jazz)")),
        f("pedal_variant_rate", "Variante 4 coups", "Ride", 0.0, 100.0, 1.0, "%", None),
        f("open_hh_rate", "Charley ouverte", "Ride", 0.0, 100.0, 1.0, "%", Some("Aux repères de phrase")),
        f("comping_density", "Densité du comping", "Comping", 0.0, 4.0, 1.0, "coups", Some("Nombre MAX de coups de caisse claire par mesure")),
        f("comping_accent_rate", "Accents du comping", "Comping", 0.0, 100.0, 1.0, "%", Some("Part d'accents parmi les coups (sinon ghosts)")),
        f("kick_bomb_rate", "Kicks « bombs »", "Fûts", 0.0, 100.0, 1.0, "%", Some("Mesures 2 et 6 du cycle")),
        f("crash_rate", "Crash", "Fûts", 0.0, 100.0, 1.0, "%", Some("Attaque des phrases (mesure 2, rare mesure 6)")),
        f("tom_rate", "Toms d'ornement", "Fûts", 0.0, 100.0, 1.0, "%", None),
        f("fill_variety", "Variantes de FILL", "Fûts", 1.0, 5.0, 1.0, "var.", None),
        f("percus_density", "Densité des percussions", "Percussions", 0.0, 100.0, 1.0, "%", Some("Piste Percus (congas, bongos, shaker)")),
    ]
}

/// Presets proposés au frontend.
pub const PRESETS: &[(&str, &str, JazzVars)] = &[
    ("sobre", "Sobre", JazzVars {
        fill_rate: 8, breath_rate: 30, ride_variety: 2, ride_ornament_rate: 25,
        pedal_hh_rate: 100, pedal_variant_rate: 5, open_hh_rate: 30,
        comping_density: 1, comping_accent_rate: 10,
        kick_bomb_rate: 50, crash_rate: 50, tom_rate: 30, fill_variety: 1,
        percus_density: 20,
    }),
    ("historique", "Historique", HISTORICAL),
    ("varie", "Varié", JazzVars {
        fill_rate: 45, breath_rate: 65, ride_variety: 5, ride_ornament_rate: 100,
        pedal_hh_rate: 100, pedal_variant_rate: 40, open_hh_rate: 100,
        comping_density: 4, comping_accent_rate: 55,
        kick_bomb_rate: 100, crash_rate: 100, tom_rate: 100, fill_variety: 4,
        percus_density: 80,
    }),
    ("max", "Max", JazzVars {
        fill_rate: 70, breath_rate: 85, ride_variety: 5, ride_ornament_rate: 100,
        pedal_hh_rate: 100, pedal_variant_rate: 60, open_hh_rate: 100,
        comping_density: 4, comping_accent_rate: 80,
        kick_bomb_rate: 100, crash_rate: 100, tom_rate: 100, fill_variety: 5,
        percus_density: 100,
    }),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Le catalogue couvre EXACTEMENT les champs de la structure.
    #[test]
    fn catalogue_complet() {
        let cat = fields_catalog();
        let mut keys: Vec<&str> = cat.iter().map(|f| f.key).collect();
        keys.sort_unstable();
        let mut attendus = vec![
            "fill_rate", "breath_rate", "ride_variety", "ride_ornament_rate",
            "pedal_hh_rate", "pedal_variant_rate", "open_hh_rate",
            "comping_density", "comping_accent_rate", "kick_bomb_rate",
            "crash_rate", "tom_rate", "fill_variety", "percus_density",
        ];
        attendus.sort_unstable();
        assert_eq!(keys, attendus);
        for f in cat {
            assert!(f.min <= f.max, "bornes incohérentes : {}", f.key);
        }
    }

    #[test]
    fn groupes_couvrent_tous_les_champs() {
        for f in fields_catalog() {
            assert!(GROUPS.contains(&f.group), "groupe inconnu : {}", f.group);
        }
    }

    #[test]
    fn defauts_dans_les_bornes() {
        for f in fields_catalog() {
            let v = match f.key {
                "fill_rate" => HISTORICAL.fill_rate as f64,
                "breath_rate" => HISTORICAL.breath_rate as f64,
                "ride_variety" => HISTORICAL.ride_variety as f64,
                "ride_ornament_rate" => HISTORICAL.ride_ornament_rate as f64,
                "pedal_hh_rate" => HISTORICAL.pedal_hh_rate as f64,
                "pedal_variant_rate" => HISTORICAL.pedal_variant_rate as f64,
                "open_hh_rate" => HISTORICAL.open_hh_rate as f64,
                "comping_density" => HISTORICAL.comping_density as f64,
                "comping_accent_rate" => HISTORICAL.comping_accent_rate as f64,
                "kick_bomb_rate" => HISTORICAL.kick_bomb_rate as f64,
                "crash_rate" => HISTORICAL.crash_rate as f64,
                "tom_rate" => HISTORICAL.tom_rate as f64,
                "fill_variety" => HISTORICAL.fill_variety as f64,
                "percus_density" => HISTORICAL.percus_density as f64,
                _ => panic!("champ non couvert : {}", f.key),
            };
            assert!(v >= f.min && v <= f.max, "défaut hors bornes : {}", f.key);
        }
    }
}
