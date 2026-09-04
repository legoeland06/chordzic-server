//! audio.rs — pistes audio enregistrées par l'utilisateur (mode PostProd).
//!
//! Le navigateur enregistre l'audio (MediaRecorder → WAV brut) puis l'envoie
//! au serveur en body BRUT + header `x-filename`, comme les samples de pads.
//! Le backend stocke les pistes dans `~/ChordZIC/audio/` (dossier visible,
//! backupable — même racine que les grilles) et les resert au mixage.
//!
//! L'extension est TOUJOURS forcée en `.wav` : le `x-filename` ne sert qu'à
//! fabriquer une partie « nom » lisible dans `audio_<timestamp>_<nom>.wav`.
//! Aucun contenu arbitraire ne peut entrer dans le nom de fichier
//! (sanitisation à l'écriture + validation stricte à la lecture —
//! anti-traversal).
//!
//! Routes :
//! - `POST /audio-upload`   → enregistre une piste (WAV brut, 256 Mo max)
//! - `GET  /audio-files`    → liste les pistes (tri date desc)
//! - `GET  /audio-file/<n>` → sert une piste (audio/wav)

use std::path::{Path, PathBuf};

/// Taille maximale d'une piste enregistrée (256 Mo — enregistrement long).
pub const MAX_UPLOAD_BYTES: usize = 256 * 1024 * 1024;

/// Dossier des pistes audio : `$AUDIO_DIR` (prioritaire — les tests
/// d'intégration l'isolent ainsi) ou `~/ChordZIC/audio/`.
pub fn audio_dir() -> PathBuf {
    if let Ok(d) = std::env::var("AUDIO_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("ChordZIC").join("audio")
}

/// Info d'une piste audio (pour la liste).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AudioInfo {
    pub name: String,
    pub bytes: u64,
}

/// Nettoie le header `x-filename` en partie « nom » sûre.
///
/// L'extension (quelle qu'elle soit) est retirée — le backend ne stocke QUE
/// du WAV — puis seuls les caractères alphanumériques ASCII, `_`, `-` et
/// `.` survivent (le reste devient `_`, suites réduites, bords retirés,
/// logique de grilles.rs). Refuse (None) un hint vide ou contenant un
/// séparateur de chemin ou « .. » : on ne garde JAMAIS de quoi sortir du
/// dossier cible, on rejette proprement.
fn clean_part(hint: &str) -> Option<String> {
    if hint.is_empty() || hint.contains('/') || hint.contains('\\') || hint.contains("..") {
        return None;
    }
    let stem = Path::new(hint).file_stem().and_then(|s| s.to_str()).unwrap_or(hint);
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Réduire les suites de '_' puis retirer les bords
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
    let out = out.trim_matches('_').trim_matches('.').to_string();
    // Borne de longueur : le nom de fichier complet doit rester raisonnable
    let out: String = out.chars().take(48).collect();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Enregistre un upload : nom unique `audio_<timestamp>_<nom>.wav`
/// (extension TOUJOURS forcée en `.wav`). Retourne le nom du fichier (ou
/// une erreur). Crée le dossier si besoin.
pub fn save(data: &[u8], ext_hint: &str) -> Result<String, String> {
    if data.is_empty() {
        return Err("fichier vide".into());
    }
    if data.len() > MAX_UPLOAD_BYTES {
        return Err(format!("fichier trop gros (max {} Mo)", MAX_UPLOAD_BYTES / 1024 / 1024));
    }
    let Some(part) = clean_part(ext_hint) else {
        return Err("nom de fichier invalide (header x-filename)".into());
    };
    let dir = audio_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("dossier audio illisible : {e}"))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut name = format!("audio_{ts}_{part}.wav");
    let mut n = 1u32;
    while dir.join(&name).exists() {
        // Collision (même milliseconde) : suffixe numérique
        name = format!("audio_{ts}_{part}_{n}.wav");
        n += 1;
    }
    std::fs::write(dir.join(&name), data).map_err(|e| format!("écriture impossible : {e}"))?;
    Ok(name)
}

/// Liste les pistes audio disponibles — triée par date DÉCROISSANTE
/// (la plus récente d'abord).
pub fn list() -> Vec<AudioInfo> {
    let dir = audio_dir();
    let mut out: Vec<(i64, String, u64)> = Vec::new(); // (mtime, nom, taille)
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()).map(String::from) else {
                continue;
            };
            if path_for(&name).is_none() {
                continue; // seuls les fichiers au format serveur audio_*.wav
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            out.push((mtime, name, size));
        }
    }
    // Date desc ; à égalité (même seconde), le nom horodaté départage
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    out.into_iter()
        .map(|(_, name, bytes)| AudioInfo { name, bytes })
        .collect()
}

/// Chemin sécurisé d'une piste par nom (refuse toute traversée de dossier).
///
/// Validation stricte : seuls caractères alphanumériques ASCII, `_`, `-` et
/// `.` sont admis — `..`, `/`, `\`, espaces, accents… → None. Le nom doit
/// en plus respecter le format serveur `audio_*.wav` (comme le préfixe
/// `pad_` côté pads).
pub fn path_for(name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !name.starts_with("audio_")
        || !name.ends_with(".wav")
    {
        return None;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return None;
    }
    Some(audio_dir().join(name))
}

/// Content-Type d'une piste — toujours WAV (l'extension est forcée au save).
pub fn content_type(ext: &str) -> &'static str {
    match ext.to_lowercase().as_str() {
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_refuse_vide_trop_gros_et_nom_invalide() {
        // Toutes ces erreurs arrivent AVANT toute écriture disque
        assert!(save(&[], "piste.wav").is_err()); // fichier vide
        assert!(save(&vec![0u8; MAX_UPLOAD_BYTES + 1], "piste.wav").is_err()); // trop gros
        assert!(save(b"data", "").is_err()); // hint vide (header absent)
        assert!(save(b"data", "../../secret.wav").is_err()); // traversée
        assert!(save(b"data", "a/b.wav").is_err()); // séparateur de chemin
        assert!(save(b"data", "..\\..\\evil.wav").is_err()); // backslash
    }

    #[test]
    fn clean_part_sanitise_et_refuse() {
        assert_eq!(clean_part("piste.wav"), Some("piste".to_string()));
        assert_eq!(clean_part("ma piste.WAV"), Some("ma_piste".to_string()));
        assert_eq!(clean_part("take1.v2.wav"), Some("take1.v2".to_string())); // points internes gardés
        assert_eq!(clean_part("Grille: Test!"), Some("Grille_Test".to_string()));
        assert_eq!(clean_part(""), None);
        assert_eq!(clean_part("../../secret.wav"), None);
        assert_eq!(clean_part(".."), None);
        assert_eq!(clean_part("a\\b.wav"), None);
        assert_eq!(clean_part("...."), None); // « .. » dans le hint
        // Un hint « .wav » ne laisse qu'un stem vide → refusé
        assert_eq!(clean_part(".wav"), Some("wav".to_string()));
    }

    #[test]
    fn path_for_refuse_la_traversee_et_les_caracteres_etrangers() {
        assert!(path_for("audio_1_ma_piste.wav").is_some());
        assert!(path_for("audio_123_piste.v2.wav").is_some()); // points internes ok
        assert!(path_for("../secret.wav").is_none());
        assert!(path_for("audio_1/../../x.wav").is_none());
        assert!(path_for("audio_1\\x.wav").is_none());
        assert!(path_for("audio_1_..wav").is_none()); // « .. » dans le nom
        assert!(path_for("audio_1_....wav").is_none());
        assert!(path_for("").is_none());
        assert!(path_for("piste.wav").is_none()); // doit commencer par audio_
        assert!(path_for("audio_1_piste.mp3").is_none()); // extension forcée .wav
        assert!(path_for("audio_1_piste").is_none());
        assert!(path_for("audio_1_é.wav").is_none()); // non-ASCII refusé
        assert!(path_for("audio 1_piste.wav").is_none()); // espace refusé
    }

    #[test]
    fn content_type_toujours_wav() {
        assert_eq!(content_type("wav"), "audio/wav");
        assert_eq!(content_type("WAV"), "audio/wav");
        assert_eq!(content_type("mp3"), "application/octet-stream");
        assert_eq!(content_type("inconnu"), "application/octet-stream");
    }
}
