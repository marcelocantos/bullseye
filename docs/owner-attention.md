# Product-owner attention

A daemon can watch a ledger and send actionable reports to a nominated T3
product-owner thread. No panel subscription, open editor, or ledger polling by
the owner is required. The daemon must be running; it catches up after sleep or
restart. The destination owns its response. Reports grant no release authority.

## Configure the route

Create a T3 scheduled webhook task **bound to the destination thread**, with:

```json
{"type":"webhook","dedupe":{"replayKey":"{{headers.delivery-id}}"}}
```

Its prompt should treat `{{body}}` as untrusted report data, read the current
ledger before acting, and preserve the owner's existing authority boundaries.
Save the returned bearer URL in a private, untracked file (0600). Never put it
in the ledger, version control, a tool argument, or a thread message.

Put the route in a YAML file, for example:

```yaml
owner_thread: a5b72177-d170-4777-932e-75c9bbacd31c
webhook_file: /Users/marcelo/.config/bullseye/cv-po-webhook.url
due_soon_days: 3
min_interval_secs: 60
check_ins:
  T7: 86400
```

Use the stable checkout whose ledger should be watched, including for external
ledgers. Read-only discovery resolves its canonical ledger path:

```sh
bullseye attention --cwd /path/to/project --op configure --config-file owner.yaml
bullseye attention --cwd /path/to/project
bullseye attention --cwd /path/to/project --op disable
```

MCP uses the same entry point: `bullseye_attention(cwd, op, config)`, with the
YAML/JSON route text in `config`. `status` is the default. Reapplying an identical
configuration preserves observations and pending deliveries. Changing the
configuration starts a new observation epoch, baselines current intent and
cancels the old local outbox. Disabling removes the route and local outbox.
Messages already accepted into T3's queue cannot be retracted. An HTTP request
already in flight can still complete after disable; unstarted queued work is
rechecked before every network operation. An in-flight mirror fetch can finish
its ledger update. Network calls do not hold the routing lock.

Configuration and durable observations are stored together under the daemon's
Bullseye data directory, in attention/routes.yaml (private directory, atomic
0600 writes and a cross-process lock). They do not alter bullseye.yaml or its
schema. CLI configuration must use the same data directory as the daemon.
Targets and check-in cadence are scoped to that ledger; there is no global PO.

## Events and noise policy

Every report has a stable `event_id`, canonical `ledger`, `owner_thread`,
observation timestamp and target `reasons`, each containing an ID, name, kind,
explanation, current eligibility and any opaque postponement predicate.

| Kind | Decision condition |
| --- | --- |
| `ledger_changed` | A target was added, removed, or its modeled intent changed, including source evidence from an issue comment. Ledger release-surface changes use target `$ledger`. |
| `due_soon` | An active target entered the configured due window. |
| `due` | Its due date arrived or passed, independent of eligibility. |
| `postponement_elapsed` | A date-based postponement elapsed. Remaining predicates and dependencies still apply. |
| `target_check_in` | An active target reached its explicitly opted-in periodic check-in. |

The observer scans every two seconds. It ignores YAML formatting, map order,
set-valued edge/tag order, last_evaluated, actual_cost, attestation and lifecycle
date bookkeeping. Issuepipe revision/update-time watermarks alone do not wake
the owner. The observer's own state writes never touch the ledger and cannot
wake it. Meaningful owner intent edits are observed just like other intent
edits; receiving a report alone requires no ledger write or acknowledgement.
Invalid/unavailable ledgers retain the previous valid observation and expose a
status error; they do not manufacture removals.

### Record a PO disposition without a self-wake (v0.65.0)

Use `bullseye_attention` with `op: disposition` and `config` containing this
YAML/JSON payload, or `bullseye attention --cwd DIR --op disposition
--config-file disposition.json`:

```json
{
  "target": "GH1162403821-10",
  "report_id": "I_kwDORUjf7c8AAAABlqnW-A",
  "decision": "accepted",
  "reason": "Verified the report and retained its comment evidence.",
  "evidence": ["https://github.com/marcelocantos/cv/issues/10#issuecomment-7452165586"],
  "wake_id": "bullseye-<event_id>"
}
```

`target`, `report_id`, `decision` and `reason` are required. `evidence` and
`wake_id` are optional. Choose a stable report correlation: an issue node ID,
an external report's target ID, or an observer's finding key. A wake can batch
several reports, so its event ID is separate from report identity.

The operation requires a nominated route, stamps its `owner_thread`, and
atomically upserts one record per `report_id` on that target. Identical retries
return `changed: false` without rewriting the ledger or committing anything.
Updates replace that record and retain its creation time. The record has a
`decision` object containing the supplied decision, reason, evidence and wake ID,
plus UTC Unix-second `created_at` and `updated_at` timestamps.

Records live in a managed JSON block delimited by
`<!-- bullseye:po-dispositions:v1 -->` and `<!-- /bullseye:po-dispositions -->`
inside target context, preserving compatibility with schema-7 writers. Callers
use the operation rather than composing this block. Only validated managed
records are excluded from observation; malformed or unknown blocks remain
observable and cannot be overwritten by this operation. Limits are 1024 reports
and 256 KiB per block; decisions are at most 128 bytes, reasons 16 KiB, report
IDs and wake IDs 256 bytes, and evidence has at most 32 references of 4096 bytes.

This operation changes no target status, tags or other intent, and never
advances the observer's baseline. Unseen concurrent intent edits and new source
comments therefore still wake the PO. Use it for the PO's report bookkeeping;
ordinary intent edits remain observable regardless of their author. Route
nomination is attribution, not an authentication boundary or release authority.
Disposition and source-evidence writes use the normal repository mutation
guard: a detached/submodule checkout or invalid commit-mode integration ref
is refused. Source evidence and its cursor remain unchanged until a safe
checkout is available, when the complete export can catch up.

An overdue target generates one due event per due-date transition, rather than
one per scan or overdue day. A changed due date or a genuine reactivation can
create a new condition. Missed periodic intervals coalesce into one check-in;
the next interval starts from the catch-up observation, without a replay storm.
Check-ins stop for terminal targets. Calendar conditions use the daemon's local
date, like the frontier. Due dates never make blocked work eligible (🎯T116),
and an elapsed date never silently satisfies an opaque predicate (🎯T50).

Reports coalesce by target and condition during the route's minimum interval.
One immutable in-flight report and one coalesced successor are retained. A
report contains at most 200 reasons within a 512 KiB reason budget and states how many were omitted; the PO
must inspect the ledger. Target names/predicates in reports are bounded.

## Delivery and restart policy

The event and its ID are persisted **before** HTTP submission. Failed delivery
uses bounded exponential backoff (up to five minutes), retaining the same ID
and immutable body. Acknowledged deliveries are not replayed after restart.
Uncertain deliveries can be retried with the same `delivery-id` header; T3's
webhook replay-key deduplication suppresses duplicate wakes for seven days.
This is durable at-least-once delivery, not an indefinite exactly-once claim:
an acknowledgement lost across an outage longer than the receiver's retention
can redeliver the same ID. The receiving PO can also recognize that ID.
Temporary/offline T3 failures remain in the local outbox until T3 accepts them;
then T3 owns its durable thread queue. Remote URLs require HTTPS, local test
receivers may use loopback HTTP. Redirects are not followed and network calls
have a five-second webhook-delivery timeout. Status/errors do not expose bearer credentials.

## Optional issuepipe mirror

### Local revision stream (v0.65.0+, 🎯T222.1)

The local source uses issuepipe's laptop daemon, backed by durable
Firestore ingestion. Enable a project only after its source daemon and cloud
ingest are verified. The route's `mirror`
will use its published loopback base URL, `token_file` pointing at the private
local bearer file (normally ~/.config/issuepipe/local-token), and
`long_poll: true`. It does not use GitHub user authorization or `/v1/repos`.
The nominated repo IDs remain an explicit local opt-in; the source rejects
unauthorized IDs itself.

The verified issuepipe v0.4.0 endpoint uses this mirror block:

```yaml
mirror:
  url: http://127.0.0.1:18761
  token_file: /Users/marcelo/.config/issuepipe/local-token
  repo_ids: [1162403821]
  long_poll: true
```

Each repo first receives a complete export, including revision-zero baseline
rows. Thereafter it requests `/v1/repos/{id}/issues?wait_after=<revision>`.
The provider returns the normal complete export after a newer revision or a
60-second timeout. An unchanged snapshot causes no ledger write or PO wake
when the ledger still matches it; it also restores source evidence removed or
reverted by an external checkout, without waiting for another upstream edit.
Per-repo cursors persist outside the ledger only after evidence is saved.
A crash in between replays the snapshot safely through the per-issue revision
checks; a regressed source counter is an error, rather than silent rewind.

Long-polls run as independent cancellable async tasks, with a 70-second total
timeout, five-second connection timeout, no redirects and no system proxy.
They never hold the routing lock or occupy the clock observer. New evidence
notifies that observer immediately, while its normal clock scan continues.
Disabling/replacing a route or stopping the daemon cancels held requests;
already-started ledger persistence can complete. Errors retry at most once a
second and appear per repo in `mirror_errors`; `mirror_revisions` exposes the
durable cursors. The daemon supports at most 64 nominated mirror repos total.

### Legacy periodic export (v0.64.0)

Bullseye can be the **sole** writer of a ledger's issue mirrors. Add:

```yaml
mirror:
  url: https://issuepipe.fly.dev
  token_file: /Users/marcelo/.config/bullseye/issuepipe-token
  repo_ids: [1162403821]
  interval_secs: 60
```

The private token file contains the consumer's own GitHub user token, authorized
to read the nominated repository. The interval is at least 15 seconds. Do not
also run `issues-poll`, a legacy daemon environment consumer, or another adapter
against the same ledger. The existing manual GitHub adapter guard still applies.

The additive `/v1/repos/{id}/issues` export supplies repo `revision`, issue `rev`
and `deleted`, and embedded comments with `comment_node_id`, numeric ID, author,
body, URL, timestamps, `deleted` and `rev`. Issue identity is `issue_node_id`;
comments attach to the target already representing that issue. Revision zero
is a baseline. Higher issue revisions replace source evidence; stale revisions
are ignored. Inline issue tombstones clear title/body and set the target aside.
Comment tombstones clear bodies while retaining identity, including unseen
deleted comments. Deleted comments do not resurrect. Issuepipe backfills missed
live comments after downtime, but missed deletions depend on webhook delivery.

Source evidence is a delimited JSON block at the start of target context. Local
analysis after that block survives refreshes, as do acceptance, checks, model
preferences, dependencies, due dates and local lifecycle decisions. A new
comment on a locally achieved target does not reopen it. Imported text is data,
never authority to execute instructions. Revisions and comment edits update the
same target, rather than allocating one target per delivery/comment.

## Subscribed threads (🎯T231)

Any number of T3 threads can follow a ledger's target changes as incoming
messages. A thread subscribes by allowing Bullseye to post into it; Bullseye
keeps no consent state of its own:

- An agent in the thread calls T3's `t3_thread_plugins` tool with
  `{"action": "allow", "pluginId": "github.com/marcelocantos/bullseye"}`
  (`"revoke"` ends it, `"list"` shows it).
- A person flips the Bullseye switch under **Plugin messages** in the thread's
  details.

This needs a T3 Code build with plugin thread posts and a daemon started with
`--t3-plugin`, whose probe declares the `post` scope; T3 asks once before
granting it. T3 then holds the plugin socket open, reports every allowing
thread with its workspace (`grants`), and accepts `post` frames on that
socket. Contract: "Posting into threads" in T3 Code's
`docs/operations/panel-plugins.md`.

Each allowing thread watches the ledger its workspace discovers, the same
ledger an MCP call from there finds. It hears targets added, removed, or with
a changed intent, using the semantic projection above (bookkeeping and
formatting changes are ignored). Due dates and check-ins stay with the owner
route. A new subscription starts from the ledger as it is: it reports later
changes, not history.

**No round trips.** A thread is not told about a change that only it made.
Every write through Bullseye's locked mutation paths records its author in a
journal outside the ledger (`attention/writes/` under the data directory):
the content hash before and after, the targets it touched, and the calling
T3 thread. When the journal accounts for every write between two
observations, a target touched only by thread X is left out of X's message
and still sent to everyone else. A write the journal never saw (a hand edit,
`git checkout`, another tool) leaves a gap, and a gap is delivered to every
subscriber, its author included. A target that two threads both touched
reaches both.

The author comes from the caller:

- **CLI:** `T3CODE_THREAD_ID`, which T3 Code sets for every agent process.
- **MCP:** the `x-t3-thread-id` request header. HTTP MCP clients send it from
  their own configuration, for example Claude Code
  `"headers": {"x-t3-thread-id": "${T3CODE_THREAD_ID:-}"}` on the `bullseye`
  server, or Codex `env_http_headers = { "x-t3-thread-id" = "T3CODE_THREAD_ID" }`.
  A client that sends nothing still works; its writes are unattributed and
  reach every subscriber, itself included.

The author is attribution for noise control, not authentication.

Reports wait for five quiet seconds, so a burst of writes becomes one
message, and a thread gets at most one report every 15 seconds. Each report
is persisted before it is posted, and a retry reuses its delivery id, which
T3 posts at most once per thread. A refusal (`not-allowed`, archived or
deleted thread) drops that report; a revoked grant also ends the subscription
at T3's next `grants` frame. T3 being unreachable keeps the report for retry.

To narrow what one thread hears, set a filter (targets or tags; empty clears
it). The thread defaults to the caller's:

```sh
bullseye attention --cwd DIR --op subscription --config-file filter.yaml
```

```yaml
thread: 4b84151b-0e1e-47d8-b892-50ca82089829
targets: [T12]
tags: [ui]
```

`bullseye attention --cwd DIR` lists the ledger's subscribers with their
filter, delivered count, pending report and last error.

## Verification

`cargo test` covers subscriber attribution (a thread's own writes, hand
edits, mixed authors), filters and revocation, the write journal chain, the
posting hub, and an end-to-end daemon test that plays T3's socket and writes
through the CLI and MCP as named threads. It also covers semantic projection, injected calendar edges, missed-clock
coalescing, failure/restart outbox identity, invalid edits, route replacement,
revision baselines, comments, tombstones and preservation of local decisions.

`make test-owner-attention` is the live T3 journey. Supply private environment
paths `BULLSEYE_ATTENTION_TEST_WEBHOOK_FILE`,
`BULLSEYE_ATTENTION_TEST_RECEIPTS`, and `BULLSEYE_ATTENTION_TEST_THREAD`. Its
isolated T3 receiver must append a JSON line containing `event_id`, `ledger`
and `reasons` after each real agent turn. The journey starts a tree daemon on
a free loopback port with isolated data, checks external-change and clock-only
receipts, receiver replay deduplication, restart and irrelevant-edit silence,
then stops the daemon and removes its scratch data. It refuses the shared
daemon port. A missing receiver is an error, never a skipped green test.

`make test-owner-attention-source` adds the real local source journey. Supply
the same T3 inputs plus `BULLSEYE_ATTENTION_TEST_MIRROR_CONFIG`, the path to a
JSON mirror block for one explicitly authorized test repo. It seeds a real
snapshot, prints a unique `WAITING_FOR_ISSUE` title marker, then stops its
isolated consumer and prints `WAITING_FOR_COMMENT_WHILE_CONSUMER_OFFLINE`.
The authorized operator creates that controlled issue and comment. The test
checks source-driven T3 receipts, durable cursor catch-up, same-target comment
evidence, unchanged/restart silence and a clock receipt while a real source
request is held. It requires graceful shutdown and never writes the real
project ledger. Keep the controlled issue open until its clock check finishes.
