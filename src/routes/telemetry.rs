//! Télémétrie d'USAGE — LOCALE et minimale (demande Eric 07/10/2026).
//!
//! But : savoir **quels contrôles de l'interface sont réellement utilisés**
//! (boutons, curseurs, menus) pour guider les choix d'ergonomie. Le frontend
//! envoie des **compteurs agrégés** ; aucune donnée personnelle, aucun contenu,
//! aucun horodatage par événement — uniquement des **totaux par contrôle**.
//!
//! Stockage : `~/ChordZIC/telemetry/usage.json` (fichier local, lisible,
//! réinitialisable via `DELETE /telemetry`). Rien ne quitte la machine.
//!
//! - `POST /telemetry`  → ingère un LOT d'événements `{kind, id}` (compté)
//! - `GET  /telemetry`  → renvoie l'agrégat (compteurs + méta)
//! - `DELETE /telemetry`→ remet à zéro
//!
//! La clé d'un compteur est `kind|zone|label` (ex. `click|transport|▶ Play`).

use axum::{extract::Json, response::IntoResponse};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Nombre MAXIMAL de contrôles distincts suivis (garde-fou : un libellé
/// d'UI instable ne doit pas faire grossir le fichier sans borne).
const MAX_KEYS: usize = 4000;
/// Taille maximale d'un lot accepté (anti-abus / anti-emballement).
const MAX_BATCH: usize = 1000;

fn dir() -> PathBuf {
    // Surcharge (tests) : CHORDZIC_TELEMETRY_DIR isole l'écriture dans un dossier
    // temporaire pour ne JAMAIS toucher les compteurs réels.
    if let Ok(d) = std::env::var("CHORDZIC_TELEMETRY_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("ChordZIC").join("telemetry")
}
fn file() -> PathBuf {
    dir().join("usage.json")
}

/// Agrégat persistant (compteurs par contrôle).
#[derive(Serialize, Deserialize, Default)]
pub struct Usage {
    /// Version du schéma (évolutif).
    pub schema: u32,
    /// Nombre TOTAL d'événements comptés.
    pub events: u64,
    /// Premier / dernier événement (ms epoch) — fenêtre d'observation.
    pub first_ms: u64,
    pub last_ms: u64,
    /// `kind|zone|label` → nombre d'occurrences.
    pub counters: BTreeMap<String, u64>,
}

fn load() -> Usage {
    match std::fs::read_to_string(file()) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Usage::default(),
    }
}

fn save(u: &Usage) {
    let _ = std::fs::create_dir_all(dir());
    let path = file();
    let tmp = path.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(u) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &path); // écriture ATOMIQUE
        }
    }
}

#[derive(Deserialize)]
pub struct EventIn {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
}

#[derive(Deserialize)]
pub struct BatchIn {
    #[serde(default)]
    pub events: Vec<EventIn>,
}

fn clean(s: &str) -> String {
    // borne la longueur et retire les caractères de contrôle (fichier propre).
    s.chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}

/// POST /telemetry — ingère un long d'événements (compteurs).
pub(crate) async fn telemetry_ingest(Json(b): Json<BatchIn>) -> impl IntoResponse {
    let mut u = load();
    if u.schema == 0 {
        u.schema = 1;
    }
    let now = crate::util::epoch_ms();
    if u.first_ms == 0 {
        u.first_ms = now;
    }
    let mut accepted = 0u64;
    for e in b.events.into_iter().take(MAX_BATCH) {
        let kind = clean(&e.kind);
        let id = clean(&e.id);
        if kind.is_empty() || id.is_empty() {
            continue;
        }
        let key = format!("{kind}|{id}");
        match u.counters.get_mut(&key) {
            Some(c) => {
                *c += 1;
            }
            None => {
                if u.counters.len() >= MAX_KEYS {
                    continue; // borne atteinte : on ignore les nouveaux contrôles
                }
                u.counters.insert(key, 1);
            }
        }
        accepted += 1;
    }
    if accepted > 0 {
        u.events += accepted;
        u.last_ms = now;
        save(&u);
    }
    Json(serde_json::json!({ "ok": true, "accepted": accepted, "total": u.events }))
}

/// GET /telemetry — renvoie l'agrégat complet (compteurs + méta).
pub(crate) async fn telemetry_report() -> impl IntoResponse {
    Json(load())
}

/// DELETE /telemetry — remet les compteurs à zéro.
pub(crate) async fn telemetry_reset() -> impl IntoResponse {
    save(&Usage { schema: 1, ..Default::default() });
    Json(serde_json::json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_borne_et_retire_controles() {
        assert_eq!(clean("  ▶ Play \n"), "▶ Play");
        assert_eq!(clean("a\u{0}b"), "ab");
        assert!(clean(&"x".repeat(500)).len() <= 120);
    }

    #[test]
    fn modele_serde_roundtrip() {
        let mut u = Usage { schema: 1, events: 3, first_ms: 10, last_ms: 99, ..Default::default() };
        u.counters.insert("click|transport|Play".into(), 3);
        let s = serde_json::to_string(&u).unwrap();
        let u2: Usage = serde_json::from_str(&s).unwrap();
        assert_eq!(u2.events, 3);
        assert_eq!(u2.counters.get("click|transport|Play"), Some(&3));
    }
}
