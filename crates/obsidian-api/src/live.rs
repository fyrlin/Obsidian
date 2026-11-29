// SPDX-License-Identifier: Apache-2.0

//! The live WebSocket stream (`/api/live`).
//!
//! The protocol, all JSON text messages from server to client:
//!
//! 1. `{"type":"hello","seq":N}` right after connecting.
//! 2. The client fetches `/api/processes` (a snapshot with its own `seq`) and
//!    applies every update with a higher `seq` on top.
//! 3. `{"type":"updates","updates":[…]}` batches, at most 4 per second.
//! 4. `{"type":"stats",…}` once per second, for the activity indicator.
//! 5. `{"type":"lagged"}` if the client fell too far behind; the server
//!    then closes the connection and the client reconnects and resyncs.
//! 6. `{"type":"signIn",…}` when another browser signs in.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{MissedTickBehavior, interval};

use crate::state::{Dropped, Update};
use crate::{AppState, Session};

/// How often batched updates are sent.
const FLUSH_INTERVAL: Duration = Duration::from_millis(250);
/// How often stats are sent.
const STATS_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ServerMessage<'a> {
    Hello {
        seq: u64,
    },
    Updates {
        updates: &'a [Arc<Update>],
    },
    #[serde(rename_all = "camelCase")]
    Stats {
        events_total: u64,
        running: usize,
        dropped: Option<Dropped>,
    },
    Lagged,
    /// Another browser just signed in.
    SignIn(crate::SignIn),
}

/// Upgrades the request to a WebSocket. The security middleware has already
/// checked that the `Origin` is this app.
pub async fn upgrade(
    ws: WebSocketUpgrade,
    State(app): State<AppState>,
    session: Session,
) -> Response {
    let shutdown = app.shutdown.clone();
    let sign_ins = app.auth.sign_ins();
    ws.on_upgrade(move |socket| stream(socket, session, shutdown, sign_ins))
}

async fn stream(
    mut socket: WebSocket,
    session: Session,
    mut shutdown: tokio::sync::watch::Receiver<()>,
    mut sign_ins: tokio::sync::broadcast::Receiver<crate::SignIn>,
) {
    let state = &session.live;
    let mut updates = state.subscribe();
    if send(&mut socket, &ServerMessage::Hello { seq: state.seq() })
        .await
        .is_err()
    {
        return;
    }

    let mut flush = interval(FLUSH_INTERVAL);
    let mut stats = interval(STATS_INTERVAL);
    flush.set_missed_tick_behavior(MissedTickBehavior::Delay);
    stats.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut batch = Vec::new();

    loop {
        let sent = tokio::select! {
            update = updates.recv() => match update {
                Ok(update) => {
                    batch.push(update);
                    Ok(())
                }
                Err(RecvError::Lagged(_)) => {
                    let _ = send(&mut socket, &ServerMessage::Lagged).await;
                    break;
                }
                Err(RecvError::Closed) => break,
            },
            _ = flush.tick(), if !batch.is_empty() => {
                let result = send(&mut socket, &ServerMessage::Updates { updates: &batch }).await;
                batch.clear();
                result
            }
            _ = stats.tick() => {
                let message = ServerMessage::Stats {
                    events_total: state.event_count(),
                    running: state.live_count(),
                    dropped: state.source().dropped.as_ref().map(|counter| counter()),
                };
                send(&mut socket, &message).await
            }
            incoming = socket.recv() => match incoming {
                // The client doesn't send anything yet; just notice when it leaves.
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => Ok(()),
            },
            Ok(sign_in) = sign_ins.recv() => send(&mut socket, &ServerMessage::SignIn(sign_in)).await,
            _ = shutdown.changed() => break,
        };
        if sent.is_err() {
            break;
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

async fn send(socket: &mut WebSocket, message: &ServerMessage<'_>) -> Result<(), axum::Error> {
    let json = serde_json::to_string(message).expect("messages always serialize");
    socket.send(Message::Text(json.into())).await
}
