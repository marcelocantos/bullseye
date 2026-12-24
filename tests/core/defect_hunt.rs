// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Reproductions from docs/audits/defect-hunt-2026-11-20.md.
//! Each test is the report's probe: it fails on this tree for the
//! reason the finding gives, and passes once that mechanism is gone.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::support::*;

const ONE_TARGET: &str = "\
schema_version: 7
targets:
  T1:
    name: one
    status: identified
    value: 1.0
    cost: 1.0
    acceptance: [ok]
    context: seed
    discovered: 2026-01-01
";

fn two_targets() -> String {
    format!(
        "{ONE_TARGET}  T2:\n    name: two\n    status: identified\n    value: 1.0\n    \
         cost: 1.0\n    acceptance: [ok]\n    context: seed\n    discovered: 2026-01-01\n"
    )
}

fn stamped(path: &Path, yaml: &str) {
    std::fs::write(path, yaml).unwrap();
    let file = store::load(path).expect("seed ledger loads");
    store::save(path, &file).expect("seed ledger stamps");
}

fn real_git() -> PathBuf {
    let out = Command::new("/usr/bin/which")
        .arg("git")
        .output()
        .expect("which git");
    assert!(out.status.success(), "git is not on PATH");
    PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
}

fn git(real: &Path, dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(real)
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git")
}

fn git_ok(real: &Path, dir: &Path, args: &[&str]) -> String {
    let out = git(real, dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(real: &Path, dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(real, dir, &["init", "-q", "-b", "master"]);
    git_ok(real, dir, &["config", "user.email", "hunt@example.com"]);
    git_ok(real, dir, &["config", "user.name", "Hunt"]);
    git_ok(real, dir, &["config", "commit.gpgsign", "false"]);
    let hooks = dir.join(".git/empty-hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    git_ok(
        real,
        dir,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
}

/// How long a child may take, measured from its spawn. Every child proves
/// its bound by a short deadline of its own (300 ms) against a wedged
/// process that would block for two minutes, so this only has to be far
/// below that and far above a loaded machine's cost of starting the test
/// binary and its helpers. The gate runs beside other agents' builds, where
/// a 4 s limit expired before the child had started its 300 ms clock.
const CHILD_LIMIT: Duration = Duration::from_secs(30);

/// Re-exec this test in a child whose environment cannot leak into the
/// rest of the suite (PATH, TMPDIR). The child sees `BULLSEYE_DEFECT_CHILD`.
fn run_child(role: &str, extra: &[(&str, &std::ffi::OsStr)]) -> String {
    // The integration-test thread is named `core::defect_hunt::<fn>`.
    // A short function name with `--exact` matches nothing, the child
    // exits 0, and the parent reads that as success.
    let test_name = std::thread::current()
        .name()
        .expect("defect child is spawned from a named test")
        .to_string();
    let exe = std::env::current_exe().expect("current exe");
    let mut cmd = Command::new(exe);
    cmd.arg(&test_name)
        .arg("--exact")
        .env("BULLSEYE_DEFECT_CHILD", role)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in extra {
        cmd.env(key, value);
    }
    // Own process group so a timeout can kill the child and any git/sleep
    // it spawned. `git_hash_object` puts its git in a further group, so
    // that pid is recorded separately and killed from the pidfile.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd.spawn().expect("spawn defect child");
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let limit = CHILD_LIMIT;
    match rx.recv_timeout(limit) {
        Ok(Ok(out)) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "{role} child failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            assert!(
                stdout.contains("1 passed"),
                "{role} child did not run {test_name}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            stderr.into_owned()
        }
        Ok(Err(e)) => panic!("{role} child: {e}"),
        Err(_) => {
            kill_group(pid);
            kill_recorded_git(extra);
            panic!("{role} child still blocked after {limit:?}");
        }
    }
}

fn kill_group(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &format!("-{pid}")])
        .status();
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
}

fn kill_recorded_git(extra: &[(&str, &std::ffi::OsStr)]) {
    let Some((_, path)) = extra.iter().find(|(key, _)| *key == "BULLSEYE_GIT_PID") else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(pid) = text.trim().parse::<u32>() else {
        return;
    };
    kill_group(pid);
}

fn child_role() -> Option<String> {
    std::env::var("BULLSEYE_DEFECT_CHILD").ok()
}

// --- finding 1: flock follows TMPDIR ------------------------------------

#[test]
fn two_writers_with_different_tmpdir_keep_both_updates() {
    tmpdir_writers_probe(false);
}

#[test]
fn symlink_and_direct_writers_share_one_lock() {
    tmpdir_writers_probe(true);
}

fn tmpdir_writers_probe(via_link: bool) {
    if child_role().is_some() {
        tmpdir_writer_child();
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ledger = tmp.path().join("bullseye.yaml");
    let direct = if via_link {
        let nested = tmp.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let direct = nested.join("bullseye.yaml");
        stamped(&direct, &two_targets());
        std::os::unix::fs::symlink(&direct, &ledger).unwrap();
        direct
    } else {
        stamped(&ledger, &two_targets());
        ledger.clone()
    };
    let tmp_a = tmp.path().join("tmp-a");
    let tmp_b = tmp.path().join("tmp-b");
    std::fs::create_dir(&tmp_a).unwrap();
    std::fs::create_dir(&tmp_b).unwrap();
    let enter_a = tmp.path().join("enter-a");
    let enter_b = tmp.path().join("enter-b");
    let test = std::thread::current()
        .name()
        .expect("writer children spawn from a named test")
        .to_string();
    let spawn = |role: &str, tmpdir: &Path, enter_self: &Path, enter_peer: &Path, id: &str| {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(exe);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.arg(&test)
            .arg("--exact")
            .env("BULLSEYE_DEFECT_CHILD", role)
            .env("TMPDIR", tmpdir)
            .env(
                "BULLSEYE_LEDGER",
                if role == "tmpdir-b" { &direct } else { &ledger },
            )
            .env("BULLSEYE_ENTER_SELF", enter_self)
            .env("BULLSEYE_ENTER_PEER", enter_peer)
            .env("BULLSEYE_ID", id)
            .env("BULLSEYE_MARKER", format!("from-{id}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn writer")
    };
    let child_a = spawn("tmpdir-a", &tmp_a, &enter_a, &enter_b, "T1");
    let child_b = spawn("tmpdir-b", &tmp_b, &enter_b, &enter_a, "T2");
    let finish = |child: std::process::Child, role: &str| {
        let pid = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        match rx.recv_timeout(CHILD_LIMIT) {
            Ok(Ok(out)) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(
                    out.status.success() && stdout.contains("1 passed"),
                    "{role} did not run the writer\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
            Ok(Err(e)) => panic!("{role}: {e}"),
            Err(_) => {
                kill_group(pid);
                panic!("{role} still blocked; the writers did not both finish");
            }
        }
    };
    finish(child_a, "tmpdir-a");
    finish(child_b, "tmpdir-b");
    let text = std::fs::read_to_string(&ledger).unwrap();
    assert!(
        text.contains("from-T1") && text.contains("from-T2"),
        "both updates must survive different TMPDIR values; got:\n{text}"
    );
}

fn tmpdir_writer_child() {
    let path = PathBuf::from(std::env::var("BULLSEYE_LEDGER").unwrap());
    let enter_self = PathBuf::from(std::env::var("BULLSEYE_ENTER_SELF").unwrap());
    let enter_peer = PathBuf::from(std::env::var("BULLSEYE_ENTER_PEER").unwrap());
    let id = std::env::var("BULLSEYE_ID").unwrap();
    let marker = std::env::var("BULLSEYE_MARKER").unwrap();
    store::with_locked_mutation(&path, |file| {
        std::fs::write(&enter_self, b"1").ok();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !enter_peer.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        file.targets.get_mut(&id).unwrap().context = marker.clone();
        Ok::<(), bullseye::api::CodedError>(())
    })
    .expect("locked mutation");
}

// --- finding 3: stamp is the hash line only -----------------------------

#[test]
fn body_edit_that_keeps_the_hash_line_is_not_overwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bullseye.yaml");
    stamped(&path, ONE_TARGET);
    let err = store::with_locked_mutation(&path, |file| {
        let text = std::fs::read_to_string(&path).unwrap();
        let edited = text.replace("context: seed", "context: EditorKept");
        assert_ne!(text, edited, "seed context must be on disk");
        assert!(
            edited.contains("# content_hash:"),
            "the hash line stays so the stamp still matches"
        );
        std::fs::write(&path, edited).unwrap();
        file.targets.get_mut("T1").unwrap().context = "ToolWrote".into();
        Ok::<(), bullseye::api::CodedError>(())
    })
    .expect_err("a body edit under the lock must be a conflict");
    assert!(
        matches!(err, store::MutationError::Conflict { .. }),
        "{err}"
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("EditorKept"),
        "the editor's text must still be the file; got:\n{text}"
    );
    assert!(
        !text.contains("ToolWrote"),
        "the tool write must not have replaced the editor; got:\n{text}"
    );
}

// --- finding 2: commit-mode retry replays a stale snapshot --------------

#[test]
fn commit_mode_conflict_reapplies_onto_the_winning_ledger() {
    commit_retry_probe("update-ref");
}

#[test]
fn commit_mode_ref_move_after_read_keeps_the_winning_update() {
    commit_retry_probe("show");
}

#[test]
fn commit_mode_ref_move_before_write_keeps_the_winning_update() {
    commit_retry_probe("--absolute-git-dir");
}

fn commit_retry_probe(race_at: &str) {
    if child_role().as_deref() == Some("commit-retry") {
        commit_retry_child();
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let real = real_git();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    let ledger = repo.join("bullseye.yaml");
    std::fs::write(&ledger, ONE_TARGET).unwrap();
    git_ok(&real, &repo, &["add", "bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "base"]);
    git_ok(&real, &repo, &["checkout", "-q", "-b", "other"]);
    let other = ONE_TARGET.replace("name: one", "name: from-other");
    std::fs::write(&ledger, &other).unwrap();
    assert!(
        store::load(&ledger).is_ok(),
        "other writer's ledger must load"
    );
    git_ok(&real, &repo, &["add", "bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "other"]);
    let other_sha = git_ok(&real, &repo, &["rev-parse", "HEAD"]);
    git_ok(&real, &repo, &["checkout", "-q", "master"]);

    let bin = tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let once = tmp.path().join("update-ref-once");
    let script = bin.join("git");
    std::fs::write(
        &script,
        r#"#!/bin/sh
real="$BULLSEYE_REAL_GIT"
once="$BULLSEYE_UPDATE_REF_ONCE"
other="$BULLSEYE_OTHER_SHA"
repo="."
prev=
hit=
for arg in "$@"; do
  if [ "$prev" = "-C" ]; then repo="$arg"; fi
  if [ "$arg" = "$BULLSEYE_RACE_AT" ]; then hit=1; fi
  prev="$arg"
done
if [ -n "$hit" ] && [ ! -f "$once" ]; then
  : > "$once"
  if [ "$BULLSEYE_RACE_AT" = "show" ]; then
    "$real" "$@" || exit $?
    "$real" -C "$repo" update-ref refs/heads/master "$other" || exit $?
    exit 0
  fi
  "$real" -C "$repo" update-ref refs/heads/master "$other" || exit $?
fi
exec "$real" "$@"
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
    }
    let path_val = std::ffi::OsString::from(format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    ));
    run_child(
        "commit-retry",
        &[
            ("PATH", path_val.as_os_str()),
            ("BULLSEYE_REAL_GIT", real.as_os_str()),
            ("BULLSEYE_UPDATE_REF_ONCE", once.as_os_str()),
            ("BULLSEYE_RACE_AT", std::ffi::OsStr::new(race_at)),
            ("BULLSEYE_OTHER_SHA", std::ffi::OsStr::new(&other_sha)),
            ("BULLSEYE_REPO", repo.as_os_str()),
        ],
    );
    let shown = git_ok(&real, &repo, &["show", "master:bullseye.yaml"]);
    assert!(
        shown.contains("our-writer"),
        "the caller's change must land; got:\n{shown}"
    );
    assert!(
        shown.contains("from-other"),
        "the ledger that won the race must still be there; got:\n{shown}"
    );
}

fn commit_retry_child() {
    let repo = PathBuf::from(std::env::var("BULLSEYE_REPO").unwrap());
    let ledger = repo.join("bullseye.yaml");
    bullseye::commit_mode::set_persist_override_for_tests(Some(true));
    store::with_locked_mutation(&ledger, |file| {
        file.targets.get_mut("T1").unwrap().context = "our-writer".into();
        Ok::<(), bullseye::api::CodedError>(())
    })
    .expect("commit-mode mutation");
    bullseye::commit_mode::set_persist_override_for_tests(None);
}

// --- finding 4: commit mode writes the nested ledger at the root path ---

#[test]
fn commit_mode_writes_a_nested_ledger_at_its_own_path() {
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    let nested = repo.join("sub");
    std::fs::create_dir(&nested).unwrap();
    let ledger = nested.join("bullseye.yaml");
    std::fs::write(&ledger, ONE_TARGET).unwrap();
    git_ok(&real, &repo, &["add", "sub/bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "nested seed"]);
    bullseye::commit_mode::set_persist_override_for_tests(Some(true));
    let result = store::with_locked_mutation(&ledger, |file| {
        file.targets.get_mut("T1").unwrap().context = "nested-write".into();
        Ok::<(), bullseye::api::CodedError>(())
    });
    bullseye::commit_mode::set_persist_override_for_tests(None);
    result.expect("nested commit-mode write");
    let at_nested = git(&real, &repo, &["show", "master:sub/bullseye.yaml"]);
    let nested_text = String::from_utf8_lossy(&at_nested.stdout);
    assert!(
        at_nested.status.success() && nested_text.contains("nested-write"),
        "master:sub/bullseye.yaml must receive the write; status {} body:\n{nested_text}",
        at_nested.status
    );
    let at_root = git(&real, &repo, &["show", "master:bullseye.yaml"]);
    let root_text = String::from_utf8_lossy(&at_root.stdout);
    assert!(
        !at_root.status.success() || !root_text.contains("nested-write"),
        "the nested ledger must not be written at master:bullseye.yaml; got:\n{root_text}"
    );
}

// --- findings 5 and 6: id reservation misses YAML keys ------------------

#[test]
fn trailing_comment_on_a_sibling_key_is_reserved() {
    let _guard = t28_lock();
    bullseye::id_alloc::clear_cache_for_tests();
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    init_repo(&real, &main);
    let ledger = main.join("bullseye.yaml");
    std::fs::write(&ledger, ONE_TARGET).unwrap();
    git_ok(&real, &main, &["add", "bullseye.yaml"]);
    git_ok(&real, &main, &["commit", "-qm", "t1"]);
    let wt = tmp.path().join("wt");
    git_ok(
        &real,
        &main,
        &["worktree", "add", "--detach", wt.to_str().unwrap()],
    );
    let appended = format!(
        "{ONE_TARGET}  T2: # reserved by the other worktree\n    name: two\n    \
         status: identified\n    value: 1.0\n    cost: 1.0\n    acceptance: [ok]\n    \
         discovered: 2026-01-01\n"
    );
    std::fs::write(&ledger, &appended).unwrap();
    assert!(
        store::load(&ledger).is_ok(),
        "a trailing comment on a key must still load"
    );
    let wt_ledger = wt.join("bullseye.yaml");
    let scan = bullseye::id_alloc::scan_ids(&wt_ledger).expect("scan");
    assert!(
        scan.ids.contains("T2"),
        "sibling key with a trailing comment must be reserved; got {:?}",
        scan.ids
    );
    let file = store::load(&wt_ledger).unwrap();
    let next = bullseye::id_alloc::next_top_level_id(&file, &scan.ids);
    assert_eq!(next, "T3", "next id reused a sibling key: {next}");
}

#[test]
fn quoted_target_key_in_history_is_reserved() {
    let _guard = t28_lock();
    bullseye::id_alloc::clear_cache_for_tests();
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    let ledger = repo.join("bullseye.yaml");
    std::fs::write(&ledger, ONE_TARGET).unwrap();
    git_ok(&real, &repo, &["add", "bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "t1"]);
    git_ok(&real, &repo, &["checkout", "-q", "-b", "other"]);
    let quoted = "schema_version: 7\ntargets:\n  T1:\n    name: one\n    status: identified\n    \
         value: 1.0\n    cost: 1.0\n    acceptance: [ok]\n    discovered: 2026-01-01\n  \
         \"T2\":\n    name: two\n    status: identified\n    value: 1.0\n    cost: 1.0\n    \
         acceptance: [ok]\n    discovered: 2026-01-01\n";
    std::fs::write(&ledger, quoted).unwrap();
    assert!(store::load(&ledger).is_ok(), "a quoted key must load");
    git_ok(&real, &repo, &["add", "bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "quoted"]);
    git_ok(&real, &repo, &["checkout", "-q", "master"]);
    std::fs::write(&ledger, ONE_TARGET).unwrap();
    let scan = bullseye::id_alloc::scan_ids(&ledger).expect("scan");
    assert!(
        scan.ids.contains("T2"),
        "quoted key in history must be reserved; got {:?}",
        scan.ids
    );
    let file = store::load(&ledger).unwrap();
    let next = bullseye::id_alloc::next_top_level_id(&file, &scan.ids);
    assert_eq!(next, "T3", "next id reused a quoted historical key: {next}");
}

// --- finding 7: worktree id cache ignores a same-length edit ------------

#[test]
fn worktree_id_cache_sees_a_same_length_edit() {
    let _guard = t28_lock();
    bullseye::id_alloc::clear_cache_for_tests();
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    let ledger = repo.join("bullseye.yaml");
    std::fs::write(&ledger, two_targets()).unwrap();
    git_ok(&real, &repo, &["add", "bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "t1 t2"]);
    let first = bullseye::id_alloc::scan_ids(&ledger).expect("first scan");
    assert!(first.ids.contains("T2"), "precondition: {first:?}");
    let text = std::fs::read_to_string(&ledger).unwrap();
    let edited = text.replace("  T2:", "  T3:");
    assert_eq!(text.len(), edited.len(), "the edit must keep the length");
    let mtime = std::fs::metadata(&ledger).unwrap().modified().unwrap();
    std::fs::write(&ledger, &edited).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&ledger)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let second = bullseye::id_alloc::scan_ids(&ledger).expect("second scan");
    assert!(
        second.ids.contains("T3"),
        "same-length edit restored to the old mtime must still be visible; got {:?}",
        second.ids
    );
}

// --- finding 8: conflict markers served as a clean cached ledger --------

#[test]
fn conflict_markers_are_not_served_as_a_clean_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bullseye.yaml");
    stamped(&path, ONE_TARGET);
    store::load(&path).expect("prime the parse cache");
    let mut text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("# content_hash:"),
        "precondition: hash line is present"
    );
    text.push_str("\n<<<<<<< HEAD\n=======\n>>>>>>> other\n");
    std::fs::write(&path, &text).unwrap();
    let err = store::load(&path).expect_err("conflict markers must not load");
    let message = err.to_string();
    assert!(
        message.contains("parse") || message.contains("<<<<<<<") || message.contains("yaml"),
        "{message}"
    );
}

// --- finding 9: non-integer schema_version newer than this binary -------

#[test]
fn non_integer_schema_version_newer_than_this_binary_is_refused() {
    for spelling in ["8.0", "99.0", "8.5", "1e2"] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bullseye.yaml");
        let yaml = ONE_TARGET.replacen(
            "schema_version: 7",
            &format!("schema_version: {spelling}"),
            1,
        );
        std::fs::write(&path, &yaml).unwrap();
        let err = store::load(&path).expect_err(spelling);
        let message = err.to_string();
        assert!(
            message.contains("schema_version") || message.contains("Upgrade"),
            "{spelling} loaded or produced an unrelated error: {message}"
        );
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bullseye.yaml");
    let yaml = ONE_TARGET.replacen("schema_version: 7", "schema_version: 8", 1);
    std::fs::write(&path, yaml).unwrap();
    let err = store::load(&path).expect_err("integer 8");
    assert!(
        matches!(err, store::LoadError::VersionTooNew { found: 8, .. }),
        "integer 8 must stay VersionTooNew; got {err}"
    );
}

// --- finding 10: git hash-object writes stdin before the deadline -------

#[test]
fn git_hash_object_times_out_when_the_child_does_not_read_stdin() {
    if child_role().as_deref() == Some("hash-object") {
        hash_object_child();
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let pidfile = tmp.path().join("git.pid");
    let script = bin.join("git");
    std::fs::write(
        &script,
        "#!/bin/sh\necho $$ > \"$BULLSEYE_GIT_PID\"\nsleep 30\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
    }
    let path_val = std::ffi::OsString::from(format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    ));
    run_child(
        "hash-object",
        &[
            ("PATH", path_val.as_os_str()),
            ("BULLSEYE_GIT_PID", pidfile.as_os_str()),
        ],
    );
}

fn hash_object_child() {
    let dir = tempfile::tempdir().unwrap();
    let payload = vec![b'x'; 1 << 20];
    let err = bullseye::bounded::git_hash_object(dir.path(), &payload, Duration::from_millis(300))
        .expect_err("a git that never reads stdin must hit the deadline");
    assert!(
        err.to_string().contains("timed out"),
        "expected a timeout, got {err}"
    );
}

// --- finding 11: gate ancestry git has no deadline ----------------------

#[test]
fn gate_ancestry_git_is_bounded() {
    if child_role().as_deref() == Some("gate-ancestry") {
        gate_ancestry_child();
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let script = bin.join("git");
    std::fs::write(
        &script,
        "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"merge-base\" ]; then\n    \
         echo $$ > \"$BULLSEYE_GIT_PID\"\n    sleep 120\n    exit 1\n  fi\ndone\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
    }
    let path_val = std::ffi::OsString::from(format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    ));
    let repo = tmp.path().join("repo");
    let pidfile = tmp.path().join("git.pid");
    run_child(
        "gate-ancestry",
        &[
            ("PATH", path_val.as_os_str()),
            ("BULLSEYE_REPO", repo.as_os_str()),
            ("BULLSEYE_GIT_PID", pidfile.as_os_str()),
        ],
    );
}

fn gate_ancestry_child() {
    use bullseye::gatecheck::{FsGateStore, GateStore};
    // Production uses GIT_QUERY_TIMEOUT (30s). The red run already showed
    // the unbounded status() still blocked at 40s; this override is how
    // the suite proves the bound without paying that wait.
    bullseye::bounded::set_git_query_timeout_for_tests(Some(Duration::from_millis(300)));
    let repo = PathBuf::from(std::env::var("BULLSEYE_REPO").unwrap());
    std::fs::create_dir_all(&repo).unwrap();
    let store = FsGateStore::new(&repo);
    let answer = store.contains("deadbeefdeadbeef", "cafebabecafebabe");
    assert!(
        !answer,
        "a git that does not answer must not count as ancestry"
    );
}

fn executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }
}

fn fake_git_path(script: &str, dir: &Path) -> (std::ffi::OsString, PathBuf) {
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    std::fs::write(&git, script).unwrap();
    executable(&git);
    let path_val = std::ffi::OsString::from(format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    ));
    (path_val, git)
}

// --- finding 12: a failing git disables the detached-HEAD guard --------

#[test]
fn failing_git_does_not_allow_a_detached_checkout() {
    if child_role().as_deref() == Some("guard-fail") {
        guard_fail_child();
        return;
    }
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    git_ok(&real, &repo, &["commit", "--allow-empty", "-qm", "init"]);
    git_ok(&real, &repo, &["checkout", "-q", "--detach", "HEAD"]);
    let (path_val, _) = fake_git_path("#!/bin/sh\nexit 1\n", tmp.path());
    run_child(
        "guard-fail",
        &[
            ("PATH", path_val.as_os_str()),
            ("BULLSEYE_REPO", repo.as_os_str()),
        ],
    );
}

fn guard_fail_child() {
    use bullseye::repo_guard::{MutationGuard, check_mutation_allowed};
    let repo = PathBuf::from(std::env::var("BULLSEYE_REPO").unwrap());
    match check_mutation_allowed(&repo) {
        Err(MutationGuard::GitUnavailable { .. }) => {}
        other => {
            panic!("a git that exits 1 on a detached checkout must fail closed, got {other:?}")
        }
    }
}

// --- finding 13: symbolic-ref timeout is not detached HEAD --------------

#[test]
fn symbolic_ref_timeout_is_not_detached_head() {
    if child_role().as_deref() == Some("guard-timeout") {
        guard_timeout_child();
        return;
    }
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    git_ok(&real, &repo, &["commit", "--allow-empty", "-qm", "init"]);
    let (path_val, _) = fake_git_path(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"symbolic-ref\" ]; then\n    \
         echo $$ > \"$BULLSEYE_GIT_PID\"\n    sleep 120\n    exit 1\n  fi\ndone\n\
         for arg in \"$@\"; do\n  if [ \"$arg\" = \"--is-inside-work-tree\" ]; then\n    \
         echo true\n    exit 0\n  fi\ndone\nexit 0\n",
        tmp.path(),
    );
    let pidfile = tmp.path().join("git.pid");
    run_child(
        "guard-timeout",
        &[
            ("PATH", path_val.as_os_str()),
            ("BULLSEYE_REPO", repo.as_os_str()),
            ("BULLSEYE_GIT_PID", pidfile.as_os_str()),
        ],
    );
}

fn guard_timeout_child() {
    use bullseye::repo_guard::{MutationGuard, check_mutation_allowed};
    // The red probe waited 30s and got DetachedHead. The deadline override
    // classifies that same timeout without paying the production wait.
    bullseye::bounded::set_git_query_timeout_for_tests(Some(Duration::from_millis(300)));
    let repo = PathBuf::from(std::env::var("BULLSEYE_REPO").unwrap());
    match check_mutation_allowed(&repo) {
        Err(MutationGuard::GitUnavailable { reason, .. }) => {
            assert!(
                reason.contains("timed out"),
                "the refusal must be the timeout, got {reason}"
            );
        }
        other => panic!(
            "a symbolic-ref that does not answer must not be detached HEAD or allowed, got {other:?}"
        ),
    }
}

// --- finding 14: frontier uses the UTC calendar date --------------------

#[test]
fn frontier_uses_the_local_calendar_date() {
    if child_role().as_deref() == Some("frontier-tz") {
        frontier_tz_child();
        return;
    }
    // The fixed offsets span 26 hours, so at least one differs from UTC
    // at every hour. Keep Los Angeles as the original reported case too.
    // Each child starts with its own TZ; no process-wide environment edit.
    for zone in ["America/Los_Angeles", "Etc/GMT+12", "Pacific/Kiritimati"] {
        run_child("frontier-tz", &[("TZ", std::ffi::OsStr::new(zone))]);
    }
}

fn frontier_tz_child() {
    let local = chrono::Local::now().date_naive();
    let utc = chrono::Utc::now().date_naive();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bullseye.yaml");
    let yaml = format!("{ONE_TARGET}    postponed_until: {utc}\n");
    std::fs::write(&path, yaml).unwrap();
    let file = store::load(&path).expect("ledger loads");
    let by_frontier: Vec<_> = bullseye::graph::frontier(&file)
        .into_iter()
        .map(|target| target.id)
        .collect();
    let by_local: Vec<_> = bullseye::graph::frontier_on(&file, local)
        .into_iter()
        .map(|target| target.id)
        .collect();
    assert_eq!(
        by_frontier, by_local,
        "frontier() must use the local calendar date (local={local} utc={utc})"
    );
    let mut blocked = file;
    blocked.targets.get_mut("T1").unwrap().depends_on = vec!["T404".into()];
    let warnings = bullseye::graph::graph_hygiene_warnings(&blocked);
    assert_eq!(
        warnings
            .iter()
            .any(|warning| warning.contains("frontier is empty")),
        local >= utc,
        "hygiene warnings must use the same local date: {warnings:?}, local={local} utc={utc}"
    );
}

// --- finding 15: a nested ledger is part of the portfolio ---------------

#[test]
fn portfolio_scan_reports_a_nested_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    let mono = tmp.path().join("github.com/org/mono");
    let leaf = mono.join("crates/leaf");
    std::fs::create_dir_all(&leaf).unwrap();
    std::fs::write(mono.join("bullseye.yaml"), ONE_TARGET).unwrap();
    std::fs::write(leaf.join("bullseye.yaml"), ONE_TARGET).unwrap();
    let scan = bullseye::portfolio::discover_repos(tmp.path(), 8, &[]);
    let paths: Vec<_> = scan.repos.iter().map(|repo| repo.path.clone()).collect();
    assert!(
        paths.contains(&mono) && paths.contains(&leaf),
        "a ledger under another ledger must be reported; got {paths:?} warnings {:?}",
        scan.warnings
    );
    assert!(
        scan.warnings.is_empty(),
        "descending is not a skip; warnings {:?}",
        scan.warnings
    );
}

// --- finding 17: enabler boost uses the downstream value ----------------

#[test]
fn enabler_boost_uses_the_downstream_targets_value() {
    let tmp = tempfile::tempdir().unwrap();
    let upstream = tmp.path().join("github.com/org/upstream");
    let source = tmp.path().join("github.com/org/source");
    std::fs::create_dir_all(&upstream).unwrap();
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        upstream.join("bullseye.yaml"),
        "\
schema_version: 7
targets:
  T8:
    name: blocker
    status: identified
    value: 1.0
    cost: 1.0
    acceptance: [ok]
    context: seed
    discovered: 2026-01-01
  T9:
    name: downstream
    status: identified
    value: 13.0
    cost: 1.0
    acceptance: [ok]
    context: seed
    discovered: 2026-01-01
    depends_on: [T8]
",
    )
    .unwrap();
    std::fs::write(
        source.join("bullseye.yaml"),
        "\
schema_version: 7
targets:
  T1:
    name: enabler
    status: identified
    value: 1.0
    cost: 1.0
    acceptance: [ok]
    context: seed
    discovered: 2026-01-01
    cross_enables:
      - repo: org/upstream
        target: T9
",
    )
    .unwrap();
    let scan = bullseye::portfolio::discover_repos(tmp.path(), 8, &[]);
    let source_repo = scan
        .repos
        .iter()
        .find(|repo| repo.path == source)
        .expect("source repo");
    let t1 = source_repo
        .frontier_targets
        .iter()
        .find(|target| target.id == "T1")
        .expect("T1 on the source frontier");
    assert!(
        (t1.enabler_boost - 4.25).abs() < 1e-9,
        "T9's value 13 must boost by 4.25, got {}",
        t1.enabler_boost
    );
}

// --- finding 18: save through a symlink keeps the link ------------------

#[test]
fn save_through_a_symlink_updates_the_target() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real.yaml");
    stamped(&real, ONE_TARGET);
    let link = tmp.path().join("bullseye.yaml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut file = store::load(&link).expect("load through the link");
    file.targets.get_mut("T1").unwrap().name = "UpdatedThroughLink".into();
    store::save(&link, &file).expect("save through the link");
    let meta = std::fs::symlink_metadata(&link).unwrap();
    assert!(
        meta.file_type().is_symlink(),
        "save must leave the symlink in place"
    );
    let body = std::fs::read_to_string(&real).unwrap();
    assert!(
        body.contains("UpdatedThroughLink"),
        "the symlink target must receive the write; got:\n{body}"
    );
}

// --- finding 20: commit mode from a linked worktree ---------------------

#[test]
fn commit_mode_from_a_linked_worktree_updates_that_ledger() {
    let real = real_git();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&real, &repo);
    let ledger = repo.join("bullseye.yaml");
    std::fs::write(&ledger, ONE_TARGET).unwrap();
    git_ok(&real, &repo, &["add", "bullseye.yaml"]);
    git_ok(&real, &repo, &["commit", "-qm", "seed"]);
    let wt = tmp.path().join("wt");
    git_ok(
        &real,
        &repo,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "HEAD"],
    );
    let wt_ledger = wt.join("bullseye.yaml");
    bullseye::commit_mode::set_persist_override_for_tests(Some(true));
    let result = store::with_locked_mutation(&wt_ledger, |file| {
        file.targets.get_mut("T1").unwrap().context = "from-link".into();
        Ok::<(), bullseye::api::CodedError>(())
    });
    bullseye::commit_mode::set_persist_override_for_tests(None);
    result.expect("commit mode from a linked worktree");
    let text = std::fs::read_to_string(&wt_ledger).unwrap();
    assert!(
        text.contains("from-link"),
        "the worktree ledger must show the write; got:\n{text}"
    );
}

// --- finding 21: non-finite actual_cost ---------------------------------

#[test]
fn non_finite_actual_cost_is_refused() {
    use std::collections::{BTreeMap, HashSet};

    use bullseye::apply::{ApplyRequest, Fragment};

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bullseye.yaml");
    std::fs::write(&path, ONE_TARGET).unwrap();
    let mut file = store::load(&path).expect("seed");
    let mut targets = BTreeMap::new();
    targets.insert(
        "T1".into(),
        Fragment {
            actual_cost: Some(f64::NAN),
            ..Fragment::default()
        },
    );
    let err = bullseye::apply::apply(
        &mut file,
        &ApplyRequest {
            targets,
            ..ApplyRequest::default()
        },
        &HashSet::new(),
    )
    .expect_err("NaN actual_cost on update");
    let message = err.to_string();
    assert!(
        message.contains("actual_cost") && message.contains("finite"),
        "{message}"
    );
    assert!(file.targets["T1"].actual_cost.is_none());

    let mut created = BTreeMap::new();
    created.insert(
        "T2".into(),
        Fragment {
            name: Some("created".into()),
            acceptance: Some(vec!["ok".into()]),
            context: Some("seed".into()),
            actual_cost: Some(f64::INFINITY),
            ..Fragment::default()
        },
    );
    let err = bullseye::apply::apply(
        &mut file,
        &ApplyRequest {
            targets: created,
            ..ApplyRequest::default()
        },
        &HashSet::new(),
    )
    .expect_err("infinite actual_cost on create");
    let message = err.to_string();
    assert!(
        message.contains("actual_cost") && message.contains("finite"),
        "{message}"
    );
    assert!(!file.targets.contains_key("T2"));
}
