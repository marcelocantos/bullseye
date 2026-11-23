// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Abandonment of a tool call whose caller has stopped waiting
//! (analysis 2026-11-22, D7).
//!
//! The daemon runs each tool call's synchronous handler on tokio's
//! blocking pool. A call that outlives its deadline is answered with an
//! error at once, but its thread cannot be interrupted: it may be parked
//! in an `open` on a volume that does not answer. When that thread wakes,
//! it must not write — its caller was already told the call failed, and
//! a retry may have landed since. So the thread carries an abandon flag,
//! and every ledger write checks it immediately before saving.
//!
//! The CLI never sets a flag; its calls are never abandoned.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static ABANDONED: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Clears the thread's flag when [`run_abandonable`] returns or unwinds,
/// so a pooled thread never carries one call's flag into the next.
struct Scope;

impl Drop for Scope {
    fn drop(&mut self) {
        ABANDONED.with(|slot| slot.borrow_mut().take());
    }
}

/// Run `f` on this thread with `flag` as its abandon flag.
pub fn run_abandonable<T>(flag: Arc<AtomicBool>, f: impl FnOnce() -> T) -> T {
    ABANDONED.with(|slot| *slot.borrow_mut() = Some(flag));
    let _scope = Scope;
    f()
}

/// Whether the call running on this thread has been abandoned.
pub fn abandoned() -> bool {
    ABANDONED.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    })
}

/// Refuse a ledger write from an abandoned call.
pub fn refuse_write_if_abandoned() -> Result<(), String> {
    if abandoned() {
        return Err(
            "the call was abandoned before this write was saved: its caller had \
             already been told it failed, so nothing was written. Re-read the ledger \
             before retrying."
                .to_string(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_applies_only_inside_its_scope() {
        let flag = Arc::new(AtomicBool::new(false));
        assert!(!abandoned());
        run_abandonable(flag.clone(), || {
            assert!(refuse_write_if_abandoned().is_ok());
            flag.store(true, Ordering::SeqCst);
            assert!(refuse_write_if_abandoned().is_err());
        });
        assert!(!abandoned(), "the flag must not outlive its call");
    }
}
