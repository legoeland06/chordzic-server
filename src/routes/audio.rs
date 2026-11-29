//! Routes AUDIO : latence d'entrée, périphériques ALSA, upload/liste/service des pistes audio et des fichiers rendus.
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};

use crate::audio;
use crate::click;
use crate::state::AppState;

/// GET /rendered/<file> — Sert un WAV temporaire produit par le bounce
/// multitrack (mode PostProd). Le nom est strictement validé (anti
/// path traversal : uniquement alphanumérique, point, tiret, underscore).
pub(crate) async fn serve_rendered(axum::extract::Path(file): axum::extract::Path<String>) -> impl IntoResponse {
    use axum::http::HeaderMap;
    if file.is_empty()
        || !file.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    {
        return (StatusCode::BAD_REQUEST, "Nom invalide").into_response();
    }
    let path = std::env::temp_dir().join("chordj_rendered").join(&file);
    match std::fs::read(&path) {
        Ok(data) => {
            let mut headers = HeaderMap::new();
            headers.insert("Content-Type", "audio/wav".parse().unwrap());
            (StatusCode::OK, headers, data).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "Fichier introuvable").into_response(),
    }
}

/// GET /audio-devices — liste les sorties audio disponibles (cpal).
pub(crate) async fn audio_devices(State(s): State<AppState>) -> impl IntoResponse {
    let devs = click::list_output_devices();
    let current = s.click.out_device.lock().unwrap().clone();
    (StatusCode::OK, axum::Json(serde_json::json!({ "devices": devs, "current": current })))
}

pub(crate) async fn audio_device(State(s): State<AppState>, Json(b): Json<AudioDeviceReq>) -> impl IntoResponse {
    let d = if b.device.is_empty() { None } else { Some(b.device) };
    *s.click.out_device.lock().unwrap() = d;
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

/// POST /audio-device — change la sortie audio globale (vide = défaut système).
#[derive(serde::Deserialize)]
pub(crate) struct AudioDeviceReq {
    #[serde(default)]
    device: String,
}

/// POST /audio-upload — enregistre une piste audio enregistrée dans le
/// navigateur (WAV brut). Body BRUT (les octets du fichier), nom d'origine
/// dans le header `x-filename` (servira à la partie « nom » lisible ;
/// l'extension est TOUJOURS forcée en `.wav`). Retourne le nom stocké
/// (`audio_<timestamp>_<nom>.wav`).
pub(crate) async fn audio_upload(
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    match audio::save(&body, &fname) {
        Ok(name) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "name": name }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// GET /audio-files — liste des pistes audio enregistrées (tri date desc).
pub(crate) async fn audio_files() -> impl IntoResponse {
    axum::Json(serde_json::json!(audio::list()))
}

/// GET /audio-file/<name> — sert une piste audio enregistrée (audio/wav).
pub(crate) async fn audio_file(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    let Some(path) = audio::path_for(&name) else {
        return (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response();
    };
    match std::fs::read(&path) {
        Ok(data) => {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("wav");
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, audio::content_type(ext))],
                data,
            )
                .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "piste introuvable").into_response(),
    }
}

/// GET /audio-in-latency — compensation de latence de l'entrée audio (ms).
pub(crate) async fn audio_in_latency_get(State(s): State<AppState>) -> impl IntoResponse {
    let ms = s.audio_in_latency_ms.load(std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "ms": ms }))
}

/// POST /audio-in-latency — règle la compensation (0-500 ms).
#[derive(serde::Deserialize)]
pub(crate) struct AudioLatencyReq { ms: u32 }

pub(crate) async fn audio_in_latency_post(State(s): State<AppState>, Json(b): Json<AudioLatencyReq>) -> impl IntoResponse {
    let ms = b.ms.min(500);
    s.audio_in_latency_ms.store(ms, std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "ok": true, "ms": ms }))
}

/// POST /audio-gc — PLANIFIE (dry-run) ou SUPPRIME les WAV non référencés.
///
/// Corps : `{ keep?: string[], confirm?: bool, min_age_hours?: u64 }`.
/// - `keep` : fichiers de l'état en cours (prises non encore sauvegardées) ;
/// - `confirm: false` (défaut) → renvoie le plan sans rien supprimer ;
/// - `confirm: true` → supprime les orphelins du plan.
/// - `min_age_hours` (défaut 24) : protège les prises très récentes.
#[derive(serde::Deserialize)]
pub(crate) struct AudioGcReq {
    #[serde(default)]
    pub keep: Vec<String>,
    /// Manifeste des prises DU PROJET (audioTakes). Si vide → aucun candidat :
    /// jamais de purge globale implicite.
    #[serde(default)]
    pub takes: Vec<String>,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub min_age_hours: Option<u64>,
}

pub(crate) async fn audio_gc(Json(b): Json<AudioGcReq>) -> impl IntoResponse {
    let min_age = b.min_age_hours.unwrap_or(24);
    let refs = audio::referenced_files(&b.keep);
    let plan = audio::gc_plan_takes(&b.takes, &refs, min_age);
    let (deleted, freed) = if b.confirm {
        audio::gc_delete(&plan)
    } else {
        (0, 0)
    };
    axum::Json(serde_json::json!({
        "ok": true,
        "dry_run": !b.confirm,
        "count": plan.count,
        "bytes": plan.bytes,
        "files": plan.files,
        "deleted": deleted,
        "freed_bytes": freed,
        "min_age_hours": min_age,
    }))
}
