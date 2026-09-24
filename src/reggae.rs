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
