//! The Jellyfin `/socket` (SECURITY.md 2.15, SEC-87): a token is required (`api_key` in the query
//! is the way clients send it), no `Origin` check, the same connection limits as v1. Messages
//! are `{MessageType, MessageId, ServerId, Data}`.
//!
//! Sent: `ForceKeepAlive` (60) when connected and when idle, `KeepAlive` as the answer to a
//! client `KeepAlive`, `LibraryChanged` (debounced, filtered to what the user may see),
//! `UserDataChanged` (own user only) and `Sessions` after `SessionsStart`. `Playstate`,
//! `GeneralCommand` and everything else the client sends is ignored.

use std::collections::BTreeSet;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use engine_core::Session;
use engine_domain::{EngineError, Event, Id, ItemQuery};
use engine_hub::{Close, Refused, pump};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::dto;
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, blocking};

#[derive(Clone, Debug)]
pub struct SocketConfig {
    /// A burst of library events becomes one `LibraryChanged` after this long.
    pub library_debounce: Duration,
    /// One send may take this long; then the client is dropped.
    pub stall: Duration,
    /// A client silent for this long is lost (`ForceKeepAlive` goes out at 75 %).
    pub lost_after: Duration,
}

impl Default for SocketConfig {
    fn default() -> Self {
        SocketConfig {
            library_debounce: Duration::from_secs(5),
            stall: Duration::from_secs(30),
            lost_after: Duration::from_secs(60),
        }
    }
}

const QUEUE: usize = 64;

fn msg(st: &AppState, kind: &str, data: Value) -> Message {
    Message::Text(
        json!({
            "MessageType": kind,
            "MessageId": engine_auth::fresh_id().to_string(),
            "ServerId": st.core.server_id().to_string(),
            "Data": data,
        })
        .to_string()
        .into(),
    )
}

pub async fn socket(State(st): State<AppState>, a: Authed, ws: WebSocketUpgrade) -> Response {
    // The limits are checked before the upgrade, so a refused client gets a plain status.
    let slot = match st.core.register_socket(&a.session) {
        Ok(s) => s,
        Err(Refused::PerUser | Refused::Global) => {
            return axum::response::IntoResponse::into_response(ApiError(EngineError::Busy {
                retry_after: Duration::from_secs(30),
            }));
        }
        Err(Refused::Revoked) => {
            return axum::response::IntoResponse::into_response(ApiError(
                EngineError::Unauthenticated,
            ));
        }
    };
    let session = a.session;
    ws.max_message_size(64 * 1024)
        .max_frame_size(16 * 1024)
        .on_upgrade(move |socket| run(st, session, slot, socket))
}

/// The ids among `ids` the user may see (`Core::items` applies the policy).
async fn visible(st: &AppState, s: &Session, ids: &BTreeSet<Id>) -> Vec<String> {
    let mut out = Vec::new();
    let ids: Vec<Id> = ids.iter().copied().collect();
    for chunk in ids.chunks(500) {
        let (s2, chunk) = (s.clone(), chunk.to_vec());
        let page = blocking(&st.core, move |c| {
            c.items(
                &s2,
                ItemQuery {
                    ids: chunk,
                    limit: 1000,
                    ..ItemQuery::default()
                },
            )
        })
        .await;
        if let Ok(p) = page {
            out.extend(p.items.iter().map(|v| v.row.id.to_string()));
        }
    }
    out
}

#[derive(Default)]
struct Pending {
    added: BTreeSet<Id>,
    updated: BTreeSet<Id>,
    /// Set when the exact lists can not be sent (a removal, a lost event, too many ids): the
    /// client refreshes its libraries instead.
    refresh: bool,
}

/// More ids than this pending at once: a refresh is cheaper and bounds the memory.
const MAX_PENDING: usize = 5000;

async fn run(st: AppState, session: Session, mut slot: engine_hub::Slot, socket: WebSocket) {
    let cfg = st.socket.clone();
    // Remote control messages for this device.
    let mut direct = slot.take_direct();
    let (sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Message>(QUEUE);
    let stall = cfg.stall;
    let writer = tokio::spawn(async move {
        let mut sink = sink;
        pump(&mut rx, &mut sink, stall).await
    });
    let lost = cfg.lost_after;
    let keep_msg = |st: &AppState| msg(st, "ForceKeepAlive", json!(lost.as_secs()));
    let _ = tx.try_send(keep_msg(&st));

    let mut events = st.core.hub().subscribe();
    let closed = slot.closed();
    tokio::pin!(closed);
    let mut tick = tokio::time::interval(lost.mul_f32(0.2).max(Duration::from_millis(50)));
    tick.reset();
    let mut last_rx = tokio::time::Instant::now();
    let mut rate = (last_rx, 0u32);
    let mut pending = Pending::default();
    let mut flush_at: Option<tokio::time::Instant> = None;
    // `SessionsStart` data is "initialDelayMs,intervalMs".
    let mut sessions: Option<tokio::time::Interval> = None;

    let end: Option<Close> = loop {
        let flush = async {
            match flush_at {
                Some(t) => tokio::time::sleep_until(t).await,
                None => std::future::pending().await,
            }
        };
        let sessions_tick = async {
            match sessions.as_mut() {
                Some(i) => {
                    i.tick().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        let direct_next = async {
            match direct.as_mut() {
                Some(r) => match r.recv().await {
                    Some(d) => d,
                    None => std::future::pending().await,
                },
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            c = &mut closed => break Some(c),
            d = direct_next => {
                if tx.try_send(msg(&st, &d.kind, d.data)).is_err() {
                    break Some(Close { code: 1008, reason: "slow consumer" });
                }
            }
            _ = tx.closed() => break None,
            () = flush => {
                flush_at = None;
                let p = std::mem::take(&mut pending);
                let added = visible(&st, &session, &p.added).await;
                let updated = visible(&st, &session, &p.updated).await;
                // A removed item can not be checked any more, so its id is never sent: the
                // client refreshes the libraries it may see.
                let folders: Vec<String> = if p.refresh {
                    let (s2, c2) = (session.clone(), st.core.clone());
                    tokio::task::spawn_blocking(move || c2.views(&s2))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default()
                        .iter()
                        .map(|l| l.id.to_string())
                        .collect()
                } else {
                    Vec::new()
                };
                if !(added.is_empty() && updated.is_empty() && !p.refresh) {
                    let m = msg(&st, "LibraryChanged", json!({
                        "ItemsAdded": added, "ItemsUpdated": updated, "ItemsRemoved": [],
                        "FoldersAddedTo": [], "FoldersRemovedFrom": [], "CollectionFolders": folders,
                    }));
                    if tx.try_send(m).is_err() {
                        break Some(Close { code: 1008, reason: "slow consumer" });
                    }
                }
            }
            () = sessions_tick => {
                let (s2, a2) = (session.clone(), st.clone());
                if let Ok(list) = blocking(&st.core, move |c| c.sessions(&s2, None)).await {
                    let data: Vec<Value> = list.iter().map(|v| crate::accounts::session_json(&a2, v)).collect();
                    if tx.try_send(msg(&st, "Sessions", Value::Array(data))).is_err() {
                        break Some(Close { code: 1008, reason: "slow consumer" });
                    }
                }
            }
            ev = events.recv() => match ev {
                Ok(Event::LibraryChanged { added, removed, updated }) => {
                    pending.added.extend(added);
                    pending.updated.extend(updated);
                    if !removed.is_empty() {
                        pending.refresh = true;
                    }
                    if pending.added.len() > MAX_PENDING || pending.updated.len() > MAX_PENDING {
                        pending.added.clear();
                        pending.updated.clear();
                        pending.refresh = true;
                    }
                    if flush_at.is_none() {
                        flush_at = Some(tokio::time::Instant::now() + cfg.library_debounce);
                    }
                }
                Ok(Event::UserDataChanged { user, item, below }) if user == session.user.id => {
                    if tx.capacity() > QUEUE / 2 {
                        let (s2, a2) = (session.clone(), st.clone());
                        if let Ok(v) = blocking(&st.core, move |c| c.changed_user_data(&s2, item, below)).await {
                            let list: Vec<Value> = v
                                .iter()
                                .map(|v| {
                                    let mut d = serde_json::to_value(dto::user_data(v)).unwrap_or(Value::Null);
                                    d["ItemId"] = json!(v.row.id.to_string());
                                    d
                                })
                                .collect();
                            let m = msg(&a2, "UserDataChanged", json!({
                                "UserId": session.user.id.to_string(), "UserDataList": list,
                            }));
                            let _ = tx.try_send(m);
                        }
                    }
                }
                Ok(_) => {}
                // Missed events: the client refreshes.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    pending.refresh = true;
                    if flush_at.is_none() {
                        flush_at = Some(tokio::time::Instant::now() + cfg.library_debounce);
                    }
                }
                Err(_) => break None,
            },
            m = stream.next() => match m {
                Some(Ok(frame)) if !matches!(frame, Message::Text(_) | Message::Close(_)) => {
                    // Every frame counts against the rate; binary frames are not part of the protocol.
                    last_rx = tokio::time::Instant::now();
                    if rate.0.elapsed() >= Duration::from_secs(1) { rate = (last_rx, 0); }
                    rate.1 += 1;
                    if rate.1 > 20 { break Some(Close { code: 1008, reason: "too many messages" }); }
                    if matches!(frame, Message::Binary(_)) {
                        break Some(Close { code: 1003, reason: "binary frames are not supported" });
                    }
                }
                Some(Ok(Message::Text(t))) => {
                    last_rx = tokio::time::Instant::now();
                    if rate.0.elapsed() >= Duration::from_secs(1) { rate = (last_rx, 0); }
                    rate.1 += 1;
                    if rate.1 > 20 { break Some(Close { code: 1008, reason: "too many messages" }); }
                    let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                    match v.get("MessageType").and_then(Value::as_str) {
                        Some("KeepAlive") => { let _ = tx.try_send(msg(&st, "KeepAlive", Value::Null)); }
                        Some("SessionsStart") => {
                            let data = v.get("Data").and_then(Value::as_str).unwrap_or("");
                            let mut parts = data.split(',').filter_map(|p| p.trim().parse::<u64>().ok());
                            let (delay, every) = (parts.next().unwrap_or(0), parts.next().unwrap_or(1500));
                            let every = Duration::from_millis(every.clamp(1000, 60_000));
                            let start = tokio::time::Instant::now() + Duration::from_millis(delay.min(60_000));
                            sessions = Some(tokio::time::interval_at(start, every));
                        }
                        Some("SessionsStop") => sessions = None,
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break None,
                Some(Ok(_)) => { last_rx = tokio::time::Instant::now(); }
            },
            _ = tick.tick() => {
                let idle = last_rx.elapsed();
                if idle >= lost { break Some(Close { code: 1001, reason: "lost" }); }
                if idle >= lost.mul_f32(0.75) { let _ = tx.try_send(keep_msg(&st)); }
            }
        }
    };
    let we_close = end.is_some();
    if let Some(c) = end {
        let _ = tx.try_send(Message::Close(Some(CloseFrame {
            code: c.code,
            reason: c.reason.into(),
        })));
    }
    drop(tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    if we_close {
        // Closing handshake: drain until the client's close (at most 1 s), so unread bytes do
        // not turn our close into a TCP reset that hides the close code.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while let Some(Ok(m)) = stream.next().await {
                if matches!(m, Message::Close(_)) {
                    break;
                }
            }
        })
        .await;
    }
    drop(slot);
    // Without another socket the device keeps its seat in a SyncPlay group for a while.
    let (core, device) = (st.core.clone(), session.device.id);
    let _ = tokio::task::spawn_blocking(move || core.syncplay_socket_closed(device)).await;
}
