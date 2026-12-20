//! Registre des postes connectés (modale « Postes connectés »).
//!
//! Chaque client envoie un `hello` à la connexion, puis un `heartbeat`
//! périodique avec son état (mode audio, session, transport, onglet, piste).
//! Le serveur complète avec l'IP et les horodatages. En lecture seule ici :
//! aucune action métier n'est déclenchée par le registre.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Serialize)]
pub struct ClientInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub browser: String,
    pub version: String,
    pub ip: String,
    pub connected_at: u64,
    pub last_seen: u64,
    pub audio_mode: String,
    pub session: String,
    pub revision: u64,
    pub transport: String,
    pub tempo: f64,
    pub tab: String,
    pub track: Option<i64>,
    pub rtt_ms: Option<u64>,
    pub audio_tracks: u32,
    pub volume: u32,
    pub reconnects: u32,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn u(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(|x| x.as_u64()).unwrap_or(0)
}

#[derive(Default)]
pub struct ClientsRegistry {
    map: Mutex<HashMap<String, ClientInfo>>,
}

impl ClientsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// `hello` : crée la fiche (ou remplace une fiche existante en gardant
    /// l'heure de connexion d'origine).
    pub fn hello(&self, v: &Value, ip: String) {
        let id = s(v, "id");
        if id.is_empty() {
            return;
        }
        let now = now_ms();
        let mut map = self.map.lock().unwrap();
        let connected_at = map.get(&id).map(|c| c.connected_at).unwrap_or(now);
        map.insert(
            id.clone(),
            ClientInfo {
                id,
                name: s(v, "name"),
                platform: s(v, "platform"),
                browser: s(v, "browser"),
                version: s(v, "version"),
                ip,
                connected_at,
                last_seen: now,
                audio_mode: s(v, "audio_mode"),
                session: s(v, "session"),
                revision: u(v, "revision"),
                transport: s(v, "transport"),
                tempo: v.get("tempo").and_then(|x| x.as_f64()).unwrap_or(0.0),
                tab: s(v, "tab"),
                track: v.get("track").and_then(|x| x.as_i64()),
                rtt_ms: v.get("rtt_ms").and_then(|x| x.as_u64()),
                audio_tracks: u(v, "audio_tracks") as u32,
                volume: u(v, "volume") as u32,
                reconnects: u(v, "reconnects") as u32,
            },
        );
    }

    /// `heartbeat` : met à jour les champs présents et `last_seen`.
    pub fn heartbeat(&self, v: &Value) {
        let id = s(v, "id");
        if id.is_empty() {
            return;
        }
        let now = now_ms();
        let mut map = self.map.lock().unwrap();
        if let Some(c) = map.get_mut(&id) {
            if let Some(x) = v.get("name").and_then(|x| x.as_str()) { if !x.is_empty() { c.name = x.to_string(); } }
            if let Some(x) = v.get("audio_mode").and_then(|x| x.as_str()) { c.audio_mode = x.to_string(); }
            if let Some(x) = v.get("session").and_then(|x| x.as_str()) { c.session = x.to_string(); }
            if let Some(x) = v.get("transport").and_then(|x| x.as_str()) { c.transport = x.to_string(); }
            if let Some(x) = v.get("tab").and_then(|x| x.as_str()) { c.tab = x.to_string(); }
            if let Some(x) = v.get("revision").and_then(|x| x.as_u64()) { c.revision = x; }
            if let Some(x) = v.get("tempo").and_then(|x| x.as_f64()) { c.tempo = x; }
            if let Some(x) = v.get("rtt_ms").and_then(|x| x.as_u64()) { c.rtt_ms = Some(x); }
            if let Some(x) = v.get("audio_tracks").and_then(|x| x.as_u64()) { c.audio_tracks = x as u32; }
            if let Some(x) = v.get("volume").and_then(|x| x.as_u64()) { c.volume = x as u32; }
            if let Some(x) = v.get("reconnects").and_then(|x| x.as_u64()) { c.reconnects = x as u32; }
            if let Some(x) = v.get("track") { c.track = x.as_i64(); }
            c.last_seen = now;
        }
    }

    pub fn remove(&self, id: &str) {
        self.map.lock().unwrap().remove(id);
    }

    pub fn list(&self) -> Vec<ClientInfo> {
        let map = self.map.lock().unwrap();
        let mut v: Vec<ClientInfo> = map.values().cloned().collect();
        v.sort_by_key(|c| c.connected_at);
        v
    }
}
