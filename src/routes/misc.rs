//! Routes diverses : page d'accueil, catalogue des variables reggae, TTS (Piper).
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

#[cfg(not(feature = "standalone"))]
use axum::response::Html;
use axum::{
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};
use serde::Deserialize;

/// GET / — Page d'accueil.
///
/// En mode standalone (frontend embarqué), cette route n'est pas utilisée
/// car tout le routage frontend est géré par `frontend_embed::serve`.
/// En mode dev, elle sert le vieil index.html statique.
#[cfg(not(feature = "standalone"))]
pub(crate) async fn idx() -> impl IntoResponse {
    Html(include_str!("../../static/index.html"))
}

/// GET /click — config de la piste de clic (mode Navig).
/// GET /reggae-vars — valeurs par défaut (historiques) des paramètres de
/// variabilité du style reggae + les presets proposés. Le frontend les
/// charge pour construire son panneau de réglage (UX 14/09/2026).
pub(crate) async fn get_reggae_vars() -> impl IntoResponse {
    let presets: Vec<serde_json::Value> = crate::reggae::PRESETS
        .iter()
        .map(|(k, label, v)| serde_json::json!({ "key": k, "label": label, "vars": v }))
        .collect();
    // SOURCE UNIQUE des métadonnées d'UI : le frontend génère ses curseurs
    // (libellés, groupes, bornes, pas, unités, aides) depuis ce catalogue —
    // il ne recopie plus rien (même principe que GET /annotations).
    axum::Json(serde_json::json!({
        "defaults": crate::reggae::ReggaeVars::default(),
        "presets": presets,
        "fields": crate::reggae::fields_catalog(),
        "groups": crate::reggae::GROUPS,
    }))
}

/// GET /salsa-vars — catalogue de variabilité du style SALSA
/// (Eric 18/10/2026). Même contrat que /reggae-vars : défauts, presets,
/// champs et groupes — le frontend ne recopie aucune métadonnée.
pub(crate) async fn get_salsa_vars() -> impl IntoResponse {
    let presets: Vec<serde_json::Value> = crate::salsa::PRESETS
        .iter()
        .map(|(k, label, v)| serde_json::json!({ "key": k, "label": label, "vars": v }))
        .collect();
    axum::Json(serde_json::json!({
        "defaults": crate::salsa::SalsaVars::default(),
        "presets": presets,
        "fields": crate::salsa::fields_catalog(),
        "groups": crate::salsa::GROUPS,
    }))
}

/// GET /jazz-vars — catalogue de variabilité du style JAZZ (Eric 18/10/2026).
pub(crate) async fn get_jazz_vars() -> impl IntoResponse {
    let presets: Vec<serde_json::Value> = crate::jazz::PRESETS
        .iter()
        .map(|(k, label, v)| serde_json::json!({ "key": k, "label": label, "vars": v }))
        .collect();
    axum::Json(serde_json::json!({
        "defaults": crate::jazz::JazzVars::default(),
        "presets": presets,
        "fields": crate::jazz::fields_catalog(),
        "groups": crate::jazz::GROUPS,
    }))
}

/// POST /tts — synthèse vocale (Piper local) : le texte est envoyé au serveur
/// Piper (127.0.0.1:5000 par défaut — service systemd ; surchargeable via
/// l'env PIPER_URL) et le WAV est renvoyé au navigateur (même origine → pas de
/// CORS). Utilisé par l'aide intégrée (lecture des rubriques à voix haute).
#[derive(Deserialize)]
pub(crate) struct TtsReq {
    text: String,
}

/// Appelle le serveur Piper et retourne le WAV brut.
/// URL configurable (env PIPER_URL) — testable avec un serveur factice.
pub(crate) fn piper_synthesize(text: &str, url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let payload = serde_json::to_string(&serde_json::json!({ "text": text }))
        .map_err(|e| format!("encodage requête TTS : {e}"))?;
    let resp = ureq::post(url)
        .set("Content-Type", "application/json")
        .send_string(&payload)
        .map_err(|e| format!("Piper injoignable : {e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("lecture réponse Piper : {e}"))?;
    if bytes.is_empty() {
        return Err("réponse Piper vide".into());
    }
    Ok(bytes)
}

pub(crate) async fn tts(Json(b): Json<TtsReq>) -> impl IntoResponse {
    let url = std::env::var("PIPER_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:5000/synthesize".to_string());
    let text = b.text;
    match tokio::task::spawn_blocking(move || piper_synthesize(&text, &url))
        .await
        .unwrap_or_else(|e| Err(format!("tâche TTS interrompue : {e}")))
    {
        Ok(wav) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "audio/wav")],
            wav,
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, format!("TTS indisponible : {e}")).into_response(),
    }
}
