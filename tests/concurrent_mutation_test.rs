// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Same-process concurrent mutation (🎯T78.1).
//!
//! Serving MCP from one supervised daemon means many agents' writes now
//! arrive as concurrent threads of a single process rather than as
//! separate short-lived processes. That raised a fair question: does
//! the flock in `with_locked_mutation` actually exclude *threads*, or
//! only processes?
//!
//! It excludes threads: `flock(2)` is per open file description, and
//! each acquisition opens its own descriptor, so two threads contend
//! exactly as two processes would. This test pins that, because the
//! failure it guards against is a lost update — silent, and only
//! reachable once the transport made same-process concurrency normal.
//!
//! It also means an in-process serialization layer would be a latency
//! and fairness optimisation, not a correctness fix.

#[test]
fn concurrent_mutations_in_one_process_do_not_lose_updates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let yaml = dir.path().join("bullseye.yaml");
    std::fs::write(
        &yaml,
        "schema_version: 5\ntargets:\n  T1:\n    name: n\n    status: identified\n\
         \x20   value: 0.0\n    cost: 0.0\n    acceptance: [a]\n    discovered: 2026-01-01\n",
    )
    .expect("seed");

    const THREADS: usize = 8;
    let handles: Vec<_> = (0..THREADS)
        .map(|i| {
            let p = yaml.clone();
            std::thread::spawn(move || {
                bullseye::store::with_locked_mutation(&p, |f| -> Result<(), String> {
                    let t = f.targets.get_mut("T1").ok_or("missing T1")?;
                    // Read-modify-write: a lost update shows up as a
                    // missing tag, which a last-writer-wins race would
                    // produce and a correct lock cannot.
                    t.tags.push(format!("tag{i}"));
                    Ok(())
                })
            })
        })
        .collect();

    let mut succeeded = 0;
    let mut errors = Vec::new();
    for h in handles {
        match h.join().expect("thread joins") {
            Ok(()) => succeeded += 1,
            Err(e) => errors.push(e.to_string()),
        }
    }

    let landed = bullseye::store::load(&yaml).expect("reload").targets["T1"]
        .tags
        .len();
    assert!(
        errors.is_empty(),
        "no mutation should fail under same-process contention: {errors:?}"
    );
    assert_eq!(succeeded, THREADS, "every thread should have committed");
    assert_eq!(
        landed, THREADS,
        "every successful mutation must survive — {landed} of {THREADS} tags present means a lost update"
    );
}

#[test]
fn concurrent_cli_creates_in_two_worktrees_never_reuse_an_id() {
    use std::process::Command;
    use std::sync::{Arc, Barrier};
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "master"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.invalid"]);
    git(&["config", "core.hooksPath", "/dev/null"]);
    bullseye::store::create_at(dir.path(), bullseye::config::Location::InRepo, "concurrent")
        .unwrap();
    git(&["add", "bullseye.yaml"]);
    git(&["commit", "-qm", "seed"]);
    let other = dir.path().join("other");
    git(&["worktree", "add", "-qb", "other", other.to_str().unwrap()]);
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = [dir.path().to_path_buf(), other.clone()]
        .into_iter()
        .enumerate()
        .map(|(worker, cwd)| {
            let barrier = barrier.clone();
            let data = dir.path().join(format!("data-{worker}"));
            std::thread::spawn(move || {
                for turn in 0..8 {
                    barrier.wait();
                    let output = Command::new(env!("CARGO_BIN_EXE_bullseye"))
                        .env("BULLSEYE_DATA_DIR", &data)
                        .args([
                            "--no-config",
                            "commit",
                            "--op",
                            "track",
                            "--name",
                            &format!("worker {worker} turn {turn}"),
                            "--acceptance",
                            "done",
                            "--cwd",
                        ])
                        .arg(&cwd)
                        .output()
                        .unwrap();
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let main = bullseye::store::load(&dir.path().join("bullseye.yaml")).unwrap();
    let other = bullseye::store::load(&other.join("bullseye.yaml")).unwrap();
    assert_eq!(main.targets.len(), 9);
    assert_eq!(other.targets.len(), 9);
    let collisions: Vec<_> = main
        .targets
        .keys()
        .filter(|id| id.as_str() != "T1" && other.targets.contains_key(*id))
        .collect();
    assert!(
        collisions.is_empty(),
        "distinct creates reused these IDs: {collisions:?}"
    );
}
