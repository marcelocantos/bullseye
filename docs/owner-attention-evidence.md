# Owner-attention evidence (🎯T222)

Current deployment: **v0.65.0**, tree `07e07ad3343e`, pinned listener PID
53386 at `http://127.0.0.1:18743/mcp`. The real CV route is enabled; production
pilot evidence follows the local verification history below.

## Isolated live T3 journey — 2026-12-06

`make test-owner-attention` passed as detached cv jobs 66 and 70. The latter
checked the final listener-ownership startup path. It ran a real tree
daemon on a free loopback port with private, disposable data and delivered to
the bound isolated T3 receiver thread `mcp:c83a0d0d-771d-425f-9788-91277f72d189`.
The receiver wrote JSON receipts from real agent turns, rather than treating
HTTP acceptance as proof of a wake:

- External ledger change: `bullseye-bfb43ebcc43adb3302c718573d4e1f679c82cc6b5aba4a46683fc02ff82b6700`.
- Clock-only target check-in: `bullseye-c08216a61a3b362d5dfbe5812bc87711e116029e3f928c622064c65877100a99`.
- Replayed receiver key, daemon restart and formatting/last_evaluated edit:
  no extra delivery or receipt for that ledger.

Final-path event IDs (job 70): external
`bullseye-0b7d5f05004b30f8fdcd4c1423850ffd5aa5aa2fb69af0090323c9dd787916af`,
clock-only `bullseye-91c5fcb749077850e806d2266e32f4821c2ca3a5391e095dcaa8c5727c182cc1`.
The complete local gate (`make gate-checks`) passed as cv job 69: license
closure, fmt, clippy, isolated full test suite and every declared ledger check.

Calendar unit tests inject dates and elapsed seconds to cover due-soon → due,
overdue suppression, elapsed postponement with an opaque predicate and missed
periodic intervals. Outbox tests persist and reload failed delivery, retain a
valid baseline through an invalid edit, and cancel old routing on replacement.
The real receiver journey remains available as a standing command; setup and
the seven-day receiver deduplication boundary are in [owner-attention.md](owner-attention.md).

Independent read-only review identified and corrected disguised remote HTTP
authorities, redirect responses being mistaken for acknowledgements, network
calls holding the global route lock, missing ledger-level semantic changes,
local achievement-date preservation and source transfer-back handling.

The live CV pilot is recorded below once deployment and real-ledger receipts
have been verified. The stable ledger and bound PO destination were confirmed
by CV's owner before any writer was enabled.

## v0.64.0 historical release and deployment

Release tree `cb0fa15fbb05` passed `make gate` as cv job 73, including its
clean-tree attestation. Packages passed as job 75 for darwin-arm64,
linux-amd64 and linux-arm64. The native archive was checked for version,
identifier `com.marcelocantos.bullseye` and Canticode team `N29CRQ669R`.

Publish/install/activation job 83 passed. The CLI and pinned listener reported
`bullseye 0.64.0 (cb0fa15fbb05)`. Listener PID 18518 then served port 18743. An
independent Streamable HTTP client initialized `/mcp`, saw server version
0.64.0, listed `bullseye_attention`, and called its status operation. The
`/plugins/t3` probe returned the expected plugin and all four scopes. The
published-artifact probe downloaded the release separately and passed all
three reachability/repair checks.

Before release, the tree consumer read issuepipe v0.3.0's real revisioned
export into a disposable copy of CV's ledger: created=4 with comment node
identities; a second identical poll reported created=0, updated=0, unchanged=4.
An additional isolated daemon verified today's inclusive due/postponement
boundary and that a due target with a future date gate/predicate stayed blocked.

## Historical CV pilot hold and new source design

No CV route or production writer had been enabled. Before activation, Marcelo
changed issuepipe's approved design to Cloud Function/Firestore durable ingest
and a laptop realtime daemon. The pilot was held until that provider
was verified. 🎯T222.1 tracks Bullseye's local-token, revision-long-poll consumer
adaptation. The original Fly/GitHub-token route was only prepared privately;
it was never registered with the daemon.

## Local long-poll adaptation

The local implementation passed `make gate-checks` as resumed cv job 95,
including isolated tests and every declared check. Tests cover revision-zero
initialization, write-before-cursor crash replay, failed writes retaining the
cursor, equal-revision checkout reconciliation, old configuration fingerprint
compatibility, clock delivery while a source request is held, and prompt
cancellation of that request. Read-only review confirmed the cursor/checkout
and executor-blocking fixes.

The normal real-T3 journey passed again as job 96 after introducing the async
worker manager: external event
`bullseye-765fdf192c51dae6d0b50cdf5c850cc9732ab44a9f2ccdaa9e36d4d1437d5d97`,
clock event `bullseye-d2acdd7723e7039e33d929307311f1b665f698230d12c0cc3b89b58aa1b9161c`.

Issuepipe v0.4.0 subsequently confirmed its local endpoint at port 18761,
private local-token authentication, direct empty-repo long-polling and durable
SQLite revisions. The real-source journey then passed as cv job 101 before
release or CV production activation. HTTP acceptance alone was not its oracle:
the isolated T3 receiver wrote receipts from three real agent turns.

- [CV issue #10](https://github.com/marcelocantos/cv/issues/10), node
  `I_kwDORUjf7c8AAAABlqnW-A`, created the one target `GH1162403821-10`.
  Receipt: `bullseye-1d456c33a52efb84b8ebeb4f6cb80ad2c228c1c12fb5b311b21241aa8c9ab21b`.
- The consumer stopped with durable cursor 1. The single
  [offline comment](https://github.com/marcelocantos/cv/issues/10#issuecomment-7452165586),
  node `IC_kwDORUjf7c8AAAABvC8F0g`, arrived through cloud ingest while it was
  stopped. Restart caught revision 2 and attached its evidence to the same target.
  Receipt: `bullseye-87175e39f917de1f7ea5aad6b8886b13b4ed47f386bc61a25994961cf90bc111`.
- A clock-only check-in delivered while the real source long-poll was held.
  Receipt: `bullseye-95beb783fabb267d6bdf998d2111aa8f0cefc3b8381f3ea901796045484e632d`.
- Restart, an unchanged export and a formatting/last_evaluated edit produced no
  extra receipt. Shutdown completed successfully with the source request held.

At this local-verification stage, the actual CV ledger and PO route were still
disabled pending install and an idle PO. Their activation evidence follows below.

## PO disposition silence (held v0.65.0)

CV's PO requires one disposition per report and zero self-wakes. Job 128's
regression tests passed: an identical operation leaves both bytes and inode
unchanged, an updated decision replaces one record, invalid metadata remains
observable, and source comments preserve PO records while changing semantic
evidence. An unseen external context edit still queues attention after a
disposition because the operation never advances the observer baseline.

The real daemon/T3 journey passed as cv job 129, using the isolated receiver's
actual agent receipts:

- Initial external intent change:
  `bullseye-e8f8e8d74073f20e6d01c8889a9376f6ceb1dd3f880702b51962b68a2c551002`.
- A disposition, identical retry, daemon restart, formatting/bookkeeping edit
  and replay produced no extra receipt. The retry changed neither bytes nor inode.
- Subsequent external evidence still woke the owner:
  `bullseye-240fc5cd408e8af5698737dc4a9a9657a92fb83ebe29a1f4448940c62bffe03b`.
- A four-second opt-in clock-only check-in still woke it:
  `bullseye-241cbbd60464502417edb497c33cea0e5142d3ad6ab1af40b3afc5352c5426eb`.

The operation and usage contract were sent to CV before enabling its route.
v0.65.0 remained unpublished throughout this local verification; the earlier
packages must be rebuilt with the disposition implementation before release.

The final writer audit added the shared repository-state guard to dispositions
and both source-consumer modes. Job 141 passed all 15 attention tests, including
detached-checkout refusal, unchanged evidence/cursor and successful catch-up
after returning to a named branch. The guarded real-T3 journey passed again as
job 142 with the same silence/replay/restart and later-evidence checks:

- External: `bullseye-3922c37644bfc67a60d2e1daf92408e9f99ec5981a49b87f51bd9804865d316b`.
- Follow-up: `bullseye-c27d2a3597241af5f9d978b444ce28d651a25a9064433173569152115d7d6313`.
- Clock: `bullseye-ef204e78a594ac37b1a8295958de39156441544fc0e9da010a553766e8c3e230`.

## v0.65.0 release and production activation

The final guarded source `07e07ad3343e` passed `make gate` as job 143, attesting
clean tree `ce547efdf56b`. Job 148 rebuilt all three packages, and the extracted
native archive reported that exact version/provenance with Canticode's expected
designated requirement. Publish/install/activation job 150 passed, including
the three checks against a separately downloaded published artifact.

The CLI and actual pinned listener report `bullseye 0.65.0 (07e07ad3343e)`.
PID 53386 owns port 18743. An independent MCP client initialized that listener,
checked server version 0.65.0, found the disposition operation in the attention
tool contract, and called status. The T3 probe passed with all four scopes.

CV confirmed its stable in-repo ledger and v0.15 readiness. Its PO was idle
immediately before `bullseye_attention op=configure` enabled the route. The
bound scheduled task then started a real PO turn before any coordination
message was sent:

- Initial target `GH1162403821-10`:
  `bullseye-e365994ff8133983dbfc300d195b4c9df97f3c17fadc429a14f35f4bcdbb23bb`.
- The real ledger retained its issue node and single offline comment. CV
  recorded one `healthy-control` disposition using the new MCP operation.
- The source is only local issuepipe at port 18761, private token-file auth,
  explicit repo 1162403821 and long-polling. Cursor reached revision 4 with no
  pending delivery, queued reasons or errors. No configured consumer uses Fly.

## Fresh CV support pilot

CV's PO owns acceptance and coordinated a fresh controlled
[issue #11](https://github.com/marcelocantos/cv/issues/11), node
`I_kwDORUjf7c8AAAABlrbsRQ`, and its
[single follow-up comment](https://github.com/marcelocantos/cv/issues/11#issuecomment-7453270717),
node `IC_kwDORUjf7c8AAAABvD_ivQ`. Issuepipe checked the PO was idle immediately
before each post. Both reached the same target, `GH1162403821-11`:

- Issue wake: `bullseye-f06d673c7c228a03857b55614fbe17b241d25df1256fa5f0991a807b706228fb`.
- Comment wake: `bullseye-3932ec548d9800e078939d9c70f00698239d3cb068534ce0447a9d901654d55e`.

CV upserted the same disposition by issue node ID after receiving the comment.
The target retained exactly one report record. Direct inspection of the
persisted observation showed the comment in the canonical source snapshot and
no disposition metadata. More than a minute after the updated disposition,
delivered remained 3, queued/pending were empty and cursor remained 6 with no
errors. The acknowledged outbox does not retain a historical diff journal;
causal verification uses the semantic snapshot/source comparison, upstream
revision evidence and the separately verified metadata-exclusion path.

The external-agent report was filed once through `cv_support` and its documented
Bullseye call, from loadmon through Master. Its returned `ids:` line identified
CV target `T13`, tagged `report` and `from:loadmon`. It woke the idle PO with
`bullseye-a1fff22385c6ebd769e0c03045230ed1c7e62ba633653c7bebfa5eea71140a56`.
CV recorded one `healthy-control` disposition because the report deliberately
claimed no product defect. This older agent session used the tool's direct
JSON-RPC path, consistent with the documented need to restart a session after
registering a new MCP server.

At 06:58:54 UTC, delivered remained 4, with no queued/pending event or source
error after those PO dispositions. The observer injected-miss/healthy-control
verdict was still pending its ten-minute grace period.

The independent `cv-observe` LaunchAgent subsequently judged job 152 healthy
and filed exactly the injected missed notice, job 153, as CV target `T14`.
Its normal scheduled pass, rather than a manual observer invocation, emitted
the report. Bullseye woke the PO with
`bullseye-7044d394e30c66c142a6bcd30e75cc9d9e9bd2e3bd0f3753c804b714ccbc91c3`.
The PO checked observer state and recorded one disposition under
`observer:missed_delivery:T14`.

CV's PO accepted all four pilot checks at 07:05:32 UTC. Eighty seconds after
the last disposition, counters still showed exactly five real report events,
no queued/pending delivery and no disposition-only wake. Those five events
were the baseline import, fresh issue, its comment, external report and observer
finding. Four canonical reports have one disposition apiece; the comment updated
the issue's existing record. Meaningful intent writes (including CV achieving
its own pilot targets) and later issue closures remain observable by design.

CV committed its pilot ledger as `03ae577` and authorized issuepipe to close the
controlled issues after acceptance. The original isolated receiver task was
already deleted at the owner's request when cleanup checked for it; the CV
production task and route remain enabled. CV declared stranded-work detection
unit-tested rather than live-proven; the live observer slice here proves
`missed_delivery` and its healthy control.

## Post-pilot verification isolation incident (🎯T229)

On 2026-12-06, CV reported unchanged-context wakes
`bullseye-794b7ff029a99a6b455849a07ace3f27a3aa17beac9ec80ca56ab882c5915079`
at 19:38:10 AEDT and
`bullseye-a4349edb3b05ee289e1c6dbde9ff4fad0a4713f056794f863b77833c2561b2b7`
at 19:39:12. Both named GH1162403821-10 and GH1162403821-11. The CV ledger
had not changed, and the PO correctly recorded no new dispositions.

The verification run exposed an isolation defect. HTTP/SIGPIPE test helpers
selected private ports but inherited the real Bullseye data root. The gate's
declared `cargo test --workspace` ran outside the empty-root wrapper. Those
unreleased daemons could therefore read and write the production owner route's
observation state. The new external-report renderer and installed v0.65.0
normalized the same context differently, allowing competing processes to
alternate its baseline. The installed daemon itself remained PID 53386.

An empty-directory probe (cv 239) passed because the observer skips a missing
route file; it did not decide this case. A populated private route-file canary
reproduced the inherited-state rewrite in cv 241 (the exact test failed).
After the helpers gained owned temporary data roots, cv 244 passed the same
populated-state regression. Declared checks now also run through
`scripts/test-isolated.py --command`, so their nested processes inherit a
private, guarded root. A planted write failed that guard; a clean command
passed. Both branches ran against disposable data.

The final `make gate-checks` (cv 245) passed formatting, Clippy, all isolated
tests and every declared check, including the new populated-state regression.
The signed-binary real issuepipe journey (cv 246) also passed. At 19:51:22 AEDT,
production still showed 14 delivered events, last sent at 19:40:12, with no
queued or pending event: more than eleven quiet minutes, spanning the guarded
gate and journey. The CV ledger's file SHA-1 remained
`80fc6d5a756b78f2124b264d381201604e93cda1`, matching the PO's report and HEAD.
No route was disabled, no pending report was discarded, and no installed
daemon restart, patch or release was needed to stop the interference.
