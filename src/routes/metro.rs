//! Routes du CLIC (mode rendu) et du MÉTRONOME externe + décomptes de
//! lecture (`navig-click-*`, `metro-*`).
//!
//! Extraites de `main.rs` (découpage du 24/09/2026, « 67 routes → modules par
//! domaine ») — logique inchangée.

use axum::{
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    Json,
};

use crate::calib;
use crate::click;
use crate::metro;
use crate::util;
use crate::state::AppState;

pub(crate) async fn get_click(State(s): State<AppState>) -> impl IntoResponse {
    let c = click::load(&s.click);
    let cfg = serde_json::json!({
        "volume": c.volume,
        "accent": c.accent,
        "sound": c.sound,
        "sound_name": click::sound_name(c.sound),
        "in_render": c.in_render,
        "out_device": c.out_device,
        "delay_ms": c.delay_ms,
        "sounds": [
            { "id": 0, "name": "Métronome GM" },
            { "id": 1, "name": "Woodblock" },
            { "id": 2, "name": "Agogo" },
            { "id": 3, "name": "Taiko" },
        ],
    });
    (StatusCode::OK, axum::Json(cfg))
}

#[derive(serde::Deserialize)]
pub(crate) struct ClickReq {
    volume: Option<u8>,
    accent: Option<bool>,
    sound: Option<u8>,
    in_render: Option<bool>,
    out_device: Option<String>,
    delay_ms: Option<i32>,
}

/// POST /click — met à jour la config de la piste de clic.
pub(crate) async fn post_click(State(s): State<AppState>, Json(b): Json<ClickReq>) -> impl IntoResponse {
    let st = &s.click;
    if let Some(v) = b.volume {
        st.volume.store(v.min(100), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = b.accent {
        st.accent.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = b.sound {
        st.sound.store(v.min(3), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = b.in_render {
        st.in_render.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(d) = b.out_device {
        let d2 = if d.is_empty() { None } else { Some(d) };
        *st.out_device.lock().unwrap() = d2;
    }
    if let Some(v) = b.delay_ms {
        st.delay_ms.store(v.clamp(-200, 200), std::sync::atomic::Ordering::Relaxed);
    }
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

#[derive(serde::Deserialize)]
pub(crate) struct ClickStartReq {
    file: String,           // nom du fichier /rendered/<file> (clic)
    device: Option<String>, // sortie dédiée (None = défaut)
    start_in_ms: u64,       // délai avant lecture (handshake avec le navigateur)
}

/// POST /navig-click-start — le serveur joue le clic séparé sur la sortie
/// choisie, synchronisé avec le démarrage du navigateur (start_in_ms).
pub(crate) async fn navig_click_start(State(s): State<AppState>, Json(b): Json<ClickStartReq>) -> impl IntoResponse {
    let dir = std::env::temp_dir().join("chordj_rendered");
    let path = dir.join(&b.file);
    if !path.exists() {
        return (StatusCode::NOT_FOUND, "Clic introuvable").into_response();
    }
    let delay = s.click.delay_ms.load(std::sync::atomic::Ordering::Relaxed);
    match click::play_click_wav(path.to_str().unwrap_or(""), b.device, b.start_in_ms, delay) {
        Ok(()) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Clic : {}", e)).into_response(),
    }
}

/// POST /navig-click-stop — arrête le clic séparé (ou la lecture double canaux).
pub(crate) async fn navig_click_stop() -> impl IntoResponse {
    click::stop_click();
    click::stop_dual();
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

// ─── Métronome EXTERNE « tempo » (metro1.2.py) ─────────────────────────────
//
// Le bouton du transport lance le métronome standalone d'Eric sur le tempo et
// la signature DU MORCEAU (wrapper `tempo` → venv + priorité SCHED_FIFO).
// Re-cliquer l'arrête. C'est un programme audio INDÉPENDANT : pas de synchro
// avec l'horloge du morceau (la piste de clic du rendu, c'est `click.rs`).

#[derive(serde::Deserialize)]
pub(crate) struct MetroReq {
    /// Tempo du morceau (BPM).
    bpm: f64,
    /// Signature rythmique du morceau (ex. « 4/4 »).
    signature: String,
    /// Fenêtre du script (visualiseur pygame) — défaut : non (clic seul).
    #[serde(default)]
    visual: bool,
    /// Sortie audio ciblée : node.name d'un sink PipeWire (route
    /// GET /metro-devices). Absent/vide = sortie par défaut du système.
    #[serde(default)]
    sink: Option<String>,
    /// Volume du clic (0-100) — défaut 100.
    #[serde(default)]
    volume: Option<u8>,
    /// Heure ABSOLUE (ms Unix) du premier clic (synchro décompte REC).
    #[serde(default)]
    start_epoch_ms: Option<u64>,
    /// Le métronome appartient à une session d'enregistrement → il s'arrête
    /// avec elle (fin de prise / stop).
    #[serde(default)]
    rec: Option<bool>,
    /// Résout la commande SANS rien lancer (diagnostic / tests).
    #[serde(default)]
    dry_run: bool,
}

/// POST /metro-start — lance le métronome externe (tempo + signature + volume,
/// sur la sortie audio choisie).
pub(crate) async fn metro_start(State(s): State<AppState>, Json(b): Json<MetroReq>) -> impl IntoResponse {
    let volume = b.volume.unwrap_or(100);
    let sink = b.sink.filter(|v| !v.trim().is_empty());
    match s.metro.start(
        b.bpm, &b.signature, b.visual, sink, volume,
        b.start_epoch_ms, b.rec.unwrap_or(false), b.dry_run,
    ) {
        Ok(i) => (StatusCode::OK, axum::Json(i)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

/// POST /metro-stop — arrête le métronome (le nôtre ou celui lancé au clavier).
pub(crate) async fn metro_stop(State(s): State<AppState>) -> impl IntoResponse {
    let n = s.metro.stop();
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "stopped": n })))
}

/// GET /metro-state — état du métronome (l'UI du bouton s'aligne dessus).
pub(crate) async fn metro_state(State(s): State<AppState>) -> impl IntoResponse {
    axum::Json(s.metro.info())
}

/// GET /metro-sync — synchro réelle du dernier lancement (fichier marqueur du
/// script) : heures de disponibilité et du PREMIER clic → écart mesuré.
pub(crate) async fn metro_sync() -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "sync": metro::lire_sync(),
        "now_epoch_ms": util::epoch_ms(),
    }))
}

/// GET /metro-devices — sorties audio proposées pour le clic (sinks PipeWire :
/// piano, casque…). Liste vide si PipeWire indisponible → l'UI propose « défaut ».
pub(crate) async fn metro_devices() -> impl IntoResponse {
    axum::Json(serde_json::json!({ "sinks": metro::list_sinks() }))
}

// ─── AUTO-CALIBRATION ACOUSTIQUE (« Calibrer ») ─────────────────────────────
//
// Le clic du métronome (PyAudio/PipeWire) et le morceau (Web Audio) passent par
// DEUX chemins audio : leurs latences diffèrent. Chrome déclare
// `ctx.outputLatency = 32 ms` alors que le chemin réel est ≈ 100 ms (mesuré) →
// seule une mesure ACOUSTIQUE est fiable. Voir `src/calib.rs` pour le principe.

#[derive(serde::Deserialize)]
pub(crate) struct CalibReq {
    /// Tempo du clic (BPM).
    bpm: f64,
    /// Signature du clic (ex. « 4/4 »).
    signature: String,
    /// Sortie audio à capturer (node.name d'un sink) — vide/absent = défaut.
    #[serde(default)]
    sink: Option<String>,
    /// Volume du clic de calibration (0-100), défaut 80.
    #[serde(default)]
    volume: Option<u8>,
    /// Échéance ABSOLUE (ms Unix) du 1er clic du métronome — fournie par l'app :
    /// elle doit planifier son PROPRE clic (4 kHz) à `web_epoch_ms` AVANT que
    /// cette réponse n'arrive (la capture dure plusieurs secondes).
    metro_epoch_ms: u64,
    /// Échéance ABSOLUE (ms Unix) du burst 4 kHz émis par l'app.
    web_epoch_ms: u64,
}

/// POST /metro-calibrate — capture la sortie pendant un clic du métronome ET un
/// burst 4 kHz de l'app, puis renvoie l'écart mesuré (`comp_ms`). BLOQUANT le
/// temps de la capture (2-5 s).
pub(crate) async fn metro_calibrate(State(s): State<AppState>, Json(b): Json<CalibReq>) -> impl IntoResponse {
    if !(metro::BPM_MIN..=metro::BPM_MAX).contains(&b.bpm) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({
            "error": format!("Tempo hors bornes ({:.0}–{:.0} BPM)", metro::BPM_MIN, metro::BPM_MAX)
        }))).into_response();
    }
    if !metro::signature_valide(&b.signature) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({
            "error": "Signature invalide (attendu N/M, ex. 4/4, 6/8, 7/8)"
        }))).into_response();
    }
    let now = util::epoch_ms();
    let duree = match calib::duree_capture(b.metro_epoch_ms, b.web_epoch_ms, now, b.bpm) {
        Ok(d) => d,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    };
    let sink = b.sink.clone().filter(|v| !v.trim().is_empty());
    let volume = b.volume.unwrap_or(80).min(100);
    let (bpm, sig) = (b.bpm, b.signature.clone());
    let (m_epoch, w_epoch) = (b.metro_epoch_ms, b.web_epoch_ms);
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let source = match calib::source_capture(sink.as_deref()) {
            Some(src) => src,
            None => {
                return calib::CalibResult {
                    ok: false,
                    erreur: Some("sortie audio introuvable (pw-dump / wpctl indisponibles ?)".into()),
                    ..Default::default()
                }
            }
        };
        let st_metro = st.clone();
        let st_stop = st.clone();
        calib::calibrer(
            m_epoch,
            w_epoch,
            duree,
            &source,
            bpm,
            move |epoch| {
                st_metro
                    .metro
                    .start(bpm, &sig, false, sink.clone(), volume, Some(epoch), false, false)
                    .map(|_| ())
            },
            move || st_stop.metro.stop(),
        )
    })
    .await;
    match res {
        Ok(r) => (StatusCode::OK, Json(r)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("calibration interrompue : {e}") })),
        )
            .into_response(),
    }
}
