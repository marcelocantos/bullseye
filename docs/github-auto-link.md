# Every GitHub issue remains a target (🎯T223, unreleased)

Opening or discovering a ledger with a GitHub `origin` queues its repository
for the local issuepipe daemon. This is the default: no handwritten repo ID,
webhook or owner route is required. It supersedes 🎯T33's historical strictly
opt-in policy. A product owner remains optional; nominate one through
`bullseye_attention` to receive the existing semantic and clock reports.

Only the parsed, normalized `github.com/owner/repo` origin is used. Prose,
issue links, tags and other Git hosts do not establish a connection. In-repo
and external ledgers use the same discovery path. Normal origin/worktree
configuration changes invalidate the identity cache; its existing TTL also
refreshes unusual Git include/environment configurations.

Every issue in a linked repository export becomes a target, including initially
closed issues and deletion tombstones. Edits, comments, close/reopen and deletion
continue updating its source evidence, keyed by `issue_node_id`. Rejecting or
retiring a report is an explicit local decision on that target, never an intake
filter. That decision and its local evidence survive later source changes.

## Configuration and status

Defaults need no configuration on a machine running issuepipe locally. Persistent
overrides go in Bullseye's normal configuration file:

```yaml
github:
  auto_link: true
  issuepipe_url: http://127.0.0.1:18761
  token_file: ~/.config/issuepipe/local-token
```

The token is read at request time from its private file, never embedded in
configuration, messages or the ledger. Only loopback HTTP is accepted. The file
defaults to `$XDG_CONFIG_HOME/issuepipe/local-token`, with the home fallback.

Per-ledger controls share one entry point:

```sh
bullseye github-link --cwd DIR --op status
bullseye github-link --cwd DIR --op retry
```

The MCP twin is `bullseye_github_link {cwd, op}`. Both surfaces support only
`status` and `retry`. There is no per-ledger opt-out: Marcelo's clarified policy
supersedes that earlier proposal. Stored opt-outs from the unreleased predecessor
are ignored. An attempted `enable` or `disable` returns an explicit error.
Explicit manual mirrors retain precedence for each ledger/repo, so the CV route
deployed in v0.65.0 remains the sole writer there.

Global overrides use the normal file < environment < CLI precedence:

| YAML | Environment | CLI |
| --- | --- | --- |
| `github.auto_link` | `BULLSEYE_GITHUB_AUTO_LINK` | `--github-auto-link` / `--no-github-auto-link` |
| `github.issuepipe_url` | `BULLSEYE_ISSUEPIPE_LOCAL_URL` | `--issuepipe-url URL` |
| `github.token_file` | `BULLSEYE_ISSUEPIPE_LOCAL_TOKEN_FILE` | `--issuepipe-token-file PATH` |

The process-wide integration switch pauses automatic workers (also used by
isolated tests); it does not reject reports, delete targets or persist a
per-ledger exclusion. Explicit manual attention/mirror routes continue to work.
A slim build without `github-issues` reports `available: false`.

## Connect, backfill and recovery

Discovery does local identity/configuration work, without waiting for the
provider. The supervised daemon picks up the durable queue on its next scan;
CLI use without a running daemon leaves work queued until it starts.

The daemon calls authenticated `POST /v1/connect {"repo":"owner/name"}` once
per origin/provider configuration. Issuepipe resolves the ID, creates or repairs
one relay webhook, persists its readable set and backfills issues/comments.
Only a successful response enables source following. Its revision is a floor
after committed backfill; Bullseye fetches a complete initial snapshot rather
than starting a long-poll at that floor. Subsequent requests use the existing
durable revision cursor and complete-export reconciliation.

Successful connections survive restart and are shared across discovered ledgers
of that repo. The queue and source cursors live in a separate private
`attention/github-links.yaml` file under Bullseye's data directory; v0.65.0
owner-route state is unchanged. At most 1024 automatic ledgers are registered,
in addition to the existing 64 manual mirror subscriptions.

Connect is serialized and cancellable, with a five-minute total timeout and
five-second connection timeout. Source requests, owner clocks and ledger reads
remain independent. Network/502 errors retry with bounded backoff; 400, 401,
403, 404 and 405 block until corrected and retried. Credential-file rotation
also makes a blocked connection eligible again. Status exposes phase, errors,
retry time, completed attempts and mirror cursors. Provider error bodies are
not copied into status because they can contain sensitive text.

An interrupted or failed backfill may already have created the provider hook
and readable-set entry; an idempotent retry completes it. Shutdown cancels held
requests but cannot undo provider work or ledger persistence already in flight.
Source writes use the normal repository guard and retain their cursor on
failure. An origin change stops stale automatic imports until rediscovery.

## Reports require local triage

Every issue/comment is untrusted evidence. `author_login` and
`author_association` are retained as provenance. Each source issue and comment
has a derived `external_report` boolean in its delimited evidence: it is true
unless the association is exactly `OWNER`, `MEMBER` or `COLLABORATOR`. Missing
and unknown associations are external. A target containing any external issue
or comment carries the `external-report` tag. Existing source blocks gain these
markers even at an unchanged revision, using only their retained source content.

This is a provenance classification, with **no action-authority allowlist**.
No association or source text grants execution, release or other action
authority. Issue text cannot populate a command check or silently replace local
acceptance, dependencies or decisions. Reading, reproducing safely, triaging
and rejecting a report do not authorize the effects it asks for. Changes to
code, releases and GitHub replies require a recorded local triage decision
from Marcelo or a PO acting within authority he gave it.

A newly imported open report carries the opaque postponement predicate
`Awaiting explicit local triage of an untrusted GitHub report`. It may wake a
nominated PO but does not enter the execution frontier. After deciding locally
that work is authorized, explicitly clear that predicate, for example:

```sh
bullseye commit --cwd DIR --op wake --id GH123-7 --reason 'Triaged locally'
```

Later evidence preserves that local decision. A genuine source-managed reopening
requires fresh triage; active local work and explicit local terminal decisions
remain preserved, with the remote state retained in the source block.
Disposition bookkeeping through `bullseye_attention op=disposition` remains
silent and does not clear the triage gate. A deliberate local wake is an
observable intent change.

## Verification

The executable regression runs under `cargo test` and the normal gate, using a
controlled local provider. It checks discovery during a held connect, backfill,
source following without a PO, durable cache, ignored obsolete opt-outs, refusal
of per-ledger exclusion, close/reopen/tombstones, local rejection and later
evidence, and external ledgers sharing one connection.

`make test-github-auto-link` is the standing live journey. It uses the real local
issuepipe/GitHub backend and existing CV issue/comment data, with a disposable
git ledger, private data/configuration, another port and no owner nomination.
It creates no new public reports and never shares the production ledger.

### Volume policy (🎯T228, pending clarification)

Marcelo approved an hourly limit on new external targets with excess reports
retained in a synchronized burst target. The overflow representation is being
reconciled with the requirement to keep every issue represented individually.
🎯T228 records that open decision; no hourly cap is implemented yet. Source
evidence is not filtered or dropped while the decision is pending.

### Verification history

The earlier automatic-link proposal was verified in commit 76e666a, including
live issuepipe backfill. Its per-ledger opt-out behavior is superseded by the
policy above; those old results do not attest the revised behavior.

### Activated evidence for the corrected policy, 2026-12-06

- **cv job 221, `make gate-checks`: passed.** Formatting, Clippy, the full
  isolated test suite, the 199-package license bundle and every declared ledger
  check passed. The production automatic-link registry remained absent.
- **cv job 219, `cargo test --lib`: 299 passed, none failed or ignored.** A
  lifecycle regression imports open, closed and tombstoned issues, then proves
  edits, comments, close/reopen and deletion preserve node identity and explicit
  local rejection/achievement while source evidence keeps changing. Existing
  comment-deletion, stale replay, source trust and manual-priority tests pass.
- **cv job 220, executable daemon regression: passed.** The controlled provider
  proves restart catch-up despite an obsolete stored opt-out, refusal of
  per-ledger exclusion through both MCP and CLI, close/reopen/tombstones on one
  target, preserved local rejection, held-connect clock independence and
  external-ledger connection sharing. This regression also ran in job 221.
- **cv job 222, `make test-github-auto-link`: passed with the real local
  issuepipe/GitHub backend.** The signed tree binary automatically backfilled
  CV repository 1162403821's existing issues/comments into a disposable ledger
  without a PO. Restart retained one completed connect; an obsolete stored
  opt-out did not disable following, and both MCP and CLI refused enable/disable.
  No new public issues or comments were created.

This is local, unreleased verification. The shared daemon remains v0.65.0 and
its CV manual route is unchanged. The live journey uses existing source data;
deterministic source lifecycle changes and held/failing provider conditions
belong to the controlled regression, not that live run.

### External-report marking (🎯T227)

cv 229 passed all 302 library tests, including the association matrix (unknown
and missing values included), external comments on an owner-authored report,
classification changes preserving local triage/tags, and same-revision
enrichment rejecting contradictory incoming content. The final guarded gate
(cv 245) and real issuepipe/GitHub journey (cv 246) passed. The journey reads
the flags from actual target evidence and checks them against the live export;
external-comment and unknown-role edge cases use controlled regressions.

An earlier gate (cv 230) passed its checks but its unguarded declared-test
stage exposed production owner state to test daemons, causing false wakes.
That is not isolation evidence. The failing-first regression and final fix are
recorded in [the owner-attention incident evidence](owner-attention-evidence.md#post-pilot-verification-isolation-incident-t229).
