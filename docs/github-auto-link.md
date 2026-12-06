# Automatic GitHub issue evidence (🎯T223, unreleased)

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

## Configuration and opt-out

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
bullseye github-link --cwd DIR --op disable
bullseye github-link --cwd DIR --op enable
bullseye github-link --cwd DIR --op retry
```

The MCP twin is `bullseye_github_link {cwd, op}`. `disable` persists an opt-out
before queuing any automatic connection, including when it is the first command
on that ledger. It stops that ledger's automatic following; it neither deletes
an existing GitHub hook nor disables a manually configured mirror. Other ledgers
of the same repo can continue following it. The opt-out is local, keyed by the
canonical ledger path, and survives discovery and restart. A moved ledger must
be configured at its new path. Explicit manual mirrors take precedence for each
ledger/repo, so the CV route deployed in v0.65.0 remains the sole writer there.

Global overrides use the normal file < environment < CLI precedence:

| YAML | Environment | CLI |
| --- | --- | --- |
| `github.auto_link` | `BULLSEYE_GITHUB_AUTO_LINK` | `--github-auto-link` / `--no-github-auto-link` |
| `github.issuepipe_url` | `BULLSEYE_ISSUEPIPE_LOCAL_URL` | `--issuepipe-url URL` |
| `github.token_file` | `BULLSEYE_ISSUEPIPE_LOCAL_TOKEN_FILE` | `--issuepipe-token-file PATH` |

A global disable stops automatic subscriptions without removing their local
records. Explicit manual attention/mirror routes continue to work. A slim build
without `github-issues` reports `available: false`.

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
of that repo. The queue and opt-outs live in a separate private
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
and readable-set entry; an idempotent retry completes it. Opt-out cancels held
requests but cannot undo provider work or ledger persistence already in flight.
Source writes use the normal repository guard and retain their cursor on
failure. An origin change stops stale automatic imports until rediscovery.

## Reports require local triage

Every issue/comment is untrusted evidence. `author_login` and
`author_association` are provenance, with **no author allowlist** and no
execution, release or other action authority. Issue text cannot populate a
command check or silently replace local acceptance, dependencies or decisions.

A newly imported open report carries the opaque postponement predicate
`Awaiting explicit local triage of an untrusted GitHub report`. It may wake a
nominated PO but does not enter the execution frontier. After deciding locally
that work is authorized, explicitly clear that predicate, for example:

```sh
bullseye commit --cwd DIR --op wake --id GH123-7 --reason 'Triaged locally'
```

Later evidence preserves that local decision. A genuine source-managed reopening
requires fresh triage; active local work is preserved. Disposition bookkeeping
through `bullseye_attention op=disposition` remains silent and does not clear the
triage gate. A deliberate local wake is an observable intent change.

## Verification

The executable regression runs under `cargo test` and the normal gate, using a
controlled local provider. It checks discovery during a held connect, backfill,
source following without a PO, durable cache/opt-out, request cancellation,
local triage and later evidence, and external ledgers sharing one connection.

`make test-github-auto-link` is the standing live journey. It uses the real local
issuepipe/GitHub backend and existing CV issue/comment data, with a disposable
git ledger, private data/configuration, another port and no owner nomination.
It creates no new public reports and never shares the production ledger.

### Activated evidence, 2026-12-06

- **cv job 216, `make gate-checks`: passed.** Formatting, Clippy, the full
  isolated test suite, the 199-package license bundle and every declared ledger
  check passed. The executable regression above runs in that suite; its
  controlled provider proves held-connect independence, later source revisions,
  triage preservation and external-ledger connection sharing.
- **cv job 212, `make test-github-auto-link`: passed against the real local
  issuepipe/GitHub service.** The signed tree binary automatically connected
  CV repository 1162403821 and imported the existing issues and comments into
  disposable targets GH1162403821-10 and GH1162403821-11. No PO was nominated.
  A restart retained one completed connect; MCP disable and enable, checked
  through CLI status, proved durable opt-out and resumption. No public issue
  or comment was created for this test.
- **cv job 210, `cargo test --lib`: 298 passed, none failed or ignored.** This
  includes manual-route precedence, immediate identity/discovery agreement on
  origin changes, retry classification and source-trust/triage regressions.
- **cv job 213, `cargo check --no-default-features --lib --bin bullseye`:
  passed.** The slim build emits unused-item warnings for feature-gated
  attention helpers; the default-feature gate passed Clippy.

This is local, unreleased verification. The shared daemon remains v0.65.0;
its CV ledger and manual route were not replaced by the test. Tests left no
automatic-link registry in the production data directory. The live journey
uses existing source data; deterministic later revisions and held/failing
provider conditions belong to the controlled regression, not that live run.
