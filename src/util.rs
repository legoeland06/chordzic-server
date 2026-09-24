//! Helpers transverses partagés par plusieurs modules — **source unique**.
//!
//! Ce module a été créé lors de l'audit d'architecture du 24/09/2026 : il
//! absorbe des fonctions qui étaient **copiées-collées** à l'identique dans
//! plusieurs modules (`epoch_ms`, `write_vlq`, `next_render_tag`,
//! `content_type`, `sanitize_name`/`secure_path_name`). Une duplication qui
//! dérive est un bug en puissance (deux logiques de sécurité de chemin, deux
//! formats de tag, etc.) : ici, une seule implémentation, testée une fois.
//!
//! ⚠️ `audio::content_type` **n'est pas** fusionnée : elle ne connaît
//! volontairement que WAV (les pistes audio enregistrées le sont toujours en
//! WAV) — c'est un comportement distinct, pas une copie. Voir son test
//! `content_type_toujours_wav`.

use std::sync::atomic::{AtomicU64, Ordering};

/// Millisecondes depuis l'epoch Unix.
///
/// `unwrap_or(0)` : une horloge antérieure à l'epoch (impossible en pratique)
/// ne doit jamais faire paniquer un chemin de requête HTTP.
pub(crate) fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Écrit un entier en VLQ (Variable Length Quantity), format MIDI standard
/// pour les delta-times et les longueurs de meta-événements.
///
/// Chaque octet a le MSB à 1 si un autre octet suit, à 0 pour le dernier.
pub(crate) fn write_vlq(buf: &mut Vec<u8>, mut v: u32) {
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

/// Compteur **partagé** par tous les tags temporaires (rendus, travaux
/// externes) : garantit l'unicité même entre deux modules.
static TEMP_TAG: AtomicU64 = AtomicU64::new(0);

/// Tag UNIQUE par appel — évite la course sur les fichiers temporaires quand
/// deux travaux se chevauchent (scrubs rapides en mode séparé, render-tracks +
/// render-wav simultanés…). Avant : noms fixes `/tmp/chordj_render.mid|.wav`
/// → le premier appel supprimait les fichiers pendant que le second les
/// lisait (« No such file or directory »).
///
/// `prefix` distingue l'origine (ex. `chordj_render`, `chordj_engine`) pour
/// faciliter le débogage ; l'unicité vient du couple (pid, compteur global).
pub(crate) fn next_temp_tag(prefix: &str) -> String {
    let n = TEMP_TAG.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{}", std::process::id(), n)
}

/// Content-Type audio selon l'extension (minuscule insensible à la casse).
pub(crate) fn content_type(ext: &str) -> &'static str {
    match ext.to_lowercase().as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aiff" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

/// Sanitise un nom de document : tout caractère hors `[alphanumérique _ -]`
/// devient `_`, les suites de `_` sont réduites à un seul, les bords rognés.
/// Un résultat vide retombe sur `fallback` (le nom varie selon le domaine :
/// « grille », « preset »…).
///
/// ⚠️ Logique **partagée avec le frontend** (`sanitizeGrilleName`) : toute
/// évolution ici doit être répercutée côté TS (tests d'équivalence des deux
/// côtés).
pub(crate) fn sanitize_name_or(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Réduire les suites de '_' et retirer les bords.
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_underscore = false;
    for c in cleaned.chars() {
        if c == '_' {
            if prev_underscore {
                continue;
            }
            prev_underscore = true;
        } else {
            prev_underscore = false;
        }
        out.push(c);
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

/// Sécurise un nom reçu dans l'URL (`Path`) : sanitisation puis refus des noms
/// qui contiendraient un séparateur de chemin ou `..` (traversée). Tolère le
/// nom avec ou sans extension `.json` (la liste renvoie « fichier.json »,
/// l'API parle « nom ») — sans ce strip, le point deviendrait `_` et le
/// serveur chercherait un mauvais fichier (bug « la suppression ne supprime
/// rien » : 404 silencieux côté UI).
///
/// Comme la sanitisation neutralise déjà `/` et `\` (→ `_`), le contrôle de
/// séparateur est une ceinture-bretelles ; le vrai piège reste `..` → `__`
/// (neutralisé aussi), d'où le refus explicite.
pub(crate) fn secure_path_name_or(name: &str, fallback: &str) -> Option<String> {
    let name = name.strip_suffix(".json").unwrap_or(name);
    let safe = sanitize_name_or(name, fallback);
    if safe.contains('/') || safe.contains('\\') || safe.contains("..") {
        return None;
    }
    Some(safe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_ms_est_proche_de_l_horloge_systeme() {
        let a = epoch_ms();
        assert!(a > 1_600_000_000_000, "epoch_ms doit être une date Unix en ms");
    }

    #[test]
    fn write_vlq_valeurs_de_reference() {
        // Valeurs canoniques MIDI : chaque octet a le MSB à 1 sauf le dernier.
        let mut b = Vec::new();
        write_vlq(&mut b, 0);
        assert_eq!(b, vec![0x00]);

        let mut b = Vec::new();
        write_vlq(&mut b, 0x7F);
        assert_eq!(b, vec![0x7F]);

        let mut b = Vec::new();
        write_vlq(&mut b, 0x80);
        assert_eq!(b, vec![0x81, 0x00]);

        let mut b = Vec::new();
        write_vlq(&mut b, 0x3FFF);
        assert_eq!(b, vec![0xFF, 0x7F]);

        let mut b = Vec::new();
        write_vlq(&mut b, 0x0FFFFFFF);
        assert_eq!(b, vec![0xFF, 0xFF, 0xFF, 0x7F]);
    }

    #[test]
    fn next_temp_tag_est_unique_et_prefixe() {
        let a = next_temp_tag("chordj_render");
        let b = next_temp_tag("chordj_render");
        let c = next_temp_tag("chordj_engine");
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
        assert!(a.starts_with("chordj_render_"));
        assert!(c.starts_with("chordj_engine_"));
        // pid + compteur : deux champs séparés par '_' après le préfixe.
        assert_eq!(a.matches('_').count(), 3);
    }

    #[test]
    fn content_type_par_extension() {
        assert_eq!(content_type("wav"), "audio/wav");
        assert_eq!(content_type("WAV"), "audio/wav");
        assert_eq!(content_type("MP3"), "audio/mpeg");
        assert_eq!(content_type("flac"), "audio/flac");
        assert_eq!(content_type("xyz"), "application/octet-stream");
    }

    #[test]
    fn sanitize_name_reduit_et_rogneles_underscores() {
        assert_eq!(sanitize_name_or("Autumn Leaves", "grille"), "Autumn_Leaves");
        assert_eq!(sanitize_name_or("Grille: Test!", "grille"), "Grille_Test");
        assert_eq!(sanitize_name_or("  grille  ", "grille"), "grille");
        assert_eq!(sanitize_name_or("a___b", "grille"), "a_b");
        assert_eq!(sanitize_name_or("???", "grille"), "grille");
        assert_eq!(sanitize_name_or("???", "preset"), "preset");
    }

    #[test]
    fn secure_path_name_neutralise_les_chemins() {
        assert_eq!(secure_path_name_or("normal", "grille"), Some("normal".into()));
        assert_eq!(
            secure_path_name_or("Reggae.json", "preset"),
            Some("Reggae".into())
        );
        for evil in ["../secret", "a/b", "..", "a\\b"] {
            let safe = secure_path_name_or(evil, "grille").expect("toujours sanitisable");
            assert!(!safe.contains('/') && !safe.contains('\\') && !safe.contains(".."));
        }
    }
}
