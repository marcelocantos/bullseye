# Test honesty, 2026-11-28

Audit kind: `tests`. Branch `filler/audit-tests-2026-11-28`. Every finding is
**by reading**. Nothing in this audit was compiled, executed, or written into
a ledger. Where a run would confirm a claim, the command is given and left
unrun.

Scope, as named by the request: the ledger write path (concurrent MCP
writes, a git merge of `bullseye.yaml`, a crash mid-write), the YAML
round-trip and validation tests, and `make check`'s external-root guard.

`make check` is `fmt` + `lint` + `test` ([Makefile:85](Makefile:85)). `test`
and `gate-checks` both run [scripts/test-isolated.py](scripts/test-isolated.py).
There is no `.github` workflow. `scripts/hooks/pre-push` checks
`cargo fmt --check` and a gate attestation ([scripts/hooks/pre-push:63](scripts/hooks/pre-push:63));
it does not re-run the external-root script. No `#[ignore]` appears in the
Rust tree.

## The external-root guard sees a directory in-process tests never write

**Desired state.** `make check` and `make gate` fail when a test writes the
default external root (`id-history` or anything else), including a worker
thread that forgot `set_external_root_override`.

**Severity: high.** The guard was added for a real leak (2026-10-22,
id-history JSON under `~/.local/share/bullseye`, called out in
[tests/external_root_sentinel_test.rs:4](tests/external_root_sentinel_test.rs:4)).
The regression it names is invisible to the check that claims to catch it.
A green "external root stayed empty" line does not mean in-process code
stayed off the production root.

**Where.** [scripts/test-isolated.py:16](scripts/test-isolated.py:16) sets
`BULLSEYE_DATA_DIR` to a fresh temp directory and, after
`cargo test --workspace`, walks that directory with `root.rglob("*")`
([scripts/test-isolated.py:18](scripts/test-isolated.py:18)).
[Makefile:40](Makefile:40) prints `✓ tests (external root stayed empty)`
whenever that script exits 0. [Makefile:72](Makefile:72) is the same script
under `make check`.

**Why it cannot see the leak.** In every test build, `external_root()`
returns a per-thread temp directory before it reads the environment:

```139:146:src/config.rs
pub fn external_root() -> PathBuf {
    if let Some(dir) = DATA_DIR_OVERRIDE.with(|o| o.borrow().clone()) {
        return dir;
    }
    #[cfg(feature = "test-isolation")]
    if !PRODUCT_PROCESS.load(std::sync::atomic::Ordering::Relaxed) {
        return TEST_EXTERNAL_ROOT.with(|root| root.path().to_path_buf());
    }
```

`test-isolation` is an empty feature enabled only by the dev-dependency
([Cargo.toml:22](Cargo.toml:22), [Cargo.toml:67](Cargo.toml:67)). The comment
there says Cargo unifies it into library, unit, and integration test builds.
`PRODUCT_PROCESS` is set only from `main`
([src/main.rs:91](src/main.rs:91)). A library test, and a worker thread it
spawns, never reaches `settings.data_dir` or `BULLSEYE_DATA_DIR`
([src/config.rs:147](src/config.rs:147)). The thread-local `TempDir` is
dropped when the thread exits, so the write disappears. The sentinel the
script watches stays empty.

The product path does honor the variable. `settings::resolve` copies
`BULLSEYE_DATA_DIR` into `data_dir` before `external_root` would read it
([src/settings.rs:249](src/settings.rs:249)). A subprocess of the real binary
that inherits the harness environment and writes the external root can still
trip the script. [tests/unknown_check_tolerance_test.rs:84](tests/unknown_check_tolerance_test.rs:84)
spawns `CARGO_BIN_EXE_bullseye` with `--no-config` and does not set or remove
`BULLSEYE_DATA_DIR`. That particular helper only queries. This audit did not
read every other binary spawn, so whether any of them writes the external
root is residue (see Coverage).

Two smaller holes in the same script, by reading:

- On an empty tree it prints `PASS: default external root stayed empty` and
  then returns cargo's exit code ([scripts/test-isolated.py:24](scripts/test-isolated.py:24)).
  `make` still fails when cargo fails, so this is a lying success line inside
  a failed log, not a false-green target. When the tree is non-empty the
  script returns 1 and cargo's exit code is discarded, so a leak hides a
  test failure in the same run.
- `make check`'s `fmt` target is `cargo fmt`, which rewrites the tree
  ([Makefile:87](Makefile:87)). The push oracle is `cargo fmt --check` inside
  `gate-checks` ([Makefile:34](Makefile:34)). `make check` is not that oracle.

Python 3.13.17's `Path.rglob` takes `case_sensitive` and `recurse_symlinks`
and has no `include_hidden` parameter
(`/opt/homebrew/Cellar/python@3.13/3.13.17/.../pathlib/_local.py:611`, by
reading). A claim that `rglob("*")` skips dotfiles is not supported for this
interpreter.

**Smallest honest change.** Consult the harness variable before the
per-thread temp, so a worker that forgets the override writes where the
script is looking. Paste into `external_root` in place of the block at
[src/config.rs:139](src/config.rs:139):

```rust
pub fn external_root() -> PathBuf {
    if let Some(dir) = DATA_DIR_OVERRIDE.with(|o| o.borrow().clone()) {
        return dir;
    }
    // The harness sentinel must win over the per-thread temp. Otherwise
    // scripts/test-isolated.py watches a directory no test thread uses.
    if let Ok(dir) = std::env::var("BULLSEYE_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    #[cfg(feature = "test-isolation")]
    if !PRODUCT_PROCESS.load(std::sync::atomic::Ordering::Relaxed) {
        return TEST_EXTERNAL_ROOT.with(|root| root.path().to_path_buf());
    }
    if let Some(settings) = crate::settings::current() {
        return settings.data_dir.clone();
    }
    home_dir().join(DEFAULT_DATA_SUBDIR)
}
```

And stop advertising a pass when cargo failed. Replace the tail of
`main()` in [scripts/test-isolated.py](scripts/test-isolated.py):

```python
        leaked = sorted(str(path.relative_to(root)) for path in root.rglob("*"))
        if leaked:
            print("FAIL: tests wrote into the default external root:", file=sys.stderr)
            for path in leaked:
                print(f"  {path}", file=sys.stderr)
            return 1
        if result.returncode != 0:
            print("FAIL: cargo test failed; external root was empty", file=sys.stderr)
            return result.returncode
        print("PASS: default external root stayed empty", flush=True)
        return 0
```

Tests that legitimately persist id-history must keep calling
`set_external_root_override` with their own directory. How many current
tests would then write the sentinel is not knowable without a run. Left
unrun:

```text
uv run --script scripts/test-isolated.py
```

## The retire sentinel stays empty for reasons other than the bug it names

**Desired state.** A worker that does not install the external-root override
is observed writing the process-default root, and a worker that does install
it leaves that root empty. Concurrent retires of distinct targets are all
visible on the reloaded ledger.

**Severity: high.** This is the only test whose name is the 2026-10-22 leak
([tests/external_root_sentinel_test.rs:76](tests/external_root_sentinel_test.rs:76)).
Deleting the isolation feature, deleting the worker override, or dropping
two of the three achievements would leave it green.

**Why it cannot fail for that claim.** Three independent reasons, each
sufficient:

1. Each worker installs the override itself
   ([tests/external_root_sentinel_test.rs:110](tests/external_root_sentinel_test.rs:110)).
   The parent does too
   ([tests/external_root_sentinel_test.rs:99](tests/external_root_sentinel_test.rs:99)).
   The comment says the test catches a worker that misses the override and
   falls through to the process default. The workers do not miss it.
2. Even with line 110 removed, `external_root()` returns
   `TEST_EXTERNAL_ROOT` before `BULLSEYE_DATA_DIR`
   ([src/config.rs:143](src/config.rs:143)). The sentinel set at
   [tests/external_root_sentinel_test.rs:80](tests/external_root_sentinel_test.rs:80)
   is not the directory a forgetful worker would write.
3. `handle_retire` of an existing id does not write the external root.
   Discovery returns the in-repo file first
   ([src/store.rs:500](src/store.rs:500)). Retire is achieve-sugar and does
   not call `scan_ids` ([src/handler.rs:1279](src/handler.rs:1279)).
   `apply_request_as` scans id history only when the request allocates or
   creates ([src/handler.rs:2298](src/handler.rs:2298)). The writer of
   id-history is `save_persisted` ([src/id_alloc.rs:633](src/id_alloc.rs:633)),
   reached from a scan. `is_external_ledger_path` only classifies a path
   ([src/store.rs:213](src/store.rs:213)). Lock files go to the user temp
   dir, not the external root. An operation that never touches the external
   root satisfies an emptiness assertion whether or not isolation works.

`assert_directory_tree_empty` returns immediately when the directory is
missing ([tests/external_root_sentinel_test.rs:62](tests/external_root_sentinel_test.rs:62)),
so a sentinel path that was never created also passes. The test never
reloads the ledger, so a last-writer-wins loss of two of the three
achievements still passes. `expect("retire should succeed")` can fail if
retire returns an error; that is a different claim.

**Smallest honest change.** Keep the override on the parent and on two
workers. Add one worker that does not set it, call `scan_ids` (the function
that writes id-history), and require the sentinel to gain a file from that
worker only. This is honest only together with the precedence change in the
previous finding; without that change the forgetful worker still writes
`TEST_EXTERNAL_ROOT` and the sentinel stays empty. Also require the three
retirements to be on disk, and treat a missing sentinel as a failure:

```rust
fn assert_directory_tree_empty(dir: &std::path::Path) {
    assert!(dir.is_dir(), "sentinel {dir:?} was never created");
    for entry in std::fs::read_dir(dir).expect("read sentinel dir") {
        let path = entry.expect("sentinel dir entry").path();
        if path.is_dir() {
            assert_directory_tree_empty(&path);
        } else {
            panic!("sentinel external root must stay untouched; found {path:?}");
        }
    }
}

// after the three retires join:
let reloaded = bullseye::store::load(std::path::Path::new(&cwd).join("bullseye.yaml"))
    .expect("ledger reloads");
for id in ["T1", "T2", "T3"] {
    assert_eq!(
        reloaded.targets[id].status,
        bullseye::schema::Status::Achieved,
        "{id} was lost"
    );
}

// a fourth thread, no override, must be visible in the sentinel:
let leaked = std::thread::spawn(|| {
    // deliberately no set_external_root_override
    bullseye::id_alloc::scan_ids(std::path::Path::new(&cwd).join("bullseye.yaml"))
        .expect("scan writes id-history");
});
leaked.join().unwrap();
let leaked_files: Vec<_> = std::fs::read_dir(sentinel.path())
    .unwrap()
    .collect();
assert!(!leaked_files.is_empty(), "a worker with no override must show up in the sentinel");
```

The fourth thread is a separate test in spirit: run it only after the
emptiness assertion of the well-behaved workers, or split it into its own
function so the two claims do not share one sentinel. Left unrun:
`cargo test --test external_root_sentinel_test`.

## A git merge of bullseye.yaml is either a syntax error or a re-stamped ledger

**Desired state.** Unresolved conflict markers in `bullseye.yaml` make
`load` return an error that names the conflict, and the next
`with_locked_mutation` does not rewrite the file with a matching
`content_hash`. A merge that keeps two blocks for the same target id fails
the same way. A clean merge of two non-overlapping edits loads as both edits.

**Severity: high.** Agents edit `context`, which is a string. A merge that
places markers inside that string is ordinary YAML. The next locked write
treats it as the new desired state and stamps a hash that says the file is
intact. Nothing in the suite builds that file or runs `git merge`.

**What the suite actually checks.**
[tests/core/defect_hunt.rs:591](tests/core/defect_hunt.rs:591) primes the
cache, then appends `<<<<<<< HEAD` / `=======` / `>>>>>>> other` at end of
file. A block mapping rejects a colon-less line there, so `load` returns a
parse error. `expect_err` can fail if that shape loads. The message check
accepts any of `parse`, `<<<<<<<`, or `yaml`
([tests/core/defect_hunt.rs:605](tests/core/defect_hunt.rs:605)), so the
assertion does not require the product to know what a conflict is. This is
not a git merge.

[tests/core/store.rs:1021](tests/core/store.rs:1021) appends a second `T1`
block and requires the error text to contain `duplicate` and `T1`. That
fixture changes the length, so it does not depend on the cache special case.
It can fail. It has no conflict markers.

**What the product does with a real merge, by reading.**

- `TargetsFile` has no `deny_unknown_fields`
  ([src/schema.rs:106](src/schema.rs:106)). Unknown keys are dropped on
  parse. (Apply fragments do deny unknown fields,
  [src/apply.rs:44](src/apply.rs:44); that is a different type.)
- Duplicate target keys fail in the custom visitor with
  `duplicate target key {id}` ([src/schema.rs:165](src/schema.rs:165)).
  The cache refuses to hide a parse error only when the message contains
  `duplicate entry with key` ([src/store.rs:945](src/store.rs:945)). The
  visitor never emits that string. Length and mtime usually still miss the
  cache for a changed file; the special case itself does not match. A
  same-length edit that keeps the hash line and the mtime still serves the
  cached file ([src/store.rs:966](src/store.rs:966)). The comment at
  [src/store.rs:949](src/store.rs:949) says conflict markers change the
  length. Markers inside an existing line can keep the length.
- `graph::validate`'s "duplicate target ID" branch
  ([src/graph/validate.rs:404](src/graph/validate.rs:404)) walks a
  `BTreeMap`. YAML duplicates never enter that map; the visitor already
  rejected them, or the default map deserializer would have kept one.
- Markers inside `context: |` are legal YAML text. `load` succeeds.
  `with_locked_mutation` re-renders through `save`
  ([src/store.rs:998](src/store.rs:998)), which stamps a `content_hash` of
  the canonical body. The unresolved conflict becomes the blessed ledger.

**Smallest honest change.** A test that fails on today's code. Do not weaken
it to accept a successful load.

```rust
#[test]
fn conflict_markers_inside_context_are_refused_and_not_rehashed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bullseye.yaml");
    let yaml = "\
schema_version: 5
targets:
  T1:
    name: one
    status: identified
    value: 1.0
    cost: 1.0
    acceptance: [a]
    context: |
      <<<<<<< HEAD
      ours
      =======
      theirs
      >>>>>>> other
    discovered: 2026-01-01
";
    std::fs::write(&path, yaml).unwrap();
    let err = store::load(&path).expect_err("markers inside context must not load");
    assert!(
        err.to_string().contains("<<<<<<<"),
        "the error must name the conflict marker, got {err}"
    );
    let before = std::fs::read(&path).unwrap();
    let write = store::with_locked_mutation(&path, |file| {
        file.targets.get_mut("T1").unwrap().name = "patched".into();
        Ok::<(), bullseye::api::CodedError>(())
    });
    assert!(write.is_err(), "a locked write must not bless unresolved markers");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
```

The product side of the same change is a scan of the raw ledger, before
`save` stamps a hash, that rejects a line whose first non-space characters
are `<<<<<<< `, `=======`, or `>>>>>>> `. Matching only at the top level
misses the block-scalar case, which is the one YAML accepts. A second
fixture, two `T1` blocks separated by those markers, should keep failing
with `duplicate target key T1` even when the cache is warm. A real
`git merge` of two branches (one edits `T1.name`, the other edits
`T2.name`, then a third pair that both edit `T1.context`) is the stronger
test and needs git. Left unrun.

## A crash during save is untested, and the crash-safe comment is unchecked

**Desired state.** After `save` returns `Ok`, a crash does not lose the
rename. A crash before `persist` leaves the previous ledger bytes. A torn
write is never what the next `load` parses.

**Severity: high.** This is the durability claim on the only ledger write
path. No test kills the process, fills the disk, or truncates the
destination. The comment states the claim as fact.

**What the code does, by reading.** `save` writes a sibling tempfile, calls
`sync_all`, then `persist` (rename)
([src/store.rs:1012](src/store.rs:1012)). `with_locked_raw_ledger_write`
does the same ([src/store.rs:1484](src/store.rs:1484)). Those are the only
two `sync_all` call sites. There is no `sync_all` on the parent directory
after the rename. On a crash after `persist` and before the directory entry
is durable, `save` has already returned `Ok` and the new name can be gone.
A crash during `write_all` leaves the previous file, because the destination
is replaced only by rename. That atomicity is the likely outcome and is also
untested. `id_alloc::save_persisted` is `std::fs::write` of JSON
([src/id_alloc.rs:633](src/id_alloc.rs:633)), which is not a rename.
`load_persisted` turns a parse failure into `None`
([src/id_alloc.rs:607](src/id_alloc.rs:607)) and the next scan starts over.
That is a degraded cache, not a torn ledger.

Envelope rejection is a different event from a crash after the write has
started. `put_file_unchanged_on_envelope_rejection`
([tests/core/commit.rs:1343](tests/core/commit.rs:1343)) and
`put_rejects_invalid_control_character_and_leaves_file_unchanged`
([tests/core/commit.rs:1392](tests/core/commit.rs:1392)) are the tests that
claim a refused `handle_put` leaves the file bytes alone. Their bodies
were not re-read in this pass; the names and the earlier read are the
evidence, and they are not cited as crash tests.

**Smallest honest change.** A test-only fault after `sync_all` and before
`persist`, plus a directory fsync after a successful rename. The fault test
can run in this process. It does not prove power-loss durability; say that
next to it. No such test should be claimed green without a run.

```rust
// in save, after the tempfile sync_all and before persist:
if std::env::var("BULLSEYE_SAVE_FAULT").ok().as_deref() == Some("after_fsync") {
    return Err("fault: after_fsync".into());
}

// after persist:
let dir = std::fs::File::open(parent)
    .map_err(|e| format!("failed to open {} for fsync: {e}", parent.display()))?;
dir.sync_all()
    .map_err(|e| format!("failed to fsync {}: {e}", parent.display()))?;
```

```rust
#[test]
fn fault_after_fsync_leaves_the_previous_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bullseye.yaml");
    store::save(&path, &sample_file()).unwrap();
    let before = std::fs::read(&path).unwrap();
    std::env::set_var("BULLSEYE_SAVE_FAULT", "after_fsync");
    let err = store::save(&path, &other_file());
    std::env::remove_var("BULLSEYE_SAVE_FAULT");
    assert!(err.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
```

`set_var` is process-global; this test belongs in its own binary, the same
reason the sentinel test is isolated
([tests/external_root_sentinel_test.rs:10](tests/external_root_sentinel_test.rs:10)).
Left unrun.

## YAML round-trip tests compare serde with itself and check too few fields

**Desired state.** A target that sets every persisted field, including a
`command` check, survives `store::save` followed by `store::load` with the
struct equal and the canonical body stable. A hash check fails when the
stamp and the body disagree, including when both were produced by a broken
serializer.

**Severity: medium.** Several tests would stay green if `save` dropped a
command check, a strategy, `models`, or any field other than the one they
assert. The store path does exist and is used by other tests (below), so
this is a hole in the tests that claim to be the round trip, not an absence
of every disk test.

**By reading.**

- [tests/core/query.rs:278](tests/core/query.rs:278) `yaml_roundtrip`
  serializes with `serde_yaml_ng::to_string`, parses with `from_str`, and
  asserts only `targets.len()` and `T1.status`. It never calls `save` or
  `load`. Dropping `acceptance`, `depends_on`, `context`, `checks`, or
  `models` stays green.
- [tests/core/verify_plan.rs:197](tests/core/verify_plan.rs:197)
  `command_check_round_trips_through_yaml` says the shape must survive a
  load/save round trip. The body is `to_string` / `from_str` and compares
  only `checks`.
- [tests/core/store.rs:260](tests/core/store.rs:260)
  `checks_field_yaml_roundtrip` is the same serde loop, and its comment
  calls it the load/save guarantee. The real store test is the next
  function, [tests/core/store.rs:341](tests/core/store.rs:341), and it
  persists `Convention` and `Query` only. `Check::Command` is absent.
- [tests/core/store.rs:122](tests/core/store.rs:122) saves a command check
  and asserts that the file contains the new `schema_version` stamp. It
  never reloads the check. A save that stamps version 6 from the in-memory
  value and drops the command still passes.
- [src/store.rs:1862](src/store.rs:1862)
  `save_stamps_hash_and_tool_mutation_matches` compares the stamp to
  `check_content_hash`. That function recomputes the hash with
  `compute_content_hash` ([src/store.rs:123](src/store.rs:123)), which is
  the same `canonical_body` `save` hashed. A serializer that is wrong in a
  consistent way stays `HashCheck::Ok`. `compute_content_hash` turns a
  serialize error into an empty body
  ([src/store.rs:77](src/store.rs:77)); `save` itself uses
  `render_file_text`, which returns the error, so this matters for the
  checker rather than for the writer. The next test,
  `direct_edit_detected` ([src/store.rs:1874](src/store.rs:1874)), changes
  the name on disk and expects `Mismatch`. That one can fail.
- [src/store.rs:1757](src/store.rs:1757)
  `banner_round_trips_without_duplication` checks the banner count plus
  `T1.name` and `T1.acceptance` only.
- [tests/core/model_preferences.rs:37](tests/core/model_preferences.rs:37)
  round-trips `canonical_body` through `serde_yaml_ng`, not through
  `save` / `load` (which also heals and migrates). The in-memory
  field-clear assertions in that test are a different claim and can fail.
- [tests/core/ownership_release.rs:209](tests/core/ownership_release.rs:209)
  parses `release_surface`, serializes, and checks that the text contains
  `release_surface` and `dist/`. It does not parse again. Weaker than the
  others; a serializer that emits those two substrings and drops `src/`
  still passes.

**Smallest honest change.** Extend the store round trip that already exists
so it includes a command check and compares the whole target map, and make
`yaml_roundtrip` call the same path. Paste over
[tests/core/store.rs:341](tests/core/store.rs:341):

```rust
#[test]
fn checks_field_survives_store_save_load() {
    use bullseye::schema::{Check, CommandCheck, QueryCheck};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bullseye.yaml");
    let mut file = load_fixture();
    file.targets.get_mut("T3").unwrap().checks = vec![
        Check::Convention { convention: "no-platform-ifdefs".into() },
        Check::Query { query: QueryCheck {
            kind: "preprocessor_directive".into(),
            pattern: None,
            exclude_path: Some("src/platform/".into()),
            expect: 0,
        }},
        Check::Command { command: CommandCheck {
            run: "cargo test --workspace".into(),
            cwd: Some(".".into()),
            expect_exit: Some(0),
        }},
    ];
    store::save(&path, &file).unwrap();
    let reloaded = store::load(&path).unwrap();
    assert_eq!(reloaded.targets, file.targets);
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(
        matches!(store::check_content_hash(&raw, &reloaded), store::HashCheck::Ok),
        "stamp must match the reloaded body"
    );
}
```

Replace the body of `yaml_roundtrip` with `store::save` / `store::load` and
`assert_eq!` on the whole `targets` map. For the hash tautology, have
`save_stamps_hash_and_tool_mutation_matches` also assert that altering one
byte of the body after a correct stamp yields `Mismatch`, which
`direct_edit_detected` already does; delete the self-comparison or keep it
only as a smoke check next to that mutation. Left unrun:
`cargo test --lib checks_field_survives_store_save_load yaml_roundtrip`.

## "One whole snapshot" stays green when the loser is replayed

**Desired state.** Two commit-mode writers that each submit a distinct full
ledger either conflict and retry onto the winner, or the tip contains
exactly one writer's body. A retry that replays the loser's stale bytes
over the winner fails the test.

**Severity: medium.** The property is honestly tested next door. This test
would stay green if those neighbors were deleted, and its failure message
names the bug it cannot see.

**Why.** [tests/core/commit_mode.rs:84](tests/core/commit_mode.rs:84) starts
two threads. Each calls `write_ledger_at_ref_with_retry` with a body that
differs only by `# landed-by: writer-a` or `writer-b`. It then requires
`oks.len() + conflicts == 2` and exactly one of the two markers in the tip
([tests/core/commit_mode.rs:132](tests/core/commit_mode.rs:132)). A replay of
writer B's whole snapshot on top of writer A's commit leaves one marker,
both reported commits ancestral of the tip, and both calls `Ok`. The XOR
holds. `oks + conflicts == 2` holds if both return `Ok`. The comment on the
assertion says this rejects "a replay that dropped the other". A replay of
a whole snapshot does not contain the other.

The honest neighbors, by reading:

- `commit_retry_probe` ([tests/core/defect_hunt.rs:339](tests/core/defect_hunt.rs:339))
  moves the ref to a ledger whose name is `from-other`, then
  `with_locked_mutation` sets `context` to `our-writer`, and requires both
  strings in `master:bullseye.yaml`
  ([tests/core/defect_hunt.rs:419](tests/core/defect_hunt.rs:419)). A stale
  replay fails one of the two asserts.
- `concurrent_commit_mode_tag_writes_all_reach_ref_tip`
  ([tests/core/commit_mode_concurrency.rs:140](tests/core/commit_mode_concurrency.rs:140))
  requires every writer's marker in `git show REF:LEDGER` and in `load`.
  A lost tag fails. `retry_lock_timeouts` retries only lock timeouts
  ([tests/core/commit_mode_concurrency.rs:40](tests/core/commit_mode_concurrency.rs:40));
  it does not turn a conflict into success. The ancestor sample is taken
  from the commit the call reported, which may already be a later tip; the
  body check is the one that can fail.

`concurrent_single_attempt_one_conflicts`
([tests/core/commit_mode.rs:141](tests/core/commit_mode.rs:141)) requires
exactly one `Ok` and one `Conflict` on a single attempt. That can fail if
both succeed. It does not read the tip body.

**Smallest honest change.** Stop claiming the XOR detects a replay. Assert
the tip equals one writer's full body, and point the lost-update claim at
the tag test. Paste in place of the XOR at
[tests/core/commit_mode.rs:131](tests/core/commit_mode.rs:131):

```rust
    let tip_body = show_ledger_at_ref(&dir, DEFAULT_REF);
    let a = format!("{SEED_YAML}# landed-by: writer-a\n");
    let b = format!("{SEED_YAML}# landed-by: writer-b\n");
    assert!(
        tip_body == a || tip_body == b,
        "tip must be one writer's complete body, got {tip_body:?}"
    );
    // A replay of stale bytes is a different shape (both fields present,
    // or the older field gone). That is
    // commit_retry_probe and concurrent_commit_mode_tag_writes_all_reach_ref_tip.
```

Left unrun: `cargo test --test core concurrent_writers_leave_one_whole_snapshot`.

## The cache-hit test agrees with itself

**Desired state.** A second `load` of an unchanged file is served from the
parse cache. Removing the cache makes the test fail.

**Severity: low.** Adjacent cache tests can fail.
[tests/core/cache.rs:21](tests/core/cache.rs:21) rewrites the file and
expects the new name. [tests/core/cache.rs:93](tests/core/cache.rs:93) (the
concurrent insert test, by the earlier read of that file) requires every
inserted key. The hit test does not.

**Why.** [tests/core/cache.rs:7](tests/core/cache.rs:7) loads twice and
asserts both results equal `"Original name"`. The comment says this shows
the second load did not re-read the disk. Deleting the cache, or ignoring
mtime, still returns the name from a fresh parse. Nothing corrupts the file
between the two loads.

**Smallest honest change.** After the first load, replace the file bytes
with a different name and restore the previous mtime and length in a way
that keeps the hash line only if that is the case under test. For the
pure hit, poison the cache and expect the poisoned name while the disk
still says `Original name`:

```rust
let first = store::load(&path).unwrap();
assert_eq!(first.targets["T1"].name, "Original name");
// The cache is process-global. Overwrite the cached name through a second
// path only if the implementation exposes a test seam. Otherwise stat the
// file, flip one byte inside a comment that is not the hash line, restore
// mtime, and assert the *stale* name is what comes back — that is the hit.
// A correct miss returns the edited name and fails this test, which is the
// point of pinning the hit.
```

The implementation-honest form that does not need a seam: record
`file_mtime` before and after the second load is not enough, because a
re-parse also leaves mtime unchanged. A seam that counts parses, or a
same-length edit with mtime restored that must still show the old name, is
the assertion. The id-alloc test
`worktree_id_cache_sees_a_same_length_edit`
([tests/core/defect_hunt.rs:556](tests/core/defect_hunt.rs:556)) pins a
different cache and expects the edit to be visible. It does not pin
`store::load`. Left unrun.

## Tests that can fail, excluded from the findings

These were read and are not findings. They are listed so the holes above
are not taken to cover them.

- Same-process lost updates. Eight threads each push a unique tag under
  `with_locked_mutation` and the test requires all eight
  ([tests/concurrent_mutation_test.rs:22](tests/concurrent_mutation_test.rs:22)).
  `flock` is per open file description, so threads contend. The commit-mode
  tag and retire tests require every marker and every achieved status on
  the reloaded ledger
  ([tests/core/commit_mode_concurrency.rs:140](tests/core/commit_mode_concurrency.rs:140)
  and the retire test that follows it).
- Hash-line CAS. `body_edit_that_keeps_the_hash_line_is_not_overwritten`
  ([tests/core/defect_hunt.rs:290](tests/core/defect_hunt.rs:290)) writes a
  same-hash-line edit inside the mutation closure and expects `Conflict`
  plus the editor's text still on disk. A replay of the mutation's stale
  body fails it.
- Duplicate keys as an appended second block
  ([tests/core/store.rs:1021](tests/core/store.rs:1021)).
- Write isolation that compares raw ledger text, including an illegal
  attestation that must still be on disk after an unrelated patch
  (`writing_one_target_does_not_alter_another_targets_fields` and
  `healing_another_target_is_not_persisted_by_an_unrelated_write` in
  [tests/core/write_isolation.rs](tests/core/write_isolation.rs)).
  `reopen_preserves_the_previous_achievement_date` in that file mutates
  through `ops::revert` in memory and does not save; it does not prove the
  date survives `save`. That is a narrower gap, not a green disk test.
- Validation reports. `detects_cycle_in_depends_on`
  ([tests/core/query.rs:269](tests/core/query.rs:269)) and the empty-acceptance
  and achieved-with-open-dependency tests in that file call `graph::validate`
  and look for specific substrings. They can fail. They do not write.
- Achieve against an open blocker. `op=achieve` and `handle_retire` of T8
  while T1 is open must return `code=validation` naming T1, and a reload
  must show T8 still identified
  ([tests/core/commit.rs:478](tests/core/commit.rs:478)). The gate is
  `refuse_open_dependencies` ([src/ops.rs:523](src/ops.rs:523)), not
  `validate_blocking`.
- Cross-repo edges. `cross_repo_edges_yaml_roundtrip`
  ([tests/core/portfolio.rs:74](tests/core/portfolio.rs:74)) calls
  `store::load`, `store::save`, `store::load` and compares the edge structs.
- `direct_edit_detected` ([src/store.rs:1874](src/store.rs:1874)).

`apply` does not call `validate` or `validate_blocking` (no call site under
`src/apply.rs`). The one mutation that runs `validate_blocking` before
returning is `op=migrate-model-tags`
([src/handler.rs:664](src/handler.rs:664)). Empty acceptance
([src/graph/validate.rs:457](src/graph/validate.rs:457)) and a `depends_on`
cycle ([src/graph/validate.rs:571](src/graph/validate.rs:571)) are reports.
`frontier` used to refuse the whole file when validation failed and no
longer does ([src/graph/frontier.rs:171](src/graph/frontier.rs:171)). A
write of a cycle or an empty acceptance is an untested path, not a lying
test.

## Ranked untested paths

1. Conflict markers inside a block scalar (`context: |`), followed by
   `with_locked_mutation` of another field. `save` stamps a matching
   `content_hash`. The ledger looks clean and contains the unresolved
   merge. Highest: silent, and the next reader trusts the hash.
2. Crash after `save` returns `Ok`, before the parent directory is durable.
   Callers have been told the write landed. A crash during `write_all` is
   the less dangerous window (the old file remains) and is also untested.
   A torn `id-history` JSON degrades to a rescan
   ([src/id_alloc.rs:633](src/id_alloc.rs:633)); lower.
3. An in-process external-root write with `test-isolation` enabled. The
   guard and the sentinel are both blind. The production binary does not
   enable the feature; the tests never build without it, so the suite
   cannot show that a worker thread in a test still reaches
   `~/.local/share/bullseye` when the feature is off.
4. `git merge` of two real branches, then `load` and `with_locked_mutation`.
   Non-overlapping edits of different targets should both survive. Overlapping
   edits of `context` should not be re-hashed. No test runs `git merge`.
5. A `command` check and the rest of `Target`'s optional fields through
   `store::save` + `store::load`, including heal and the schema stamp.
   Serde-only round trips do not take that path. The store test that does
   exist omits `Check::Command`.
6. `store::load` serving the previous ledger when a same-length edit keeps
   the banner hash line and the mtime
   ([src/store.rs:966](src/store.rs:966)). The id-alloc same-length test
   covers a different cache and expects the opposite (the edit is visible).
   APFS mtime is nanoseconds, so the test has to restore mtime. Medium.
7. `store::save` persisting a `depends_on` cycle or an empty `acceptance`.
   `validate_blocking` reports both. The write path does not consult it,
   except achieve-versus-an-open-blocker and `migrate-model-tags`. No test
   shows the write path rejecting either.

## Coverage

**Read in full.** The brief. [Makefile](Makefile) through the release
aliases. [scripts/test-isolated.py](scripts/test-isolated.py).
[Cargo.toml](Cargo.toml) features and the dev-dependency.
[tests/external_root_sentinel_test.rs](tests/external_root_sentinel_test.rs).
[tests/concurrent_mutation_test.rs](tests/concurrent_mutation_test.rs)
(header and the lost-update test). [src/config.rs](src/config.rs)
`external_root` and the override. [src/settings.rs](src/settings.rs)
`data_dir` resolution. [src/store.rs](src/store.rs) hash, save, load,
cache fallback, external-path classification, discovery, both fsync
writers, the banner tests, and the hash tests.
[src/schema.rs](src/schema.rs) `TargetsFile`, `unique_targets`, and the
duplicate-key error text. [src/id_alloc.rs](src/id_alloc.rs) persist path
and `std::fs::write`. [src/handler.rs](src/handler.rs) `handle_retire`,
the allocate-only scan in `apply_request_as`, and the `migrate-model-tags`
validation gate. [src/main.rs](src/main.rs) `use_product_external_root`.
[src/ops.rs](src/ops.rs) `refuse_open_dependencies`.
[src/graph/validate.rs](src/graph/validate.rs) from the duplicate-id branch
through cycle detection. [src/graph/frontier.rs](src/graph/frontier.rs) the
comment that validation no longer gates the read.
[tests/core/commit_mode.rs](tests/core/commit_mode.rs) the two concurrent
writer tests. [tests/core/commit_mode_concurrency.rs](tests/core/commit_mode_concurrency.rs)
the retry helper and the tag test. [tests/core/defect_hunt.rs](tests/core/defect_hunt.rs)
the conflict-marker test, the same-length id-cache test, and
`commit_retry_probe`. The round-trip functions named above in
[tests/core/query.rs](tests/core/query.rs),
[tests/core/store.rs](tests/core/store.rs),
[tests/core/verify_plan.rs](tests/core/verify_plan.rs),
[tests/core/model_preferences.rs](tests/core/model_preferences.rs),
[tests/core/ownership_release.rs](tests/core/ownership_release.rs),
[tests/core/cache.rs](tests/core/cache.rs) the hit test,
[tests/core/commit.rs](tests/core/commit.rs) the open-blocker achieve,
[tests/unknown_check_tolerance_test.rs](tests/unknown_check_tolerance_test.rs)
`run`, and [scripts/hooks/pre-push](scripts/hooks/pre-push) through the
fmt check. Python 3.13.17 `Path.rglob` signature, by reading the stdlib
file. Grep for `#[ignore]` across `*.rs` (none). `.github` is absent.

**Skimmed.** The rest of [tests/core/defect_hunt.rs](tests/core/defect_hunt.rs)
(CAS against an editor, nested commit-mode path, trailing comment; not
every finding in that file). [tests/core/write_isolation.rs](tests/core/write_isolation.rs)
through the raw-text tests. [tests/core/store.rs](tests/core/store.rs)
strategy round-trip and the duplicate-key test. [tests/core/query.rs](tests/core/query.rs)
through the cycle test. [tests/core/portfolio.rs](tests/core/portfolio.rs)
the cross-edge round trip. [src/graph/validate.rs](src/graph/validate.rs)
above the duplicate-id loop. Other `CARGO_BIN_EXE_bullseye` spawn sites
were grepped, not read: `version_provenance`, `broken_pipe`,
`runtime_config`, `cli_parity`, `ledger_sha_stability`, `t3_plugin`,
`reachability`, `summary_projection`, `http_transport`.

**Did not reach.** The remainder of [tests/core/commit.rs](tests/core/commit.rs),
[tests/core/retire_cas.rs](tests/core/retire_cas.rs) past a stale-base
refusal, id-alloc tests, restore, convergence, github, gatecheck tests,
[tests/t3_plugin_test.rs](tests/t3_plugin_test.rs),
[tests/http_transport_test.rs](tests/http_transport_test.rs),
[tests/cli_parity_test.rs](tests/cli_parity_test.rs),
[tests/ledger_sha_stability_test.rs](tests/ledger_sha_stability_test.rs),
[tests/reachability_test.rs](tests/reachability_test.rs),
[tests/runtime_config_test.rs](tests/runtime_config_test.rs), unit tests
inside `src/*.rs` other than the ones named, [scripts/gate-attest.sh](scripts/gate-attest.sh),
`formal/`, and `benches/`. No `git log` or `git blame` on these tests.
Whether any binary spawn besides `unknown_check`'s `run` writes the
external root without replacing `BULLSEYE_DATA_DIR` was not decided.
