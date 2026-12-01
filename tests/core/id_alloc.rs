// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

use super::support::*;

#[test]
fn id_alloc_historical_ids_sees_other_branch() {
    let _guard = t28_lock();
    use bullseye::id_alloc;
    let tmp = t28_repo_with_branched_id();
    let yaml = tmp.path().join("bullseye.yaml");

    let ids = id_alloc::historical_ids(&yaml).expect("history scan");
    assert!(
        ids.contains("T1"),
        "master's T1 must be in history; got: {ids:?}"
    );
    assert!(
        ids.contains("T2") && ids.contains("T3"),
        "feature-branch T2 and T3 must be visible via `git log --all`; got: {ids:?}"
    );
}

#[test]
fn id_alloc_put_skips_branched_ids() {
    let _guard = t28_lock();
    use bullseye::config::{self, Location};
    use bullseye::handler::handle_put;
    use bullseye::tools::PutTool;
    let tmp = t28_repo_with_branched_id();

    let shadow_tmp = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(shadow_tmp.path().to_path_buf()));

    // Master's bullseye.yaml has only T1, so the in-memory-only
    // allocator would pick T2 — which collides with the feature
    // branch. The git-history-aware path must pick T4.
    let cwd = tmp.path().to_string_lossy().to_string();
    let result = handle_put(PutTool {
        reason: None,
        cwd: cwd.clone(),
        id: None,
        child_of: None,
        name: Some("Master's new target".to_string()),
        value: None,
        cost: None,
        acceptance: Some(vec!["done".to_string()]),
        checks: None,
        adopt_command_checks: false,
        context: None,
        status: None,
        depends_on: None,
        blocks: None,
        origin: None,
        tags: None,
    });
    assert!(result.is_ok(), "put should succeed: {result:?}");
    let text = text_from_call_result(result.unwrap());
    assert!(
        text.contains("ids: T4") || text.contains("🎯T4 "),
        "expected next free slot to skip T2 and T3; got: {text}"
    );
    assert!(
        text.contains("allocated_id_note:"),
        "create result must surface un-missable id note (🎯T55); got: {text}"
    );

    let _ = Location::InRepo; // keep import alive
    config::set_external_root_override(None);
}

#[test]
fn id_alloc_external_mode_falls_back_to_in_memory() {
    let _guard = t28_lock();
    use bullseye::id_alloc;
    // A plain tempdir with no `.git` — historical_ids must return an
    // empty set rather than panicking or hanging.
    bullseye::id_alloc::clear_cache_for_tests();
    let tmp = tempfile::tempdir().unwrap();
    let yaml = tmp.path().join("bullseye.yaml");
    std::fs::write(&yaml, "schema_version: 5\ntargets:\n  T1:\n    name: x\n    status: identified\n    value: 0\n    cost: 0\n    acceptance: [a]\n    discovered: 2026-01-01\n").unwrap();

    let ids = id_alloc::historical_ids(&yaml).expect("external mode is empty, not an error");
    assert!(
        ids.is_empty(),
        "no git repo → empty historical set; got: {ids:?}"
    );
}

#[test]
fn id_alloc_explicit_collision_with_branched_id_is_rejected() {
    let _guard = t28_lock();
    use bullseye::config::{self, Location};
    use bullseye::handler::handle_put;
    use bullseye::tools::PutTool;
    let tmp = t28_repo_with_branched_id();

    let shadow_tmp = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(shadow_tmp.path().to_path_buf()));

    // Try to explicitly create T2 — which doesn't exist on master's
    // tree but DOES exist on the feature branch's history. Must be
    // rejected with a message pointing at git history.
    let cwd = tmp.path().to_string_lossy().to_string();
    let err = handle_put(PutTool {
        reason: None,
        cwd,
        id: Some("T2".to_string()),
        child_of: None,
        name: Some("Trying to re-use a branched ID".to_string()),
        value: None,
        cost: None,
        acceptance: Some(vec!["done".to_string()]),
        checks: None,
        adopt_command_checks: false,
        context: None,
        status: None,
        depends_on: None,
        blocks: None,
        origin: None,
        tags: None,
    })
    .expect_err("explicit T2 must be rejected — T2 exists in history");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("T2") && msg.contains("git history"),
        "error should mention T2 and git history: {msg}"
    );

    let _ = Location::InRepo;
    config::set_external_root_override(None);
}

#[test]
fn id_alloc_subdivide_skips_branched_subtarget_ids() {
    let _guard = t28_lock();
    use bullseye::config::{self, Location};
    use bullseye::handler::handle_subdivide;
    use bullseye::tools::SubdivideTool;
    use std::process::Command;
    bullseye::id_alloc::clear_cache_for_tests();

    // Repo where T1 exists on master and a branch added T1.1.
    let tmp = tempfile::tempdir().unwrap();
    t28_git_init(tmp.path());
    let path = store::create_at(tmp.path(), Location::InRepo, "t28-sub").unwrap();
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "init"]);

    t28_git(tmp.path(), &["checkout", "-q", "-b", "feature"]);
    {
        let mut file = store::load(&path).unwrap();
        let mut t11 = file.targets["T1"].clone();
        t11.name = "Branched T1.1".to_string();
        t11.depends_on = vec![];
        file.targets.insert("T1.1".to_string(), t11);
        store::save(&path, &file).unwrap();
    }
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "feature: add T1.1"]);
    t28_git(tmp.path(), &["checkout", "-q", "master"]);
    bullseye::id_alloc::clear_cache_for_tests();

    let shadow_tmp = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(shadow_tmp.path().to_path_buf()));

    // Master sees T1 only. Subdividing T1 should produce T1.2 (skipping
    // the branched T1.1), not T1.1 itself.
    let cwd = tmp.path().to_string_lossy().to_string();
    handle_subdivide(SubdivideTool {
        cwd,
        parent: "T1".to_string(),
        mode: "add".to_string(),
        children: vec![child_spec("First spillover", &["a"])],
        retire_reason: None,
        tail: None,
    })
    .expect("subdivide should succeed");

    let file = store::load(&path).unwrap();
    assert!(
        file.targets.contains_key("T1.2"),
        "subdivide should have picked T1.2 to avoid the branched T1.1; \
         targets: {:?}",
        file.targets.keys().collect::<Vec<_>>()
    );
    assert!(
        !file.targets.contains_key("T1.1"),
        "T1.1 is on the other branch, not master — must not appear on master here"
    );

    // Silence the unused-Command import on platforms where the test
    // body doesn't reference it directly.
    let _ = Command::new("git");
    config::set_external_root_override(None);
}

#[test]
fn id_alloc_memoises_until_refs_move() {
    let _guard = t28_lock();
    use bullseye::id_alloc;
    let tmp = t28_repo_with_branched_id();
    let yaml = tmp.path().join("bullseye.yaml");

    // First call seeds the cache. A second call after the repo's refs
    // move must RESCAN (🎯T78.1).
    //
    // This assertion is inverted from what it was. The old contract —
    // "process-scoped and intentionally stale" — was coherent while
    // bullseye was a stdio server: the process was one agent session,
    // so the snapshot could not outlive the scope it was taken for.
    // Serving MCP from a supervised daemon breaks that assumption, and
    // the stale snapshot became a silent ID-collision bug: a fresh
    // process refused an ID reserved in git history while a long-lived
    // one created it. Validity is now keyed on a ref fingerprint, so
    // memoisation survives (see the unchanged-repo case below) while
    // staleness does not.
    let first = id_alloc::historical_ids(&yaml).expect("history scan");
    // Add a new commit that introduces T99 *after* the first scan.
    {
        let mut file = store::load(&yaml).unwrap();
        let today = chrono::Local::now().date_naive();
        file.targets.insert(
            "T99".to_string(),
            bullseye::schema::Target {
                name: "Added post-scan".to_string(),
                status: bullseye::schema::Status::Identified,
                value: 0.0,
                cost: 0.0,
                actual_cost: None,
                attestation: None,
                set_aside_reason: None,
                acceptance: vec!["a".to_string()],
                checks: vec![],
                context: String::new(),
                gates: vec![],
                depends_on: vec![],
                cross_depends: vec![],
                cross_enables: vec![],
                tags: vec![],
                strategy: None,
                models: None,
                origin: "test".to_string(),
                discovered: today,
                achieved: None,
                owned_by: None,
                postponed_until: None,
                postpone_predicate: None,
                due: None,
            },
        );
        store::save(&yaml, &file).unwrap();
    }
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "add T99"]);

    let second = id_alloc::historical_ids(&yaml).expect("history scan");
    assert!(
        second.contains("T99"),
        "T99 entered history after the first scan; a moved ref must invalidate the cache"
    );
    assert!(
        first.is_subset(&second),
        "a rescan must not lose IDs the first scan found: {first:?} vs {second:?}"
    );

    // Memoisation still holds when nothing moved: same refs, same set,
    // so the fix did not turn every call into a full history rescan.
    let repeat = id_alloc::historical_ids(&yaml).expect("history scan");
    assert_eq!(second, repeat, "an unchanged repo must still be memoised");

    // Clearing the cache is still supported for tests.
    bullseye::id_alloc::clear_cache_for_tests();
    let third = id_alloc::historical_ids(&yaml).expect("history scan");
    assert!(
        third.contains("T99"),
        "after cache clear, fresh scan must include T99"
    );
}

#[test]
fn id_alloc_deleted_targets_remain_reserved() {
    let _guard = t28_lock();
    use bullseye::id_alloc;
    bullseye::id_alloc::clear_cache_for_tests();

    // master starts with T1, T2. A later commit deletes T2. T2 must
    // still appear in historical_ids — it was added once.
    let tmp = tempfile::tempdir().unwrap();
    t28_git_init(tmp.path());
    let path = store::create_at(
        tmp.path(),
        bullseye::config::Location::InRepo,
        "t28-deleted",
    )
    .unwrap();
    {
        let mut file = store::load(&path).unwrap();
        let today = chrono::Local::now().date_naive();
        file.targets.insert(
            "T2".to_string(),
            bullseye::schema::Target {
                name: "Will be deleted".to_string(),
                status: bullseye::schema::Status::Identified,
                value: 0.0,
                cost: 0.0,
                actual_cost: None,
                attestation: None,
                set_aside_reason: None,
                acceptance: vec!["a".to_string()],
                checks: vec![],
                context: String::new(),
                gates: vec![],
                depends_on: vec![],
                cross_depends: vec![],
                cross_enables: vec![],
                tags: vec![],
                strategy: None,
                models: None,
                origin: "test".to_string(),
                discovered: today,
                achieved: None,
                owned_by: None,
                postponed_until: None,
                postpone_predicate: None,
                due: None,
            },
        );
        store::save(&path, &file).unwrap();
    }
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "add T1, T2"]);

    // Delete T2.
    {
        let mut file = store::load(&path).unwrap();
        file.targets.remove("T2");
        store::save(&path, &file).unwrap();
    }
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "remove T2"]);
    bullseye::id_alloc::clear_cache_for_tests();

    let ids = id_alloc::historical_ids(&path).expect("history scan");
    assert!(
        ids.contains("T2"),
        "T2 was added once; even after deletion it must stay reserved. Got: {ids:?}"
    );
}

#[test]
fn historical_ids_fail_closed_on_git_timeout() {
    // Fable F6 / 🎯T28: a wedged `git log` must refuse allocation, not
    // invent the next T{n} from live keys alone. The timeout is injected
    // on this thread only — a PATH shim would poison parallel tests.
    let _guard = t28_lock();
    use bullseye::config::Location;

    bullseye::id_alloc::clear_cache_for_tests();
    let tmp = tempfile::tempdir().unwrap();
    t28_git_init(tmp.path());
    let yaml = store::create_at(tmp.path(), Location::InRepo, "t28-timeout").unwrap();
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "init"]);
    bullseye::id_alloc::clear_cache_for_tests();

    bullseye::bounded::force_git_log_timeout_for_tests(true);
    let result = std::panic::catch_unwind(|| bullseye::id_alloc::historical_ids(&yaml));
    bullseye::bounded::force_git_log_timeout_for_tests(false);
    let err = result
        .expect("scan must not panic")
        .expect_err("git log timeout must fail closed, not return an empty set");
    assert_eq!(
        err.code(),
        bullseye::api::ErrorCode::IdHistoryScanFailed,
        "scan failure must not masquerade as id_reserved (🎯T92)"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("timed out") || msg.contains("scan failed"),
        "error should name the scan failure: {msg}"
    );
}

#[test]
fn id_history_incremental_scan_after_new_commit() {
    let _guard = t28_lock();
    use bullseye::config::{self, Location};
    use bullseye::id_alloc;

    let data = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(data.path().to_path_buf()));
    bullseye::id_alloc::clear_cache_for_tests();

    let tmp = tempfile::tempdir().unwrap();
    t28_git_init(tmp.path());
    let yaml = store::create_at(tmp.path(), Location::InRepo, "t92-incr").unwrap();
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "init"]);

    id_alloc::historical_ids(&yaml).expect("initial full scan");
    let first_args = id_alloc::last_git_log_args_for_tests().expect("git log ran");
    assert!(
        first_args.iter().any(|a| a == "--all"),
        "first scan must walk all refs: {first_args:?}"
    );
    assert_eq!(id_alloc::git_log_invocation_count_for_tests(), 1);

    id_alloc::clear_process_cache_for_tests();
    id_alloc::historical_ids(&yaml).expect("reload from disk");
    assert_eq!(
        id_alloc::git_log_invocation_count_for_tests(),
        1,
        "unchanged tips must not re-run git log"
    );

    {
        let mut file = store::load(&yaml).unwrap();
        let today = chrono::Local::now().date_naive();
        file.targets.insert(
            "T50".to_string(),
            bullseye::schema::Target {
                name: "post-persist".to_string(),
                status: bullseye::schema::Status::Identified,
                value: 0.0,
                cost: 0.0,
                actual_cost: None,
                attestation: None,
                set_aside_reason: None,
                acceptance: vec!["a".to_string()],
                checks: vec![],
                context: String::new(),
                gates: vec![],
                depends_on: vec![],
                cross_depends: vec![],
                cross_enables: vec![],
                tags: vec![],
                strategy: None,
                models: None,
                origin: "test".to_string(),
                discovered: today,
                achieved: None,
                owned_by: None,
                postponed_until: None,
                postpone_predicate: None,
                due: None,
            },
        );
        store::save(&yaml, &file).unwrap();
    }
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(tmp.path(), &["commit", "-q", "-m", "add T50"]);

    id_alloc::clear_process_cache_for_tests();
    let ids = id_alloc::historical_ids(&yaml).expect("incremental scan");
    assert!(
        ids.contains("T50"),
        "incremental scan must see T50: {ids:?}"
    );
    let incr_args = id_alloc::last_git_log_args_for_tests().expect("incremental git log");
    assert!(
        incr_args.iter().any(|a| a == "--not"),
        "second scan must use --not prior tips: {incr_args:?}"
    );
    assert!(
        !incr_args.iter().any(|a| a == "--all"),
        "incremental scan must not use --all: {incr_args:?}"
    );
    let not_pos = incr_args
        .iter()
        .position(|a| *a == "--not")
        .expect("--not in incremental args");
    let positive_refs = not_pos.saturating_sub(3);
    assert_eq!(
        positive_refs, 1,
        "incremental scan must walk only new ref tips, not every ref: {incr_args:?}"
    );

    config::set_external_root_override(None);
}

// --- 🎯T29: bullseye_resolve --------------------------------------------

/// File a target with `bullseye_put` from `cwd`, returning the tool's
/// text on success or its debug-formatted error.
fn t913_put(cwd: &std::path::Path, id: Option<&str>) -> Result<String, String> {
    use bullseye::handler::handle_put;
    use bullseye::tools::PutTool;
    handle_put(PutTool {
        reason: None,
        cwd: cwd.to_string_lossy().to_string(),
        id: id.map(str::to_string),
        child_of: None,
        name: Some("T913 filing".to_string()),
        value: None,
        cost: None,
        acceptance: Some(vec!["done".to_string()]),
        checks: None,
        adopt_command_checks: false,
        context: None,
        status: None,
        depends_on: None,
        blocks: None,
        origin: None,
        tags: None,
    })
    .map(text_from_call_result)
    .map_err(|e| format!("{e:?}"))
}

/// A repo with T1 committed on master and a linked worktree on branch
/// `worker` cut at that commit. Returns (main dir, worktree parent dir,
/// worktree path).
fn t913_repo_with_worktree() -> (tempfile::TempDir, tempfile::TempDir, std::path::PathBuf) {
    use bullseye::config::Location;
    bullseye::id_alloc::clear_cache_for_tests();
    let main = tempfile::tempdir().unwrap();
    t28_git_init(main.path());
    store::create_at(main.path(), Location::InRepo, "t913").unwrap();
    t28_git(main.path(), &["add", "bullseye.yaml"]);
    t28_git(main.path(), &["commit", "-q", "-m", "init"]);

    let outside = tempfile::tempdir().unwrap();
    let worktree = outside.path().join("worker");
    t28_git(
        main.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "worker",
            worktree.to_str().unwrap(),
        ],
    );
    (main, outside, worktree)
}

#[test]
fn worktree_filing_skips_ids_on_the_main_ledger_after_its_branch_point() {
    // jevons 🎯T913: the main clone files T2 (committed) and T3, T4
    // (still uncommitted — rows ride the commit of the work they track).
    // A worktree cut before any of them must allocate T5, not T2 (which
    // history alone would already prevent) and not T3 (which it would
    // not: no ref contains an uncommitted row).
    let _guard = t28_lock();
    use bullseye::config;
    let data = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(data.path().to_path_buf()));
    let (main, _outside, worktree) = t913_repo_with_worktree();

    t913_put(main.path(), None).expect("main files T2");
    t28_git(main.path(), &["commit", "-q", "-am", "file T2"]);
    t913_put(main.path(), None).expect("main files T3");
    t913_put(main.path(), None).expect("main files T4");

    let main_ids: std::collections::HashSet<String> =
        store::load(&main.path().join("bullseye.yaml"))
            .unwrap()
            .targets
            .into_keys()
            .collect();
    for id in ["T1", "T2", "T3", "T4"] {
        assert!(
            main_ids.contains(id),
            "main ledger should hold {id}: {main_ids:?}"
        );
    }

    let filed = t913_put(&worktree, None).expect("worktree filing succeeds");
    assert!(
        filed.contains("🎯T5 "),
        "worktree must skip every ID the main ledger uses; got: {filed}"
    );
    assert!(
        !main_ids.contains("T5"),
        "T5 must be free on main: {main_ids:?}"
    );

    // An explicit ID that the main ledger holds uncommitted is reserved.
    let err =
        t913_put(&worktree, Some("T4")).expect_err("explicit T4 from the worktree must be refused");
    assert!(
        err.contains("T4") && err.contains("another worktree"),
        "refusal should name T4 and the worktree source: {err}"
    );

    // And the other direction: main sees the worktree's uncommitted T5.
    let back = t913_put(main.path(), None).expect("main files again");
    assert!(
        back.contains("🎯T6 "),
        "main must skip the worktree's uncommitted T5; got: {back}"
    );

    config::set_external_root_override(None);
}

#[test]
fn worktree_whose_directory_is_gone_does_not_block_allocation() {
    // A worktree deleted without `git worktree prune` is still listed;
    // its missing ledger contributes nothing rather than refusing.
    let _guard = t28_lock();
    use bullseye::config;
    let data = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(data.path().to_path_buf()));
    let (main, _outside, worktree) = t913_repo_with_worktree();

    t913_put(&worktree, None).expect("worktree files T2");
    std::fs::remove_dir_all(&worktree).unwrap();

    let filed = t913_put(main.path(), None).expect("main filing succeeds");
    assert!(
        filed.contains("🎯T2 "),
        "a vanished worktree's rows free their IDs; got: {filed}"
    );

    config::set_external_root_override(None);
}

/// A repo with a locked sibling worktree whose ledger does not answer.
fn repo_with_stalled_sibling() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    std::path::PathBuf,
    Vec<u8>,
) {
    let (main, outside, worktree) = t913_repo_with_worktree();
    t28_git(
        main.path(),
        &[
            "worktree",
            "lock",
            "--reason",
            "test",
            worktree.to_str().unwrap(),
        ],
    );
    let (fifo, original) = stall_ledger(&worktree);
    (main, outside, fifo, original)
}

#[test]
fn write_that_allocates_nothing_never_reads_a_stalled_sibling() {
    // D3: an update of an existing target used to run the worktree scan
    // and block in `open` on the sibling's ledger for as long as the
    // volume did not answer.
    let _guard = t28_lock();
    use bullseye::config;
    let data = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(data.path().to_path_buf()));
    let (main, _outside, fifo, original) = repo_with_stalled_sibling();

    let cwd = main.path().to_string_lossy().to_string();
    let answer = within(std::time::Duration::from_secs(10), move || {
        bullseye::handler::handle_apply(bullseye::tools::ApplyTool {
            cwd,
            fragment: "targets:\n  T1:\n    context_append: updated while a sibling stalls\n"
                .into(),
            base: None,
            reason: None,
        })
        .map(text_from_call_result)
        .map_err(|e| format!("{e:?}"))
    });
    release_ledger(&fifo, &original);
    let text = answer
        .expect("an update must not wait on a sibling worktree's ledger")
        .expect("update succeeds");
    assert!(text.contains("Updated 🎯T1"), "{text}");
    assert!(
        !text.contains("did not answer"),
        "a write that allocates nothing must not touch siblings: {text}"
    );
    config::set_external_root_override(None);
}

#[test]
fn allocating_write_skips_a_stalled_sibling_and_says_so() {
    // D3: a create needs every worktree's keys, but a sibling that does
    // not answer within the bound is skipped and named in the result,
    // as an unmounted sibling (a missing file) already is in effect.
    let _guard = t28_lock();
    use bullseye::config;
    let data = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(data.path().to_path_buf()));
    let (main, _outside, fifo, original) = repo_with_stalled_sibling();

    let bound = std::time::Duration::from_secs(15);
    let main_path = main.path().to_path_buf();
    let first = within(bound, move || t913_put(&main_path, None));
    let main_path = main.path().to_path_buf();
    // The first read is still parked; a second write must not park
    // another thread behind it, and must still say what it skipped.
    let second = within(bound, move || t913_put(&main_path, None));
    release_ledger(&fifo, &original);

    for (n, answer) in [first, second].into_iter().enumerate() {
        let text = answer
            .unwrap_or_else(|| panic!("create {n} must return while a sibling stalls"))
            .unwrap_or_else(|e| panic!("create {n} succeeds: {e}"));
        assert!(text.contains("Created 🎯T"), "{text}");
        assert!(
            text.contains("did not answer") && text.contains("worker/bullseye.yaml"),
            "result must name the sibling it skipped: {text}"
        );
    }
    config::set_external_root_override(None);
}

#[test]
fn re_created_git_metadata_recovers_all_missing_remembered_tips() {
    // field-app, 2026-12-01: .git was re-created at the same path, leaving
    // every persisted tip absent while its target IDs still needed reserving.
    let _guard = t28_lock();
    use bullseye::{handler, id_alloc};
    let data = tempfile::tempdir().unwrap();
    let _shadow = ShadowFixture::with_root(data.path());
    let tmp = t28_repo_with_branched_id();
    let yaml = tmp.path().join("bullseye.yaml");
    let old_ids = id_alloc::historical_ids(&yaml).expect("persist original history");
    assert!(old_ids.contains("T2") && old_ids.contains("T3"));
    let state_path = std::fs::read_dir(data.path().join("id-history"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let old_state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    let old_tips = old_state["scanned_tips"].as_array().unwrap();
    assert!(!old_tips.is_empty());

    std::fs::remove_dir_all(tmp.path().join(".git")).unwrap();
    t28_git_init(tmp.path());
    let mut file = store::load(&yaml).unwrap();
    file.targets
        .insert("T1.1".into(), file.targets["T1"].clone());
    file.targets
        .get_mut("T1")
        .unwrap()
        .depends_on
        .push("T1.1".into());
    store::save(&yaml, &file).unwrap();
    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(
        tmp.path(),
        &["commit", "-q", "-m", "import replacement history"],
    );
    for tip in old_tips {
        let result = std::process::Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["cat-file", "-e", tip.as_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "remembered tip still exists: {tip}"
        );
    }

    id_alloc::clear_process_cache_for_tests();
    let scans_before = id_alloc::git_log_invocation_count_for_tests();
    let cwd = tmp.path().to_string_lossy().to_string();
    let create = || {
        let mut request = t64_commit(&cwd, "track");
        request.name = Some("Allocation after Git replacement".into());
        request.acceptance = Some(vec![
            "Allocation recovers without losing reservations".into(),
        ]);
        text_from_call_result(handler::handle_commit(request).unwrap())
    };
    let text = create();
    assert!(text.contains("ids: T4\n"), "{text}");
    assert_eq!(
        id_alloc::git_log_invocation_count_for_tests() - scans_before,
        2,
        "one failed incremental scan followed by one full scan"
    );
    assert!(store::load(&yaml).unwrap().targets.contains_key("T4"));
    let recovered: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    for id in old_ids.iter().map(String::as_str).chain(["T1.1"]) {
        assert!(
            recovered["ids"].as_array().unwrap().contains(&id.into()),
            "{id}"
        );
    }
    let recovered_tips = recovered["scanned_tips"].as_array().unwrap();
    assert!(!recovered_tips.is_empty());
    for tip in recovered_tips {
        assert!(!old_tips.contains(tip));
        t28_git(tmp.path(), &["cat-file", "-e", tip.as_str().unwrap()]);
    }

    t28_git(tmp.path(), &["add", "bullseye.yaml"]);
    t28_git(
        tmp.path(),
        &["commit", "-q", "-m", "persist recovered allocation"],
    );
    id_alloc::clear_process_cache_for_tests();
    let scans_before = id_alloc::git_log_invocation_count_for_tests();
    let text = create();
    assert!(text.contains("ids: T5\n"), "{text}");
    assert_eq!(
        id_alloc::git_log_invocation_count_for_tests() - scans_before,
        1
    );
    let args = id_alloc::last_git_log_args_for_tests().unwrap();
    assert!(args.iter().any(|arg| arg == "--not"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--all"), "{args:?}");
}

#[test]
fn a_pruned_remembered_tip_does_not_disable_the_scan() {
    // Analysis 2026-11-22, D5: the incremental scan runs
    // `git log <new tips> --not <remembered tips>`; once a remembered tip
    // is pruned by `git gc`, git answers `fatal: bad object` on every
    // later write until someone deletes the ID-history store by hand.
    let _guard = t28_lock();
    use bullseye::{config, id_alloc};
    let data = tempfile::tempdir().unwrap();
    config::set_external_root_override(Some(data.path().to_path_buf()));
    let tmp = t28_repo_with_branched_id();
    let yaml = tmp.path().join("bullseye.yaml");

    // Remember the feature branch's tip, then lose it for good.
    let ids = id_alloc::historical_ids(&yaml).expect("first scan");
    assert!(ids.contains("T3"), "{ids:?}");
    t28_git(tmp.path(), &["branch", "-q", "-D", "feature"]);
    t28_git(tmp.path(), &["reflog", "expire", "--expire=now", "--all"]);
    t28_git(tmp.path(), &["gc", "-q", "--prune=now"]);
    // A new tip makes the next scan incremental.
    t28_git(
        tmp.path(),
        &["commit", "-q", "--allow-empty", "-m", "move master"],
    );
    id_alloc::clear_process_cache_for_tests();

    let ids =
        id_alloc::historical_ids(&yaml).expect("a pruned remembered tip must not fail the scan");
    assert!(
        ids.contains("T2") && ids.contains("T3"),
        "grow-only history keeps the pruned branch's IDs: {ids:?}"
    );
    // And the store has recovered: the scan after that is incremental
    // again rather than failing or rescanning in full forever.
    t28_git(
        tmp.path(),
        &["commit", "-q", "--allow-empty", "-m", "move again"],
    );
    id_alloc::clear_process_cache_for_tests();
    id_alloc::historical_ids(&yaml).expect("later scans succeed");
    let args = id_alloc::last_git_log_args_for_tests().unwrap();
    assert!(
        args.iter().any(|a| a == "--not"),
        "the recovered store is incremental again: {args:?}"
    );
    config::set_external_root_override(None);
}
