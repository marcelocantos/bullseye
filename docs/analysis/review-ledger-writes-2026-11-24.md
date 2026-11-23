# Independent review of the ledger-write fixes

Reviewed `filler/fix-analysis-2026-11-22`, from merge base `aec5d54`
against local `master`. Maker commits: `928cc34`, `5fc906c`, `5a4064b`,
`ea9bdb2`. The initial worktree was clean. No maker commit was rewritten.

## Verdicts and deciding evidence

The unmodified branch passed `nice make check` in Pueue task 1716.
Build and test workers were limited to two, with a private
`CARGO_TARGET_DIR` under `scratch-root`. The default external root was
redirected into the task directory throughout review.

Undo experiments in task 1717 temporarily changed implementation only,
kept the tests, ran the following commands, and restored source bytes in
`finally`. Every named failure below exited 101. Each original test also
passed in the unmodified full check.

| Target | Verdict | Command and deciding output with the fix undone |
|---|---|---|
| 🎯T129 / D3 | Confirmed | `cargo test --test core_test write_that_allocates_nothing_never_reads_a_stalled_sibling`: `a write that allocates nothing must not touch siblings`. Separately, `cargo test --test core_test allocating_write_skips_a_stalled_sibling_and_says_so`: `create 0 must return while a sibling stalls`. |
| 🎯T130 / D6 | Confirmed | `cargo test --test core_test a_ledger_that_does_not_answer_never_stops_loads_and_saves_of_another`: `a stalled ledger must not stop another ledger's load and save`. The entire store diff of `5fc906c` was reversed. |
| 🎯T131 / D7 | Repaired | `cargo test --test core_test a_hung_call_does_not_hold_the_daemons_worker` fails when the helper executes synchronously; `cargo test --test core_test an_abandoned_call_does_not_write_when_it_wakes` fails when the save refusal is removed. However, both original tests **pass** when the actual MCP dispatch bypasses the helper. The added `cargo test --test runtime_config_test live_mcp_dispatch` fails with `curl: (28) Operation timed out` on that bypass and passes restored. The added `cargo test --test core_test abandoned_commit_mode` failed first with `abandoned commit must not move the ref`; it passes after the repair. |
| 🎯T132 / D5 | Confirmed | `cargo test --test core_test a_pruned_remembered_tip_does_not_disable_the_scan`: `a pruned remembered tip must not fail the scan`, with `bad object` in the git error. The entire source diff of `ea9bdb2` was reversed. |
| 🎯T133 / D1 | Repaired | `cargo test --test runtime_config_test duplicate_target`: failed first with `duplicate T1 must be refused`; passes after rejecting duplicate target keys. Plain and equivalent quoted keys are refused on CLI reads and rehash, preserving bytes. `cargo test --test core_test duplicate_target_keys_cannot` separately failed with `duplicate target must not be served from cache`, then passed after refusing the cache fallback for duplicate mapping errors. |
| 🎯T134 / D2 | Repaired | `cargo test --test concurrent_mutation_test concurrent_cli`: failed first with `distinct creates reused these IDs: ["T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9"]`. It passes with all 16 creates retained and distinct IDs after locking across scan/allocation/persistence. All 14 `core::id_alloc` tests also pass, including stalled-sibling, explicit-ID, split and pruned-tip cases. |
| 🎯T135 / D4 | Repaired | `cargo test --test runtime_config_test cli_create_with_utf8`: failed first with `code=conflict`, `did not persist`, `found None`; passes after decoding probe lines independently. The test fixes the marker at byte 8191 and checks exactly one new target in persisted state. |
| 🎯T111 | Repaired | `uv run --script scripts/test-isolated.py --test core_test id_alloc_historical_ids_sees_other_branch` initially exits 1 despite the test passing: `FAIL: tests wrote into the default external root`, naming an `id-history/*.json`. It passes with `PASS: default external root stayed empty` after enabling library test isolation structurally through a self dev-dependency. The first full guarded run also caught two CLI fixture leaks; their shared invocation helper now owns a fixture-local root. The focused CLI fixture suite and final full check both pass with the empty-root guard. |

The first draft of the D1 fixture omitted required numeric fields and
reached tolerant parsing; it was corrected before accepting its failure
as evidence. The first draft of the MCP stall used a FIFO ledger, which
discovery excludes as a non-regular file; it was replaced with an import
source FIFO. Only the corrected failures above decide the fixes.

Final deciding command: `nice make check`, Pueue task **1724**, exited 0.
Formatting, clippy with `-D warnings`, and all **608 tests** passed.
The final line is `PASS: default external root stayed empty`.
`uv run --script scripts/bundle-licenses.py --check` also printed
`Dependency license bundle verified: 192 packages` after the self dev-dependency
change. The original baseline had 602 passing tests; six new regressions
account for the difference. No count includes the 25 ignored doctests.

## Changes

- `b8effcf`: check abandonment after tempfile fsync and before the commit-mode
  ref CAS; cover actual HTTP MCP dispatch and abandoned ref writes. Record
  independent evidence for 🎯T129–🎯T132 in the ledger.
- `5d3c585`: refuse duplicate target keys and duplicate mapping cache fallback.
- `b869b43`: hold `.git/bullseye-allocation.lock` across a fresh scan and
  persistence for allocating apply requests and splits.
- `170695f`: decode hash-probe lines independently of a partial body character.
- The final test-isolation commit adds automatic per-thread temporary library
  roots and an empty-external-root guard to both `make check` and `make gate`.
  Real executable journeys retain normal configuration semantics, with their
  state explicitly owned by their fixtures; forgotten subprocess isolation
  makes the standing guard fail.

## Skipped frontier

- 🎯T112: open design choices about link declarations, bug classification and
  where candidates surface. The brief excludes design decisions.
- 🎯T115: the remaining acceptance requires the T3 scanner to discover the
  unsuffixed advertisement. That needs work outside this worktree and a real
  T3 product journey. Existing daemon socket tests alone do not establish it.
- 🎯T71: explicitly awaits the owner's immutable-history/amendment ruling.
- 🎯T86: remaining rollout evidence requires changes and checks in other cold
  repositories, outside the brief's one-worktree limit.

## Limits and residue

- No install, deployment, LaunchAgent action, push, PR, tag or release occurred.
- No test was weakened, filtered out of the standing suite or newly ignored.
  The existing 25 ignored doctests remain ignored; they are not claimed green.
- FIFO filesystem tests decide D3/D6 directly; real-git history integration
  decides D5. These are explicit exceptions to transport journeys for those
  internal mechanisms. D7 has a real isolated HTTP MCP journey; D1/D2/D4 have
  real CLI journeys, all wired into the normal test command.
- A skipped or detached sibling can conceal uncommitted IDs. The shared
  allocation lock prevents concurrent issuance among healthy visible worktrees;
  it does not remove that documented D3 policy cost or coordinate separate clones.
- An operation already inside a rename/ref update when abandonment occurs can
  still land. A thread blocked in kernel I/O remains parked until it returns.
- D8–D11 and the analysis's other findings were not reviewed or claimed fixed
  in this named-fix review and frontier continuation. The full TLA+ run was not
  invoked; the requested deciding command is `nice make check`.
- Reusable review insight: undo the production dispatch wiring independently
  of its helper implementation. A helper-only test can stay green after its
  production caller stops using it. No shared instructions were edited.
