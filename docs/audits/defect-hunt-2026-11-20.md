# Defect hunt, 2026-11-26

Read-only hunt on `filler/defect-hunt-2026-11-25` at `07a4f24cef56c88d5bffd5a55c0d014e94da6db5` (`Integrate reviewed ledger-write fixes`). No product code was changed. Reproductions ran in temp directories through Pueue group `default`, task 1725 (`cargo run --quiet`, `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR` and `BULLSEYE_DATA_DIR` under `/tmp/bullseye-defect-hunt`). The harness exits 1 when any probe reports a defect. Result: `defects=21 held=3 instrument=0`.

Held, and so not listed below: an integer `schema_version: 8` is `LoadError::VersionTooNew`; deleting a ledger after a successful load makes the next `load` return an error; two writers that share one `TMPDIR` both landed.

Every probe below set `config::set_external_root_override` and `BULLSEYE_DATA_DIR` to a temp directory before calling into the library, and used `/opt/homebrew/bin/git` for setup (`init -b master`, local `user.email`, `user.name`, `commit.gpgsign false`). The crate under test is this worktree with `default-features = false`.

## Confirmed

### 1. Two writers with different TMPDIR values never discard a successful update

**Severity: high.** Both calls returned success and one target's update is gone. Agents, tests, and a daemon often have different `TMPDIR` values, so the lock that is supposed to serialize ledger writes does not.

`lock_root` is `std::env::temp_dir()/bullseye/locks` (`src/store.rs:998`). `with_locked_mutation` stamps the file, runs the closure, and renames if the stamp still matches (`src/store.rs:1346`). The stamp is the hash line, taken before the closure (`src/store.rs:1029`, `src/store.rs:1361`). Two processes whose `TMPDIR` differs take two flocks. Aligned so both stamp the same hash before either renames, both pass the recheck and both return `Ok`. The later rename is the only file left. The shared allocation lock (`src/store.rs:1186`) is a different file, under the git common dir, and this probe does not allocate an id.

**Where:** `src/store.rs:998`, `src/store.rs:1346`.

**Reproduction.** Seed a banner-stamped ledger with T1 and T2. Spawn this binary twice with `TMPDIR` set to two different directories, `WAIT_PEER=1`, and a barrier inside the closure (both have already stamped). One sets `T1.context = from-T1`, the other `T2.context = from-T2`.

```rust
let result = bullseye::store::with_locked_mutation(&path, |file| {
    fs::write(&enter_self, b"1").ok();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !enter_peer.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    file.targets.get_mut(&id).unwrap().context = marker.clone();
    Ok::<(), bullseye::api::CodedError>(())
});
```

Observed: both children printed `OK`, each TMPDIR contained one lock file, and the ledger contained `from-T1` only. The same pair with one `TMPDIR` and no barrier kept both markers.

**Smallest fix.** Put the ledger flock on the ledger directory's inode in a directory that ignores `TMPDIR` (a fixed per-user directory, or the git common dir used by the allocation lock).

### 2. A commit-mode conflict retry keeps the other writer's ledger

**Severity: high.** The retry returns success and the commit that won the race no longer contains its ledger.

`write_ledger_at_ref_with_retry` calls `write_ledger_at_ref` again with the same `ledger_bytes` after `update-ref` reports a conflict (`src/commit_mode.rs:207`). The retry reads the new tip, then installs the snapshot that was built from the old parent. `persist_locked_targets` treats that as success (`src/store.rs:1255`).

**Where:** `src/commit_mode.rs:207`, `src/store.rs:1261`.

**Reproduction.** Commit `context: base` on `master`. On branch `other`, `store::save` `context: other-writer` and commit it. Check out `master`. Put a `git` on `PATH` that, the first time argv contains `update-ref`, runs the real `git update-ref refs/heads/master <other-sha>`, prints `fatal: cannot lock ref 'refs/heads/master': is at <other> but expected stale`, and exits 1. Later calls exec the real git. Then:

```rust
bullseye::commit_mode::set_persist_override_for_tests(Some(true));
bullseye::store::with_locked_mutation(&ledger, |file| {
    file.targets.get_mut("T1").unwrap().context = "our-writer".into();
    Ok::<(), bullseye::api::CodedError>(())
})?;
```

Observed: `Ok`, and `git show master:bullseye.yaml` contained `our-writer` and did not contain `other-writer`.

**Smallest fix.** On conflict, re-read the tip and re-apply the caller's change. Do not commit the bytes from the stale parent.

### 3. A body edit that leaves the hash line alone survives a concurrent tool write

**Severity: high.** The tool returns success and the editor's text is gone. The banner tells people the hash detects direct edits.

`file_stamp` returns the `# content_hash:` line and ignores the body (`src/store.rs:1029`). The recheck after the closure compares that line only (`src/store.rs:1373`). A body edit that keeps the banner matches, and `save` replaces the file. The post-write verify compares the hash just written, so it passes (`src/store.rs:1281`).

**Where:** `src/store.rs:1029`, `src/store.rs:1373`.

**Reproduction.** `save` a ledger whose T1 context is `seed`. Inside `with_locked_mutation`, replace `context: seed` with `context: EditorKept` on disk without touching the hash line, and set the in-memory context to `ToolWrote`.

Observed: `Ok(())`, and the file contained `ToolWrote`.

**Smallest fix.** Stamp the raw bytes that were parsed, and compare those bytes immediately before the rename. Refuse when they differ.

### 4. Commit mode writes a nested ledger at that ledger's path

**Severity: high.** The call returns success. The nested file and `master:sub/bullseye.yaml` stay as they were. `master:bullseye.yaml` receives the nested ledger, which is a different file.

`write_ledger_at_ref` always stages the blob at the constant `LEDGER_PATH` (`src/commit_mode.rs:32`, `src/commit_mode.rs:169`). `refresh_worktree_ledger` checks out the real relative path (`src/commit_mode.rs:307`), which the commit did not change, so the worktree file is restored from the old tree.

**Where:** `src/commit_mode.rs:32`, `src/commit_mode.rs:169`, `src/commit_mode.rs:307`.

**Reproduction.** A repo whose only ledger is `sub/bullseye.yaml`, commit mode on, set `T1.context = nested-write` through `with_locked_mutation`.

Observed: `Ok(())`. `git show master:sub/bullseye.yaml` and the worktree file did not contain `nested-write`. `git show master:bullseye.yaml` did.

**Smallest fix.** Pass `ledger_relpath` into the index as the path of the blob.

### 5. A target key with a trailing comment is reserved

**Severity: high.** The next allocated id is an id that already exists in a sibling worktree. The sibling file still loads.

Worktree keys come from a regex that requires the colon to end the line (`src/id_alloc.rs:131`):

```text
(?m)^[^\S\n]+(T\d+(?:\.\d+)*):[^\S\n]*$
```

`  T2: # reserved` is a real YAML key and does not match. `next_top_level_id` only sees the regex set plus the caller's in-memory keys (`src/id_alloc.rs:655`).

**Where:** `src/id_alloc.rs:125`, `src/id_alloc.rs:360`.

**Reproduction.** Commit a ledger with T1. `git worktree add` a second checkout. Append this to the main ledger, which `load` accepts:

```yaml
  T2: # reserved by the other worktree
    name: two
    status: identified
    value: 1.0
    cost: 1.0
    acceptance: [ok]
    discovered: 2026-01-01
```

From the linked worktree, `scan_ids` then `next_top_level_id`.

Observed: `scan.ids` was `{T1}` and the next id was `T2`.

**Smallest fix.** Parse sibling ledgers with the YAML loader (or accept a trailing comment in the key regex).

### 6. A quoted target key in git history is reserved

**Severity: high.** Same outcome as the comment key, from history rather than a sibling file. `git log -p` shows the key, and the next id is that key.

History ids come from (`src/id_alloc.rs:121`):

```text
(?m)^\+[^\S\n]+(T\d+(?:\.\d+)*):
```

A diff line `+  "T2":` does not match. Serde loads `"T2"` as the key `T2`.

**Where:** `src/id_alloc.rs:115`.

**Reproduction.** On `master`, commit T1. On branch `other`, commit a ledger that also has `"T2":` as a quoted key and still `load`s. Check out `master`. `scan_ids` and `next_top_level_id`.

Observed: `scan.ids` was `{T1}` and the next id was `T2`. The diff hunk contained `+  "T2":`.

**Smallest fix.** Use the same YAML parse for added diff lines, or allow optional quotes in the history regex.

### 7. The worktree id cache notices a same-length edit

**Severity: high.** A key that is in the working tree is absent from the scan, so it can be allocated again. History still reserves the old key, which hides the bug if the test only checks that the old key survived.

`ledger_keys` memoises by `(mtime, len)` (`src/id_alloc.rs:449`). The caller's own worktree uses that cache (`src/id_alloc.rs:382`). Restoring the previous mtime after a same-length edit returns the old key set. `clear_cache_for_tests` does not clear this map.

**Where:** `src/id_alloc.rs:449`, `src/id_alloc.rs:382`.

**Reproduction.** Commit T1 and T2. `scan_ids` (fills the cache). Replace `  T2:` with `  T3:` (same length) and `set_modified` back to the previous mtime. `scan_ids` again.

Observed: the second scan was `{T1, T2}` and did not contain `T3`. Length and mtime matched the first scan.

**Smallest fix.** Include a content hash in the cache stamp.

### 8. A ledger with conflict markers is not served as a clean ledger

**Severity: high.** `load` returns `Ok` for a file git would refuse to treat as merged. The caller then saves that cached snapshot and the markers disappear, taking whichever side was not in the cache with them.

On parse failure, if the on-disk hash line is missing or equal to the cached hash, `load` returns the cached `TargetsFile` (`src/store.rs:892`). Duplicate-key errors are excluded (`src/store.rs:889`). Conflict markers are a parse error that leaves the hash line in place, and appending them changes the length, so the freshness check misses and the fallback hits. A deleted file did not take this path: the cache key is `canonicalize` (`src/store.rs:812`), which fails once the file is gone, so the lookup misses. That case held.

**Where:** `src/store.rs:892`.

**Reproduction.** `load` a valid ledger. Append `<<<<<<< HEAD`, `=======`, and `>>>>>>> other` below the body, leaving the hash line as it was. `load` again.

Observed: `Ok` with the one cached target.

**Smallest fix.** Return the parse error when the file's length or mtime changed, and when the hash line is absent. Keep the duplicate-key refusal.

### 9. A non-integer schema_version newer than this binary is refused

**Severity: high.** `schema_version: 8` is refused. `schema_version: 8.0`, `99.0`, `8.5`, and `1e2` all load, the in-memory version becomes 7, and `save` rewrites the file with this binary's banner. A newer writer's version gate is discarded.

`probe_schema_version` deserializes `schema_version` as `Option<u32>` (`src/store.rs:592`). A float fails that probe, and the probe then returns `Ok`. Strict parse fails. The tolerant path reads the node with `as_u64`, which is `None` for a float (`src/store.rs:658`). `finish_parsed_file` fills a missing version with `CURRENT_SCHEMA_VERSION` (7) (`src/store.rs:621`). `save` writes the file (`src/store.rs:937`).

**Where:** `src/store.rs:592`, `src/store.rs:658`, `src/store.rs:621`.

**Reproduction.** For each of `8.0`, `99.0`, `8.5`, and `1e2`, write a one-target ledger and `load` then `save`.

Observed: every spelling loaded with `schema_version == Some(7)` and `save` returned `Ok`, replacing the file with the generated banner. The integer `8` control returned `VersionTooNew { found: 8, .. }`.

**Smallest fix.** If the `schema_version` node is present and is not an integer this binary supports, return `VersionTooNew` or a parse error. Do that before the tolerant fallback.

### 10. git hash-object's bound covers the write to the child's stdin

**Severity: high.** A child that does not read stdin wedges the caller past the timeout. Commit mode hashes the ledger through this function (`src/commit_mode.rs:168`), on the thread that holds the ledger lock.

`git_hash_object` `write_all`s the whole buffer before `recv_timeout` (`src/bounded.rs:321`, `src/bounded.rs:331`). The timeout is armed only after that write returns. A payload larger than the pipe buffer blocks in `write_all`. The other git helpers use `bounded_output`, which sets stdin to null and arms the timeout immediately (`src/bounded.rs:114`).

**Where:** `src/bounded.rs:300`.

**Reproduction.** A `git` on `PATH` that writes its pid and `sleep 30` without reading stdin. From a helper thread, `git_hash_object(dir, &[b'x'; 1 << 20], Duration::from_millis(300))`.

Observed: the call was still blocked at 1.5s. The probe then killed that pid.

**Smallest fix.** Write stdin on the waiter thread, or with a non-blocking write under the same deadline. On timeout or write error, kill the process group and wait it.

### 11. Gate ancestry git is bounded, including while the ledger lock is held

**Severity: high.** `FsGateStore::contains` runs `git merge-base --is-ancestor` with `Command::status` and no deadline (`src/gatecheck.rs:704`). Retirement calls it inside `with_locked_mutation` (`src/handler.rs:1508`). Apply builds the same store and uses it on that path (`src/handler.rs:2326`). `run_blocking_call` can abandon the MCP call (`src/handler.rs:86`) and still cannot interrupt this thread, so the worker and the flock stay occupied until git exits.

**Where:** `src/gatecheck.rs:704`, `src/handler.rs:1510`.

**Reproduction.** A `git` on `PATH` that `sleep 30` when argv contains `merge-base`. On a helper thread, `GateStore::contains` on an `FsGateStore` whose `repo_dir` is an empty temp repo.

Observed: still blocked at 1.5s. The probe then killed that pid.

**Smallest fix.** Run that git through `git_query_detailed` with `GIT_QUERY_TIMEOUT`, and treat timeout as "ancestry unknown", which the gate check already refuses.

### 12. A failing git does not disable the detached-HEAD guard

**Severity: high.** The guard exists so a detached checkout is not written. A git that exits 1 makes the checkout look like it is not a repository, and the write is allowed.

`is_git_repo` is `git_query(... --is-inside-work-tree).is_some_and(|s| s.trim() == "true")` (`src/repo_guard.rs:234`). `git_query` turns every failure into `None` (`src/bounded.rs:254`). `check_mutation_allowed` returns `Ok(())` when that probe is false (`src/repo_guard.rs:182`).

**Where:** `src/repo_guard.rs:179`, `src/repo_guard.rs:234`, `src/bounded.rs:254`.

**Reproduction.** `git init`, one empty commit, `git checkout --detach`. Put a `git` on `PATH` that exits 1. Call `check_mutation_allowed`.

Observed: `Ok(())` on a detached HEAD.

**Smallest fix.** Distinguish `NotARepo` from timeout and other failures. Fail closed on failure.

### 13. A branch checkout stays writable when symbolic-ref does not answer

**Severity: medium.** A healthy `master` was refused as detached HEAD after 30s. The comment on `is_detached_head` says a spawn failure is treated as not detached (`src/repo_guard.rs:262`). The code treats every `None` as detached (`src/repo_guard.rs:267`), and `git_query` also returns `None` on timeout.

**Where:** `src/repo_guard.rs:262`.

**Reproduction.** A repo on `master`. A `git` that sleeps 45 and exits 1 for `symbolic-ref`, prints `true` for `is-inside-work-tree`, and exits 0 otherwise. `check_mutation_allowed`.

Observed: `Err(DetachedHead)` after 30.35s.

**Smallest fix.** Treat timeout and spawn failure as a git failure, with the same closed failure as the previous finding. Reserve `DetachedHead` for a symbolic-ref that ran and exited non-zero.

### 14. The frontier uses the local calendar date

**Severity: medium.** On this machine the local date was 2026-11-26 and the UTC date was 2026-11-25. A target postponed until the local today is on `frontier_on(local)` and off `frontier()`. The T3 panel uses `Local::now().date_naive()` (`src/t3_plugin.rs:500`). Apply and the panel therefore disagree with `frontier()` for the whole stretch where the dates differ. `graph_hygiene_warnings` uses the same UTC date (`src/graph/validate.rs:89`).

The comparison is `postponed_until > today` (`src/graph/frontier.rs:74`), so equality is on the frontier. `frontier()` passes `Utc::now().date_naive()` (`src/graph/frontier.rs:58`).

**Where:** `src/graph/frontier.rs:57`, `src/t3_plugin.rs:500`.

**Reproduction.** A target with `postponed_until` set to `Local::now().date_naive()`. Compare `frontier_on(&file, local)` with `frontier(&file)`.

Observed: local `2026-11-26`, UTC `2026-11-25`, `frontier_on` returned `["T1"]`, `frontier` returned `[]`.

**Smallest fix.** Pass `Local::now().date_naive()` from `frontier` and from the hygiene warning, the same clock apply and the panel already use.

### 15. A portfolio scan reports a ledger nested under another ledger

**Severity: medium.** The nested file is omitted with no warning. A monorepo that keeps a ledger in a crate is invisible to portfolio.

When a directory contains `bullseye.yaml`, the walk `continue`s and does not descend (`src/portfolio.rs:177`). Symlinks are skipped with a warning (`src/portfolio.rs:201`). A nested ledger is not.

**Where:** `src/portfolio.rs:175`.

**Reproduction.** `github.com/org/mono/bullseye.yaml` and `github.com/org/mono/crates/leaf/bullseye.yaml`. `discover_repos(root, 8, &[])`.

Observed: one repo, `.../org/mono`, and `warnings` empty.

**Smallest fix.** Record the ledger, then keep descending. Emit a warning if a nested ledger is skipped on purpose.

### 16. Portfolio repo names distinguish ledgers under different hosts

**Severity: medium.** Two ledgers became one name, `acme/widgets`. Enabler lookup keys on that name (`src/portfolio.rs:254`), so an edge can attach to the wrong repo.

`repo_name_from_path` takes the first component containing `.com`, `.org`, or `.io`, then the next two components (`src/portfolio.rs:311`). `github.com/acme/widgets` and `gitlab.com/acme/widgets` both become `acme/widgets`.

**Where:** `src/portfolio.rs:311`.

**Reproduction.** Those two paths, each with a ledger. `discover_repos(root, 8, &[])`.

Observed: `repos` had two entries, both named `acme/widgets`.

**Smallest fix.** Include the host: `github.com/acme/widgets`.

### 17. An enabler boost uses the downstream target's value

**Severity: medium.** A blocked downstream target of value 13 contributed the fallback 5, so the boost was 2.25 instead of 4.25. The constant's comment says `1.0 + 0.25 * 13 = 4.25` (`src/portfolio.rs:22`). Ranking then prefers the wrong cross-repo work.

The value map is built only from frontier targets (`src/portfolio.rs:223`). A miss uses `5.0` (`src/portfolio.rs:254`). T9 `depends_on: [T8]` with T8 still identified, so T9 is active and off the frontier.

**Where:** `src/portfolio.rs:223`, `src/portfolio.rs:254`.

**Reproduction.** Upstream ledger: T8 value 1, T9 value 13 depending on T8. Source ledger: T1 with `cross_enables: [{repo: org/upstream, target: T9}]`. `discover_repos` at depth 8.

Observed: T1 `enabler_boost` was `2.25`.

**Smallest fix.** Resolve the value from every scanned target. Use 0 when the id is missing or the target is achieved, and keep 5 only for a capability edge that names no target.

### 18. Saving through a symlink updates the target and leaves the symlink in place

**Severity: medium.** `save` replaced the symlink with a regular file. The path it pointed at kept the old ledger, so the next reader of the real file does not see the write, and the link is gone.

`save` writes a tempfile in the parent and `persist`s it onto `path` (`src/store.rs:946`). `NamedTempFile::persist` renames. Rename onto a symlink replaces the symlink.

**Where:** `src/store.rs:937`.

**Reproduction.** Write the ledger to `real.yaml`, symlink `bullseye.yaml` to it, `load` through the link, change T1's name to `UpdatedThroughLink`, `save` through the link.

Observed: `symlink_metadata` was a regular file, and `real.yaml` did not contain `UpdatedThroughLink`.

**Smallest fix.** If `symlink_metadata` says the path is a symlink, write the canonical target. Refuse a symlink that points outside the parent if that should stay forbidden.

### 19. A save keeps comments and unknown keys

**Severity: medium.** One `save` dropped a comment and a `mystery` field that `load` had accepted. The following tool write rewrites the whole document from the struct, so a hand-added field disappears without an error.

`TargetsFile` and `Target` deserialize with the default unknown-field policy (`src/schema.rs:106`, `src/schema.rs:239`). Neither stores comments. `save` emits a new banner plus the struct (`src/store.rs:937`).

**Where:** `src/schema.rs:239`, `src/store.rs:937`.

**Reproduction.** A ledger with a leading `# note: keep this comment` and `mystery: keep-me` under T1. `load`, then `save`.

Observed: the written file contained neither the comment nor `mystery`.

**Smallest fix.** Refuse unknown fields at load so the loss is an error, or preserve unknown YAML on write. Comments need a comment-preserving emitter; until then, a save should not be the path that deletes them silently. Refusing unknown fields is the smaller change.

### 20. Commit mode from a linked worktree updates that worktree's ledger

**Severity: medium.** The mutation returns an error and the worktree file is unchanged, so the failure is visible. Commit mode is unusable from every linked worktree, which is the usual second checkout.

`private_index_path` joins `repo/.git/index-commit-mode-...` (`src/commit_mode.rs:237`). In a linked worktree `.git` is a file. Creating the index lock returns `Not a directory`.

**Where:** `src/commit_mode.rs:237`.

**Reproduction.** `git worktree add` a second checkout, commit mode on, `with_locked_mutation` on the worktree ledger setting `context` to `from-link`.

Observed: `Err(Save("git read-tree ... failed: fatal: Unable to create '.../commit-link-wt/.git/index-commit-mode-27466-1.lock': Not a directory"))`. The worktree file did not contain `from-link`.

**Smallest fix.** Put the private index under `git rev-parse --git-dir` (or the common dir), which is a directory in a linked worktree.

### 21. A non-finite actual_cost is refused

**Severity: low.** `value` and `cost` go through `refuse_non_finite`. `actual_cost` is stored as given, including NaN, on create and on update (`src/apply.rs:1009`, `src/apply.rs:1076`). The probe did not save the file. Portfolio WSJF uses `value` and `cost`, so this does not by itself change ranking. It does store a value the finite check was written to keep out of the ledger.

**Where:** `src/apply.rs:1009`, `src/apply.rs:1076`.

**Reproduction.** `load` a one-target ledger. `apply` an update whose `Fragment.actual_cost` is `Some(f64::NAN)`.

Observed: `Ok`, and `T1.actual_cost` was `Some(NaN)`.

**Smallest fix.** Call `refuse_non_finite` on `actual_cost` in both arms.

## Unconfirmed

1. A file that is still present, with the hash line removed, is served from the parse cache (`src/store.rs:903`, the `None` arm). Deleting the file was tried and held, because a missing path fails `canonicalize` and the cache key changes (`src/store.rs:812`). The arm was not reached.
2. The check-to-rename window under one lock namespace. The same-TMPDIR pair both landed. The stamp is still taken before the closure, and the rename is not an atomic exchange with those bytes. This run did not observe a loss there.
3. Allocating creates across two `TMPDIR` values. Not run. `acquire_allocation_lock` flocks `<git-common-dir>/bullseye-allocation.lock` (`src/store.rs:1186`), which does not follow `TMPDIR`. Finding 1 is a non-allocating field update.
4. Finite `value` and `cost` producing a non-finite WSJF (`src/portfolio.rs:268`, `value / cost`). Not run.
5. A portfolio scan counting each worktree of one git repo as its own repo. Not run. The walk summarizes every directory that contains a ledger. Divergent worktrees are a reason to keep those rows, so this stays a suspicion.

## Coverage

Read in full, or through the functions named above: `src/store.rs` (load, save, stamp, lock, `with_locked_mutation`, commit-mode persist), `src/id_alloc.rs`, `src/commit_mode.rs`, `src/bounded.rs` (query helpers and `git_hash_object`), `src/repo_guard.rs` through `is_detached_head`, `src/apply.rs` (`Fragment`, `ApplyRequest`, create and update), `src/schema.rs` (file and target shape, version constants), `src/graph/frontier.rs`, `src/graph/validate.rs` (hygiene clock and the dangling-dependency message), `src/portfolio.rs` through `repo_name_from_path`, `src/gatecheck.rs` (`FsGateStore::contains`), `src/handler.rs` (`run_blocking_call`, the retire and apply gate-store call sites), `src/call_scope.rs`, `src/config.rs` (`external_root`). `src/t3_plugin.rs` was checked at the panel clock only.

Not read line by line: the rest of `handler.rs` (tool rendering and query views), `apply.rs` tests, the rest of `validate.rs`, `render.rs`, `convergence.rs`, `ops.rs` apart from the id helper's callers, `main.rs` apart from a skim of `serve_http`, `t3_panels.rs`, `t3_discovery.rs`, `github.rs`, `github_issues.rs`, `import.rs`, `resolve.rs`, `priorities.rs`, and `gatecheck.rs` apart from the store and the merge-base call. The abandoned-call write refusal (the timeout in `run_blocking_call` plus `refuse_write_if_abandoned`) was treated as already covered by the tests on this commit and was not re-broken.

Dangling `depends_on` entries block the frontier (`src/graph/frontier.rs:91`). Validation says the dependency does not exist. That matches the tests. It is not a defect. Portfolio skipping symlinks is deliberate (`src/portfolio.rs:197`) and was not reported.
