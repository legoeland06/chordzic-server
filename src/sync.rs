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
use axum::extract::State;
use axum::response::IntoResponse;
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
}

impl SyncHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAP);
        Self { tx }
    }

    /// Diffuse un message à tous les abonnés (y compris l'émetteur).
    pub fn publish(&self, msg: String) {
        let _ = self.tx.send(msg);
    }

    /// Nouvel abonné (un par connexion WebSocket).
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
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
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle(socket, state))
}

async fn handle(mut socket: WebSocket, state: AppState) {
    let mut rx = state.sync.subscribe();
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
                        if t.len() <= MAX_FRAME {
                            state.sync.publish(t);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
