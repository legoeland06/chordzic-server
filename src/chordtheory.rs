//! Parseur d'accords MINIMAL côté serveur — **dédié à l'APPRENTISSAGE**
//! (demande Eric 27/09/2026, option 1 validée).
//!
//! La table d'harmonie de RÉFÉRENCE vit côté frontend (`QUALITY_INTERVALS`) :
//! c'est elle qui fait foi pour l'affichage et la reconnaissance. Ici, on ne
//! duplique pas ce rôle — on fournit juste de quoi **associer chaque note d'un
//! fichier d'exemple à l'accord qui la porte**, afin d'apprendre des DEGRÉS
//! relatifs (transposables) plutôt que des hauteurs absolues.
//!
//! Contenu :
//!  - `note_to_midi` : « C », « F# », « Bb » → classe de hauteur (0-11) ;
//!  - `quality_intervals` : « m7 », « maj7 », « 7b9 »… → intervalles ;
//!  - `parse_chord_token` : « 2:Cm7 » → (durée en temps, répétition, notes) ;
//!  - `parse_grille` : texte de grille → accords placés en TEMPS
//!    (`{ start, dur, root, notes }`), balises `<…>` et commentaires `**`
//!    ignorés (même grammaire que le frontend).
//!
//! RÉSILIENCE : toute entrée illisible est ignorée (jamais de panic) — un
//! fichier d'exemple tordu ne doit pas faire échouer l'apprentissage.

/// Octave de RÉFÉRENCE des fondamentales d'accord : C3 = 48.
/// Les degrés appris sont mesurés depuis cette référence (`pitch − root_ref`),
/// ce qui garde le REGISTRE relatif des pistes (une basse reste sous la
/// fondamentale, un lead au-dessus).
pub const ROOT_REF_BASE: i32 = 48;

/// Classe de hauteur d'un nom de note (« C » = 0 … « B » = 11).
/// Altérations `#`/`b` (et doubles) gérées ; `None` si non reconnu.
pub fn note_to_midi(name: &str) -> Option<i32> {
    let mut chars = name.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut v: i32 = base;
    for c in chars {
        match c {
            '#' => v += 1,
            'b' | '♭' => v -= 1,
            _ => return None,
        }
    }
    Some(v.rem_euclid(12))
}

/// Intervalles (demi-tons depuis la fondamentale) d'une qualité d'accord.
/// Table MINIMALE mais couvrant les qualités des grilles réelles ; toute
/// qualité inconnue retombe sur l'accord MAJEUR (jamais d'erreur).
pub fn quality_intervals(q: &str) -> &'static [i32] {
    match q.trim() {
        "" | "M" | "maj" | "Maj" | "major" => &[0, 4, 7],
        "m" | "min" | "-" => &[0, 3, 7],
        "5" => &[0, 7],
        "6" => &[0, 4, 7, 9],
        "m6" | "min6" => &[0, 3, 7, 9],
        "69" | "6/9" => &[0, 4, 7, 9, 14],
        "m69" | "m6/9" => &[0, 3, 7, 9, 14],
        "7" | "dom7" | "X7" => &[0, 4, 7, 10],
        "m7" | "min7" | "-7" => &[0, 3, 7, 10],
        "M7" | "maj7" | "Maj7" | "Δ7" | "Δ" => &[0, 4, 7, 11],
        "mM7" | "mMaj7" | "minmaj7" => &[0, 3, 7, 11],
        "m7b5" | "ø" | "-7b5" | "m7b5/" => &[0, 3, 6, 10],
        "dim" | "o" => &[0, 3, 6],
        "dim7" | "o7" => &[0, 3, 6, 9],
        "aug" | "+" | "+5" | "7#5" | "7+5" => &[0, 4, 8, 10],
        "augM7" | "maj7#5" => &[0, 4, 8, 11],
        "sus4" | "sus" => &[0, 5, 7],
        "sus2" => &[0, 2, 7],
        "7sus4" | "7sus" => &[0, 5, 7, 10],
        "9sus4" | "9sus" => &[0, 5, 7, 10, 14],
        "add9" | "add2" => &[0, 4, 7, 14],
        "add4" => &[0, 4, 5, 7],
        "madd9" | "madd2" => &[0, 3, 7, 14],
        "madd11" | "m7add11" => &[0, 3, 7, 10, 17],
        "9" => &[0, 4, 7, 10, 14],
        "m9" | "min9" => &[0, 3, 7, 10, 14],
        "M9" | "maj9" => &[0, 4, 7, 11, 14],
        "11" => &[0, 4, 7, 10, 14, 17],
        "m11" => &[0, 3, 7, 10, 14, 17],
        "13" => &[0, 4, 7, 10, 14, 17, 21],
        "m13" => &[0, 3, 7, 10, 14, 17, 21],
        "M13" | "maj13" => &[0, 4, 7, 11, 14, 17, 21],
        "7b5" => &[0, 4, 6, 10],
        "7b9" => &[0, 4, 7, 10, 13],
        "7#9" => &[0, 4, 7, 10, 15],
        "7b13" => &[0, 4, 7, 10, 20],
        "7#11" | "7+11" => &[0, 4, 7, 10, 18],
        "9b5" => &[0, 4, 6, 10, 14],
        "9#11" => &[0, 4, 7, 10, 14, 18],
        "13b9" => &[0, 4, 7, 10, 13, 21],
        "6b5" => &[0, 4, 6, 9],
        "m7b6" => &[0, 3, 7, 8, 10],
        _ => &[0, 4, 7],
    }
}

/// Une PLAGE de SECTION d'un morceau d'exemple (`<Intro>…</Intro>`, `<Couplet>…`),
/// en TEMPS (noires) — les balises portent la DYNAMIQUE (une intro ne se joue
/// pas comme un refrain). Ajouté le 05/10/2026 (demande Eric : apprendre les
/// balises des morceaux, notamment les Intros).
#[derive(Debug, Clone, PartialEq)]
pub struct SectionSpan {
    /// Nom de la balise (sans `< >`), ex. « Intro », « Couplet », « Refrain ».
    pub name: String,
    /// Début de la section, en temps.
    pub start: f64,
    /// Fin de la section, en temps (exclusive).
    pub end: f64,
}

/// Un accord de grille placé dans le temps.
#[derive(Debug, Clone, PartialEq)]
pub struct GrilleChord {
    /// Position de départ, en TEMPS (noires).
    pub start: f64,
    /// Durée, en temps.
    pub dur: f64,
    /// Fondamentale RAMENÉE à l'octave de référence (48..=59).
    pub root: u8,
    /// Notes de l'accord (octave de référence : fondamentale + intervalles).
    pub notes: Vec<u8>,
}

/// Décompose un token « 2:Cm7x3 » → (durée en temps, nombre, notes MIDI).
/// `time` = préfixe numérique (défaut 4) ; tolère la basse alternative « /E ».
pub fn parse_chord_token(tok: &str) -> Option<(f64, u32, Vec<u8>)> {
    // durée : « 2: » en tête (sinon 4 temps)
    let (dur, rest) = match tok.split_once(':') {
        Some((a, b)) if a.chars().all(|c| c.is_ascii_digit()) && !a.is_empty() => {
            (a.parse::<f64>().ok().unwrap_or(4.0), b)
        }
        _ => (4.0, tok),
    };
    // répétition « xN » en queue
    let (body, repeat) = match rest.rsplit_once('x') {
        Some((b, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => {
            (b, n.parse::<u32>().unwrap_or(1).max(1))
        }
        _ => (rest, 1),
    };
    if body.is_empty() || body == "_" {
        return None; // silence
    }
    // basse alternative « Gmaj/B » → on garde l'accord, on ignore la basse
    let body = body.split('/').next().unwrap_or(body);
    let mut chars = body.chars();
    let mut name = String::new();
    if let Some(c) = chars.next() {
        name.push(c);
    }
    for c in chars.clone() {
        if c == '#' || c == 'b' || c == '♭' {
            name.push(c);
        } else {
            break;
        }
    }
    let quality: String = body.chars().skip(name.chars().count()).collect();
    let pc = note_to_midi(&name)?;
    let root = (ROOT_REF_BASE + pc).clamp(0, 127) as u8;
    let notes: Vec<u8> = quality_intervals(&quality)
        .iter()
        .map(|i| (root as i32 + i).clamp(0, 127) as u8)
        .collect();
    Some((dur, repeat, notes))
}

/// Extrait les balises d'une ligne, dans l'ordre : `(fermante, nom, auto-fermante)`.
/// `</Couplet>` → (true, "Couplet", false) · `<Couplet/>` → (false, "Couplet", true).
fn tags_of(line: &str) -> Vec<(bool, String, bool)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            match line[i + 1..].find('>') {
                Some(rel) => {
                    let inner = &line[i + 1..i + 1 + rel];
                    i = i + 1 + rel + 1;
                    let close = inner.starts_with('/');
                    let body = inner.trim_start_matches('/');
                    let selfc = body.ends_with('/');
                    let name = body.trim_end_matches('/').trim().to_string();
                    if !name.is_empty() {
                        out.push((close, name, selfc));
                    }
                }
                None => break,
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Parse une grille texte → accords placés en temps.
/// Balises `<…>`, commentaires `**` et lignes vides sont ignorés : seul le
/// placement harmonique compte pour l'apprentissage.
/// (Conservé pour les tests/usage direct ; le moteur d'apprentissage utilise
/// `parse_grille_sections`, qui rend AUSSI les plages de balises.)
#[allow(dead_code)]
pub fn parse_grille(input: &str) -> Vec<GrilleChord> {
    parse_grille_sections(input).0
}

/// Parse une grille texte → (accords placés en temps, PLAGES DE SECTIONS des
/// balises `<Intro>…</Intro>`). Les annotations (`<DRUMS ONLY>`, `<BREAK>`,
/// `<SHOT>`…) ne sont PAS des sections (vocabulaire du moteur) : elles
/// n'ouvrent donc aucune plage ici.
pub fn parse_grille_sections(input: &str) -> (Vec<GrilleChord>, Vec<SectionSpan>) {
    let mut out: Vec<GrilleChord> = Vec::new();
    let mut spans: Vec<SectionSpan> = Vec::new();
    let mut pos = 0.0f64;
    // Section OUVERTE courante : (nom, début en temps). Le frontend ne les
    // imbrique pas : une nouvelle balise de section clôt la précédente.
    let mut current: Option<(String, f64)> = None;
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("**") {
            continue;
        }
        // Ligne de STRUCTURE (balises) : on met à jour les sections, on ne
        // parse AUCUN accord (même grammaire que le frontend).
        if line.contains('<') {
            for (is_close, name, self_closing) in tags_of(line) {
                if self_closing {
                    continue; // citation de section : n'ouvre rien
                }
                // Annotation (`DRUMS ONLY`, `BREAK`, `SHOT`, `SOLO`…) : pas une section.
                if crate::render::annot_kind(&name) != crate::render::AnnotKind::None {
                    continue;
                }
                if is_close {
                    // Fermeture explicite : clôt la section ouverte (même
                    // convention que le frontend — les sections ne s'imbriquent
                    // pas, le nom de la fermeture n'est pas vérifié).
                    if let Some((n, s)) = current.take() {
                        spans.push(SectionSpan { name: n, start: s, end: pos });
                    }
                } else {
                    if let Some((n, s)) = current.take() {
                        spans.push(SectionSpan { name: n, start: s, end: pos });
                    }
                    current = Some((name, pos));
                }
            }
            continue;
        }
        for tok in line.split_whitespace() {
            // durée/répétition explicites pour AVANCER le curseur même si
            // l'accord lui-même n'est pas reconnu
            let (dur, repeat) = match tok.split_once(':') {
                Some((a, b)) if a.chars().all(|c| c.is_ascii_digit()) && !a.is_empty() => (
                    a.parse::<f64>().ok().unwrap_or(4.0),
                    b.rsplit_once('x')
                        .and_then(|(_, n)| n.parse::<u32>().ok())
                        .unwrap_or(1)
                        .max(1),
                ),
                _ => (
                    4.0,
                    tok.rsplit_once('x')
                        .and_then(|(_, n)| n.parse::<u32>().ok())
                        .unwrap_or(1)
                        .max(1),
                ),
            };
            if let Some((_, _, notes)) = parse_chord_token(tok) {
                match chord_pc(tok) {
                    Some(pc) => {
                        let root = (ROOT_REF_BASE + pc).clamp(0, 127) as u8;
                        // « xN » éclaté en N accords (même grammaire que le frontend)
                        for _ in 0..repeat {
                            out.push(GrilleChord {
                                start: pos,
                                dur,
                                root,
                                notes: notes.clone(),
                            });
                            pos += dur;
                        }
                    }
                    None => pos += dur * repeat as f64,
                }
            } else {
                pos += dur * repeat as f64;
            }
        }
    }
    // Section restée ouverte : elle court jusqu'à la fin.
    if let Some((n, s)) = current.take() {
        spans.push(SectionSpan { name: n, start: s, end: pos });
    }
    (out, spans)
}

/// Classe de hauteur de la fondamentale d'un token d'accord.
fn chord_pc(tok: &str) -> Option<i32> {
    let rest = tok.split_once(':').map(|(_, b)| b).unwrap_or(tok);
    let body = rest.rsplit_once('x').map(|(b, _)| b).unwrap_or(rest);
    let body = body.split('/').next().unwrap_or(body);
    let mut it = body.chars();
    let mut name = String::new();
    if let Some(c) = it.next() {
        name.push(c);
    }
    for c in body.chars().skip(1) {
        if c == '#' || c == 'b' || c == '♭' {
            name.push(c);
        } else {
            break;
        }
    }
    note_to_midi(&name)
}

/// Accord actif à une position (en temps) — le dernier dont le début précède
/// la position. `None` si la position est avant le premier accord.
/// (Conservé pour les tests/usage direct.)
#[allow(dead_code)]
pub fn chord_at<'a>(chords: &'a [GrilleChord], beat: f64) -> Option<&'a GrilleChord> {
    let mut found: Option<&GrilleChord> = None;
    for c in chords {
        if c.start <= beat + 1e-9 {
            found = Some(c);
        } else {
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_et_alterations() {
        assert_eq!(note_to_midi("C"), Some(0));
        assert_eq!(note_to_midi("F#"), Some(6));
        assert_eq!(note_to_midi("Bb"), Some(10));
        assert_eq!(note_to_midi("Cb"), Some(11));
        assert_eq!(note_to_midi("H"), None);
    }

    #[test]
    fn qualites_courantes() {
        assert_eq!(quality_intervals(""), &[0, 4, 7]);
        assert_eq!(quality_intervals("m7"), &[0, 3, 7, 10]);
        assert_eq!(quality_intervals("maj7"), &[0, 4, 7, 11]);
        assert_eq!(quality_intervals("m7b5"), &[0, 3, 6, 10]);
        assert_eq!(quality_intervals("dim7"), &[0, 3, 6, 9]);
        assert_eq!(quality_intervals("7b9"), &[0, 4, 7, 10, 13]);
        // inconnue → majeur (jamais d'erreur)
        assert_eq!(quality_intervals("zzz"), &[0, 4, 7]);
    }

    #[test]
    fn parse_token_durees_repetitions() {
        let (dur, rep, notes) = parse_chord_token("2:Cm7").unwrap();
        assert_eq!(dur, 2.0);
        assert_eq!(rep, 1);
        assert_eq!(notes, vec![48, 51, 55, 58]); // C3 Eb3 G3 Bb3
        let (dur, rep, _) = parse_chord_token("1:Fm7x8").unwrap();
        assert_eq!(dur, 1.0);
        assert_eq!(rep, 8);
        // basse alternative ignorée
        let (_, _, notes) = parse_chord_token("G4/B").unwrap();
        assert_eq!(notes, vec![55, 59, 62]);
        assert!(parse_chord_token("2:_").is_none());
    }

    #[test]
    fn parse_grille_place_les_accords_et_ignore_balises() {
        let input = "<Couplet>\n    2:Cm7 2:Fm7 4:Bb7\n** commentaire\n    1:EbM7x2\n";
        let g = parse_grille(input);
        assert_eq!(g.len(), 5, "2 + 1 + 2 accords");
        assert_eq!(g[0].start, 0.0);
        assert_eq!(g[0].dur, 2.0);
        assert_eq!(g[1].start, 2.0);
        assert_eq!(g[2].start, 4.0);
        assert_eq!(g[2].dur, 4.0);
        assert_eq!(g[3].start, 8.0); // EbM7 (x2)
        assert_eq!(g[3].dur, 1.0);
        assert_eq!(g[4].start, 9.0);
        // fondamentale ramenée dans l'octave de référence
        for c in &g {
            assert!((48..=59).contains(&c.root));
        }
    }

    #[test]
    fn accord_actif_a_une_position() {
        let g = parse_grille("4:C 4:F 4:G");
        assert_eq!(chord_at(&g, 0.0).unwrap().root, 48); // C3
        assert_eq!(chord_at(&g, 3.9).unwrap().root, 48);
        assert_eq!(chord_at(&g, 4.0).unwrap().root, 53); // F3
        assert_eq!(chord_at(&g, 9.0).unwrap().root, 55); // G3
        assert!(chord_at(&g, -1.0).is_none());
    }

    #[test]
    fn entree_tordue_ne_panique_pas() {
        for s in ["", "   ", "???", "<A>", "** x", "9:", ":", "x8", "C/"] {
            let _ = parse_grille(s);
        }
    }

    #[test]
    fn parse_grille_sections_plages_de_balises() {
        // Balises de SECTION vs ANNOTATIONS : seules les premières ouvrent
        // une plage (`SHOT` est une annotation du moteur → ignorée).
        let input = "<Intro>\n    4:C 4:F\n</Intro>\n<Couplet>\n    4:G 4:C\n</Couplet>\n<SHOT>\n    4:C\n</SHOT>";
        let (chords, spans) = parse_grille_sections(input);
        assert_eq!(chords.len(), 5, "2 + 2 + 1 accords");
        let names: Vec<&str> = spans.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Intro", "Couplet"], "SHOT n'est pas une section");
        assert_eq!((spans[0].start, spans[0].end), (0.0, 8.0));
        assert_eq!((spans[1].start, spans[1].end), (8.0, 16.0));
    }

    #[test]
    fn parse_grille_sections_annotations_et_autoclose() {
        // Annotation encadrante (`DRUMS ONLY`) et balise auto-fermée
        // (`<Couplet/>`) n'ouvrent AUCUNE section.
        let (_, sp) = parse_grille_sections("<DRUMS ONLY>\n4:C\n</DRUMS ONLY>\n<Couplet/>\n4:D");
        assert!(sp.is_empty(), "aucune section : {sp:?}");
        // Section jamais fermée : court jusqu'à la fin.
        let (_, sp2) = parse_grille_sections("<Intro>\n4:C 4:F 4:G");
        assert_eq!(sp2.len(), 1);
        assert_eq!(sp2[0].start, 0.0);
        assert_eq!(sp2[0].end, 12.0);
    }
}
