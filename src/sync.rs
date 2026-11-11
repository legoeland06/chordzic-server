//! Relais d'état entre clients (WebSocket) — **observation seule**.
//!
//! Principe : le serveur ne fait que rediffuser les messages JSON qu'un client
//! lui envoie. Il ne les interprète pas et ne modifie aucun état métier.
//! Conséquences :
//!   • un client unique reçoit son propre écho et l'ignore (origine = lui) ;
//!   • si le WebSocket tombe, l'application fonctionne exactement comme avant ;
//!   • aucune route existante n'est modifiée.
//!
//! Format d'un message (libre, défini par le frontend) :
//! `{"type":"tempo","value":130,"origin":"<uuid>"}`.

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::ConnectInfo;
use axum::extract::State;
use axum::response::IntoResponse;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::broadcast;

use crate::state::AppState;

/// Tampon du canal de diffusion (messages en attente par client lent).
pub const CHANNEL_CAP: usize = 128;
/// Taille maximale d'une trame acceptée (garde-fou mémoire).
pub const MAX_FRAME: usize = 8192;

/// Hub de diffusion des messages d'état.
#[derive(Clone)]
pub struct SyncHub {
    tx: broadcast::Sender<String>,
    clients: Arc<AtomicUsize>,
}

impl SyncHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAP);
        Self { tx, clients: Arc::new(AtomicUsize::new(0)) }
    }

    /// Diffuse un message à tous les abonnés (y compris l'émetteur).
    pub fn publish(&self, msg: String) {
        let _ = self.tx.send(msg);
    }

    /// Nouvel abonné (un par connexion WebSocket).
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    /// Enregistre une connexion et diffuse le nouveau nombre de postes.
    pub fn add_client(&self) -> usize {
        let n = self.clients.fetch_add(1, Ordering::SeqCst) + 1;
        self.publish(format!("{{\"type\":\"presence\",\"count\":{}}}", n));
        n
    }

    /// Retire une connexion et diffuse le nouveau nombre de postes.
    pub fn remove_client(&self) -> usize {
        let prev = self.clients.fetch_sub(1, Ordering::SeqCst);
        let n = prev.saturating_sub(1);
        self.publish(format!("{{\"type\":\"presence\",\"count\":{}}}", n));
        n
    }
}

impl Default for SyncHub {
    fn default() -> Self {
        Self::new()
    }
}

/// `GET /ws` — passage en WebSocket.
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle(socket, state, addr.ip().to_string()))
}

async fn handle(mut socket: WebSocket, state: AppState, ip: String) {
    let mut rx = state.sync.subscribe();
    let mut client_id: Option<String> = None;
    state.sync.add_client();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(text) => {
                        if socket.send(Message::Text(text)).await.is_err() {
                            break;
                        }
                    }
                    // Client trop lent : on saute les messages perdus.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(t))) => {
                        if t.len() > MAX_FRAME {
                            continue;
                        }
                        // Messages de présence : consommés par le registre.
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                            match v.get("type").and_then(|x| x.as_str()) {
                                Some("hello") => {
                                    if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
                                        client_id = Some(id.to_string());
                                    }
                                    state.clients.hello(&v, ip.clone());
                                    continue;
                                }
                                Some("heartbeat") => {
                                    state.clients.heartbeat(&v);
                                    continue;
                                }
                                Some("ping") => {
                                    let pong = serde_json::json!({
                                        "type": "pong",
                                        "t": v.get("t").cloned().unwrap_or(serde_json::Value::Null),
                                    });
                                    let _ = socket.send(Message::Text(pong.to_string())).await;
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        state.sync.publish(t);
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
    if let Some(id) = client_id {
        state.clients.remove(&id);
    }
    state.sync.remove_client();
}
