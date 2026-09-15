/// Module midi_export — EXPORT MIDI de l'arrangement (demande Eric 15/09/2026).
///
/// Le SMF qui sert à rendre le WAV est un **format 0** (une seule piste, tous
/// les canaux mêlés) : parfait pour FluidSynth, **inutilisable** pour
/// récupérer l'arrangement dans un séquenceur/DAW (les pistes sont écrasées).
///
/// Ici : un **SMF format 1** — une piste MTrk PAR PISTE DU PROJET (nommée
/// d'après son label), tempo et signature dans une piste « conducteur », plus
/// l'export d'**une seule piste** (format 0) pour les boutons « par piste ».
///
/// ⚠️ En format 1, chaque MTrk est indépendant : deux pistes du projet
/// peuvent donc partager le canal 9 (Drums + Percus, redirigés vers le kit)
/// sans être fusionnées — c'est le PROJET qui découpe, pas le canal.
use crate::render::{CustomNote, TrackCfg, TICKS};

const CH_DRUMS: u8 = 9;

/// Une piste de l'export : nom affiché, canal SOURCE du projet (identifiant
/// stable de la piste), canal MIDI de SORTIE, programme, volume et notes.
pub struct ExportTrack {
    /// Libellé de la piste du projet (« Lead », « Drums », « Percus »…).
    pub name: String,
    /// Canal de la piste dans le projet (0, 1, 2, 3, 4, 9…) — sert à
    /// sélectionner la piste pour l'export unitaire.
    pub src_channel: u8,
    /// Canal MIDI écrit dans le fichier (percussion ≠ 9 → 9, comme le rendu).
    pub channel: u8,
    pub program: u16,
    pub volume: u8,
    pub notes: Vec<CustomNote>,
}

/// Regroupe les notes par PISTE DU PROJET (ordre de `cfg_tracks`).
///
/// - les pistes MUETTES sont ignorées sauf `include_muted` (le mute ne
///   concerne alors que la lecture) ;
/// - une piste sans note ne produit pas de MTrk ;
/// - les notes dont le canal n'est rattaché à AUCUNE piste configurée
///   (édition PianoRoll sur un canal libre) forment des pistes « Canal N ».
pub fn build_export_tracks(
    notes: &[CustomNote],
    cfg_tracks: &[TrackCfg],
    include_muted: bool,
    labels: &std::collections::HashMap<u8, String>,
) -> Vec<ExportTrack> {
    let out_channel = |t: &TrackCfg| if t.drums && t.channel != CH_DRUMS { CH_DRUMS } else { t.channel };
    let name_of = |ch: u8| -> String {
        labels
            .get(&ch)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| if ch == CH_DRUMS { "Drums".to_string() } else { format!("Piste {ch}") })
    };
    let mut out: Vec<ExportTrack> = Vec::new();
    let mut claimed: Vec<u8> = Vec::new();

    for t in cfg_tracks {
        claimed.push(t.channel);
        if t.mute && !include_muted {
            continue;
        }
        let mine: Vec<CustomNote> = notes.iter().filter(|n| n.channel == t.channel).cloned().collect();
        if mine.is_empty() {
            continue;
        }
        out.push(ExportTrack {
            name: name_of(t.channel),
            src_channel: t.channel,
            channel: out_channel(t),
            program: t.program,
            volume: t.volume,
            notes: mine,
        });
    }

    // Canaux orphelins (aucune piste configurée) — regroupés par canal.
    let mut orphans: std::collections::BTreeMap<u8, Vec<CustomNote>> = Default::default();
    for n in notes {
        if !claimed.contains(&n.channel) {
            orphans.entry(n.channel).or_default().push(n.clone());
        }
    }
    for (ch, ns) in orphans {
        out.push(ExportTrack {
            name: format!("Canal {ch}"),
            src_channel: ch,
            channel: ch,
            program: 0,
            volume: 100,
            notes: ns,
        });
    }
    out
}

/// Événement MIDI à tick absolu.
struct Ev {
    tick: u32,
    bytes: Vec<u8>,
}

fn push_meta(evs: &mut Vec<Ev>, tick: u32, kind: u8, data: &[u8]) {
    let mut b = vec![0xFF, kind, data.len() as u8];
    b.extend_from_slice(data);
    evs.push(Ev { tick, bytes: b });
}

/// « 4/4 » → (4, 2) : numérateur + log2(dénominateur). Défaut 4/4.
fn parse_sig(sig: &str) -> (u8, u8) {
    let mut it = sig.split('/');
    let num = it.next().and_then(|s| s.trim().parse::<u8>().ok()).unwrap_or(4).max(1);
    let den = it.next().and_then(|s| s.trim().parse::<u8>().ok()).unwrap_or(4).max(1);
    // log2 du dénominateur (arrondi vers le bas, borné 0..7)
    let mut dd = 0u8;
    let mut d = den;
    while d > 1 && dd < 7 {
        d /= 2;
        dd += 1;
    }
    (num, dd)
}

fn tempo_event(tempo: u32) -> Vec<u8> {
    let us = (60_000_000u64 / tempo.max(1) as u64) as u32;
    vec![0xFF, 0x51, 0x03, ((us >> 16) & 0xFF) as u8, ((us >> 8) & 0xFF) as u8, (us & 0xFF) as u8]
}

/// Événements d'UNE piste de projet (nom, program, volume, notes).
fn track_events(t: &ExportTrack) -> Vec<Ev> {
    let tpb = TICKS as f64;
    let mut evs: Vec<Ev> = Vec::new();
    push_meta(&mut evs, 0, 0x03, t.name.as_bytes());
    if t.channel != CH_DRUMS {
        evs.push(Ev { tick: 0, bytes: vec![0xC0 | t.channel, (t.program & 0x7F) as u8] });
    }
    // Volume de la piste → CC7 (le mixeur est ainsi conservé sans toucher aux
    // vélocités, qui restent l'intention musicale).
    evs.push(Ev { tick: 0, bytes: vec![0xB0 | t.channel, 7, t.volume & 0x7F] });
    for n in &t.notes {
        let start = (n.start_time * tpb).round().max(0.0) as u32;
        let end = ((n.start_time + n.duration) * tpb).round().max(0.0) as u32;
        let end = end.max(start + 1); // durée nulle → un tick (sinon note perdue)
        evs.push(Ev { tick: start, bytes: vec![0x90 | t.channel, n.pitch & 0x7F, n.velocity & 0x7F] });
        evs.push(Ev { tick: end, bytes: vec![0x80 | t.channel, n.pitch & 0x7F, 64] });
    }
    evs
}

/// Sérialise des événements triés en données MTrk (delta-times + End of Track).
fn serialize(evs: &[Ev]) -> Vec<u8> {
    let mut sorted: Vec<&Ev> = evs.iter().collect();
    sorted.sort_by_key(|e| e.tick);
    let mut data = Vec::new();
    let mut prev = 0u32;
    for ev in sorted {
        write_vlq(&mut data, ev.tick.saturating_sub(prev));
        data.extend_from_slice(&ev.bytes);
        prev = ev.tick;
    }
    write_vlq(&mut data, 0);
    data.extend_from_slice(&[0xFF, 0x2F, 0x00]); // End of Track
    data
}

fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 8);
    out.extend_from_slice(b"MTrk");
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn header(format: u16, ntrks: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&format.to_be_bytes());
    out.extend_from_slice(&ntrks.to_be_bytes());
    out.extend_from_slice(&(TICKS as u16).to_be_bytes());
    out
}

fn write_vlq(buf: &mut Vec<u8>, mut v: u32) {
    let mut bytes = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        bytes.push(((v & 0x7F) | 0x80) as u8);
        v >>= 7;
    }
    for b in bytes.into_iter().rev() {
        buf.push(b);
    }
}

/// SMF FORMAT 1 : piste conducteur (nom du morceau, tempo, signature) puis une
/// piste par piste du projet. Chaque piste est nommée → le DAW retrouve les
/// libellés (Lead, Bass, Drums…).
pub fn smf_format1(tracks: &[ExportTrack], tempo: u32, sig: &str, song_name: &str) -> Vec<u8> {
    let mut out = header(1, (tracks.len() + 1) as u16);

    // Piste conducteur (aucune note) : nom + tempo + signature.
    let mut cond: Vec<Ev> = Vec::new();
    push_meta(&mut cond, 0, 0x03, song_name.as_bytes());
    cond.push(Ev { tick: 0, bytes: tempo_event(tempo) });
    let (num, dd) = parse_sig(sig);
    push_meta(&mut cond, 0, 0x58, &[num, dd, 24, 8]);
    out.extend_from_slice(&chunk(&serialize(&cond)));

    for t in tracks {
        out.extend_from_slice(&chunk(&serialize(&track_events(t))));
    }
    out
}

/// SMF FORMAT 0 avec UNE seule piste (export « par piste ») — tempo,
/// signature et nom du morceau inclus dans le même MTrk.
pub fn smf_single(t: &ExportTrack, tempo: u32, sig: &str, song_name: &str) -> Vec<u8> {
    let mut evs: Vec<Ev> = Vec::new();
    push_meta(&mut evs, 0, 0x03, song_name.as_bytes());
    evs.push(Ev { tick: 0, bytes: tempo_event(tempo) });
    let (num, dd) = parse_sig(sig);
    push_meta(&mut evs, 0, 0x58, &[num, dd, 24, 8]);
    // Nom de la piste en SECOND meta 0x03 ? Non : on conserve le nom du
    // morceau (les séquenceurs affichent le premier) et la piste porte déjà
    // son identité dans le nom de FICHIER.
    evs.extend(track_events(t));
    let mut out = header(0, 1);
    out.extend_from_slice(&chunk(&serialize(&evs)));
    out
}

/// Nom de fichier sûr (alphanumériques, `_`, `-`) + suffixe optionnel.
pub fn safe_file_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let mut out = String::new();
    let mut prev_us = false;
    for c in cleaned.chars() {
        if c == '_' {
            if prev_us {
                continue;
            }
            prev_us = true;
        } else {
            prev_us = false;
        }
        out.push(c);
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        "morceau".to_string()
    } else {
        out
    }
}

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::Fx;
    use crate::render::TrackCfg;
    use std::collections::HashMap;

    fn note(ch: u8, start: f64, pitch: u8) -> CustomNote {
        CustomNote { channel: ch, start_time: start, pitch, duration: 1.0, velocity: 100 }
    }

    fn t(ch: u8, drums: bool, mute: bool) -> TrackCfg {
        TrackCfg { channel: ch, program: 33, volume: 80, mute, drums, bank_msb: 0, bank_lsb: 0, fx: Fx::default() }
    }

    /// Table des libellés (canal → nom) — ce que le frontend envoie.
    fn lb(pairs: &[(u8, &str)]) -> HashMap<u8, String> {
        pairs.iter().map(|(c, n)| (*c, n.to_string())).collect()
    }

    /// Lit l'entête MThd : (format, ntrks, division).
    fn read_header(smf: &[u8]) -> (u16, u16, u16) {
        assert_eq!(&smf[0..4], b"MThd");
        let format = u16::from_be_bytes([smf[8], smf[9]]);
        let ntrks = u16::from_be_bytes([smf[10], smf[11]]);
        let div = u16::from_be_bytes([smf[12], smf[13]]);
        (format, ntrks, div)
    }

    /// Découpe le fichier en chunks MTrk.
    fn chunks(smf: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut i = 14usize;
        while i + 8 <= smf.len() {
            assert_eq!(&smf[i..i + 4], b"MTrk", "chunk {i} n'est pas MTrk");
            let len = u32::from_be_bytes([smf[i + 4], smf[i + 5], smf[i + 6], smf[i + 7]]) as usize;
            out.push(smf[i + 8..i + 8 + len].to_vec());
            i += 8 + len;
        }
        out
    }

    /// Contient la suite d'octets (recherche brute).
    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// Premier meta 0x03 (nom de piste) du chunk.
    fn text_of(data: &[u8]) -> String {
        for i in 0..data.len().saturating_sub(2) {
            if data[i] == 0xFF && data[i + 1] == 0x03 {
                let len = data[i + 2] as usize;
                return String::from_utf8_lossy(&data[i + 3..i + 3 + len]).to_string();
            }
        }
        String::new()
    }

    #[test]
    fn build_regroupe_par_piste_du_projet_et_redirige_les_drums() {
        let notes = vec![note(0, 0.0, 60), note(2, 0.0, 40), note(1, 0.0, 38), note(9, 1.0, 42)];
        let tracks = vec![
            t(0, false, false),
            t(2, false, false),
            t(9, true, false),
            t(1, true, false),
            t(4, false, false), // vide → pas de piste
        ];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[(0, "Lead"), (2, "Bass"), (9, "Drums"), (1, "Percus")]));
        assert_eq!(ex.len(), 4, "Accent vide ne produit pas de MTrk");
        assert_eq!(
            ex.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["Lead", "Bass", "Drums", "Percus"]
        );
        // Drums (9) reste 9, Percus (1) est redirigé vers 9 — deux pistes distinctes.
        assert_eq!(ex[2].channel, 9);
        assert_eq!(ex[3].channel, 9);
        assert_eq!(ex[3].src_channel, 1);
    }

    #[test]
    fn build_sans_libelle_utilise_un_nom_de_repli() {
        let notes = vec![note(9, 0.0, 42), note(5, 0.0, 60)];
        let tracks = vec![t(9, true, false), t(5, false, false)];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[]));
        assert_eq!(ex[0].name, "Drums", "canal 9 sans libellé");
        assert_eq!(ex[1].name, "Piste 5");
    }

    #[test]
    fn build_respecte_le_mute_sauf_include_muted() {
        let notes = vec![note(3, 0.0, 60)];
        let tracks = vec![t(3, false, true)];
        let labels = lb(&[(3, "Nappes")]);
        assert!(build_export_tracks(&notes, &tracks, false, &labels).is_empty());
        assert_eq!(build_export_tracks(&notes, &tracks, true, &labels).len(), 1);
    }

    #[test]
    fn build_cree_une_piste_pour_les_canaux_orphelins() {
        let notes = vec![note(0, 0.0, 60), note(7, 0.5, 64)];
        let tracks = vec![t(0, false, false)];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[(0, "Lead")]));
        assert_eq!(ex.len(), 2);
        assert_eq!(ex[1].name, "Canal 7");
        assert_eq!(ex[1].src_channel, 7);
    }

    #[test]
    fn format1_entete_conducteur_et_pistes_nommees() {
        let notes = vec![note(0, 0.0, 60), note(2, 0.0, 40), note(2, 1.0, 43)];
        let tracks = vec![t(0, false, false), t(2, false, false)];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[(0, "Lead"), (2, "Bass")]));
        let smf = smf_format1(&ex, 120, "4/4", "Mon Morceau");
        let (format, ntrks, div) = read_header(&smf);
        assert_eq!(format, 1);
        assert_eq!(ntrks, 3, "conducteur + Lead + Bass");
        assert_eq!(div, TICKS as u16);
        let ch = chunks(&smf);
        assert_eq!(ch.len(), 3);
        assert_eq!(text_of(&ch[0]), "Mon Morceau");
        // Tempo 120 → 500 000 µs/noire = 0x07A120
        assert!(has(&ch[0], &[0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]));
        // Signature 4/4 → FF 58 04 04 02 18 08
        assert!(has(&ch[0], &[0xFF, 0x58, 0x04, 4, 2, 24, 8]));
        assert_eq!(text_of(&ch[1]), "Lead");
        assert_eq!(text_of(&ch[2]), "Bass");
        // Notes : 2 note-on sur la piste Bass (canal 2)
        let ons = ch[2].iter().filter(|b| (**b & 0xF0) == 0x90).count();
        assert_eq!(ons, 2);
        // Chaque piste se termine par End of Track
        for c in &ch {
            assert!(has(c, &[0xFF, 0x2F, 0x00]));
        }
    }

    #[test]
    fn format1_horodatage_des_notes_en_ticks() {
        let notes = vec![note(0, 2.0, 60)]; // 2 noires → 576 ticks
        let tracks = vec![t(0, false, false)];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[(0, "Lead")]));
        let smf = smf_format1(&ex, 120, "4/4", "T");
        let ch = chunks(&smf);
        // 576 = 0b1001000000 → VLQ 0x84 0x40
        assert!(has(&ch[1], &[0x84, 0x40, 0x90, 60, 100]), "note-on à 576 ticks");
    }

    #[test]
    fn export_par_piste_est_un_format_0_avec_tempo() {
        let notes = vec![note(2, 0.0, 40)];
        let tracks = vec![t(2, false, false)];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[(2, "Bass")]));
        let smf = smf_single(&ex[0], 90, "3/4", "Morceau");
        let (format, ntrks, _) = read_header(&smf);
        assert_eq!(format, 0);
        assert_eq!(ntrks, 1);
        let ch = chunks(&smf);
        assert_eq!(ch.len(), 1);
        assert_eq!(text_of(&ch[0]), "Morceau");
        // Signature 3/4 → FF 58 04 03 02 18 08
        assert!(has(&ch[0], &[0xFF, 0x58, 0x04, 3, 2, 24, 8]));
        // Le program change de la basse (33) et le CC7 volume (80) sont là
        assert!(has(&ch[0], &[0xC2, 33]));
        assert!(has(&ch[0], &[0xB2, 7, 80]));
    }

    #[test]
    fn percussion_pas_de_program_change_et_cc7_present() {
        let notes = vec![note(1, 0.0, 38)];
        let tracks = vec![t(1, true, false)];
        let ex = build_export_tracks(&notes, &tracks, false, &lb(&[(1, "Percus")]));
        let smf = smf_single(&ex[0], 120, "4/4", "T");
        let ch = chunks(&smf);
        // Redirigé sur le canal 9 : pas de program change (0xC9), mais CC7.
        assert!(!has(&ch[0], &[0xC9, 33]));
        assert!(has(&ch[0], &[0xB9, 7, 80]));
        assert!(has(&ch[0], &[0x99, 38, 100]), "note-on drums sur le canal 9");
    }

    #[test]
    fn safe_file_stem_neutralise_les_chemins() {
        assert_eq!(safe_file_stem("Mon Morceau"), "Mon_Morceau");
        assert_eq!(safe_file_stem("../../etc/passwd"), "etc_passwd");
        assert_eq!(safe_file_stem("   "), "morceau");
        assert_eq!(safe_file_stem("a/b\\c"), "a_b_c");
    }

    #[test]
    fn parse_sig_et_defauts() {
        assert_eq!(parse_sig("4/4"), (4, 2));
        assert_eq!(parse_sig("3/4"), (3, 2));
        assert_eq!(parse_sig("7/8"), (7, 3));
        assert_eq!(parse_sig("6/8"), (6, 3));
        assert_eq!(parse_sig(""), (4, 2));
    }
}
