# Owner-attention evidence (🎯T222)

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

## v0.64.0 release and deployment

Release tree `cb0fa15fbb05` passed `make gate` as cv job 73, including its
clean-tree attestation. Packages passed as job 75 for darwin-arm64,
linux-amd64 and linux-arm64. The native archive was checked for version,
identifier `com.marcelocantos.bullseye` and Canticode team `N29CRQ669R`.

Publish/install/activation job 83 passed. The CLI and pinned listener report
`bullseye 0.64.0 (cb0fa15fbb05)`. Listener PID 18518 serves port 18743. An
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

## CV pilot hold and new source design

No CV route or production writer was enabled. Before activation, Marcelo
changed issuepipe's approved design to Cloud Function/Firestore durable ingest
and a laptop realtime daemon. The pilot remains on hold until that provider
is verified. 🎯T222.1 tracks Bullseye's local-token, revision-long-poll consumer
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

The actual CV ledger and PO route remain disabled until the verified consumer
is installed and the nominated PO is idle; their activation evidence follows
that separate production step.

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
