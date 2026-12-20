//! Module pdf_import — importer une GRILLE chordZIC depuis un PDF.
//!
//! Décision Eric (16/10/2026) : le bouton « Importer Grille PDF » de l'app
//! fonctionne en trois temps, du plus sûr au plus prudent.
//!
//! 1. **PDF écrit par chordZIC** : la grille source est embarquée dans les
//!    MÉTADONNÉES du PDF (`Keywords` = `chordzic-input:` + base64 UTF-8 d'un
//!    JSON `{v,input,tempo,sig,pattern,groove}`, posé à l'export) → restitution
//!    **EXACTE** (durées, structure, `<A/>`, réglages), lue avec `pdfinfo`.
//! 2. **PDF « texte » quelconque** (chart MuseScore / iReal / Band-in-a-Box,
//!    texte imprimé) : `pdftotext -layout` → les symboles d'accords sont
//!    reconnus ligne par ligne, dans l'ordre de lecture, **une mesure par
//!    accord** (`1:`) → **BEST-EFFORT** : les durées sont à ajuster, la
//!    structure (reprises, cases) n'est pas restituée.
//! 3. **PDF sans couche texte** (scan, Real Book) : rien à extraire →
//!    `kind: "scan"`. Les accords n'existent alors qu'en pixels : c'est de la
//!    **vision** (structure par OMR Audiveris, accords lus à l'œil — voir la
//!    skill `chordzic-grilles`). L'app le dit au lieu de mentir.
//!
//! Route : `POST /import-grille-pdf` — body = les OCTETS du PDF (comme
//! `/audio-upload`), header `x-filename` pour les messages. Aucune écriture
//! permanente : le PDF est posé dans un fichier temporaire, puis supprimé.
use axum::{
    body::Bytes,
    extract::Json,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde_json::json;
use std::process::Command;

/// Préfixe des métadonnées `Keywords` d'un PDF écrit par chordZIC.
pub const METADATA_PREFIX: &str = "chordzic-input:";

/// POST /import-grille-pdf
pub(crate) async fn import_grille_pdf(headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if body.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"kind": "error", "message": "PDF vide"})),
        )
            .into_response();
    }
    if !body.starts_with(b"%PDF") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"kind": "error",
                   "message": format!("« {fname} » n'est pas un PDF (signature %PDF absente)")})),
        )
            .into_response();
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!(
        "chordj_import_{}_{}.pdf",
        std::process::id(),
        stamp
    ));
    if let Err(e) = std::fs::write(&tmp, &body) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"kind": "error", "message": format!("fichier temporaire : {e}")})),
        )
            .into_response();
    }

    let result = analyse_pdf(&tmp, &fname);
    let _ = std::fs::remove_file(&tmp);

    match result {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err((code, msg)) => (code, Json(json!({"kind": "error", "message": msg}))).into_response(),
    }
}

/// Analyse le PDF : métadonnées chordZIC, puis couche texte, puis scan.
fn analyse_pdf(
    path: &std::path::Path,
    fname: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let p = path.to_string_lossy().to_string();

    // 1. Métadonnées chordZIC → restitution exacte (grille + réglages).
    if let Some(info) = run_capture("pdfinfo", &[p.clone()]) {
        if let Some(payload) = metadata_payload(&info) {
            let input = payload
                .get("input")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !input.trim().is_empty() {
                let chords = count_chords(&input);
                return Ok(json!({
                    "kind": "text",
                    "source": "metadata",
                    "input": input,
                    "chords": chords,
                    "tempo": payload.get("tempo"),
                    "sig": payload.get("sig"),
                    "pattern": payload.get("pattern"),
                    "groove": payload.get("groove"),
                    "message": format!("« {fname} » : grille chordZIC retrouvée à l'identique \
                                        (métadonnées du PDF), {chords} accords."),
                }));
            }
        }
    }

    // 2. Couche texte → best-effort sur les symboles d'accords.
    let texte = match run_capture("pdftotext", &["-layout".into(), p, "-".into()]) {
        Some(t) => t,
        None => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "pdftotext (paquet poppler-utils) est introuvable sur ce poste.".into(),
            ))
        }
    };

    if texte.trim().len() < 10 {
        return Ok(json!({
            "kind": "scan",
            "message": format!("« {fname} » n'a AUCUNE couche texte : c'est un scan \
                                (Real Book…). Les accords n'existent qu'en pixels → lecture \
                                VISUELLE (structure par OMR, accords à l'œil), pas extractible ici."),
        }));
    }

    let (input, chords) = tokens_to_grille(&texte);
    if chords == 0 {
        return Ok(json!({
            "kind": "aucun",
            "message": format!("« {fname} » contient du texte mais aucun symbole d'accord \
                                reconnu (chart sans accords ? PDF d'image ?)."),
        }));
    }

    Ok(json!({
        "kind": "text",
        "source": "texte",
        "input": input,
        "chords": chords,
        "tempo": tempo_sig(&texte).0,
        "sig": tempo_sig(&texte).1,
        "message": format!("« {fname} » : {chords} accords extraits du texte — durées mises \
                            à 1 mesure par accord, à ajuster."),
    }))
}

/// Lance une commande et rend sa stdout si elle réussit.
fn run_capture(cmd: &str, args: &[String]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

// ─── Métadonnées ─────────────────────────────────────────────────────────

/// Texte (base64) des métadonnées chordZIC d'une sortie `pdfinfo`, décodé.
pub fn metadata_raw(pdfinfo: &str) -> Option<String> {
    for line in pdfinfo.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Keywords:") {
            let val = rest.trim();
            if let Some(b64) = val.strip_prefix(METADATA_PREFIX) {
                let bytes = decode_base64(b64.trim())?;
                let txt = String::from_utf8(bytes).ok()?;
                if !txt.trim().is_empty() {
                    return Some(txt);
                }
            }
        }
    }
    None
}

/// Charge utile des métadonnées chordZIC : JSON `{v,input,tempo,…}` (forme
/// actuelle, posée à l'export) ou grille brute (forme historique, acceptée).
pub fn metadata_payload(pdfinfo: &str) -> Option<serde_json::Value> {
    let raw = metadata_raw(pdfinfo)?;
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
        if v.get("input").and_then(|i| i.as_str()).is_some() {
            return Some(v);
        }
    }
    Some(json!({ "input": raw }))
}

/// Repère « Tempo 132 BPM » / « Signature 4/4 » dans le texte d'une chart
/// (l'export chordZIC les imprime sur la ligne de métadonnées).
pub fn tempo_sig(texte: &str) -> (Option<f64>, Option<String>) {
    let (mut tempo, mut sig) = (None, None);
    for line in texte.lines() {
        if tempo.is_none() && line.contains("Tempo") {
            if let Some(n) = first_number(line) {
                tempo = Some(n);
            }
        }
        if sig.is_none() && line.contains("Signature") {
            if let Some(s) = first_time_signature(line) {
                sig = Some(s);
            }
        }
    }
    (tempo, sig)
}

/// Premier nombre (entier ou décimal) d'une ligne (pour « Tempo 132 BPM » ou
/// « Tempo 172.65 BPM »). Accepte le point ou la virgule comme séparateur.
fn first_number(line: &str) -> Option<f64> {
    let b: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < b.len() && !b[i].is_ascii_digit() {
        i += 1;
    }
    if i >= b.len() {
        return None;
    }
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    if j + 1 < b.len() && (b[j] == '.' || b[j] == ',') && b[j + 1].is_ascii_digit() {
        let mut k = j + 1;
        while k < b.len() && b[k].is_ascii_digit() {
            k += 1;
        }
        let txt: String = b[i..k].iter().map(|c| if *c == ',' { '.' } else { *c }).collect();
        return txt.parse::<f64>().ok();
    }
    let txt: String = b[i..j].iter().collect();
    txt.parse::<f64>().ok()
}

/// Premier motif `n/m` d'une ligne (pour « Signature 4/4 »).
fn first_time_signature(line: &str) -> Option<String> {
    let b: Vec<char> = line.chars().collect();
    for i in 0..b.len() {
        if !b[i].is_ascii_digit() {
            continue;
        }
        let mut j = i;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j < b.len() && b[j] == '/' {
            let mut k = j + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > j + 1 {
                let num: String = b[i..j].iter().collect();
                let den: String = b[j + 1..k].iter().collect();
                return Some(format!("{num}/{den}"));
            }
        }
    }
    None
}

/// Décode du base64 (RFC 4648) sans dépendance. `None` si invalide.
pub fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut n = 0u32;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        n += 1;
        if n == 4 {
            out.push((acc >> 16) as u8);
            out.push((acc >> 8) as u8);
            out.push(acc as u8);
            acc = 0;
            n = 0;
        }
    }
    match n {
        0 => {}
        2 => out.push((acc >> 4) as u8),
        3 => {
            out.push((acc >> 10) as u8);
            out.push((acc >> 2) as u8);
        }
        _ => return None,
    }
    Some(out)
}

/// Compte les tokens d'accord (`N:Accord`) d'une grille déjà écrite.
pub fn count_chords(input: &str) -> usize {
    input
        .split_whitespace()
        .filter(|t| {
            t.split_once(':')
                .map(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false)
        })
        .count()
}

// ─── Symboles d'accords (texte de PDF) ───────────────────────────────────

/// Normalise un token de PDF en symbole chordZIC, ou `None` si ce n'est pas un
/// accord (mots de structure, annotations, paroles…).
pub fn canonical_chord(tok: &str) -> Option<String> {
    let t0: String = tok
        .trim()
        .trim_matches(|c: char| {
            matches!(
                c,
                ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']' | '"' | '\'' | '|' | '*' | '!' | '?'
            )
        })
        .to_string();
    if t0.is_empty() || t0.len() > 12 {
        return None;
    }
    // Orthographes « imprimées » → ASCII chordZIC.
    let t = t0
        .replace('♯', "#")
        .replace('♭', "b")
        .replace('Δ', "M")
        .replace(['°', 'º'], "dim")
        .replace('ø', "m7b5");
    if t.contains(' ') {
        return None;
    }

    // Accord à basse chiffrée : « G/A », « F#/A »… (le dernier « / » compte,
    // pour ne pas casser « C6/9 »).
    let (main, bass) = match t.rfind('/') {
        Some(i) if is_root_name(&t[i + 1..]) => (&t[..i], Some(&t[i + 1..])),
        _ => (t.as_str(), None),
    };
    if !valid_main(main) {
        return None;
    }
    let mut out = main.to_string();
    if let Some(b) = bass {
        out.push('/');
        out.push_str(b);
    }
    Some(out)
}

/// Nom de fondamentale : `A`–`G`, altération facultative (`#`/`b`).
fn is_root_name(s: &str) -> bool {
    let b = s.as_bytes();
    matches!(b.first(), Some(c) if (b'A'..=b'G').contains(c))
        && matches!(b.len(), 1 | 2)
        && (b.len() == 1 || b[1] == b'#' || b[1] == b'b')
}

/// Fondamentale + qualité valides (`Bm7`, `BbM7`, `F#m7`, `D`, `Csus4`…).
fn valid_main(s: &str) -> bool {
    let b = s.as_bytes();
    if !matches!(b.first(), Some(c) if (b'A'..=b'G').contains(c)) {
        return false;
    }
    let mut i = 1;
    if i < b.len() && (b[i] == b'#' || b[i] == b'b') {
        i += 1;
    }
    valid_quality(&s[i..])
}

/// Qualité d'accord : famille connue, puis chiffres/altérations (`7`, `b5`,
/// `#9`, `13`…). Toute autre lettre → ce n'est pas un accord.
fn valid_quality(q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let mut s = q;
    for f in [
        "maj", "min", "sus4", "sus2", "sus", "aug", "dim", "add", "m", "M", "Δ", "o", "°", "ø",
        "+", "-",
    ] {
        if let Some(rest) = s.strip_prefix(f) {
            s = rest;
            break;
        }
    }
    // « alt » (accord altéré) en suffixe.
    if let Some(rest) = s.strip_suffix("alt") {
        s = rest;
    }
    if s.is_empty() {
        return true;
    }
    // Chiffres encadrés d'altérations : 7, 13, 7b5, #9, 6, b13… (« 6/9 »
    // garde son « / » de qualité, le « / » de basse ayant déjà été traité).
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '/' {
            i += 1;
            continue;
        }
        if matches!(b[i], '#' | 'b' | '+' | '-') {
            i += 1;
            if i >= b.len() {
                return false;
            }
        }
        if !b[i].is_ascii_digit() {
            return false;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    true
}

/// Range les accords d'un texte `pdftotext` en grille : une ligne par ligne
/// source qui contient des accords. Un token déjà chiffré (« `2:G/A` » — une
/// chart imprimée depuis chordZIC garde ses durées) est **conservé tel quel** ;
/// un symbole nu reçoit **une mesure** (`1:`).
pub fn tokens_to_grille(text: &str) -> (String, usize) {
    let mut lines: Vec<String> = Vec::new();
    let mut n = 0usize;
    for raw in text.lines() {
        let mut toks: Vec<String> = Vec::new();
        for t in raw.split_whitespace() {
            if let Some((fig, c)) = t.split_once(':') {
                if !fig.is_empty() && fig.chars().all(|d| d.is_ascii_digit()) {
                    if let Some(ch) = canonical_chord(c) {
                        toks.push(format!("{fig}:{ch}"));
                        continue;
                    }
                }
            }
            if let Some(c) = canonical_chord(t) {
                toks.push(format!("1:{c}"));
            }
        }
        if toks.is_empty() {
            continue;
        }
        n += toks.len();
        lines.push(toks.join(" "));
    }
    (lines.join("\n"), n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_aller_retour_reference() {
        assert_eq!(decode_base64("Ry9B").as_deref(), Some(&b"G/A"[..]));
        assert_eq!(decode_base64("").as_deref(), Some(&b""[..]));
        assert_eq!(decode_base64("Ry8=").as_deref(), Some(&b"G/"[..])); // padding
        assert_eq!(decode_base64("!!!!"), None);
        assert_eq!(decode_base64("A"), None); // reste 1 caractère
    }

    #[test]
    fn metadata_chordzic_reconnue() {
        // JSON `{"input":"G/A 1:Bm7","tempo":132}` en base64
        let json = "{\"input\":\"G/A 1:Bm7\",\"tempo\":132}";
        let b64 = b64_encode(json.as_bytes());
        let info = format!("Title: After You\nKeywords:       {METADATA_PREFIX}{b64}\nPages: 1");
        let p = metadata_payload(&info).unwrap();
        assert_eq!(p.get("input").and_then(|v| v.as_str()), Some("G/A 1:Bm7"));
        assert_eq!(p.get("tempo").and_then(|v| v.as_u64()), Some(132));
        // forme historique : grille brute (pas de JSON)
        let b64b = b64_encode("1:G/A 2:F#/A".as_bytes());
        let info2 = format!("Keywords: {METADATA_PREFIX}{b64b}");
        let p2 = metadata_payload(&info2).unwrap();
        assert_eq!(p2.get("input").and_then(|v| v.as_str()), Some("1:G/A 2:F#/A"));
        // sans le préfixe : ignoré
        assert_eq!(metadata_payload("Keywords: jazz, chart"), None);
        // préfixe mais base64 cassé : ignoré (pas de panique)
        assert_eq!(metadata_payload(&format!("Keywords: {METADATA_PREFIX}!!!")), None);
        assert_eq!(metadata_payload("Title: x"), None);
    }

    /// Encodeur base64 minimal, pour les tests seulement.
    fn b64_encode(data: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in data.chunks(3) {
            let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(A[(n >> 18) as usize & 63] as char);
            out.push(A[(n >> 12) as usize & 63] as char);
            out.push(if c.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
        }
        out
    }

    #[test]
    fn tempo_et_signature_lus_du_texte() {
        let t = "After You\nTempo 132 BPM  ·  Signature 4/4  ·  73 accords\nG/A Bm7";
        assert_eq!(tempo_sig(t), (Some(132.0), Some("4/4".to_string())));
        assert_eq!(tempo_sig("rien ici"), (None, None));
        assert_eq!(first_time_signature("Signature 12/8"), Some("12/8".to_string()));
        let td = "Tempo 172.65 BPM  ·  Signature 4/4";
        assert_eq!(tempo_sig(td), (Some(172.65), Some("4/4".to_string())));
        let tc = "Tempo 172,65 BPM";
        assert_eq!(tempo_sig(tc).0, Some(172.65));
    }

    #[test]
    fn count_chords_compte_les_tokens() {
        assert_eq!(count_chords("<Titre>After You</Titre>\n2:G/A 2:F#/A\n1:Bm7"), 3);
        assert_eq!(count_chords(""), 0);
        assert_eq!(count_chords("<Couplet></Couplet>"), 0);
    }

    #[test]
    fn symboles_daccords_reconnus() {
        for ok in [
            "G/A", "F#/A", "Bm7", "Em", "D", "A/C#", "GM7", "F#m7", "Dm7", "Cm7", "Gm7", "Cm",
            "BbM7", "F/A", "E/G#", "F#m", "A/F", "Bm/E", "F7", "Bm7b5", "C6/9", "GΔ7", "Csus4",
            "Cadd9", "A7#9", "Ebmaj7", "Am", "C13", "F#dim", "Bb",
        ] {
            assert!(canonical_chord(ok).is_some(), "accord refusé à tort : {ok}");
        }
        // ponctuation autour → nettoyée
        assert_eq!(canonical_chord("Bm7,").as_deref(), Some("Bm7"));
        assert_eq!(canonical_chord("(G/A)").as_deref(), Some("G/A"));
        assert_eq!(canonical_chord("GΔ7").as_deref(), Some("GM7"));
        assert_eq!(canonical_chord("B♭m7").as_deref(), Some("Bbm7"));
    }

    #[test]
    fn mots_de_structure_refuses() {
        for ko in [
            "Tempo", "Couplet", "Refrain", "Intro", "After", "You", "Band", "FILL", "BREAK",
            "DRUMS", "ONLY", "Type", "binaire", "MIDI", "4/4", "**", "1:2:4:4", "<Couplet>",
            "accords", "Grille", "Swing", "Medium", "Page", "x", "",
        ] {
            assert!(canonical_chord(ko).is_none(), "faux accord accepté : {ko}");
        }
    }

    #[test]
    fn texte_de_chart_range_en_grille() {
        let texte = "After You (Mike Stern)\nTempo 132 · 4/4\n\nG/A   F#/A      Bm7        Em D\n1:G/A 2:F#/A\nFILL\nBm7  Em  A/C#  G/A\n";
        let (input, n) = tokens_to_grille(texte);
        assert_eq!(n, 11);
        assert_eq!(
            input,
            "1:G/A 1:F#/A 1:Bm7 1:Em 1:D\n1:G/A 2:F#/A\n1:Bm7 1:Em 1:A/C# 1:G/A"
        );
    }

    #[tokio::test]
    async fn pdf_non_pdf_refuse_et_pdf_vide() {
        // Le corps est validé avant tout appel externe : pas besoin de poppler.
        let h = HeaderMap::new();
        let r = import_grille_pdf(h, Bytes::from_static(b"pas un pdf")).await;
        assert_eq!(r.into_response().status(), StatusCode::BAD_REQUEST);
        let r2 = import_grille_pdf(HeaderMap::new(), Bytes::new()).await;
        assert_eq!(r2.into_response().status(), StatusCode::BAD_REQUEST);
    }
}
