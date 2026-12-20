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

/// POST /audio-stretch — étire un bloc audio SANS changer le pitch (WSOLA).
///
/// Corps : { file, src_start_sec, src_end_sec, ratio }.
/// Lit la fenêtre source du WAV stocké, l'étire du facteur ratio (durée ×
/// ratio, bornes 0.25–4.00), écrit un NOUVEAU WAV dans ~/ChordZIC/audio/ et
/// renvoie { ok, file, duration_sec, ratio }. L'original reste intact.
#[derive(serde::Deserialize)]
pub(crate) struct AudioStretchReq {
    file: String,
    #[serde(default)]
    src_start_sec: f64,
    #[serde(default)]
    src_end_sec: f64,
    ratio: f64,
}

pub(crate) async fn audio_stretch(Json(b): Json<AudioStretchReq>) -> impl IntoResponse {
    let err = |code: StatusCode, msg: String| {
        (code, Json(serde_json::json!({ "ok": false, "error": msg }))).into_response()
    };
    let Some(path) = audio::path_for(&b.file) else {
        return err(StatusCode::BAD_REQUEST, "nom de fichier invalide".into());
    };
    let bytes = match std::fs::read(&path) {
        Ok(v) => v,
        Err(_) => return err(StatusCode::NOT_FOUND, "piste audio introuvable".into()),
    };
    let wav = match crate::audio_stretch::decode(&bytes) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, format!("lecture WAV impossible : {e}")),
    };
    let out = match crate::audio_stretch::stretch_window(&wav, b.src_start_sec, b.src_end_sec, b.ratio) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let duration_sec = out.duration_sec();
    let wav_bytes = match crate::audio_stretch::encode(&out) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("encodage WAV impossible : {e}")),
    };
    let tag = format!("{:.2}", b.ratio).replace('.', "_");
    let name = match audio::save(&wav_bytes, &format!("stretch_{tag}")) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    (StatusCode::OK, Json(serde_json::json!({
        "ok": true,
        "file": name,
        "duration_sec": duration_sec,
        "ratio": b.ratio,
    }))).into_response()
}

// ─── POST /detect-tempo ─────────────────────────────────────────────────────
/// Détecte le tempo d'une piste audio enregistrée dans ~/ChordZIC/audio/
/// avec **beat_this** (venv Python dédié). Le BPM est calculé depuis
/// l'intervalle médian entre les temps prédits.
///
/// Variables d'env : CHORDZIC_TEMPO_PYTHON (défaut venv chordzic-tempo)
/// et CHORDZIC_TEMPO_SCRIPT (défaut scripts/detect_tempo.py du dépôt).
#[derive(serde::Deserialize)]
pub(crate) struct DetectTempoReq {
    /// Nom de fichier stocké (audio_<ts>_<nom>.wav) — validé par audio::path_for.
    file: String,
}

static TEMPO_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, (u64, serde_json::Value)>>,
> = std::sync::OnceLock::new();

pub(crate) async fn detect_tempo(Json(b): Json<DetectTempoReq>) -> impl IntoResponse {
    let Some(path) = audio::path_for(&b.file) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "nom de fichier invalide" })),
        )
            .into_response();
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "piste audio introuvable" })),
        )
            .into_response();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cache = TEMPO_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some((m, v)) = g.get(&b.file) {
            if *m == mtime {
                return (StatusCode::OK, Json(v.clone())).into_response();
            }
        }
    }

    let python = std::env::var("CHORDZIC_TEMPO_PYTHON")
        .unwrap_or_else(|_| "/home/legoeland/Dev/chordzic-tempo-venv/bin/python".into());
    let script = std::env::var("CHORDZIC_TEMPO_SCRIPT").unwrap_or_else(|_| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("scripts")
            .join("detect_tempo.py")
            .to_string_lossy()
            .into_owned()
    });

    let fut = tokio::process::Command::new(&python)
        .arg(&script)
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output();
    let out = match tokio::time::timeout(std::time::Duration::from_secs(180), fut).await {
        Err(_) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                Json(serde_json::json!({ "ok": false, "error": "détection du tempo : délai dépassé (180 s)" })),
            )
                .into_response();
        }
        Ok(Err(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": format!("lancement du détecteur impossible : {e}")
                })),
            )
                .into_response();
        }
        Ok(Ok(o)) => o,
    };

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match serde_json::from_str::<serde_json::Value>(&stdout) {
        Ok(mut v) if v.get("ok").and_then(|x| x.as_bool()) == Some(true) => {
            v["file"] = serde_json::json!(b.file);
            if let Ok(mut g) = cache.lock() {
                g.insert(b.file.clone(), (mtime, v.clone()));
            }
            (StatusCode::OK, Json(v)).into_response()
        }
        Ok(v) => (StatusCode::UNPROCESSABLE_ENTITY, Json(v)).into_response(),
        Err(_) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let tail: Vec<&str> = err.lines().rev().take(4).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": format!("réponse du détecteur illisible : {}", tail.join(" | "))
                })),
            )
                .into_response()
        }
    }
}

