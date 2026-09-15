/// Module presets — PRESETS DE SESSION chordZIC.
///
/// Un preset mémorise la SESSION du musicien — kit(s) de batterie par piste,
/// instruments SFZ/VST3 du rendu, pattern de batterie, groove, walking bass,
/// variabilité reggae, FX des pistes — mais PAS le contenu du morceau (grille
/// et notes) : on applique un preset (« Reggae Cool », « Jazz Trio »…) à
/// n'importe quel projet.
///
/// Les presets sont de vrais fichiers JSON dans `~/ChordZIC/presets/`
/// (dossier créé au besoin, visible, backupable, transférable) — même logique
/// que les grilles et les kits.
///
/// Routes :
/// - `GET    /presets`        → liste LÉGÈRE (nom, date, badges)
/// - `GET    /presets/<nom>`  → document complet
/// - `POST   /presets/<nom>`  → écrit/écrase (body = objet JSON complet)
/// - `DELETE /presets/<nom>`  → supprime
///
/// Le nom est sanitisé (alphanumériques unicode, `_`, `-`) avant de servir de
/// nom de fichier : aucun path traversal possible.
use axum::{extract::Path, http::StatusCode, response::IntoResponse, Json};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path as FsPath, PathBuf};
use std::time::UNIX_EPOCH;

/// Dossier de stockage : ~/ChordZIC/presets/
pub fn presets_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("ChordZIC").join("presets")
}

fn ensure_dir_in(root: &FsPath) -> std::io::Result<()> {
    fs::create_dir_all(root)
}

/// Sanitise un nom de preset en nom de fichier sûr (même logique que les
/// grilles : alphanumériques unicode + `_` + `-`, suites de `_` réduites,
/// bords retirés, repli « preset »).
pub fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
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
        "preset".to_string()
    } else {
        out
    }
}

/// Sécurise un nom reçu dans l'URL : sanitisation + refus des séparateurs de
/// chemin. Tolère le nom avec ou sans l'extension `.json`.
fn secure_path_name(name: &str) -> Option<String> {
    let name = name.strip_suffix(".json").unwrap_or(name);
    let safe = sanitize_name(name);
    if safe.contains('/') || safe.contains('\\') || safe.contains("..") {
        return None;
    }
    Some(safe)
}

// ─── Lecture ─────────────────────────────────────────────────────────────

/// Liste LÉGÈRE des presets (métadonnées + badges : pattern, groove, nombre
/// de pistes, kits utilisés) — triée par date décroissante.
pub fn list_in(root: &FsPath) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let file = entry.file_name().to_string_lossy().to_string();
        let Ok(content) = fs::read_to_string(&path) else { continue };
        let Ok(obj) = serde_json::from_str::<Value>(&content) else { continue };
        if !obj.is_object() {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(file.trim_end_matches(".json"))
            .to_string();
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // Kits utilisés par les pistes (badge UI : « 2 kits »).
        let mut kits: Vec<String> = Vec::new();
        if let Some(tracks) = obj.get("tracks").and_then(|v| v.as_array()) {
            for t in tracks {
                if let Some(k) = t.get("kit").and_then(|v| v.as_str()) {
                    if !k.is_empty() && !kits.iter().any(|x| x == k) {
                        kits.push(k.to_string());
                    }
                }
            }
        }
        out.push(json!({
            "file": file,
            "date": mtime,
            "name": name,
            "pattern": obj.get("pattern").and_then(|v| v.as_str()).unwrap_or(""),
            "groove": obj.get("groove").and_then(|v| v.as_str()).unwrap_or(""),
            "tracks": obj.get("tracks").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
            "kits": kits,
            "factory": obj.get("factory").and_then(|v| v.as_bool()).unwrap_or(false),
        }));
    }
    out.sort_by(|a, b| {
        b["date"].as_i64().unwrap_or(0).cmp(&a["date"].as_i64().unwrap_or(0))
    });
    out
}

/// Charge un preset COMPLET (Value JSON).
pub fn load_in(root: &FsPath, name: &str) -> Option<Value> {
    let safe = secure_path_name(name)?;
    let path = root.join(format!("{safe}.json"));
    let content = fs::read_to_string(path).ok()?;
    let obj: Value = serde_json::from_str(&content).ok()?;
    obj.is_object().then_some(obj)
}

/// Écrit/écrase un preset. Renvoie le nom de fichier sanitisé utilisé.
pub fn save_in(root: &FsPath, name: &str, doc: &Value) -> Result<String, String> {
    if !doc.is_object() {
        return Err("body JSON objet attendu".to_string());
    }
    let safe = secure_path_name(name).ok_or_else(|| "nom invalide".to_string())?;
    ensure_dir_in(root).map_err(|e| format!("dossier inaccessible : {e}"))?;
    let mut doc = doc.clone();
    doc["name"] = json!(name);
    doc["file"] = json!(format!("{safe}.json"));
    if doc.get("savedAt").and_then(|v| v.as_str()).is_none() {
        doc["savedAt"] = json!(crate::grilles::iso_now());
    }
    let content = serde_json::to_string_pretty(&doc).map_err(|e| format!("sérialisation : {e}"))?;
    fs::write(root.join(format!("{safe}.json")), content).map_err(|e| format!("écriture : {e}"))?;
    Ok(safe)
}

/// Supprime un preset.
pub fn delete_in(root: &FsPath, name: &str) -> Result<(), String> {
    let safe = secure_path_name(name).ok_or_else(|| "nom invalide".to_string())?;
    let path = root.join(format!("{safe}.json"));
    if !path.exists() {
        return Err("preset introuvable".to_string());
    }
    fs::remove_file(path).map_err(|e| format!("suppression : {e}"))
}

// ─── Handlers HTTP ───────────────────────────────────────────────────────

/// GET /presets — liste légère.
pub async fn list_presets() -> impl IntoResponse {
    (StatusCode::OK, Json(json!(list_in(&presets_dir()))))
}

/// GET /presets/<nom> — document complet.
pub async fn get_preset(Path(name): Path<String>) -> impl IntoResponse {
    match load_in(&presets_dir(), &name) {
        Some(v) => (StatusCode::OK, Json(v)).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"ok": false, "error": "preset introuvable"}))).into_response(),
    }
}

/// POST /presets/<nom> — écrit/écrase le preset.
pub async fn save_preset(Path(name): Path<String>, Json(body): Json<Value>) -> impl IntoResponse {
    match save_in(&presets_dir(), &name, &body) {
        Ok(file) => (StatusCode::OK, Json(json!({"ok": true, "file": file}))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": e}))).into_response(),
    }
}

/// DELETE /presets/<nom> — supprime.
pub async fn delete_preset(Path(name): Path<String>) -> impl IntoResponse {
    match delete_in(&presets_dir(), &name) {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({"ok": false, "error": e}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chordzic_presets_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn sanitize_name_equivaut_a_la_logique_frontend() {
        assert_eq!(sanitize_name("Reggae Cool"), "Reggae_Cool");
        assert_eq!(sanitize_name("Jazz Trio!"), "Jazz_Trio");
        assert_eq!(sanitize_name("  preset  "), "preset");
        assert_eq!(sanitize_name("???"), "preset");
        assert_eq!(sanitize_name("a___b"), "a_b");
    }

    #[test]
    fn secure_path_name_neutralise_les_chemins() {
        for evil in ["../etc", "a/b", "a\\b", "..", "../../etc/passwd"] {
            let safe = secure_path_name(evil).expect("toujours sanitisable");
            assert!(!safe.contains('/'));
            assert!(!safe.contains('\\'));
            assert!(!safe.contains(".."));
        }
        assert_eq!(secure_path_name("Reggae.json"), Some("Reggae".to_string()));
    }

    #[test]
    fn cycle_save_load_list_delete() {
        let root = tmp_root("crud");
        let doc = json!({
            "type": "chordZIC-preset",
            "version": 1,
            "name": "Reggae Cool",
            "pattern": "reggae",
            "groove": "binaire",
            "tracks": [
                {"channel": 9, "label": "Drums", "kit": "ZicKit"},
                {"channel": 1, "label": "Percus", "drums": true, "kit": "LegoelandKit"},
            ],
        });
        let file = save_in(&root, "Reggae Cool", &doc).expect("sauvegarde");
        assert_eq!(file, "Reggae_Cool");
        assert!(root.join("Reggae_Cool.json").exists());

        // Liste légère : badges pattern/groove/kits
        let list = list_in(&root);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], "Reggae Cool");
        assert_eq!(list[0]["pattern"], "reggae");
        assert_eq!(list[0]["tracks"], 2);
        assert_eq!(list[0]["kits"].as_array().unwrap().len(), 2);
        assert!(list[0]["date"].as_i64().unwrap() > 0);

        // Chargement complet + savedAt auto
        let loaded = load_in(&root, "Reggae Cool").expect("chargement");
        assert_eq!(loaded["groove"], "binaire");
        assert!(loaded["savedAt"].as_str().is_some());
        assert_eq!(loaded["file"], "Reggae_Cool.json");

        // Suppression puis 404
        assert!(delete_in(&root, "Reggae Cool").is_ok());
        assert!(load_in(&root, "Reggae Cool").is_none());
        assert!(delete_in(&root, "Reggae Cool").is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn save_refuse_un_body_non_objet() {
        let root = tmp_root("badbody");
        assert!(save_in(&root, "X", &json!("texte")).is_err());
        assert!(load_in(&root, "X").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_sur_dossier_absent_est_vide() {
        let root = tmp_root("absent");
        assert!(list_in(&root).is_empty());
        assert!(load_in(&root, "rien").is_none());
    }
}
