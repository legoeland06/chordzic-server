//! Routes KITS de batterie, PADS (échantillons jouables) et SOUNDFONT/drum-map.
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};

use crate::engine;
use crate::kits;
use crate::pads;
use crate::samples;
use crate::state::AppState;

/// GET /kits — liste des kits (nom + nombre d'échantillons).
pub(crate) async fn kits_list() -> impl IntoResponse {
    axum::Json(serde_json::json!(kits::list()))
}

/// GET /kit/<name> — mapping du kit (objet JSON `kit.json`).
pub(crate) async fn kit_load(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    match kits::load(&name) {
        Some(v) => (StatusCode::OK, axum::Json(v)).into_response(),
        None => (StatusCode::NOT_FOUND, "kit introuvable").into_response(),
    }
}

/// POST /kit/<name> — enregistre le mapping du kit (objet JSON).
pub(crate) async fn kit_save(
    axum::extract::Path(name): axum::extract::Path<String>,
    axum::Json(v): axum::Json<serde_json::Value>,
) -> impl IntoResponse {
    match kits::save(&name, &v) {
        Ok(()) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// DELETE /kit/<name> — supprime le kit entier (mapping + échantillons).
pub(crate) async fn kit_delete(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    match kits::delete(&name) {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// POST /kit/<name>/sample — import d'un échantillon du kit : body BRUT
/// (les octets du fichier), nom d'origine dans le header `x-filename`
/// (sert à valider l'extension : wav/mp3/ogg/flac/m4a/aiff).
pub(crate) async fn kit_upload(
    axum::extract::Path(name): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("sample.wav")
        .to_string();
    match kits::save_sample(&name, &fname, &body) {
        Ok(stored) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "ok": true, "file": stored })),
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// DELETE /kit/<name>/sample/<file> — retire un échantillon du kit.
pub(crate) async fn kit_delete_sample(
    axum::extract::Path((name, file)): axum::extract::Path<(String, String)>,
) -> impl IntoResponse {
    match kits::delete_sample(&name, &file) {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// POST /kit/<name>/duplicate — DUPLIQUE le kit <name> sous un nouveau nom
/// (body JSON `{ "name": "<nouveau>" }`). Copie le mapping ET les échantillons.
pub(crate) async fn kit_duplicate(
    axum::extract::Path(name): axum::extract::Path<String>,
    axum::Json(v): axum::Json<serde_json::Value>,
) -> impl IntoResponse {
    let to = v
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    match kits::duplicate(&name, &to) {
        Ok(()) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "ok": true, "name": to })),
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// GET /kit-file/<kit>/<file> — sert un échantillon de kit (audio/*).
pub(crate) async fn kit_file(
    axum::extract::Path((kit, file)): axum::extract::Path<(String, String)>,
) -> impl IntoResponse {
    let Some(p) = kits::sample_path(&kit, &file) else {
        return (StatusCode::NOT_FOUND, "échantillon introuvable").into_response();
    };
    match std::fs::read(&p) {
        Ok(data) => {
            let ct = kits::content_type(&kits::ext_of(&file));
            (StatusCode::OK, [(header::CONTENT_TYPE, ct)], data).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "échantillon introuvable").into_response(),
    }
}

/// Sert un fichier sample (~/samples/drums/<name>) au navigateur — utilisé
/// par la boucle sample du mode Navig (lecture Web Audio côté client).
pub(crate) async fn sample_file(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    // Sécurité : nom de fichier simple uniquement (pas de chemin)
    if name.contains('/') || name.contains("\\") || name.contains("..") {
        return (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response();
    }
    let dir = samples::drum_dir();
    match std::fs::read(std::path::Path::new(&dir).join(&name)) {
        Ok(data) => {
            let typ = if name.to_ascii_lowercase().ends_with(".wav") {
                "audio/wav"
            } else {
                "application/octet-stream"
            };
            (StatusCode::OK, [(header::CONTENT_TYPE, typ)], data).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "sample introuvable").into_response(),
    }
}

/// POST /pad-sample — import d'un sample (wav/mp3/ogg/flac/m4a/aiff) pour
/// les pads. Body BRUT (les octets du fichier), nom d'origine dans le
/// header `x-filename` (utilisé pour l'extension). Retourne le nom stocké.
pub(crate) async fn pad_upload(
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("sample.wav")
        .to_string();
    let ext = std::path::Path::new(&fname)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("wav")
        .to_string();
    match pads::save(&body, &ext) {
        Ok(name) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "name": name }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// GET /pad-samples — liste des samples importés pour les pads.
pub(crate) async fn pad_samples() -> impl IntoResponse {
    axum::Json(serde_json::json!(pads::list()))
}

/// GET /pad-sample/<name> — sert un sample de pad (content-type selon
/// l'extension).
pub(crate) async fn pad_sample(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    let Some(path) = pads::path_for(&name) else {
        return (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response();
    };
    match std::fs::read(&path) {
        Ok(data) => {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("wav");
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, pads::content_type(ext))],
                data,
            )
                .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "sample introuvable").into_response(),
    }
}

/// POST /pad-trigger — joue un sample de pad côté SERVEUR (ffplay, tous
/// formats, sortie audio du PC). Retrigger : le process du même fichier est
/// tué avant le nouveau spawn. `loop` (défaut vrai — mode loop par défaut
/// du 64-pad) : ffplay -loop 0, le sample boucle jusqu'au ■ Stop. Le
/// frontend choisit le chemin de lecture (navigateur Web Audio ou serveur).
#[derive(serde::Deserialize)]
pub(crate) struct PadTriggerReq {
    /// Nom du sample stocké (pad_*.ext) — validé côté serveur.
    file: String,
    /// Volume 0-100 (ffplay -volume).
    volume: Option<u8>,
    /// Boucle le sample en continu (défaut : vrai) — `loop` est un mot-clé
    /// Rust, le champ est `looping` (JSON : `loop`).
    #[serde(rename = "loop")]
    looping: Option<bool>,
}

pub(crate) async fn pad_trigger(State(s): State<AppState>, Json(b): Json<PadTriggerReq>) -> impl IntoResponse {
    match pads::trigger_pad(&b.file, b.volume.unwrap_or(100), b.looping.unwrap_or(true), &s.pad_players) {
        Ok(()) => StatusCode::OK.into_response(),
        Err(pads::PadPlayError::BadName) => (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response(),
        Err(pads::PadPlayError::NotFound) => (StatusCode::NOT_FOUND, "sample introuvable").into_response(),
        Err(pads::PadPlayError::Spawn(e)) => (StatusCode::INTERNAL_SERVER_ERROR, format!("lecture impossible : {e}")).into_response(),
    }
}

/// POST /pad-stop — coupe toutes les lectures serveur en cours (■ Stop).
pub(crate) async fn pad_stop(State(s): State<AppState>) -> impl IntoResponse {
    pads::stop_all_pads(&s.pad_players);
    StatusCode::OK.into_response()
}

/// GET /drum-map?path=<kit.sfz> — Mapping pitch → nom de percussion d'un kit
/// de batterie SFZ (sections commentées + key=). Affiché sur la marge du
/// Piano Roll quand une piste drums utilise ce kit.
pub(crate) async fn drum_map(
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let Some(path) = params.get("path") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"error": "paramètre path manquant"})),
        )
            .into_response();
    };
    match engine::parse_drum_sfz(path) {
        Ok(map) => axum::Json(
            map.iter()
                .map(|(pitch, name)| serde_json::json!({"pitch": pitch, "name": name}))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"error": e})),
        )
            .into_response(),
    }
}
