//! RIFF — banque de PHRASES du motif de LEAD (annotation `** RIFF` /
//! `<RIFF>…</RIFF>`).
//!
//! Demande Eric 18/09/2026 : « il faut enrichir les phrases de RIFF » — les
//! cinq axes retenus :
//!
//! 1. **Rythmes et longueurs variés** : phrases de 1, 2 ou 4 mesures, en
//!    croches, croches syncopées, doubles-croches (binaire) ou triolets
//!    (ternaire) ;
//! 2. **Banque ÉLARGIE et CATÉGORISÉE** (arpège, pédale, syncope,
//!    question-réponse, montée, allégée, doubles, triolets) — le tirage se
//!    fait PAR PHRASE (2 ou 4 mesures) et non plus par mesure ;
//! 3. **Geste musical** : accents (vélocité par pas), crescendo des montées,
//!    et octave de la phrase (comme le GIMIC) ;
//! 4. **Connexion à la structure** : FILL / respiration → phrase ALLÉGÉE ;
//!    fin de phrase, fin de plage ou veille de section → phrase de MONTÉE
//!    (le générateur-hôte décide, voir `host.rs`) ;
//! 5. **Réserve ALIGNÉE sur le voicing regroupé** (le RIFF joue désormais le
//!    même registre médian que la pompe) — côté `render::riff_pool`.
//!
//! ## Indices des pas
//! Chaque pas référence une position dans la RÉSERVE triée du grave à l'aigu
//! (`render::riff_pool`), qui contient le voicing de l'accord ET — tonalité
//! connue — les degrés de la gamme. En musique diatonique :
//! `0 = fondamentale · 1 = 2de · 2 = 3ce · 3 = 4te · 4 = 5te · 5 = 6te ·
//! 6 = 7e · 7 = fondamentale à l'octave · 8-14 = octave supérieure`.
//! Les phrases n'utilisent QUE des indices disponibles : un pas hors réserve
//! élimine la phrase du tirage (jamais de repli modulo surprenant).
//!
//! ## Groove
//! Les phrases `Both` sont écrites sur la grille des CROCHES et suivent le
//! groove du contexte (en ternaire la 2e croche devient le 3e triolet, voir
//! `expand`) ; les phrases `Ternaire` / `Binaire` ne sont tirées que dans le
//! groove correspondant.

use crate::render::mix64;

/// Catégorie d'une phrase — sert à la SÉLECTION (contexte) et à la doc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiffKind {
    /// Arpèges (montée, descente, brisé).
    Arpege,
    /// Pédale : répétition d'un même degré (fondamentale, quinte…).
    Pedale,
    /// Syncopes (contretemps, décalages).
    Syncope,
    /// Question-réponse : demi-phrase basse puis demi-phrase haute.
    Question,
    /// Montée de FIN de phrase / de section (crescendo vers l'accord suivant).
    Montee,
    /// Phrase allégée (FILL, respiration) — peu de notes, espacées.
    Simple,
    /// Doubles-croches (BINAIRE).
    Doubles,
    /// Triolets (TERNAIRE).
    Triolets,
}

impl RiffKind {
    /// Libellé lisible (documentation et tests — pas utilisé par le moteur).
    #[cfg(test)]
    pub fn label(&self) -> &'static str {
        match self {
            RiffKind::Arpege => "arpège",
            RiffKind::Pedale => "pédale",
            RiffKind::Syncope => "syncope",
            RiffKind::Question => "question-réponse",
            RiffKind::Montee => "montée",
            RiffKind::Simple => "allégée",
            RiffKind::Doubles => "doubles-croches",
            RiffKind::Triolets => "triolets",
        }
    }
}

/// Groove(s) dans le(s)quel(s) une phrase peut être jouée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiffGroove {
    /// Écrite sur la grille des croches → jouée dans LES DEUX grooves
    /// (la 2e croche est swinguée en ternaire).
    Both,
    /// Réservée au TERNAIRE (triolets).
    Ternaire,
    /// Réservée au BINAIRE (doubles-croches, syncopes 16es).
    Binaire,
}

/// Une PHRASE de RIFF.
#[derive(Debug, Clone, Copy)]
pub struct RiffPhrase {
    pub kind: RiffKind,
    pub groove: RiffGroove,
    /// Longueur en MESURES (1, 2 ou 4).
    pub bars: u8,
    /// Durée de base des notes (0.25 = staccato, 0.5 = tenu) — bornée à
    /// l'espace libre avant le pas suivant.
    pub dur: f64,
    /// Pas de la phrase : `(offset en TEMPS depuis le début de la phrase,
    /// index dans la réserve, accent de vélocité −20…+20)`.
    pub steps: &'static [(f64, usize, i8)],
}

const T: f64 = 1.0 / 3.0;

/// BANQUE de phrases. Ordre = ordre de préférence à variété réduite
/// (« Variantes de RIFF » = 1 → le 1er motif éligible).
pub const PHRASES: &[RiffPhrase] = &[
    // ── ARPÈGES (1 mesure, croches) ──────────────────────────────────────
    RiffPhrase { // montée 1-3-5-7 puis retour (référence)
        kind: RiffKind::Arpege, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 2, 0), (1.0, 4, 0), (1.5, 6, 2),
                 (2.0, 7, 4), (2.5, 6, 0), (3.0, 4, 0), (3.5, 2, -4)],
    },
    RiffPhrase { // descendante depuis la fondamentale à l'octave
        kind: RiffKind::Arpege, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 7, 6), (0.5, 6, 0), (1.0, 4, 0), (1.5, 2, 0),
                 (2.0, 0, 2), (2.5, 2, 0), (3.0, 4, 2), (3.5, 2, -4)],
    },
    RiffPhrase { // arpège lent (1 note par temps)
        kind: RiffKind::Arpege, groove: RiffGroove::Both, bars: 1, dur: 0.5,
        steps: &[(0.0, 0, 6), (1.0, 2, 0), (2.0, 4, 0), (3.0, 6, 4)],
    },
    RiffPhrase { // brisé : la quinte encadre la tierce
        kind: RiffKind::Arpege, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 4, 0), (1.0, 2, 0), (1.5, 4, 0),
                 (2.0, 6, 2), (2.5, 4, 0), (3.0, 2, 0), (3.5, 0, -4)],
    },
    // ── PÉDALES (1 mesure, croches) ──────────────────────────────────────
    RiffPhrase { // pédale sur la fondamentale, tierce en fin de mesure
        kind: RiffKind::Pedale, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 0, 0), (1.0, 0, 0), (1.5, 0, -4),
                 (2.0, 0, 0), (2.5, 0, 0), (3.0, 0, 0), (3.5, 2, 4)],
    },
    RiffPhrase { // pédale sur la quinte, remonte par la 7e
        kind: RiffKind::Pedale, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 4, 6), (0.5, 4, 0), (1.0, 4, 0), (1.5, 4, -2),
                 (2.0, 6, 2), (2.5, 6, 0), (3.0, 4, 0), (3.5, 2, -4)],
    },
    RiffPhrase { // pédale + octave (relance reggae/onedrop)
        kind: RiffKind::Pedale, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 0, 0), (1.0, 0, 0), (1.5, 7, 4),
                 (2.0, 0, 0), (2.5, 0, 0), (3.0, 4, 2), (3.5, 0, -2)],
    },
    RiffPhrase { // alternance fondamentale / quinte en croches
        kind: RiffKind::Pedale, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 4, 0), (1.0, 0, 0), (1.5, 4, 0),
                 (2.0, 0, 0), (2.5, 4, 0), (3.0, 0, 0), (3.5, 4, 2)],
    },
    // ── SYCOPES (1 mesure, BINAIRE — 16es) ───────────────────────────────
    RiffPhrase { // contretemps 16es
        kind: RiffKind::Syncope, groove: RiffGroove::Binaire, bars: 1, dur: 0.2,
        steps: &[(0.0, 0, 6), (0.75, 2, 0), (1.5, 4, 4), (2.25, 6, 0),
                 (3.0, 7, 4), (3.5, 6, 0)],
    },
    RiffPhrase { // syncopes croisées
        kind: RiffKind::Syncope, groove: RiffGroove::Binaire, bars: 1, dur: 0.2,
        steps: &[(0.0, 2, 4), (0.5, 0, 0), (1.25, 4, 4), (2.0, 2, 0),
                 (2.5, 0, 0), (3.25, 6, 4), (3.75, 4, 0)],
    },
    RiffPhrase { // décalée tardive
        kind: RiffKind::Syncope, groove: RiffGroove::Binaire, bars: 1, dur: 0.2,
        steps: &[(0.0, 0, 6), (1.75, 2, 0), (2.0, 4, 2), (3.25, 6, 0), (3.5, 4, 0)],
    },
    // ── DOUBLES-CROCHES (1 mesure, BINAIRE) ──────────────────────────────
    RiffPhrase {
        kind: RiffKind::Doubles, groove: RiffGroove::Binaire, bars: 1, dur: 0.2,
        steps: &[(0.0, 0, 6), (0.25, 1, 0), (0.5, 2, 0), (0.75, 1, 0),
                 (1.0, 2, 0), (1.25, 1, 0), (1.5, 0, 0), (1.75, 1, 0),
                 (2.0, 4, 4), (2.25, 5, 0), (2.5, 6, 0), (2.75, 5, 0),
                 (3.0, 4, 0), (3.25, 5, 0), (3.5, 6, 2), (3.75, 7, 2)],
    },
    RiffPhrase {
        kind: RiffKind::Doubles, groove: RiffGroove::Binaire, bars: 1, dur: 0.2,
        steps: &[(0.0, 0, 6), (0.25, 0, 0), (0.5, 4, 0), (0.75, 4, 0),
                 (1.0, 7, 2), (1.25, 7, 0), (1.5, 6, 0), (1.75, 4, 0),
                 (2.0, 0, 4), (2.25, 0, 0), (2.5, 4, 0), (2.75, 4, 0),
                 (3.0, 7, 2), (3.25, 6, 0), (3.5, 4, 0), (3.75, 2, 0)],
    },
    // ── TRIOLETS (1 mesure, TERNAIRE) ────────────────────────────────────
    RiffPhrase { // triolet arpégé puis croches
        kind: RiffKind::Triolets, groove: RiffGroove::Ternaire, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (T, 2, 0), (2.0 * T, 4, 0), (1.0, 6, 2),
                 (4.0 * T, 7, 2), (5.0 * T, 6, 0), (2.0, 4, 0), (2.5, 2, 0),
                 (3.0, 0, 0), (3.5, 2, 0)],
    },
    RiffPhrase { // shuffle (le contretemps sur le 3e triolet)
        kind: RiffKind::Triolets, groove: RiffGroove::Ternaire, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (2.0 * T, 2, 0), (1.0, 4, 0), (5.0 * T, 6, 2),
                 (2.0, 7, 4), (8.0 * T, 6, 0), (3.0, 4, 0), (11.0 * T, 2, 0)],
    },
    RiffPhrase { // roulé de triolets qui monte
        kind: RiffKind::Triolets, groove: RiffGroove::Ternaire, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (2.0 * T, 1, 0), (4.0 * T, 2, 0), (2.0, 4, 2),
                 (8.0 * T, 5, 0), (10.0 * T, 6, 0), (3.5, 7, 4)],
    },
    // ── QUESTION-RÉPONSE (2 mesures, croches) ────────────────────────────
    RiffPhrase { // 1re mesure basse, 2e mesure haute
        kind: RiffKind::Question, groove: RiffGroove::Both, bars: 2, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 2, 0), (1.0, 4, 0), (1.5, 2, -2),
                 (2.0, 0, 0), (2.5, 1, 0), (3.0, 2, 2), (3.5, 1, -2),
                 (4.0, 4, 6), (4.5, 5, 0), (5.0, 6, 0), (5.5, 5, -2),
                 (6.0, 4, 0), (6.5, 6, 2), (7.0, 7, 6), (7.5, 6, 0)],
    },
    RiffPhrase { // question-réponse épurée
        kind: RiffKind::Question, groove: RiffGroove::Both, bars: 2, dur: 0.5,
        steps: &[(0.0, 0, 6), (1.0, 2, 0), (2.0, 4, 0), (3.0, 0, 0),
                 (4.0, 4, 6), (5.0, 6, 0), (6.0, 7, 4), (7.0, 4, 0)],
    },
    // ── MONTÉES (fin de phrase / de section) ─────────────────────────────
    RiffPhrase { // gamme montante sur 2 mesures (crescendo)
        kind: RiffKind::Montee, groove: RiffGroove::Both, bars: 2, dur: 0.25,
        steps: &[(0.0, 0, 0), (0.5, 1, 1), (1.0, 2, 2), (1.5, 3, 3),
                 (2.0, 4, 4), (2.5, 5, 5), (3.0, 6, 6), (3.5, 7, 7),
                 (4.0, 8, 8), (4.5, 9, 9), (5.0, 10, 10), (5.5, 11, 11),
                 (6.0, 12, 12), (6.5, 13, 13), (7.0, 14, 14), (7.5, 14, 8)],
    },
    RiffPhrase { // montée arpégée (2 mesures, termine à l'octave)
        kind: RiffKind::Montee, groove: RiffGroove::Both, bars: 2, dur: 0.25,
        steps: &[(0.0, 0, 6), (1.0, 2, 0), (2.0, 4, 0), (3.0, 6, 2),
                 (4.0, 4, 4), (4.5, 6, 4), (5.0, 7, 6), (5.5, 9, 7),
                 (6.0, 11, 8), (6.5, 12, 9), (7.0, 14, 10), (7.5, 14, 6)],
    },
    RiffPhrase { // montée d'une mesure
        kind: RiffKind::Montee, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 4), (0.5, 2, 4), (1.0, 4, 4), (1.5, 6, 5),
                 (2.0, 7, 6), (2.5, 9, 7), (3.0, 11, 8), (3.5, 12, 9)],
    },
    // ── ALLÉGÉES (FILL / respiration — peu de notes) ─────────────────────
    RiffPhrase {
        kind: RiffKind::Simple, groove: RiffGroove::Both, bars: 1, dur: 0.5,
        steps: &[(0.0, 0, 6), (2.0, 4, 2)],
    },
    RiffPhrase {
        kind: RiffKind::Simple, groove: RiffGroove::Both, bars: 1, dur: 0.5,
        steps: &[(0.0, 0, 6), (1.5, 2, 0), (3.0, 4, 2)],
    },
    RiffPhrase {
        kind: RiffKind::Simple, groove: RiffGroove::Both, bars: 1, dur: 0.5,
        steps: &[(0.0, 0, 6), (1.0, 0, 0), (2.0, 2, 0), (3.0, 0, 0)],
    },
    // ── REPLIS (réserve pauvre : accord seul, aucune tonalité) ───────────
    RiffPhrase { // pédale minimale (indices 0-2)
        kind: RiffKind::Pedale, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (1.0, 0, 0), (2.0, 2, 0), (3.0, 0, 0)],
    },
    RiffPhrase { // référence sur les 3 premiers degrés de la réserve
        kind: RiffKind::Arpege, groove: RiffGroove::Both, bars: 1, dur: 0.25,
        steps: &[(0.0, 0, 6), (0.5, 1, 0), (1.0, 2, 0), (1.5, 1, -2),
                 (2.0, 0, 0), (2.5, 1, 0), (3.0, 2, 2), (3.5, 1, -4)],
    },
];

/// Contexte de SÉLECTION d'une phrase (pur, testable).
#[derive(Debug, Clone, Copy)]
pub struct RiffCtx {
    /// Groove du morceau (true = binaire).
    pub binaire: bool,
    /// Mesures disponibles pour la phrase (1, 2 ou 4).
    pub bars: u8,
    /// Taille de la réserve de notes (`render::riff_pool`).
    pub pool_len: usize,
    /// Note la plus grave / la plus aiguë de la réserve (registre du voicing
    /// regroupé) — borne l'octave de la phrase.
    pub pool_lo: u8,
    pub pool_hi: u8,
    /// FILL / respiration → phrase ALLÉGÉE (le pianiste respire, le lead aussi).
    pub simple: bool,
    /// Fin de phrase / fin de plage / veille de section → MONTÉE.
    pub final_bar: bool,
    /// Nombre de motifs actifs (1..=8) — 1 = toujours le 1er motif éligible.
    pub variety: u32,
    /// Seed stable + index de PHRASE (le tirage change d'une phrase à l'autre,
    /// pas d'une mesure à l'autre).
    pub seed: u64,
    pub phrase_idx: u32,
}

/// Regard d'une phrase SUR `pool_len` et `bars` (les pas hors réserve
/// éliminent la phrase : jamais de repli modulo surprenant).
fn compatible(p: &RiffPhrase, ctx: &RiffCtx) -> bool {
    let groove_ok = match p.groove {
        RiffGroove::Both => true,
        RiffGroove::Ternaire => !ctx.binaire,
        RiffGroove::Binaire => ctx.binaire,
    };
    groove_ok
        && p.bars <= ctx.bars
        && p.steps.iter().all(|&(_, i, _)| i < ctx.pool_len)
}

/// TIRAGE d'une phrase + de son OCTAVE (geste musical, comme le GIMIC).
///
/// Préférence de CATÉGORIE selon le contexte (axes 3 et 4) :
/// FILL / respiration → `Simple` ; fin de phrase, fin de plage ou veille de
/// section → `Montee` ; sinon toutes les catégories.
///
/// L'octave est tirée parmi 0 / +1 / −1 (registre borné) : la phrase reste
/// dans un registre jouable, mais voyage d'une phrase à l'autre.
pub fn pick(ctx: &RiffCtx) -> (&'static RiffPhrase, i8) {
    let pref: Option<RiffKind> = if ctx.simple {
        Some(RiffKind::Simple)
    } else if ctx.final_bar {
        Some(RiffKind::Montee)
    } else {
        None
    };
    let mut cands: Vec<&'static RiffPhrase> = PHRASES
        .iter()
        .filter(|p| compatible(p, ctx))
        .collect();
    // Les phrases ALLÉGÉES ne sortent qu'en FILL/respiration ; les MONTÉES
    // ne sont pas tirées « au hasard » (elles ont leur contexte).
    if pref.is_none() {
        cands.retain(|p| p.kind != RiffKind::Simple && p.kind != RiffKind::Montee);
    }
    if let Some(k) = pref {
        let mut kept: Vec<&'static RiffPhrase> = cands.iter().copied().filter(|p| p.kind == k).collect();
        if kept.is_empty() {
            // Phrase préférée indisponible (réserve pauvre, groove) → on
            // retombe sur les phrases SÛRES, jamais sur rien.
            kept = PHRASES.iter().filter(|p| compatible(p, ctx) && p.kind == RiffKind::Pedale).collect();
        }
        if !kept.is_empty() {
            cands = kept;
        }
    }
    if cands.is_empty() {
        // Dernier repli : TOUTE la banque (les indices sont bornés dans
        // `expand`) — jamais de tirage vide, jamais de panique.
        cands = PHRASES.iter().collect();
    }
    let n = (cands.len() as u32).min(ctx.variety.max(1)) as usize;
    let h = mix64(ctx.seed ^ ((ctx.phrase_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    let phrase = cands[(h % n as u64) as usize];
    // Octave : 60 % registre naturel, 25 % +1, 15 % −1 — jamais hors registre
    // jouable (la phrase reste entre ~G2 et ~G6).
    let up_ok = ctx.pool_hi as i32 + 12 <= 91;
    let down_ok = ctx.pool_lo as i32 - 12 >= 31;
    let oct = match (h >> 40) % 100 {
        0..=59 => 0,
        60..=84 if up_ok => 1,
        _ if down_ok => -1,
        _ => 0,
    };
    (phrase, oct)
}

/// ÉTAPES absolues d'une phrase : `(offset en temps depuis le DÉBUT de la
/// phrase, pitch, vélocité, durée)`.
///
/// - **Groove** : en ternaire, les croches de contretemps (x,5) passent sur le
///   3e triolet (x + 2/3) — même convention que la pompe lead et les ghost
///   notes ; les phrases `Ternaire` (1/3, 2/3) et `Binaire` (16es) sont prises
///   telles quelles.
/// - **Octave** : décalage de ±12 demi-tons (`oct`), borné pour rester dans un
///   registre jouable.
/// - **Durées** : bornées à l'espace libre avant le pas suivant.
/// - **Vélocités** : `velocity + accent` (borné 1..=127).
/// - **HUMANISATION** (`human` 0..=100, demande Eric 18/09/2026 « ça manque
///   d'humanisation ») : un musicien ne plaque jamais deux fois la même chose
///   pile sur la grille à la même intensité. Pilotée par `seed` (STABLE : la
///   lecture Live rejoue exactement le même rendu) :
///   ① **micro-timing** — la phrase est posée un peu avant/après le temps
///   (feel) et chaque note dérive légèrement (±25 ms à 120 BPM) ;
///   ② **dynamique** — nuance de phrase (crescendo / decrescendo / vague) +
///   jitter de vélocité par note ;
///   ③ **articulation** — durées variables (staccato ↔ tenuto ±30 %) ;
///   ④ **respiration** — un pas NON accentué peut être allégé (le lead
///   respire au lieu de remplir chaque croche) ;
///   ⑤ **ornement** — appoggiature courte avant un pas accentué (flam).
#[allow(clippy::too_many_arguments)]
pub fn expand(
    phrase: &RiffPhrase,
    pool: &[u8],
    oct: i8,
    velocity: u8,
    binaire: bool,
    span_beats: f64,
    human: u32,
    seed: u64,
) -> Vec<(f64, u8, u8, f64)> {
    if pool.is_empty() {
        return Vec::new();
    }
    // Positions (groove) d'abord : elles servent aux écarts entre les pas.
    let pos: Vec<f64> = phrase.steps.iter()
        .map(|&(o, _, _)| groove_pos(o, binaire))
        .collect();
    let h = (human.min(100) as f64) / 100.0;
    // ── Humanisation de PHRASE (stable : la même phrase → le même jeu) ──
    let hs = mix64(seed ^ 0xA5A5_5A5A_1234_5678);
    let u01 = |n: u64| (n % 10_000) as f64 / 10_000.0;
    // Feel : la phrase est posée légèrement en arrière (laid-back) ou en
    // avant — ±5 % de temps au maximum (≈ 25 ms à 120 BPM).
    let feel = (u01(hs) - 0.5) * 2.0 * 0.05 * h;
    // Nuance de phrase : 0 plateau, 1 crescendo, 2 decrescendo, 3 vague.
    let shape = (hs >> 20) % 4;
    let n_max = phrase.steps.len().saturating_sub(1).max(1) as f64;
    let pitch_of = |i: usize| -> u8 {
        let i = i.min(pool.len() - 1);
        (pool[i] as i32 + 12 * oct as i32).clamp(24, 108) as u8
    };
    let mut out: Vec<(f64, u8, u8, f64)> = Vec::new();
    for (k, &(_, idx, acc)) in phrase.steps.iter().enumerate() {
        let p = pos[k];
        // Pas hors de la plage disponible (signature courte, accord plus
        // court que la phrase) : ignoré — la phrase est TRONQUÉE, jamais
        // débordante.
        if p >= span_beats - 1e-9 {
            continue;
        }
        // Espace libre avant le pas suivant (dans la phrase) ou la fin.
        let next = pos[k + 1..]
            .iter()
            .copied()
            .find(|&o| o > p + 1e-9)
            .unwrap_or(span_beats)
            .min(span_beats);
        // Jitter STABLE par note (propre à la phrase).
        let hk = mix64(hs ^ (k as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let jt = (u01(hk) - 0.5) * 2.0 * 0.05 * h;
        let jv = (u01(hk >> 16) - 0.5) * 2.0 * 14.0 * h;
        let jd = 1.0 + (u01(hk >> 32) - 0.5) * 2.0 * 0.30 * h;
        // ④ RESPIRATION : un pas NON accentué peut être allégé (jamais le
        // premier, qui porte l'attaque de la phrase).
        if k > 0 && acc <= 0 && u01(hk >> 48) < 0.15 * h {
            continue;
        }
        let start = (p + feel + jt).clamp(0.0, (span_beats - 0.03).max(0.0));
        // ② Dynamique : nuance de phrase + jitter, sur l'accent du pas.
        let t = k as f64 / n_max;
        let dv = match shape {
            1 => 10.0 * (t - 0.5) * h,                       // crescendo
            2 => -10.0 * (t - 0.5) * h,                      // decrescendo
            3 => 8.0 * (1.0 - (2.0 * t - 1.0).abs()) * h,    // vague
            _ => 0.0,
        };
        let vel = (velocity as f64 + acc as f64 + jv + dv).round().clamp(1.0, 127.0) as u8;
        // ⑤ ORNEMENT : appoggiature courte (degré inférieur) avant un pas
        // accentué — le geste du lead. Place libre exigée.
        if acc >= 4 && k > 0 && start - 0.1 >= 0.0 && u01(hk >> 8) < 0.10 * h {
            let g = pitch_of(idx.saturating_sub(1));
            out.push((start - 0.1, g, vel.saturating_sub(18).max(1), 0.08));
        }
        // ③ Articulation : durée variable, bornée à l'espace libre.
        let gap = (next - start).max(0.03125);
        let dur = (phrase.dur * jd).clamp(0.03125, gap);
        out.push((start, pitch_of(idx), vel, dur));
    }
    // Le jitter peut rapprocher deux notes : on borne chaque durée à l'attaque
    // SUIVANTE (aucun chevauchement — le legato reste borné à l'espace réel).
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for i in 0..out.len().saturating_sub(1) {
        let gap = (out[i + 1].0 - out[i].0).max(0.03125);
        if out[i].3 > gap {
            out[i].3 = gap;
        }
    }
    out
}

/// Applique le GROOVE à une position en temps : en ternaire, la croche de
/// contretemps (x,5) devient le 3e triolet (x + 2/3).
pub fn groove_pos(pos: f64, binaire: bool) -> f64 {
    if binaire {
        return pos;
    }
    let b = pos.floor();
    let f = pos - b;
    if (f - 0.5).abs() < 1e-9 {
        b + 2.0 / 3.0
    } else {
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> RiffCtx {
        RiffCtx { binaire: false, bars: 1, pool_len: 15, pool_lo: 55, pool_hi: 79, simple: false,
                  final_bar: false, variety: 8, seed: 42, phrase_idx: 0 }
    }

    /// La banque est cohérente : pas triés, accents bornés, longueurs utiles.
    #[test]
    fn banque_coherente() {
        assert!(PHRASES.len() >= 24, "banque élargie : {} phrases", PHRASES.len());
        for (k, p) in PHRASES.iter().enumerate() {
            assert!(matches!(p.bars, 1 | 2 | 4), "phrase {k} : longueur {} mesure(s)", p.bars);
            assert!(!p.steps.is_empty(), "phrase {k} vide");
            let lim = p.bars as f64 * 4.0;
            let mut prev = -1.0;
            for &(off, _, acc) in p.steps {
                assert!(off >= 0.0 && off < lim, "phrase {k} : pas hors mesures ({off})");
                assert!(off > prev, "phrase {k} : pas triés ({off} après {prev})");
                assert!(acc.abs() <= 20, "phrase {k} : accent {acc} hors bornes");
                prev = off;
            }
            assert!(matches!(p.groove, RiffGroove::Both | RiffGroove::Ternaire | RiffGroove::Binaire));
        }
        // Toutes les catégories sont représentées.
        for k in [RiffKind::Arpege, RiffKind::Pedale, RiffKind::Syncope, RiffKind::Question,
                  RiffKind::Montee, RiffKind::Simple, RiffKind::Doubles, RiffKind::Triolets] {
            assert!(PHRASES.iter().any(|p| p.kind == k), "catégorie absente : {}", k.label());
        }
        // Les phrases à positions HORS grille des croches (16es, triolets)
        // sont réservées à leur groove : interdites en « Both ».
        for p in PHRASES {
            let hors_croche = p.steps.iter().any(|&(o, _, _)| ((o * 2.0).fract()).abs() > 1e-9);
            if hors_croche {
                assert_ne!(p.groove, RiffGroove::Both,
                    "phrase hors grille des croches annoncée Both : {:?}", p.kind);
            }
        }
    }

    /// Le groove filtre la banque : aucune phrase Binaire en ternaire (et
    /// inversement), et le tirage est stable pour une phrase donnée.
    #[test]
    fn tirage_respecte_le_groove_et_stable() {
        let mut binaire = ctx();
        binaire.binaire = true;
        let mut ternaire = ctx();
        ternaire.binaire = false;
        for i in 0..40 {
            let (pb, _) = pick(&RiffCtx { phrase_idx: i, ..binaire });
            assert_ne!(pb.groove, RiffGroove::Ternaire, "phrase ternaire tirée en binaire");
            let (pt, _) = pick(&RiffCtx { phrase_idx: i, ..ternaire });
            assert_ne!(pt.groove, RiffGroove::Binaire, "phrase binaire tirée en ternaire");
            // Déterminisme : même contexte → même phrase.
            assert_eq!(pick(&RiffCtx { phrase_idx: i, ..binaire }).0.steps, pb.steps);
        }
    }

    /// Variété : 1 = toujours le 1er motif éligible ; les tirages varient
    /// d'une PHRASE à l'autre (et non d'une mesure à l'autre).
    #[test]
    fn variete_et_tirage_par_phrase() {
        let mut c = ctx();
        c.variety = 1;
        let first = pick(&c).0;
        for i in 0..20 {
            assert_eq!(pick(&RiffCtx { phrase_idx: i, ..c }).0.kind, first.kind);
        }
        let mut c8 = ctx();
        c8.variety = 8;
        let seen: std::collections::HashSet<usize> =
            (0..24).map(|i| pick(&RiffCtx { phrase_idx: i, ..c8 }).0.steps.len()).collect();
        assert!(seen.len() >= 2, "plusieurs longueurs de phrase attendues : {seen:?}");
    }

    /// Longueur disponible : une phrase de 2 mesures n'est pas tirée quand une
    /// seule mesure est offerte, et les pas hors réserve éliminent la phrase.
    #[test]
    fn selection_bornee_par_longueur_et_reserve() {
        let mut c = ctx();
        c.bars = 1;
        for i in 0..30 {
            assert_eq!(pick(&RiffCtx { phrase_idx: i, ..c }).0.bars, 1, "phrase trop longue");
        }
        // Réserve pauvre (accord seul) : plus aucune phrase à indice > 2.
        let mut pauvre = ctx();
        pauvre.pool_len = 3;
        for i in 0..30 {
            let p = pick(&RiffCtx { phrase_idx: i, ..pauvre }).0;
            assert!(p.steps.iter().all(|&(_, idx, _)| idx < 3), "indice hors réserve : {:?}", p.kind);
        }
        // Réserve minuscule (1 note) : jamais de panique.
        let mut nul = ctx();
        nul.pool_len = 1;
        nul.pool_lo = 60;
        nul.pool_hi = 60;
        let (p, oct) = pick(&nul);
        let steps = expand(p, &[60], oct, 90, false, 4.0, 0, 1);
        assert!(!steps.is_empty());
        let attendu = (60i32 + 12 * oct as i32).clamp(24, 108) as u8;
        assert!(steps.iter().all(|&(_, pitch, _, _)| pitch == attendu));
    }

    /// Contexte : FILL/respiration → phrase allégée ; fin de phrase → montée.
    #[test]
    fn contexte_fill_et_fin_de_phrase() {
        let mut c = ctx();
        c.simple = true;
        for i in 0..20 {
            assert_eq!(pick(&RiffCtx { phrase_idx: i, ..c }).0.kind, RiffKind::Simple);
        }
        let mut f = ctx();
        f.final_bar = true;
        for i in 0..20 {
            assert_eq!(pick(&RiffCtx { phrase_idx: i, ..f }).0.kind, RiffKind::Montee);
        }
    }

    /// Groove appliqué aux étapes : croches swinguées en ternaire, accents
    /// reportés, durées bornées à l'espace libre.
    #[test]
    fn expand_groove_accents_durees() {
        let pool: Vec<u8> = vec![60, 62, 64, 65, 67, 69, 71, 72, 74, 76, 77, 79, 81, 83, 84];
        let p = &PHRASES[0]; // montée 1-3-5-7 (croches)
        let b = expand(p, &pool, 0, 100, true, 4.0, 0, 1);
        let t = expand(p, &pool, 0, 100, false, 4.0, 0, 1);
        assert_eq!(b.len(), p.steps.len());
        assert_eq!(t.len(), p.steps.len());
        // Positions : croches droites en binaire, 3e triolet en ternaire.
        for ((pb, _, _, _), (pt, _, _, _)) in b.iter().zip(&t) {
            let frac = pb - pb.floor();
            assert!(frac.abs() < 1e-9 || (frac - 0.5).abs() < 1e-9, "binaire : {pb}");
            let frac_t = pt - pt.floor();
            assert!(frac_t.abs() < 1e-9 || (frac_t - 2.0 / 3.0).abs() < 1e-9, "ternaire : {pt}");
        }
        // Accent du 1er pas (+6) appliqué à la vélocité.
        assert_eq!(b[0].2, 106);
        // Durées jamais négatives ni débordantes.
        for w in b.windows(2) {
            assert!(w[0].3 <= (w[1].0 - w[0].0) + 1e-9, "durée qui déborde : {:?}", w);
        }
    }

    /// Octave : ±12 demi-tons, registre borné (jamais hors MIDI jouable).
    #[test]
    fn expand_octave_bornee() {
        let pool: Vec<u8> = vec![55, 57, 59, 60, 62, 64, 65, 67, 69, 71, 72, 74, 76, 77, 79];
        for oct in [-1i8, 0, 1] {
            let steps = expand(&PHRASES[0], &pool, oct, 100, false, 4.0, 0, 1);
            assert!(steps.iter().all(|&(_, p, _, _)| (31..=108).contains(&p)));
        }
        // Phrase TRONQUÉE quand la plage est plus courte (ex. 3/4 = 3 temps).
        let court = expand(&PHRASES[0], &pool, 0, 100, true, 3.0, 0, 1);
        assert!(court.iter().all(|&(pos, _, _, _)| pos < 3.0));
        assert!(court.len() < PHRASES[0].steps.len(), "phrase tronquée attendue");
    }

    /// HUMANISATION (demande Eric 18/09/2026) : à 0 le riff est EXACTEMENT
    /// sur la grille (banque brute) ; à 100 il est joué au micro-timing, avec
    /// dynamique, articulation, respiration et ornements — mais toujours
    /// STABLE (même seed → même jeu) et dans les bornes.
    #[test]
    fn humanisation_varie_stable_et_bornee() {
        let pool: Vec<u8> = (0..16u8).map(|i| 60 + i * 2).collect();
        let p = &PHRASES[0]; // montée 1-3-5-7 puis retour
        // ── human = 0 : grille et accents de la banque, à l'identique.
        let sec = expand(p, &pool, 0, 100, true, 4.0, 0, 42);
        assert_eq!(sec.len(), p.steps.len(), "human=0 : aucun pas allégé");
        for (got, want) in sec.iter().zip(p.steps) {
            assert!((got.0 - want.0).abs() < 1e-9, "human=0 : grille exacte ({got:?})");
            assert_eq!(got.2, (100i16 + want.2 as i16) as u8, "human=0 : vélocité de la banque");
        }
        // ── human = 100 : instabilité MAIS déterminisme.
        let hum = expand(p, &pool, 0, 100, true, 4.0, 100, 42);
        let hum2 = expand(p, &pool, 0, 100, true, 4.0, 100, 42);
        assert_eq!(hum, hum2, "l'humanisation est STABLE (live = navig)");
        let hors_grille = hum.iter()
            .filter(|(x, ..)| ((x * 2.0) - (x * 2.0).round()).abs() > 1e-9)
            .count();
        assert!(hors_grille >= 2, "micro-timing attendu hors grille : {hum:?}");
        let vels: std::collections::HashSet<u8> = hum.iter().map(|(_, _, v, _)| *v).collect();
        assert!(vels.len() >= 4, "dynamique variée attendue : {vels:?}");
        let durs: std::collections::HashSet<i64> =
            hum.iter().map(|(_, _, _, d)| (d * 1000.0).round() as i64).collect();
        assert!(durs.len() >= 2, "articulation variée attendue");
        // Bornes : dans la plage, durées positives et SANS chevauchement.
        for w in hum.windows(2) {
            assert!(w[0].0 >= 0.0 && w[1].0 < 4.0 + 1e-9, "positions dans la plage");
            assert!(w[0].3 > 0.0, "durée positive");
            assert!(w[0].0 + w[0].3 <= w[1].0 + 1e-9, "pas de chevauchement : {w:?}");
            assert!((1..=127).contains(&w[0].2), "vélocité MIDI valide");
        }
        // ── RESPIRATION et ORNEMENTS apparaissent au fil des phrases.
        let mut allegés = 0;
        let mut ornements = 0;
        for s in 0..24u64 {
            let notes = expand(p, &pool, 0, 100, true, 4.0, 100, s);
            if notes.len() < p.steps.len() {
                allegés += 1;
            }
            // Ornement = appoggiature très courte (durée ≪ pas normal).
            ornements += notes.iter().filter(|(_, _, _, d)| *d <= 0.12).count();
        }
        assert!(allegés >= 2, "la respiration doit alléger certaines phrases");
        assert!(ornements >= 2, "des ornements doivent apparaître : {ornements}");
    }

    /// L'humanisation reste DISCRÈTE : positions dans la plage de la phrase,
    /// durées plausibles, vélocités MIDI valides — sur une grande variété de
    /// phrases, de plages et de seeds.
    #[test]
    fn humanisation_discrete_et_bornee() {
        let pool: Vec<u8> = (0..16u8).map(|i| 60 + i * 2).collect();
        for seed in 0..32u64 {
            for &(phrase, span) in &[(PHRASES[0], 4.0), (PHRASES[10], 4.0), (PHRASES[19], 8.0)] {
                let notes = expand(&phrase, &pool, 0, 100, true, span, 100, seed);
                for (pos, _, vel, dur) in &notes {
                    assert!(*pos >= 0.0 && *pos < span, "position hors plage : {pos}");
                    assert!(*dur > 0.0 && *dur <= 1.0 + 1e-9, "durée plausible : {dur}");
                    assert!((1..=127).contains(vel), "vélocité valide : {vel}");
                }
            }
        }
    }
}
