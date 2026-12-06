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
have a five-second timeout. Status/errors do not expose bearer credentials.

## Optional issuepipe mirror

### Local revision stream (under development, 🎯T222.1)

The approved successor uses issuepipe's laptop daemon, backed by durable
Firestore ingestion. Keep the CV writer and pilot disabled until issuepipe
confirms that daemon and its cloud ingest are verified. The route's `mirror`
will use its published loopback base URL, `token_file` pointing at the private
local bearer file (normally ~/.config/issuepipe/local-token), and
`long_poll: true`. It does not use GitHub user authorization or `/v1/repos`.
The nominated repo IDs remain an explicit local opt-in; the source rejects
unauthorized IDs itself.

The verified issuepipe v0.4.0 endpoint uses this mirror block (the Bullseye
consumer adaptation is still unreleased):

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

## Verification

`cargo test` covers semantic projection, injected calendar edges, missed-clock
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
