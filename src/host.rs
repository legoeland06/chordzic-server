//! Générateur-HÔTE : orchestration des générations par ÉVÉNEMENTS partagés.
//!
//! Avant, chaque instrument (walking bass, ghost notes, comping piano,
//! drums) tirait ses choix INDÉPENDAMMENT sur le même seed global : les
//! rendus variaient ensemble mais les instruments ne JOUAIENT pas
//! ensemble. Le générateur-hôte introduit des événements musicaux par
//! mesure, déterministes via (seed, mesure absolue), auxquels les
//! générateurs d'instruments réagissent :
//!
//! - `phrase_start` : repère fort de début de phrase (mesure 0 du cycle de
//!   8) — la drums marque le coup (crash/accent), le piano plaque au
//!   temps 1 de façon garantie.
//! - `phrase_end` : dernière mesure de la phrase (mesure 7) — préparation :
//!   la drums ouvre la charley / pose un accent, la basse peut amorcer son
//!   approche vers l'accord suivant.
//! - `fill` : mesure de FILL (mesures 3 ou 6, ~25 % tirées par seed) — la
//!   drums fait son fill de toms/snare, le piano RESPIRE (pas de plaqué),
//!   la basse simplifie. Jamais deux fills consécutifs ni sur les repères
//!   de phrase.
//! - `breath` : mesure allégée (mesures 4 ou 5, ~50 %) — charley/ride
//!   allégés, comping drums réduit, piano plaqué au temps 1 (pas de
//!   pickup ni de 3e triolet). Jamais en même temps qu'un fill.
//!
//! Les événements sont une fonction PURE de (seed, mesure absolue) → les
//! chemins render (WAV / PianoRoll) et live (MIDI) produisent exactement
//! les mêmes événements pour une même lecture, sans aucun état partagé.

/// Événements d'orchestration pour une mesure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostEvents {
    /// Début de phrase (m % 8 == 0) : repère fort.
    pub phrase_start: bool,
    /// Fin de phrase (m % 8 == 7) : préparation de l'enchaînement.
    pub phrase_end: bool,
    /// Mesure de FILL : la drums joue son fill, les autres respirent.
    pub fill: bool,
    /// Mesure « breath » : tout le monde allège le jeu.
    pub breath: bool,
}

impl HostEvents {
    /// Aucun événement actif (mesure « neutre ») — les instruments jouent
    /// leur tirage de base.
    #[cfg(test)]
    pub fn is_neutral(self) -> bool {
        !self.phrase_start && !self.phrase_end && !self.fill && !self.breath
    }
}

/// Hash déterministe par (seed, mesure) pour les tirages du host.
/// (Constante distincte de mes_hash/patterns.rs : les événements ne doivent
/// pas être corrélés aux coups individuels des instruments.)
fn host_hash(seed: u64, mes_abs: u32) -> u64 {
    crate::render::mix64(
        seed.wrapping_add((mes_abs as u64).wrapping_mul(0x85EB_CA6B_2C4B_6A2F)),
    )
}

/// Événements d'orchestration de la mesure absolue `mes_abs` — déterministes
/// via `seed`. Cycle de phrase = 8 mesures (comme les patterns drums).
/// Variabilité par DÉFAUT (voir `host_events_v`).
#[allow(dead_code)]
pub fn host_events(seed: u64, mes_abs: u32) -> HostEvents {
    host_events_v(seed, mes_abs, &crate::reggae::ReggaeVars::default())
}

/// Événements d'orchestration avec paramètres de VARIABILITÉ explicites
/// (`ReggaeVars`) : les taux de fill / breath sont réglables.
pub fn host_events_v(seed: u64, mes_abs: u32, vars: &crate::reggae::ReggaeVars) -> HostEvents {
    host_events_rates(seed, mes_abs, vars.fill_rate, vars.breath_rate)
}

/// Événements d'orchestration avec des taux de FILL / BREATH explicites —
/// partagé par les styles reggae, jazz et salsa (chacun a son propre
/// catalogue de variabilité).
pub fn host_events_rates(seed: u64, mes_abs: u32, fill_rate: u32, breath_rate: u32) -> HostEvents {
    let m = mes_abs % 8;
    let r = host_hash(seed, mes_abs) % 100;
    HostEvents {
        phrase_start: m == 0,
        phrase_end: m == 7,
        // Fills sur les mesures 3 et 6 (jamais les repères de phrase).
        fill: (m == 3 || m == 6) && r < fill_rate as u64,
        // Respiration en milieu de phrase (mesures 4-5).
        breath: (m == 4 || m == 5) && r < breath_rate as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reperes_de_phrase_fixes() {
        // Début de phrase à m%8==0, fin à m%8==7 — invariants.
        for seed in 0..50u64 {
            for m in 0..64u32 {
                let ev = host_events(seed, m);
                assert_eq!(ev.phrase_start, m % 8 == 0, "phrase_start (seed {seed}, mes {m})");
                assert_eq!(ev.phrase_end, m % 8 == 7, "phrase_end (seed {seed}, mes {m})");
            }
        }
    }

    #[test]
    fn fill_et_breath_sur_les_bonnes_mesures_sans_conflit() {
        for seed in 0..200u64 {
            for m in 0..64u32 {
                let ev = host_events(seed, m);
                if ev.fill {
                    assert!(m % 8 == 3 || m % 8 == 6, "fill hors mesures 3/6 (seed {seed}, mes {m})");
                }
                if ev.breath {
                    assert!(m % 8 == 4 || m % 8 == 5, "breath hors mesures 4/5 (seed {seed}, mes {m})");
                }
                assert!(!(ev.fill && ev.breath), "fill+breath simultanés (seed {seed}, mes {m})");
                // Jamais de fill sur les repères de phrase (m 0 ou 7).
                assert!(!(ev.fill && (m % 8 == 0 || m % 8 == 7)));
            }
        }
    }

    #[test]
    fn deterministe_et_variable() {
        // Déterministe : même seed → mêmes événements.
        for m in 0..64u32 {
            assert_eq!(host_events(7, m), host_events(7, m));
        }
        // Variable : sur 30 seeds, au moins deux répartitions de fills
        // différentes (les fills ne sont pas gravés dans le marbre).
        let mut configs = std::collections::HashSet::new();
        for seed in 0..30u64 {
            let mut v = Vec::new();
            for m in 0..16u32 {
                v.push(host_events(seed, m).fill);
            }
            configs.insert(v);
        }
        assert!(configs.len() >= 2, "les fills doivent varier avec le seed");
    }

    #[test]
    fn neutral_par_defaut() {
        let ev = HostEvents::default();
        assert!(ev.is_neutral());
        assert!(!HostEvents { phrase_start: true, ..Default::default() }.is_neutral());
    }

    #[test]
    fn neutral_utilise_par_les_generateurs() {
        // Les générateurs drums consultent le host : au moins une mesure
        // « neutre » existe dans un cycle (les instruments y jouent leur
        // tirage de base).
        let mut neutre = 0;
        for m in 0..8u32 {
            if host_events(42, m).is_neutral() {
                neutre += 1;
            }
        }
        assert!(neutre >= 1, "au moins une mesure neutre par cycle");
    }
}
