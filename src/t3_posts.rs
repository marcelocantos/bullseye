// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Posting into T3 threads that allow Bullseye (🎯T231).
//!
//! T3 Code's `post` scope: while Bullseye is an enabled plugin, T3 holds its
//! panel WebSocket open with or without a client, sends the full list of
//! threads that allow Bullseye (`grants`) on connect and on every change,
//! and accepts `post` frames on that socket, answering each with a
//! `post-result`. There is no credential: only the connection T3 opened can
//! post as the plugin. Contract: "Posting into threads" in T3 Code's
//! `docs/operations/panel-plugins.md`.
//!
//! This module is the process-wide meeting point between that socket, owned
//! by an async task in [`crate::t3_plugin`], and the attention observer,
//! which runs on a blocking thread. The connection that most recently sent
//! `grants` is the posting connection. Grants outlive a disconnect, so a T3
//! restart does not look like every thread revoking; posting simply waits
//! for T3 to come back.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

/// T3 contract: `text` is 1 to 16,384 characters (UTF-16 code units).
pub const MAX_POST_UNITS: usize = 16_384;
/// T3 contract: `requestId` and `deliveryId` are 1 to 128 characters.
pub const MAX_ID_UNITS: usize = 128;
/// Grants accepted from one frame.
pub const MAX_GRANTS: usize = 1000;

/// A thread that allows Bullseye to post into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub thread_id: String,
    /// The thread's worktree, or its project root when it has none.
    pub cwd: PathBuf,
    pub title: String,
}

/// Why a post did not land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostError {
    /// Try again later with the same delivery id: T3 is not connected, did
    /// not answer, or answered `failed`.
    Retry(String),
    /// T3 refused for good (`not-allowed`, `thread-not-found`,
    /// `thread-archived`, `invalid`). Retrying the same post cannot succeed.
    Refused { code: String, error: String },
}

/// Something that can post into threads and say which threads allow it.
/// The daemon's implementation is [`Hub`]; tests substitute their own.
pub trait Poster {
    /// Current grants, or `None` when T3 has not reported any in this
    /// process (the daemon just started, or T3 never connected).
    fn grants(&self) -> Option<Vec<Grant>>;
    fn post(&self, thread_id: &str, delivery_id: &str, text: &str) -> Result<(), PostError>;
}

/// The posting connection's sender, keyed by connection id.
struct Connection {
    id: u64,
    frames: UnboundedSender<String>,
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    grants: Option<Vec<Grant>>,
    pending: HashMap<String, mpsc::Sender<Value>>,
    sequence: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static CONNECTIONS: AtomicU64 = AtomicU64::new(1);
/// How long a post waits for T3's answer before it counts as a retry.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|poison| poison.into_inner());
    f(guard.get_or_insert_with(State::default))
}

/// A fresh id for one plugin socket.
pub fn connection_id() -> u64 {
    CONNECTIONS.fetch_add(1, Ordering::Relaxed)
}

/// T3 sent `grants` on connection `id`: it becomes the posting connection.
pub fn on_grants(id: u64, frames: UnboundedSender<String>, grants: Vec<Grant>) {
    with_state(|state| {
        state.connection = Some(Connection { id, frames });
        state.grants = Some(grants);
    });
}

/// A `post-result` arrived. Results for unknown request ids (answered after
/// their post timed out) are dropped.
pub fn on_result(frame: Value) {
    let Some(request_id) = frame.get("requestId").and_then(Value::as_str) else {
        return;
    };
    let waiter = with_state(|state| state.pending.remove(request_id));
    if let Some(waiter) = waiter {
        let _ = waiter.send(frame);
    }
}

/// Connection `id` closed. If it was the posting connection, posts wait for
/// T3 to reconnect; grants are kept until T3 reports new ones.
pub fn on_disconnect(id: u64) {
    with_state(|state| {
        if state.connection.as_ref().is_some_and(|c| c.id == id) {
            state.connection = None;
            // Dropping the senders wakes every waiter with a retry.
            state.pending.clear();
        }
    });
}

/// The daemon's [`Poster`]: the socket T3 holds open.
pub struct Hub;

impl Poster for Hub {
    fn grants(&self) -> Option<Vec<Grant>> {
        with_state(|state| state.grants.clone())
    }

    fn post(&self, thread_id: &str, delivery_id: &str, text: &str) -> Result<(), PostError> {
        if crate::t3_plugin::utf16_len(text) > MAX_POST_UNITS
            || crate::t3_plugin::utf16_len(delivery_id) > MAX_ID_UNITS
        {
            return Err(PostError::Refused {
                code: "invalid".into(),
                error: "post exceeds T3's limits".into(),
            });
        }
        let (tx, rx) = mpsc::channel();
        let request_id = with_state(|state| {
            let connection = state
                .connection
                .as_ref()
                .ok_or_else(|| PostError::Retry("T3 Code is not connected".into()))?;
            state.sequence += 1;
            let request_id = format!("bullseye-post-{}", state.sequence);
            let frame = json!({
                "type": "post", "requestId": request_id, "deliveryId": delivery_id,
                "threadId": thread_id, "text": text,
            })
            .to_string();
            connection
                .frames
                .send(frame)
                .map_err(|_| PostError::Retry("T3 Code connection closed".into()))?;
            state.pending.insert(request_id.clone(), tx);
            Ok(request_id)
        })?;
        let answer = rx.recv_timeout(ANSWER_TIMEOUT).map_err(|_| {
            with_state(|state| state.pending.remove(&request_id));
            PostError::Retry("T3 Code did not answer the post".into())
        })?;
        interpret(&answer)
    }
}

/// Map a `post-result` frame onto the outcome.
fn interpret(answer: &Value) -> Result<(), PostError> {
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let code = answer
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("failed")
        .to_string();
    let error = answer
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("T3 Code refused the post")
        .chars()
        .take(512)
        .collect();
    match code.as_str() {
        "not-allowed" | "thread-not-found" | "thread-archived" | "invalid" => {
            Err(PostError::Refused { code, error })
        }
        _ => Err(PostError::Retry(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_final_and_failures_retry() {
        assert_eq!(
            interpret(&json!({"ok": true, "status": "duplicate"})),
            Ok(())
        );
        assert!(matches!(
            interpret(&json!({"ok": false, "code": "not-allowed", "error": "no"})),
            Err(PostError::Refused { code, .. }) if code == "not-allowed"
        ));
        assert!(matches!(
            interpret(&json!({"ok": false, "code": "failed", "error": "later"})),
            Err(PostError::Retry(_))
        ));
        assert!(matches!(
            interpret(&json!({"ok": false})),
            Err(PostError::Retry(_))
        ));
    }

    #[test]
    fn a_post_round_trips_over_the_posting_connection() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let id = connection_id();
        on_grants(id, tx, vec![]);
        let answerer = std::thread::spawn(move || {
            let frame: Value = serde_json::from_str(&rx.blocking_recv().unwrap()).unwrap();
            assert_eq!(frame["type"], "post");
            assert_eq!(frame["threadId"], "t1");
            on_result(json!({"type": "post-result", "requestId": frame["requestId"], "ok": true}));
        });
        assert_eq!(Hub.post("t1", "d1", "hello"), Ok(()));
        answerer.join().unwrap();
        on_disconnect(id);
        assert!(matches!(
            Hub.post("t1", "d2", "hello"),
            Err(PostError::Retry(_))
        ));
    }
}
