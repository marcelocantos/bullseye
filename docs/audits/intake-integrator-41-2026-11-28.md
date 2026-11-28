# Integrator 41 audit intake — 2026-11-28

This is ledger and file work only. No builds, tests, gates, Pueue tasks, merges, daemon operations or remote Git actions ran. Findings are report-backed readings, not fresh reproductions. Unlabelled operational documentation contradictions were classified medium at intake; cosmetic wording and explicitly low findings were not promoted. No target was achieved.

Owner decisions and live-use holds: T71, T112, T156, T157; T115 needs the real T3-client journey. No policy choice was made. Context-only verdict notes do not choose those contracts.

The removed-mechanism findings intentionally superseded older implementations. Reopened literal acceptance clauses require reconciliation with the later decisions; they do not authorize restoring showcase, checkpoint-distance ordering, auto-commits, stdio or supervisord. Dependency parents were reopened only to preserve ledger consistency. T157 policy stays with the owner.

## Filed findings

| Target | Desired state |
|---|---|
| 🎯T159 | Published documentation accurately states the contract for “Probe sample omits the panel scopes” |
| 🎯T160 | Published documentation accurately states the contract for “The T3 endpoint is described as read-only” |
| 🎯T161 | Published documentation accurately states the contract for “Portfolio progress notifications are not emitted” |
| 🎯T162 | Published documentation accurately states the contract for “The apply field list omits fields the schema accepts” |
| 🎯T163 | Published documentation accurately states the contract for “The commit-op table omits the twelfth verb” |
| 🎯T164 | Published documentation accurately states the contract for “Cited gates are not only ~/.jevons/gates” |
| 🎯T165 | Published documentation accurately states the contract for “The CLI twin box says a bare invocation is the server” |
| 🎯T166 | Published documentation accurately states the contract for “bullseye_verify is documented as the only check path” |
| 🎯T167 | Published documentation accurately states the contract for “retire_reason is not optional” |
| 🎯T168 | Published documentation accurately states the contract for “An invalid graph still returns a frontier” |
| 🎯T169 | Published documentation accurately states the contract for “Resolve is not memoised for the life of the process” |
| 🎯T170 | Published documentation accurately states the contract for “The portfolio engine is described as still pending” |
| 🎯T171 | Published documentation accurately states the contract for “Mutation CAS is still described as (mtime, len)” |
| 🎯T172 | Published documentation accurately states the contract for “depends_on is not achieved-only” |
| 🎯T173 | Published documentation accurately states the contract for “The provenance gotcha still names v0.45.0 and a CI job” |
| 🎯T174 | Published documentation accurately states the contract for “The copied agent snippet drops two core writes” |
| 🎯T175 | Published documentation accurately states the contract for “The July 2026 recon is not this server” |
| 🎯T176 | Published documentation accurately states the contract for “Gap 3 still describes docs/targets.yaml” |
| 🎯T177 | Published documentation accurately states the contract for “The July origin snapshot is not this server” |
| 🎯T178 | Published documentation accurately states the contract for “The April build note still describes CI cache and a stdio baseline” |
| 🎯T179 | Published documentation accurately states the contract for “Aggregate mode does not retire the parent” |
| 🎯T180 | Published documentation accurately states the contract for “Portfolio and cross-repo edges are still described as a proposal” |
| 🎯T181 | Published documentation accurately states the contract for “The Protocol Today page is still the sync design” |
| 🎯T182 | Published documentation accurately states the contract for “The core commit list drops migrate-model-tags” |
| 🎯T183 | Published documentation accurately states the contract for “/cv is still the markdown parser, and removed tools are still the plan” |
| 🎯T184 | Published documentation accurately states the contract for “The August entropy report's open rows are not this tree” |
| 🎯T185 | Published documentation accurately states the contract for “The server instructions still describe four tools and a stdio twin” |
| 🎯T186 | Published documentation accurately states the contract for “The commit description drops rehash” |
| 🎯T187 | Published documentation accurately states the contract for “Check fields say Bullseye never runs them, and they cite T83” |
| 🎯T188 | Published documentation accurately states the contract for “Value and cost fields still say checkpoint distance” |
| 🎯T189 | Published documentation accurately states the contract for “Blockers are described as achieved-only” |
| 🎯T190 | Published documentation accurately states the contract for “Aggregate mode does not retire the parent” |
| 🎯T191 | Published documentation accurately states the contract for “Split's retire_reason is required in retire mode” |
| 🎯T192 | Published documentation accurately states the contract for “Resolve says the workspace scan lives for the whole process” |
| 🎯T193 | Published documentation accurately states the contract for “The CLI table omits verbs the binary accepts” |
| 🎯T194 | Published documentation accurately states the contract for “Init still describes a path-keyed external ledger” |
| 🎯T195 | Published documentation accurately states the contract for “Commit help advertises --tail and the CLI drops it” |
| 🎯T196 | Published documentation accurately states the contract for “The summary momentum field says it reorders the frontier” |
| 🎯T197 | Published documentation accurately states the contract for “Commit help says every op is sugar over apply” |
| 🎯T198 | `make check` and `make gate` fail when a test writes the default external root (`id-history` or anything else), including a worker thread that forgot `set_external_root_override`.. |
| 🎯T199 | A worker that does not install the external-root override is observed writing the process-default root, and a worker that does install it leaves that root empty. |
| 🎯T200 | Unresolved conflict markers in `bullseye.yaml` make `load` return an error that names the conflict, and the next `with_locked_mutation` does not rewrite the file with a matching `content_hash`. |
| 🎯T201 | After `save` returns `Ok`, a crash does not lose the rename. |
| 🎯T202 | A target that sets every persisted field, including a `command` check, survives `store::save` followed by `store::load` with the struct equal and the canonical body stable. |
| 🎯T203 | Two commit-mode writers that each submit a distinct full ledger either conflict and retry onto the winner, or the tip contains exactly one writer's body. |
| 🎯T204 | Published documentation accurately states the contract for “"Every capability" is on both surfaces” |
| 🎯T205 | Published documentation accurately states the contract for “The development block omits the push oracle” |
| 🎯T206 | Published documentation accurately states the contract for “sync-priorities is documented as the Protocol phone page” |
| 🎯T207 | Published documentation accurately states the contract for “BULLSEYE_PORT is not a server setting” |
| 🎯T208 | Published documentation accurately states the contract for “The portfolio response cap is gone” |

## Ledger verdicts

Changed existing records: 🎯T11, 🎯T12, 🎯T12.1, 🎯T14, 🎯T157, 🎯T16, 🎯T2, 🎯T2.3, 🎯T2.4, 🎯T21, 🎯T22, 🎯T3.1, 🎯T7, 🎯T70, 🎯T78. Stale/duplicate rows already set aside retain that verdict; achieved-in-code rows were not achieved on an unrun check.

## Source reports

- filler/audit-ledger-2026-11-28; mcp:launch:eca1c294f052ec032e64675c4260251b4a91a34b2970aa1739ea0c21461a74a5. Reports: `doc-drift-2026-11-28.md`, `ledger-2026-11-28.md`. Copied from committed blobs without changing report bytes.
- filler/audit-tests-2026-11-28; mcp:launch:776409891683ec4a9888a4fe7be9bcf393e221cf22b97d697cf4e9d93d673e0f. Reports: `test-honesty-2026-11-28.md`. Copied from committed blobs without changing report bytes.

Ledger structural validation completed without errors; advisory graph warnings remain where reported. No command checks were executed.
The reopened T12 family now has the required parent→child edge; the historical reverse edge was removed to avoid a cycle.
