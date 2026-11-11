//! Session PARTAGÉE : document courant (grille sauvegardée) + révision.
//!
//! Modèle B : le document vit sur le serveur ; les postes le rejoignent et le
//! rechargent explicitement. Le canal WebSocket ne sert qu'à NOTIFIER un
//! changement (`session {name, revision}`), jamais à transporter le document.

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::AppState;

#[derive(Clone)]
pub struct SessionDoc {
    pub name: String,
    pub revision: u64,
    pub doc: Value,
}

#[derive(Deserialize)]
pub struct OpenReq {
    pub name: String,
}

#[derive(Deserialize)]
pub struct SetReq {
    pub name: Option<String>,
    pub doc: Value,
}

/// GET /session — document courant, ou `{empty:true}`.
pub async fn get_session(State(s): State<AppState>) -> impl IntoResponse {
    let g = s.session.lock().unwrap();
    match &*g {
        Some(sess) => (
            StatusCode::OK,
            Json(json!({ "name": sess.name, "revision": sess.revision, "doc": sess.doc })),
        )
            .into_response(),
        None => (StatusCode::OK, Json(json!({ "empty": true }))).into_response(),
    }
}

/// POST /session/open — publie une grille sauvegardée comme session courante.
pub async fn open_session(State(s): State<AppState>, Json(b): Json<OpenReq>) -> impl IntoResponse {
    let Some(doc) = crate::grilles::read_grille_doc(&b.name) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "grille introuvable" })),
        )
            .into_response();
    };
    let rev = {
        let mut g = s.session.lock().unwrap();
        let rev = g.as_ref().map(|x| x.revision).unwrap_or(0) + 1;
        *g = Some(SessionDoc { name: b.name.clone(), revision: rev, doc });
        rev
    };
    s.sync.publish(
        json!({ "type": "session", "name": b.name, "revision": rev }).to_string(),
    );
    (StatusCode::OK, Json(json!({ "ok": true, "name": b.name, "revision": rev })))
        .into_response()
}


/// POST /session/set — publie un DOCUMENT complet (ouverture/import côté client).
/// C'est ce qui permet « j'ouvre sur le PC → le Mac suit automatiquement ».
pub async fn set_session(State(s): State<AppState>, Json(b): Json<SetReq>) -> impl IntoResponse {
    if !b.doc.is_object() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "doc objet attendu" })))
            .into_response();
    }
    let name = b
        .name
        .or_else(|| b.doc.get("name").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(|| "session".to_string());
    let rev = {
        let mut g = s.session.lock().unwrap();
        let rev = g.as_ref().map(|x| x.revision).unwrap_or(0) + 1;
        *g = Some(SessionDoc { name: name.clone(), revision: rev, doc: b.doc });
        rev
    };
    s.sync.publish(
        json!({ "type": "session", "action": "open", "name": name, "revision": rev }).to_string(),
    );
    (StatusCode::OK, Json(json!({ "ok": true, "name": name, "revision": rev }))).into_response()
}
