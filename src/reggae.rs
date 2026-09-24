//! Paramètres de VARIABILITÉ stylistique du reggae (demande Eric 14/09/2026).
//!
//! Toutes les probabilités / amplitudes du générateur reggae étaient
//! hardcodées : impossible de rendre le style plus (ou moins) varié sans
//! toucher au code. `ReggaeVars` les regroupe en UN point, avec des valeurs
//! par défaut STRICTEMENT égales au comportement historique (aucune
//! régression) — il suffit ensuite de régler ces champs (côté serveur pour
//! l'instant) pour ÉLARGIR l'amplitude des variations.
//!
//! ⚠️ Les taux `fill_rate` / `breath_rate` pilotent le générateur-hôte
//! partagé (`host::host_events`) : ils s'appliquent donc aussi aux autres
//! styles qui l'utilisent (jazz, percus, piano). Les autres champs sont
//! spécifiques au reggae.

/// Paramètres de variabilité du reggae. `Default` = comportement historique.
/// Désérialisable : le frontend peut envoyer un objet partiel (les champs
/// absents reprennent les défauts historiques).
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ReggaeVars {
    // ── Générateur-hôte : structure de phrase ────────────────────────────
    /// % de FILL sur les mesures 3 et 6 (jamais sur les repères). Défaut 25.
    pub fill_rate: u32,
    /// % de « breath » (mesure allégée) sur les mesures 4-5. Défaut 50.
    pub breath_rate: u32,

    // ── Charley (hi-hat 42) ──────────────────────────────────────────────
    /// Nombre de variantes de charley actives (1..=5). Défaut 5 (toutes).
    /// 1 = toujours la même (vA), 5 = tirage complet vA..vE.
    pub hat_variety: u32,
    /// ORNEMENTS de charley en DOUBLES-CROCHES (16es) — reggae BINAIRE :
    /// probabilité (%) de semer 1-2 ghosts de charley sur les 16es (richesse
    /// du jeu, cf. grilles relevées). Défaut 35. (FILL → 3 garantis.)
    pub hh16_rate: u32,

    // ── Ornements de drums (probabilités %) ──────────────────────────────
    /// Hi-hat pédale (44) avec le drop. Défaut 40.
    pub pedal_drop_rate: u32,
    /// Hi-hat pédale (44) au temps 1. Défaut 15.
    pub pedal_t1_rate: u32,
    /// Hi-hat pédale (44) au temps 4. Défaut 12.
    pub pedal_t4_rate: u32,
    /// Hi-hat ouverte (46) en fin de phrase (mesure 7) — FRÉQUENCE %. Défaut 20.
    pub open_end_rate: u32,
    /// Hi-hat ouverte (46) au temps 1 — FRÉQUENCE %. Défaut 12.
    pub open_t1_rate: u32,
    /// Ghost snare (38) en 1re moitié de cycle (m < 4). Défaut 30.
    pub ghost_rate_a: u32,
    /// Ghost snare (38) en 2e moitié de cycle (m >= 4). Défaut 55.
    pub ghost_rate_b: u32,
    /// Kick ghost (36) en 2e moitié de cycle. Défaut 70.
    pub kick_ghost_rate: u32,
    /// Ride-bell (53) avec le drop — FRÉQUENCE %. Défaut 10.
    pub ride_bell_rate: u32,
    /// China (52) au temps 1 — FRÉQUENCE %. Défaut 8.
    pub china_rate: u32,
    /// Splash (55) au temps 4 (2e moitié) — FRÉQUENCE %. Défaut 8.
    pub splash_rate: u32,

    // ── Basse ────────────────────────────────────────────────────────────
    /// Facteur de variété de la basse (×100) : 0 = sobre (drop + temps 1
    /// seulement), 100 = historique (R.json), >100 = plus libre. Défaut 100.
    pub bass_variety: u32,
    /// NOTES SOURDES (ghost) de la basse : une mesure sur N reçoit une
    /// ghost (2 = une sur deux, HISTORIQUE ; 1 = toutes les mesures ;
    /// 0 = aucune). Défaut 2.
    pub bass_ghost_every: u32,
    /// Vélocité de la ghost (0..=127). Défaut 127 (historique : elle claque
    /// au niveau des notes de la ligne — le caractère « sourd » vient de la
    /// durée très courte et de la hauteur grave).
    pub bass_ghost_vel: u32,
    /// Durée de la ghost, en TEMPS (0.125 = triple-croche ≈ 36 ticks @288,
    /// HISTORIQUE).
    pub bass_ghost_dur: f64,

    // ── Variabilité des MOTIFS (fill / riff / breaks) ────────────────────
    /// Nombre de variantes de FILL actives (1..=5). Défaut 5 (toutes).
    pub fill_variety: u32,
    /// Nombre de variantes de RIFF actives (1..=8). Défaut 8 (toutes).
    pub riff_variety: u32,
    /// HUMANISATION du RIFF (0..=100) — demande Eric 18/09/2026 « ça manque
    /// d'humanisation » : micro-timing (la phrase est posée légèrement
    /// en arrière/en avant, chaque note dérive), dynamique (nuance de phrase
    /// + jitter de vélocité), articulation (durées variables), respiration
    /// (un pas non accentué peut être allégé) et ornements (appoggiature
    /// avant un pas accentué). 0 = grille exacte (banque brute). Défaut 70.
    pub riff_human: u32,
    /// Nombre de variantes de BREAK actives (1..=5). Défaut 5 (toutes).
    pub break_variety: u32,
    /// Nombre de variantes de BREAK CYMBAL actives (1..=4). Défaut 4.
    pub break2_variety: u32,
    /// Nombre de variantes de GIMIC actives (1..=4). Défaut 4 (toutes) :
    /// plusieurs figures de piano (rythme identique, voicings et OCTAVES
    /// variés), tirées par mesure. 1 = uniquement la figure de référence.
    pub gimic_variety: u32,
}

impl Default for ReggaeVars {
    fn default() -> Self {
        Self {
            fill_rate: 25,
            breath_rate: 50,
            hat_variety: 5,
            hh16_rate: 35,
            pedal_drop_rate: 40,
            pedal_t1_rate: 15,
            pedal_t4_rate: 12,
            open_end_rate: 20,
            open_t1_rate: 12,
            ghost_rate_a: 30,
            ghost_rate_b: 55,
            kick_ghost_rate: 70,
            ride_bell_rate: 10,
            china_rate: 8,
            splash_rate: 8,
            bass_variety: 100,
            bass_ghost_every: 2,
            bass_ghost_vel: 127,
            bass_ghost_dur: 0.125,
            fill_variety: 5,
            riff_variety: 8,
            riff_human: 70,
            break_variety: 5,
            break2_variety: 4,
            gimic_variety: 4,
        }
    }
}

/// Défaut HISTORIQUE (comportement d'avant l'exposition des variables).
pub const HISTORICAL: ReggaeVars = ReggaeVars {
    fill_rate: 25,
    breath_rate: 50,
    hat_variety: 5,
    hh16_rate: 35,
    pedal_drop_rate: 40,
    pedal_t1_rate: 15,
    pedal_t4_rate: 12,
    open_end_rate: 20,
    open_t1_rate: 12,
    ghost_rate_a: 30,
    ghost_rate_b: 55,
    kick_ghost_rate: 70,
    ride_bell_rate: 10,
    china_rate: 8,
    splash_rate: 8,
    bass_variety: 100,
    bass_ghost_every: 2,
    bass_ghost_vel: 127,
    bass_ghost_dur: 0.125,
    fill_variety: 5,
    riff_variety: 8,
    riff_human: 70,
    break_variety: 5,
    break2_variety: 4,
    gimic_variety: 4,
};

// ─────────────────────────────────────────────────────────────────────────
// MÉTADONNÉES D'UI — SOURCE UNIQUE (servies par GET /reggae-vars)
// ─────────────────────────────────────────────────────────────────────────

/// Les 25 clés de `ReggaeVars`, dans l'ordre d'affichage. Sert au test de
/// COMPLÉTUDE : toute clé ajoutée ici doit avoir sa métadonnée dans
/// `fields_catalog()`, et réciproquement (aucune métadonnée orpheline).
/// (Utilisé par les TESTS uniquement → `cfg(test)`.)
#[cfg(test)]
pub const KEYS: [&str; 25] = [
    "fill_rate", "breath_rate",
    "hat_variety", "hh16_rate",
    "pedal_drop_rate", "pedal_t1_rate", "pedal_t4_rate",
    "open_end_rate", "open_t1_rate",
    "ghost_rate_a", "ghost_rate_b", "kick_ghost_rate",
    "ride_bell_rate", "china_rate", "splash_rate",
    "bass_variety", "bass_ghost_every", "bass_ghost_vel", "bass_ghost_dur",
    "fill_variety", "riff_variety", "riff_human", "gimic_variety",
    "break_variety", "break2_variety",
];

/// Groupes d'affichage, dans l'ordre des onglets de l'UI.
pub const GROUPS: [&str; 5] = ["Structure", "Charley", "Ornements", "Motifs", "Basse"];

/// Métadonnée d'un paramètre (libellé, groupe, bornes, pas, unité, aide).
///
/// ⚠️ Le frontend ne recopie PLUS ce catalogue : il le reçoit par
/// `GET /reggae-vars` et génère ses curseurs à partir de là (même principe
/// que `render::annotations_catalog`). Ajouter un paramètre = 1 champ dans
/// `ReggaeVars` + 1 entrée dans `KEYS` + 1 métadonnée ici (le test de
/// complétude échoue si l'un des trois manque).
#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldInfo {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub min: f64,
    pub max: f64,
    /// Pas du curseur (1 pour les entiers, décimal pour la durée de la ghost).
    pub step: f64,
    /// Unité affichée (« % », « var. », « m. », « tps »…).
    pub unit: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<&'static str>,
}

/// Valeur d'un champ de `ReggaeVars` par sa clé (None si clé inconnue).
/// Sert au TEST de complétude (bornes cohérentes avec les défauts).
#[cfg(test)]
pub fn value_of(v: &ReggaeVars, key: &str) -> Option<f64> {
    Some(match key {
        "fill_rate" => v.fill_rate as f64,
        "breath_rate" => v.breath_rate as f64,
        "hat_variety" => v.hat_variety as f64,
        "hh16_rate" => v.hh16_rate as f64,
        "pedal_drop_rate" => v.pedal_drop_rate as f64,
        "pedal_t1_rate" => v.pedal_t1_rate as f64,
        "pedal_t4_rate" => v.pedal_t4_rate as f64,
        "open_end_rate" => v.open_end_rate as f64,
        "open_t1_rate" => v.open_t1_rate as f64,
        "ghost_rate_a" => v.ghost_rate_a as f64,
        "ghost_rate_b" => v.ghost_rate_b as f64,
        "kick_ghost_rate" => v.kick_ghost_rate as f64,
        "ride_bell_rate" => v.ride_bell_rate as f64,
        "china_rate" => v.china_rate as f64,
        "splash_rate" => v.splash_rate as f64,
        "bass_variety" => v.bass_variety as f64,
        "bass_ghost_every" => v.bass_ghost_every as f64,
        "bass_ghost_vel" => v.bass_ghost_vel as f64,
        "bass_ghost_dur" => v.bass_ghost_dur,
        "fill_variety" => v.fill_variety as f64,
        "riff_variety" => v.riff_variety as f64,
        "riff_human" => v.riff_human as f64,
        "gimic_variety" => v.gimic_variety as f64,
        "break_variety" => v.break_variety as f64,
        "break2_variety" => v.break2_variety as f64,
        _ => return None,
    })
}

/// Catalogue des métadonnées d'UI (ordre = KEYS).
pub fn fields_catalog() -> Vec<FieldInfo> {
    let f = |key, label, group, min, max, step, unit, hint| FieldInfo {
        key, label, group, min, max, step, unit, hint,
    };
    vec![
        f("fill_rate", "Fréquence des fills", "Structure", 0.0, 100.0, 1.0, "%", Some("Mesures 3 & 6 — la batterie remplit, le reste respire")),
        f("breath_rate", "Respirations", "Structure", 0.0, 100.0, 1.0, "%", Some("Mesures 4-5 allégées")),
        f("hat_variety", "Variantes de charley", "Charley", 1.0, 5.0, 1.0, "var.", None),
        f("hh16_rate", "Ornements doubles-croches", "Charley", 0.0, 100.0, 1.0, "%", Some("Ghosts de charley sur les 16es (richesse du jeu) — groove BINAIRE")),
        f("pedal_drop_rate", "Pédale sur le drop", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("pedal_t1_rate", "Pédale temps 1", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("pedal_t4_rate", "Pédale temps 4", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("open_end_rate", "Ouverte fin de phrase", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("open_t1_rate", "Ouverte temps 1", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("ghost_rate_a", "Ghost snare (1ʳᵉ moitié)", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("ghost_rate_b", "Ghost snare (2ᵉ moitié)", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("kick_ghost_rate", "Ghost grosse caisse", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("ride_bell_rate", "Ride-bell", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("china_rate", "China", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("splash_rate", "Splash", "Ornements", 0.0, 100.0, 1.0, "%", None),
        f("bass_variety", "Variété de la basse", "Basse", 0.0, 300.0, 1.0, "%", Some("100 = relevé R.json · 0 = sobre · >100 = plus libre")),
        f("bass_ghost_every", "Notes sourdes : 1 mesure sur", "Basse", 0.0, 8.0, 1.0, "m.", Some("Ghost de basse toutes les N mesures (2 = historique, 0 = aucune)")),
        f("bass_ghost_vel", "Vélocité de la ghost", "Basse", 0.0, 127.0, 1.0, "/127", Some("127 = la ghost claque au niveau des notes")),
        f("bass_ghost_dur", "Durée de la ghost", "Basse", 0.05, 0.5, 0.025, "tps", Some("0.125 = triple-croche (historique) — très courte = note sourde")),
        f("fill_variety", "Variantes de FILL", "Motifs", 1.0, 5.0, 1.0, "var.", Some("Nombre de motifs de fill actifs (1 = toujours le même)")),
        f("riff_variety", "Variantes de RIFF", "Motifs", 1.0, 8.0, 1.0, "var.", None),
        f("riff_human", "Humanisation du RIFF", "Motifs", 0.0, 100.0, 1.0, "%", Some("Micro-timing, dynamique, articulation, respiration et ornements du lead (0 = grille exacte)")),
        f("gimic_variety", "Figures de GIMIC", "Motifs", 1.0, 4.0, 1.0, "fig.", None),
        f("break_variety", "Variantes de BREAK", "Motifs", 1.0, 5.0, 1.0, "var.", None),
        f("break2_variety", "Variantes de BREAK2", "Motifs", 1.0, 4.0, 1.0, "var.", None),
    ]
}

/// Presets proposés au frontend : (clé, libellé, valeurs). Tous les taux sont
/// des FRÉQUENCES en % (plus grand = plus de coups).
pub const PRESETS: &[(&str, &str, ReggaeVars)] = &[
    ("sobre", "Sobre", ReggaeVars {
        fill_rate: 10, breath_rate: 25, hat_variety: 2, hh16_rate: 15,
        pedal_drop_rate: 20, pedal_t1_rate: 5, pedal_t4_rate: 4,
        open_end_rate: 8, open_t1_rate: 5,
        ghost_rate_a: 10, ghost_rate_b: 20, kick_ghost_rate: 30,
        ride_bell_rate: 4, china_rate: 2, splash_rate: 3, bass_variety: 50,
        bass_ghost_every: 3, bass_ghost_vel: 96, bass_ghost_dur: 0.125,
        fill_variety: 1, riff_variety: 1, riff_human: 25, break_variety: 1, break2_variety: 1,
        gimic_variety: 1,
    }),
    ("historique", "Historique", HISTORICAL),
    ("varie", "Varié", ReggaeVars {
        fill_rate: 45, breath_rate: 65, hat_variety: 5, hh16_rate: 55,
        pedal_drop_rate: 60, pedal_t1_rate: 30, pedal_t4_rate: 25,
        open_end_rate: 40, open_t1_rate: 30,
        ghost_rate_a: 50, ghost_rate_b: 80, kick_ghost_rate: 88,
        ride_bell_rate: 25, china_rate: 20, splash_rate: 25, bass_variety: 150,
        bass_ghost_every: 2, bass_ghost_vel: 127, bass_ghost_dur: 0.125,
        fill_variety: 4, riff_variety: 6, riff_human: 85, break_variety: 4, break2_variety: 3,
        gimic_variety: 3,
    }),
    ("max", "Max", ReggaeVars {
        fill_rate: 70, breath_rate: 85, hat_variety: 5, hh16_rate: 75,
        pedal_drop_rate: 85, pedal_t1_rate: 50, pedal_t4_rate: 45,
        open_end_rate: 70, open_t1_rate: 55,
        ghost_rate_a: 80, ghost_rate_b: 100, kick_ghost_rate: 100,
        ride_bell_rate: 50, china_rate: 45, splash_rate: 50, bass_variety: 220,
        bass_ghost_every: 1, bass_ghost_vel: 127, bass_ghost_dur: 0.0625,
        fill_variety: 5, riff_variety: 8, riff_human: 100, break_variety: 5, break2_variety: 4,
        gimic_variety: 4,
    }),
];

impl ReggaeVars {
    /// Contraint le tirage brute `v` (0..100) à `hat_variety` variantes
    /// actives parmi vA..vE (plages : 0-49 / 50-64 / 65-79 / 80-89 / 90-99).
    pub fn pick_hat_variant(&self, v: u64) -> u64 {
        match self.hat_variety.clamp(1, 5) {
            1 => 0,                                     // toujours vA
            2 => if v >= 50 { 55 } else { 0 },          // vA / vB
            3 => if v >= 80 { 70 } else { v },          // + vC (pas vD/vE)
            4 => if v >= 90 { 85 } else { v },          // + vD (pas vE)
            _ => v,                                     // 5 : tirage complet
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Les valeurs par défaut DOIVENT reproduire le comportement historique.
    #[test]
    fn defauts_historiques() {
        let v = ReggaeVars::default();
        assert_eq!(v.fill_rate, 25);
        assert_eq!(v.breath_rate, 50);
        assert_eq!(v.hat_variety, 5);
        // 5 variantes actives → tirage inchangé.
        for r in [0u64, 30, 55, 70, 85, 95] {
            assert_eq!(v.pick_hat_variant(r), r);
        }
    }

    /// Réduire `hat_variety` rabat les tirages sur les variantes gardées.
    #[test]
    fn variantes_limitees() {
        let one = ReggaeVars { hat_variety: 1, ..Default::default() };
        assert_eq!(one.pick_hat_variant(99), 0);
        let two = ReggaeVars { hat_variety: 2, ..Default::default() };
        assert_eq!(two.pick_hat_variant(10), 0);
        assert_eq!(two.pick_hat_variant(90), 55);
        let three = ReggaeVars { hat_variety: 3, ..Default::default() };
        assert_eq!(three.pick_hat_variant(90), 70); // vE → vC
        let four = ReggaeVars { hat_variety: 4, ..Default::default() };
        assert_eq!(four.pick_hat_variant(95), 85); // vE → vD
    }
}

#[cfg(test)]
mod metadonnees_tests {
    use super::*;

    /// GARDE-FOU (même principe que `annotations_catalog_couvre_tous_les_types`) :
    /// chaque champ de `ReggaeVars` a SA métadonnée d'UI, et réciproquement.
    #[test]
    fn chaque_champ_a_sa_metadonnee() {
        let fields = fields_catalog();
        assert_eq!(fields.len(), KEYS.len(), "KEYS et fields_catalog divergent");
        for k in KEYS {
            assert!(fields.iter().any(|f| f.key == k), "métadonnée MANQUANTE pour « {k} »");
            assert!(value_of(&ReggaeVars::default(), k).is_some(), "valeur introuvable pour « {k} »");
        }
        for f in &fields {
            assert!(KEYS.contains(&f.key), "métadonnée ORPHELINE : « {} »", f.key);
            assert!(!f.label.is_empty(), "libellé vide pour {}", f.key);
            assert!(GROUPS.contains(&f.group), "groupe inconnu « {} » ({})", f.group, f.key);
        }
    }

    /// Les bornes déclarées contiennent le DÉFAUT historique (sinon l'UI
    /// afficherait une valeur hors plage dès l'ouverture).
    #[test]
    fn bornes_coherentes_avec_les_defauts() {
        let d = ReggaeVars::default();
        for f in fields_catalog() {
            let v = value_of(&d, f.key).expect("clé déclarée");
            assert!(f.min <= f.max, "bornes inversées pour {}", f.key);
            assert!(f.step > 0.0, "pas nul pour {}", f.key);
            assert!(v >= f.min && v <= f.max,
                "défaut hors bornes : {} = {v} ∉ [{}..{}]", f.key, f.min, f.max);
            // Le défaut doit être atteignable depuis le pas (grille du curseur).
            let n = (v - f.min) / f.step;
            assert!((n - n.round()).abs() < 1e-9,
                "défaut non aligné sur le pas pour {} ({v}, pas {})", f.key, f.step);
        }
    }

    /// Les défauts servis au frontend = comportement historique.
    #[test]
    fn defauts_egaux_a_historique() {
        assert_eq!(ReggaeVars::default(), HISTORICAL);
    }
}
