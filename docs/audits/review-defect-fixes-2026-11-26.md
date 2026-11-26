# Independent review of the November defect-hunt fixes

Reviewed branch `filler/fix-hunt-2026-11-25`, maker tip `2472684`, merge base with local master `07a4f24cef56c88d5bffd5a55c0d014e94da6db5`. The initial working tree was clean. No pre-existing uncommitted files needed classification.

All nineteen requested targets 🎯T136–🎯T154 hold after the repairs below. Each retained regression ran red with its mechanism undone and green with the source restored. Review also found and repaired a separate shared-lock defect, 🎯T155.

## Per-target verdict and deciding evidence

For every function name in the table, the exact command is:

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 uv run --script scripts/test-isolated.py --test core_test core::defect_hunt::FUNCTION -- --exact --nocapture
```

Pueue 1927 ran the nineteen original undo experiments sequentially. Each command exited 101 and printed `test result: FAILED. 0 passed; 1 failed;`. Compiler failures and zero-test runs were explicitly rejected as proof. The runner saved source bytes before mutation and restored them in `finally`; its final assertions checked exact restoration. Product-source diffs were empty after the experiments. Dead-code warnings in temporary mutants were not treated as test evidence.

The reversals restored the named mechanism while retaining later signature-compatible plumbing where needed. In particular, T138 restored stale-byte retry, T139 restored root-only staging, and T142 replaced the byte digest with a constant to restore metadata-only cache identity. T153 was additionally tested by reversing the complete product diff of d88aa50 (Pueue 1934), recovering the original 2.25 result.

Every listed function appears as `test core::defect_hunt::FUNCTION ... ok` in the restored full run, Pueue 1933. That run exited 0 with 631 passed tests across 20 test-result summaries; 25 existing generated MCP doctests remained ignored. No test was newly ignored, weakened or filtered out of the standing suite.

| Target | Verdict | FUNCTION command argument | Deciding red evidence and any additional repair |
|---|---|---|---|
| 🎯T136 | Confirmed | `two_writers_with_different_tmpdir_keep_both_updates` | Restoring the TMPDIR-dependent lock root made a writer fail with VerifyFailed and mismatched expected/found hashes, demonstrating that the writers held different flocks. |
| 🎯T137 | Confirmed | `body_edit_that_keeps_the_hash_line_is_not_overwritten` | Restoring the banner-only stamp failed: a body edit under the lock must be a conflict: (). |
| 🎯T138 | Repaired | `commit_mode_conflict_reapplies_onto_the_winning_ledger` | The ledger that won the race must still be there; from-other vanished. Two new probes, commit_mode_ref_move_after_read_keeps_the_winning_update and commit_mode_ref_move_before_write_keeps_the_winning_update, also lost from-other on the reviewed tip (1928). Pinned read/CAS passes all five commit-mode regressions (1929). |
| 🎯T139 | Confirmed | `commit_mode_writes_a_nested_ledger_at_its_own_path` | Restoring root-only index staging failed: master:sub/bullseye.yaml must receive the write; its body lacked nested-write. |
| 🎯T140 | Confirmed | `trailing_comment_on_a_sibling_key_is_reserved` | Restoring bare-key scanning failed: sibling key with a trailing comment must be reserved; got only T1. |
| 🎯T141 | Confirmed | `quoted_target_key_in_history_is_reserved` | Restoring the unquoted history regex failed: quoted key in history must be reserved; got only T1. |
| 🎯T142 | Confirmed | `worktree_id_cache_sees_a_same_length_edit` | Removing byte identity from the cache stamp failed: same-length edit restored to the old mtime must still be visible; got T1 and T2, missing T3. |
| 🎯T143 | Confirmed | `conflict_markers_are_not_served_as_a_clean_ledger` | Reversing the changed-file fallback refusal failed: conflict markers must not load; instead a clean cached TargetsFile was returned. |
| 🎯T144 | Confirmed | `non_integer_schema_version_newer_than_this_binary_is_refused` | Removing the non-integer version refusal failed: 8.0 loaded as schema_version Some(7). The restored test also checks 99.0, 8.5, 1e2 and integer 8. |
| 🎯T145 | Confirmed | `git_hash_object_times_out_when_the_child_does_not_read_stdin` | Moving stdin write_all back before the deadline failed: hash-object child still blocked after 4s. The outer watchdog killed its recorded git process group. |
| 🎯T146 | Confirmed | `gate_ancestry_git_is_bounded` | Reversing bounded git ancestry failed: gate-ancestry child still blocked after 4s. The outer watchdog killed the wedged process group. |
| 🎯T147 | Confirmed | `failing_git_does_not_allow_a_detached_checkout` | Collapsing a failing git probe to not-a-repository failed: a git that exits 1 on a detached checkout must fail closed, got Ok(()). Pueue 1932 independently undid the missing-directory follow-up and its retained library test failed with GitUnavailable on a nonexistent shadow directory. |
| 🎯T148 | Confirmed | `symbolic_ref_timeout_is_not_detached_head` | Collapsing symbolic-ref timeout to detached failed: expected GitUnavailable, got Err(DetachedHead). Existing detached-HEAD tests also pass in the full suite. |
| 🎯T149 | Repaired | `frontier_uses_the_local_calendar_date` | The original baseline failed because Los Angeles and UTC shared the date (1924). The repaired test, with frontier reverted to UTC, failed: local=2026-11-25 utc=2026-11-26 (1927). Reverting only graph hygiene to UTC independently failed: left true, right false (1932). |
| 🎯T150 | Confirmed | `non_finite_actual_cost_is_refused` | Removing validation failed: NaN actual_cost on update returned ApplyReport updated T1. Pueue 1932 separately removed each arm: update admitted NaN, create admitted infinity and returned ApplyReport created T2. |
| 🎯T151 | Confirmed | `save_through_a_symlink_updates_the_target` | Reversing symlink-aware save failed: save must leave the symlink in place. Review found and separately repaired the nested-target lock alias issue as T155. |
| 🎯T152 | Confirmed | `portfolio_scan_reports_a_nested_ledger` | Restoring the early continue failed: a ledger under another ledger must be reported; got only the monorepo root and warnings []. |
| 🎯T153 | Confirmed | `enabler_boost_uses_the_downstream_targets_value` | Pueue 1927 removed off-frontier values from the lookup and the test failed with boost 1. Pueue 1934 fully reversed d88aa50 product code, retaining the current test: expected 4.25, got 2.25. Both experiments restored exact source bytes. |
| 🎯T154 | Confirmed | `commit_mode_from_a_linked_worktree_updates_that_ledger` | Restoring repo/.git private-index placement failed: Unable to create wt/.git/index-commit-mode-....lock: Not a directory. |
| 🎯T155 | Repaired | `symlink_and_direct_writers_share_one_lock` | Both updates must survive different TMPDIR values; the direct target retained only from-T1 (1928). Reverting only the new destination-lock fix also fails (1932). Both symlink tests pass restored (1930). |

T151's original save criterion is confirmed. The related nested symlink/direct writer lock gap is repaired and tracked separately as T155.

Pueue 1932 also independently removed each actual_cost validation arm: the create test admitted infinity (`ApplyReport { created: ["T2"], ... }`), and the update test admitted NaN (`updated: ["T1"]`). Removing the missing-directory follow-up in 6e0397a failed this exact library command with `GitUnavailable` on a nonexistent shadow directory:

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 uv run --script scripts/test-isolated.py --lib repo_guard::tests::allows_mutation_when_the_probe_path_does_not_exist -- --exact --nocapture
```

## Repairs committed locally

- `617dbe3` — Pin commit-mode mutations to the ledger revision they read. Capture the parent before reading, parse that immutable commit, and pass the same parent through staging to update-ref's expected-old CAS. This closes both the after-read and before-write ref-move windows that the maker's update-ref-only probe did not cover.
- `6b47e39` — Share the destination lock when writing through a ledger symlink. Resolve the permitted save destination before deriving the directory lock key; aliases into a child directory now share their target's flock.
- `ff52d2f` — Exercise local calendar regressions at every UTC hour. Retain Los Angeles and add fixed UTC-12 and UTC+14 children; their 26-hour span guarantees at least one different date throughout the day. Independently assert graph-hygiene calendar behavior.

The accompanying evidence/ledger commit records achievements for T136–T154 and T155 and preserves the unresolved findings as T156/T157. The final gate is run after that commit so its attestation names the committed, clean tree; its task ID and result are reported with the handback.

## Commit-by-commit scope reviewed

| Maker commit(s) | Acceptance or purpose reviewed |
|---|---|
| 96ce300 | Hunt report; observations are not themselves verification of fixes. |
| 4249acd | T136 stable lock root; introduced the hunt regression module. |
| ed4da98 | T137 raw-byte stamp. |
| a55c941 | T138 reapply rather than replay stale bytes; found two remaining ref-move windows. |
| 1568661 | T139 ledger-relative staging and path validation. |
| f360bf9 | T140 parsed sibling keys and T141 quoted history keys. |
| 578f161 | T142 byte-aware worktree key cache. |
| 953a418 | T143 refuse changed corrupt files instead of returning stale parsed state. |
| 1a01c22 | T144 non-integer schema-version rejection before tolerant parsing. |
| 29d39c6 | T145 deadline includes blocked stdin writes. |
| e692886 | T146 bounded ancestry query. |
| 4d70bd7 | T147 failing git and T148 timeout classification. |
| 64385c0 | T149 local calendar date in frontier and hygiene. |
| 3c36539 | T150 finite actual_cost on create and update. |
| e1b4e89 | T151 symlink-preserving save; found the separate alias-lock issue. |
| 8f79f4b | T152 descend below a discovered ledger. |
| d88aa50 | T153 all-target value lookup and missing/achieved target zero contribution. |
| 5e11c17 | T154 private index in the real worktree git directory. |
| 6923a6e, 63856d6 | Quoted-key fixture compile/lint corrections; the fixture really runs and fails with history regex undone. |
| 6e0397a | Missing-directory external-init follow-up; independently reversed in 1932. |
| 2472684 | Expected zero boost for a missing named downstream target; verified by the full portfolio tests. |

The changed legacy tests align with the new contracts: a corrupt ledger now returns its parse error; the raw snapshot primitive stops replaying stale snapshots; a missing named downstream target contributes zero. The mutation regressions independently reject the old behavior, so those expectation changes do not stand alone as evidence.

## Complete verification and scope

- Baseline Pueue 1924: `env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 uv run --script scripts/test-isolated.py` failed only in the timezone regression (`264 passed; 1 failed` in core_test). It stopped before later integration binaries, so it is not a claimed full green.
- Pueue 1927: all 19 original mechanisms removed one at a time; 19 valid test failures.
- Pueue 1928: new race regressions, `core::defect_hunt`: `19 passed; 3 failed`. Both ref-move probes and the symlink/direct writer probe failed before product repairs.
- Pueue 1929: all five commit-mode regressions passed.
- Pueue 1930: both symlink regressions passed.
- Pueue 1931: deterministic timezone regression passed.
- Pueue 1932: five additional independent undo failures (actual_cost create/update, hygiene date, missing-directory guard, symlink lock).
- Pueue 1933: `env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 make check` passed fmt, clippy with warnings denied, the entire workspace suite, and `PASS: default external root stayed empty`. Counts were summed from actual `test result` output: 631 passed, 0 failed, 25 pre-existing ignored doctests.
- Pueue 1934: full T153 product reversal failed with `T9's value 13 must boost by 4.25, got 2.25`; source restored exactly.
- Final command: `pueue add --group default --label 'bullseye independent review final gate' -- env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 make gate`, after the evidence commit.

The re-exec helpers use the complete named test path with `--exact`, require successful child status and `1 passed`, and fail a zero-test child. Timeout tests use PATH-shimmed git only to create a blocked child; positive persistence tests use real git, filesystem, process and flock behavior. The ancestry and guard timeout overrides shorten the same production query path to 300 ms; these tests prove the bound is active, not a precise production 30-second wall time.

Journey exception: the changed contracts are internal persistence, cache, graph/calendar and validation mechanisms. Disposable real git/filesystem/process tests are the direct oracle; this review does not claim that a live installed daemon journey was run for every primitive. The full suite does run the repository's isolated CLI and HTTP MCP journeys. No live provider process contract was changed.

## Continuation assessed and skipped

No eligible frontier target remains within the brief:

- T112: link declaration, candidate classification and display policy remain design decisions.
- T115: the real T3 scanner journey against the unsuffixed manifest remains unverified; it crosses the permitted repository/application scope. Its isolated daemon tests pass, which does not achieve the scanner criterion.
- T71: explicit owner ruling on staleness overlay versus amendment is pending.
- T86: the remaining fleet criterion requires at least two other cold repositories; touching their ledgers is forbidden by this brief.
- T156: report finding 16 (host collisions) was not included in the maker's targets. Filed unachieved; host-qualified references need an explicit compatibility policy for existing owner/repo references.
- T157: report finding 19 (unknown YAML fields and comments) was not included in the maker's targets. Filed unachieved; preserving versus refusing existing accepted content is a policy decision.
- The convergence scan recommends a release for unreleased fixes. The brief explicitly forbids releases, deploys, installs and service restarts, so that recommendation was not executed.

No installed daemon, LaunchAgent, real external ledger root, other repository ledger, remote ref, tag or release was changed. No master integration was attempted because this brief requires all work to stay on this checkout and branch.

Residual limits: TLC, Linux/Windows execution and real T3 scanner discovery were not run. Flock coordinates cooperating writers; an editor that bypasses it can still race between the final byte-stamp check and rename. This review proves the named regressions and covered race windows, not every possible filesystem or git schedule.

