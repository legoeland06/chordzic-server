//! Routes « apprentissage » — corpus d'exemples + profil de règles appris.
//!
//! - `GET    /corpus`            → liste des fichiers du corpus (métadonnées)
//! - `POST   /corpus`            → INGÈRE un fichier JSON (body = document
//!                                 complet + `name`) puis RÉ-APPREND
//! - `DELETE /corpus/<nom>`      → retire un fichier du corpus puis ré-apprend
//! - `POST   /learn`             → ré-apprend depuis tout le corpus
//! - `GET    /rules`             → profil courant + état d'activation
//! - `POST   /rules-enabled`     → active/désactive le profil appris
//! - `DELETE /rules`             → efface le profil appris (retour défauts)
//!
//! RÉSILIENCE : toute opération renvoie un rapport (fichiers écartés inclus)
//! sans jamais faire échouer le serveur. Le profil est écrit de façon atomique.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;

use crate::learn::{self, RulesFile};
use crate::state::AppState;

/// Écrit un document dans le corpus (atomique), sous le dossier du STYLE.
/// Renvoie le nom de fichier sûr.
fn write_corpus_doc(safe: &str, style: &str, doc: &Value) -> Result<(), String> {
    let dir = learn::style_dir(style);
    fs::create_dir_all(&dir).map_err(|e| format!("dossier corpus : {e}"))?;
    let path = dir.join(format!("{safe}.json"));
    let content = serde_json::to_string_pretty(doc).map_err(|e| format!("sérialisation : {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content).map_err(|e| format!("écriture : {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("renommage : {e}"))?;
    Ok(())
}

/// Applique un nouvel apprentissage au profil partagé et renvoie un rapport.
fn relearn(state: &AppState) -> Value {
    let profile = learn::learn();
    // La couche de base des SECTIONS suit le corpus : on réinstalle les
    // profils dérivés à chaque apprentissage.
    crate::render::set_section_profiles(learn::compute_section_profiles(&profile));
    let mut rules = state.rules.lock().unwrap();
    rules.version = learn::PROFILE_VERSION;
    rules.profile = profile;
    learn::set_active(
        if rules.enabled { Some(rules.profile.clone()) } else { None },
        rules.manual_weight,
        rules.influence,
        rules.influence_full_measures,
    );
    let report = rules_summary(&rules);
    match learn::save_rules(&rules) {
        Ok(()) => report,
        Err(e) => {
            eprintln!("[learn] ⚠️ sauvegarde impossible : {e}");
            let mut r = report;
            r["saved"] = json!(false);
            r["saveError"] = json!(e);
            r
        }
    }
}

/// Résumé du profil (sans les motifs, trop volumineux pour un listing).
fn rules_summary(rules: &RulesFile) -> Value {
    let styles: Vec<Value> = rules
        .profile
        .styles
        .iter()
        .map(|(k, s)| {
            json!({
                "key": k,
                "pattern": s.pattern,
                "groove": s.groove,
                "files": s.files,
                "measures": s.measures,
                "channels": s.channels.iter().map(|(c, m)| json!({
                    "channel": c,
                    "totalNotes": m.total_notes,
                    "manualNotes": m.manual_notes,
                    "autoNotes": m.auto_notes,
                    "measures": m.measures,
                    "measuresTerrain": m.measures_terrain,
                    "hits": m.hits.len(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "ok": true,
        "saved": true,
        "version": rules.profile.version,
        "enabled": rules.enabled,
        "manualWeight": rules.manual_weight,
        "influence": rules.influence,
        "fullMeasures": rules.influence_full_measures,
        "generatedAt": rules.profile.generated_at,
        "corpusHash": rules.profile.corpus_hash,
        "filesAnalyzed": rules.profile.files_analyzed,
        "filesSkipped": rules.profile.files_skipped,
        "styles": styles,
    })
}

// ─── GET /corpus ─────────────────────────────────────────────────────────
pub(crate) async fn list_corpus() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "ok": true, "files": learn::list_corpus() })))
}

// ─── POST /corpus ────────────────────────────────────────────────────────
/// Ingère un document JSON dans le corpus puis ré-apprend.
pub(crate) async fn add_corpus(State(state): State<AppState>, Json(body): Json<Value>) -> impl IntoResponse {
    if !body.is_object() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "body JSON objet attendu" })),
        );
    }
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("exemple").to_string();
    let style = body
        .get("pattern")
        .and_then(|v| v.as_str())
        .or_else(|| body.get("style").and_then(|v| v.as_str()))
        .unwrap_or("inconnu")
        .to_string();
    let Some(safe) = learn::secure_name(&name) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "nom invalide" })),
        );
    };
    if let Err(e) = write_corpus_doc(&safe, &style, &body) {
        eprintln!("[learn] écriture corpus impossible : {e}");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        );
    }
    println!("[learn] 📥 exemple ajouté au corpus : {style}/{safe}.json");
    let mut report = relearn(&state);
    report["file"] = json!(format!("{safe}.json"));
    report["style"] = json!(style);
    (StatusCode::OK, Json(report))
}

// ─── DELETE /corpus/<nom> ────────────────────────────────────────────────
pub(crate) async fn delete_corpus(State(state): State<AppState>, Path(name): Path<String>) -> impl IntoResponse {
    let Some(safe) = learn::secure_name(&name) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "nom invalide" })),
        );
    };
    let path = match learn::find_corpus_file(&name) {
        Some((_, p)) => p,
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": "fichier introuvable" })),
            );
        }
    };
    if let Err(e) = fs::remove_file(&path) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("suppression : {e}") })),
        );
    }
    println!("[learn] 🗑️ exemple retiré du corpus : {safe}.json");
    let mut report = relearn(&state);
    report["file"] = json!(format!("{safe}.json"));
    (StatusCode::OK, Json(report))
}

// ─── POST /learn ─────────────────────────────────────────────────────────
pub(crate) async fn run_learn(State(state): State<AppState>) -> impl IntoResponse {
    let report = relearn(&state);
    println!(
        "[learn] 🎓 apprentissage : {} fichier(s) analysé(s), {} style(s)",
        report["filesAnalyzed"].as_u64().unwrap_or(0),
        report["styles"].as_array().map(|a| a.len()).unwrap_or(0)
    );
    (StatusCode::OK, Json(report))
}

// ─── GET /rules ──────────────────────────────────────────────────────────
/// Profil COURANT (détail complet, motifs inclus) + état d'activation.
pub(crate) async fn get_rules(State(state): State<AppState>) -> impl IntoResponse {
    let rules = state.rules.lock().unwrap().clone();
    (StatusCode::OK, Json(json!({ "ok": true, "rules": rules })))
}

// ─── GET /rules-report ───────────────────────────────────────────────
/// RAPPORT DIFFÉRENTIEL : profil appris vs ce que le moteur génère aujourd'hui
/// (référence en dur), avec un texte lisible prêt à afficher.
pub(crate) async fn rules_report(State(state): State<AppState>) -> impl IntoResponse {
    let profile = state.rules.lock().unwrap().profile.clone();
    (StatusCode::OK, Json(learn::build_report(&profile)))
}

// ─── POST /rules-enabled ─────────────────────────────────────────────────
#[derive(Deserialize)]
pub(crate) struct EnabledReq {
    enabled: bool,
    /// Pondération des notes manuelles (vérité terrain), en % — optionnel.
    #[serde(default)]
    manual_weight: Option<u32>,
}

pub(crate) async fn set_rules_enabled(
    State(state): State<AppState>,
    Json(req): Json<EnabledReq>,
) -> impl IntoResponse {
    let mut rules = state.rules.lock().unwrap();
    rules.enabled = req.enabled;
    if let Some(w) = req.manual_weight {
        rules.manual_weight = w;
    }
    learn::set_active(
        if rules.enabled { Some(rules.profile.clone()) } else { None },
        rules.manual_weight,
        rules.influence,
        rules.influence_full_measures,
    );
    let report = match learn::save_rules(&rules) {
        Ok(()) => json!({ "ok": true, "enabled": rules.enabled, "manualWeight": rules.manual_weight }),
        Err(e) => json!({ "ok": false, "error": e }),
    };
    (StatusCode::OK, Json(report))
}

/// Corps de POST /rules-influence : influence manuelle (%) et/ou seuil de
/// saturation (mesures). `{"auto": true}` = mode AUTOMATIQUE (gradué par les
/// données) ; `{"influence": 40}` = fixe. Règle Eric 05/10/2026.
#[derive(serde::Deserialize)]
pub(crate) struct InfluenceReq {
    #[serde(default)]
    auto: Option<bool>,
    #[serde(default)]
    influence: Option<u32>,
    #[serde(default)]
    full_measures: Option<u32>,
}

/// POST /rules-influence — règle l'INFLUENCE du profil sur le moteur.
pub(crate) async fn set_rules_influence(
    State(state): State<AppState>,
    Json(req): Json<InfluenceReq>,
) -> impl IntoResponse {
    let mut rules = state.rules.lock().unwrap();
    match (req.auto, req.influence) {
        (Some(true), _) => rules.influence = None,
        (_, Some(p)) => rules.influence = Some(p.min(100)),
        _ => {}
    }
    if let Some(full) = req.full_measures {
        rules.influence_full_measures = full.min(1_000_000);
    }
    learn::set_active(
        if rules.enabled { Some(rules.profile.clone()) } else { None },
        rules.manual_weight,
        rules.influence,
        rules.influence_full_measures,
    );
    let report = match learn::save_rules(&rules) {
        Ok(()) => json!({
            "ok": true,
            "influence": rules.influence,
            "fullMeasures": rules.influence_full_measures,
        }),
        Err(e) => json!({ "ok": false, "error": e }),
    };
    (StatusCode::OK, Json(report))
}

// ─── DELETE /rules ───────────────────────────────────────────────────────
/// Efface le profil appris (retour aux règles historiques).
pub(crate) async fn clear_rules(State(state): State<AppState>) -> impl IntoResponse {
    let mut rules = state.rules.lock().unwrap();
    *rules = RulesFile { version: learn::PROFILE_VERSION, ..Default::default() };
    learn::set_active(None, 100, None, 6000);
    let report = match learn::save_rules(&rules) {
        Ok(()) => json!({ "ok": true, "cleared": true }),
        Err(e) => json!({ "ok": false, "error": e }),
    };
    (StatusCode::OK, Json(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_corpus_doc_atomique() {
        // $HOME est partagé entre tests → même verrou que les autres suites.
        let _guard = crate::live_instrument::HOME_LOCK.lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let prev = std::env::var("HOME").ok();
        std::env::set_var("HOME", tmp.path());
        let ok = write_corpus_doc("exemple", "reggae", &json!({"name": "exemple", "pattern": "reggae"}));
        assert!(ok.is_ok(), "écriture atomique");
        assert!(tmp.path().join("ChordZIC/corpus/reggae/exemple.json").exists());
        assert!(
            !tmp.path().join("ChordZIC/corpus/reggae/exemple.json.tmp").exists(),
            "le fichier temporaire est renommé"
        );
        match prev {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
    }
}
