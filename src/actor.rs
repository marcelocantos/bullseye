// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Which T3 thread made the current ledger write (🎯T231).
//!
//! Subscribed threads must not be woken by their own writes, so every
//! journalled write records its author when one is known. The author is a
//! T3 thread id and nothing else; it is attribution for noise control, not
//! an authentication boundary.
//!
//! Two sources, never mixed:
//!
//! - **MCP calls** carry it per request, as the `x-t3-thread-id` header,
//!   which the daemon's middleware lifts into the session and
//!   [`crate::handler`] installs on the handler's thread for that one call.
//! - **The CLI** reads `T3CODE_THREAD_ID`, which T3 Code sets in the
//!   environment of every agent process it starts.
//!
//! The daemon never reads the environment variable: a daemon started from a
//! T3 thread would otherwise attribute every client's writes to that thread.

use std::cell::RefCell;
use std::sync::OnceLock;

/// Header an MCP client sets to name the calling T3 thread.
pub const HEADER: &str = "x-t3-thread-id";
/// Environment variable T3 Code sets for an agent's processes.
pub const ENV: &str = "T3CODE_THREAD_ID";
/// Longest accepted thread id (T3's `Id` limit).
const MAX_ID_CHARS: usize = 128;

thread_local! {
    static CALL_ACTOR: RefCell<Option<String>> = const { RefCell::new(None) };
}

static PROCESS_ACTOR: OnceLock<Option<String>> = OnceLock::new();

/// A usable thread id, or `None` for anything empty, oversized or carrying
/// control characters. A malformed value is dropped, never fatal: the
/// write simply goes unattributed and wakes every subscriber.
pub fn normalize(raw: &str) -> Option<String> {
    let id = raw.trim();
    (!id.is_empty() && id.chars().count() <= MAX_ID_CHARS && !id.chars().any(char::is_control))
        .then(|| id.to_string())
}

/// For the CLI only: take the author from `T3CODE_THREAD_ID` for the rest
/// of the process. Later calls are ignored.
pub fn adopt_process_env() {
    let _ = PROCESS_ACTOR.set(std::env::var(ENV).ok().as_deref().and_then(normalize));
}

/// Clears the call's author when [`run_as`] returns or unwinds, so a pooled
/// thread never carries one call's author into the next.
struct Scope;

impl Drop for Scope {
    fn drop(&mut self) {
        CALL_ACTOR.with(|slot| slot.borrow_mut().take());
    }
}

/// Run `f` with `actor` as the author of any write it makes.
pub fn run_as<T>(actor: Option<String>, f: impl FnOnce() -> T) -> T {
    CALL_ACTOR.with(|slot| *slot.borrow_mut() = actor);
    let _scope = Scope;
    f()
}

/// The author of a write made now: the current call's, else the process's.
pub fn current() -> Option<String> {
    CALL_ACTOR
        .with(|slot| slot.borrow().clone())
        .or_else(|| PROCESS_ACTOR.get().cloned().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_ids_are_dropped() {
        assert_eq!(normalize(" t-1 ").as_deref(), Some("t-1"));
        assert_eq!(normalize(""), None);
        assert_eq!(normalize("a\nb"), None);
        assert_eq!(normalize(&"x".repeat(129)), None);
    }

    #[test]
    fn a_call_author_applies_only_inside_its_scope() {
        assert_eq!(CALL_ACTOR.with(|s| s.borrow().clone()), None);
        run_as(Some("t-9".into()), || {
            assert_eq!(current().as_deref(), Some("t-9"));
        });
        assert_eq!(CALL_ACTOR.with(|s| s.borrow().clone()), None);
    }
}
