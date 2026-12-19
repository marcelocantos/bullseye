# AGENTS.md

This file provides guidance to Codex (Codex.ai/code) when working with code in this repository.

## Build and Test

```bash
cargo build          # Full product (default features include sqlite)
cargo test           # All tests (requires default features for priorities)
cargo test <name>    # Run a single test by name substring
cargo test --lib     # Unit tests only
cargo clippy         # Lint
cargo fmt --check    # Check formatting
make gate            # fmt + clippy + tests + declared checks; attests the tree for pre-push
make tla             # TLC on formal/BullseyeConvergence (~13–22 min)
                     # JDK: $TLC_JAVA, else macOS java_home -v 11+, else java on PATH
make hooks           # core.hooksPath=scripts/hooks

# Slim clean rebuild without compiling bundled SQLite (~6s saved cold):
cargo build --no-default-features
# MCP tools work; sync-priorities needs --features sqlite (or defaults).
```

Rust edition 2024, toolchain 1.94+.

Long verification and release jobs run as cv jobs in pool `bullseye`
(`cv -d -pool bullseye`, one at a time), so tasks sharing this checkout and the formal-model state directory run serially.

The local gate and release packaging also require `uv` and
`cargo install --locked cargo-bundle-licenses --version 5.0.0`.
After dependency changes, regenerate `THIRDPARTY.txt` with
`uv run --script scripts/bundle-licenses.py`; both paths refuse a stale bundle.

Build-performance notes and tooling thresholds: `docs/build-perf-2026-04-11.md`.
Tokio is feature-trimmed via `vendor/rust-mcp-sdk` + `vendor/rust-mcp-transport`
patches (`[patch.crates-io]` in `Cargo.toml`) — see `vendor/README.md`.

## What This Is

**Bullseye** is an MCP server that manages an **intent ledger**: desired
project states (targets) as testable properties, with dependency tracking,
frontier computation, and claim lifecycle (achieve / defer / reopen).

Targets live in `bullseye.yaml` (YAML source of truth). Discovery walks
up from `cwd` (in-repo), then the external tree keyed by the `origin`
remote (`repo_identity.rs`), then the path-keyed shadow tree.

**Core agent surface** (prefer): `bullseye_open`, `bullseye_query`,
`bullseye_commit`, `bullseye_plan_checks`. Contract: `docs/api-v1-core.md`.
Legacy tool names are shims; portfolio/github/convergence/import/resolve
are extended (L2).

Part of a planned **MCP triad**: targets (plan) + sawmill (code) + mnemo
(history). See `docs/mcp-triad.md`.

## Architecture

```
main.rs / cli.rs       — MCP server entry point; CLI routes and parity
api.rs / apply.rs      — Mutation envelopes, partial desired-state apply
schema.rs / id_alloc.rs — Ledger types, migration and target ID allocation
store.rs / config.rs   — YAML discovery, locking, CAS and configuration
graph/                 — Frontier, validation, Mermaid and rendering
ops.rs / handler.rs    — Domain operations and MCP dispatch
tools.rs               — MCP tool definitions
portfolio.rs / resolve.rs / priorities.rs — Workspace discovery and priorities
convergence.rs         — Convergence checks and report
gatecheck.rs           — Cited gate/attestation validation at achieve time
github.rs / github_issues.rs — GitHub issue integrations
bounded.rs / cache.rs / repo_guard.rs — Bounds, caching and repo guardrails
repo_identity.rs       — Remote-derived repo identity for external ledgers
actor.rs / write_journal.rs — Calling T3 thread; who changed which targets (🎯T231)
t3_posts.rs            — Posting into T3 threads that allow Bullseye (🎯T231)
t3_plugin.rs           — Opt-in T3 panel WebSocket + probe at /plugins/t3 (🎯T114)
t3_panels.rs           — T3 panel rows, surfaces and row actions (🎯T116)
t3_discovery.rs        — Advertises that endpoint to T3 Code's plugin discovery
import.rs / version.rs — Markdown import and version support
```

**Surface parity**: Every capability must be reachable from **both**
surfaces — MCP tools and CLI — sharing one entry point. Core:
`bullseye_open` / `bullseye open`, etc. L2: `bullseye_github_sync` /
`bullseye github sync`, `bullseye_sync_priorities` /
`bullseye sync-priorities`.

**Data flow**: Every MCP tool call receives a `cwd` parameter → `store::discover()` finds `bullseye.yaml` → `store::load()` deserializes → operation applied → `store::save()` writes back.

**Key domain concepts**:
- Every target is structurally uniform — there is no `kind` field and
  no verify/work distinction. The acceptance criteria *are* the
  verification contract; whether the pass signal comes from CI, a
  human review, or a smoke test is free text on the acceptance field.
- `depends_on` edges express hard blocking dependencies. This is the
  single structural edge type. Legacy `gates` edges from older files
  are migrated into `depends_on` at load time
  (see `schema::migrate_gates_to_depends_on`).
- `bullseye_revert` moves an achieved target back to converging when
  a regression or new information shows the achievement was premature.

## Tests

Tests are split between unit tests in modules (`portfolio`, `import`) and integration tests in `tests/core_test.rs` using a fixture at `tests/fixtures/bullseye.yaml`. Tests cover schema parsing, frontier, validation, revert, startup context, portfolio discovery, and YAML roundtrip.

## Transport

`src/settings.rs` resolves process settings once: defaults < YAML file <
environment < CLI. The default file is `$XDG_CONFIG_HOME/bullseye/config.yaml`
(fallback `~/.config/bullseye/config.yaml`); `--config FILE` selects one and
`--no-config` bypasses files. See `docs/configuration.md`. Executable tests
use `--no-config` except for the isolated config journey.

HTTP is the only MCP transport (🎯T81): `bullseye serve [--addr HOST:PORT]`
serves `/mcp`, default `127.0.0.1:18743`, env `BULLSEYE_ADDR`. Agents reach
it through an mcpbridge `url` entry; launchd owns the process (LaunchAgent
`com.marcelocantos.bullseye`).

A bare `bullseye` invocation is a stale stdio registration and exits
non-zero with migration instructions, writing nothing to stdout — usage
text there would be read as protocol noise and hang the client rather
than fail it.

Loopback only, deliberately: the ledger is a local artifact and the
server carries no authentication of its own.

Install the daemon with `launchd/install.sh`, which renders
`launchd/com.marcelocantos.bullseye.plist` into `~/Library/LaunchAgents`,
evicts any other owner of the port, and loads it. Restart it with
`launchctl kickstart -k gui/$(id -u)/com.marcelocantos.bullseye` (or
`svc restart bullseye` where the `svc` helper is installed); check it with
`launchctl print gui/$(id -u)/com.marcelocantos.bullseye`. It logs to
`~/.local/var/log/bullseye.log`. The program runs the **Homebrew** release,
using a fixed signed copy under `~/.local/libexec/pinned/bullseye` where
`daemon-pin` is available (refreshed from Homebrew on startup). Inspect the
selected executable with `launchd/run-bullseye.sh --print-bin`. A tree
build never squats the shared port — every agent on the machine
talks to that one process, and unreleased tool schemas must not reach
them. To run unreleased code, set `BULLSEYE_BIN` and a different
`BULLSEYE_ADDR`.

**A daemon deploy keeps a stable code identity**: same path, same
signing identifier, same team. macOS keys its removable-volume grant to
the program, and a program it has not seen raises a prompt; until
someone answers it, `open()` on `/Volumes/…` blocks for every process
under that responsible app (2026-12-13: a fix run from a new path
stalled `/Volumes/Storage` for half an hour). So an emergency fix on the
shared port keeps the pinned path, with `BULLSEYE_BIN` set to that same
path so the launcher does not refresh it from Homebrew. Install with `scripts/install-pinned.sh`. It signs a sibling temp file
and renames that file onto the live path only after `codesign -v`
accepts it. A failed copy or signature leaves the live binary untouched.
Never `cp` or `codesign` the live file. An in-place rewrite invalidates
the page signatures and macOS kills running and newly started processes
with `SIGKILL (Code Signature Invalid)` (2026-12-19: eight bullseye
crashes while the pinned binary was replaced with `cp` and then signed
in place). Keep the previous binary beside it for rollback. Remove the
override before the next release: `release-publish.sh` refuses while it
is set. After any restart, `scripts/daemon-health.sh` asks the daemon to
read one ledger per external volume with a timeout and reports
"blocked, likely a macOS permission prompt on screen" instead of
hanging; `release-publish.sh` and `launchd/install.sh` run it.

Verify with `lsof -iTCP:18743 -sTCP:LISTEN`. **Do not probe `/mcp` with
bare `curl`** — MCP answers JSON-RPC POSTs, so a plain GET returns
nothing and reads as "server down".

**Process-global caches carry a TTL** (`cache::TTL`, 5 min, overridable
with `BULLSEYE_CACHE_TTL_SECS`). They were written for a process that
lived as long as one agent session; a daemon removed that ceiling. The
workspace scan in `resolve` has no other validation, so the TTL is its
correctness mechanism — without it a repo cloned after startup stays
invisible. The id-history and parse caches are already exact (a git ref
fingerprint and an mtime), so there the TTL only bounds memory.
Deliberately keyed on elapsed time rather than on client lifecycle:
MCP2 is stateless, so there will be no session whose end could carry an
invalidation.

**T3 panel endpoint (🎯T114, 🎯T116, opt-in).** `bullseye serve --t3-plugin` or
`BULLSEYE_T3_PLUGIN=1` mounts a WebSocket at `/plugins/t3` on the same
listener (via `HyperServer::with_route`; no second port, no subprocess).
It speaks T3 Code's panel-plugin protocol v1 (contract:
`packages/contracts/src/panelPlugins.ts` in the t3code repo).
`src/t3_plugin.rs` owns the wire and socket; `src/t3_panels.rs` owns rows,
surfaces and actions. Two scopes: a *thread* subscribe (`threadId` + `cwd`,
no `scope`) gets panel `targets` (filters `frontier` default, `active`,
`all`) built from the graph (`graph::frontier_tolerant`/`rank_frontier`),
not CLI text; an *environment* subscribe (`scope: "environment"`,
`projects: [{projectId,title,cwd}]`) gets panel `due`, "Targets by due
date" (filters `upcoming` default, `deferred`, `all`) over the projects'
ledgers, deduplicated by canonical path, ordered overdue → due ascending →
undated. Environment row ids are `<8-hex sha256 of ledger path>:<target>`,
which is how their actions find the ledger again. Re-subscribing an id
replaces it. Rows carry badges (status, due, deferral, parked, abandoned),
a `details` hovercard, and actions: `work` (agent prompt; thread panel,
active unparked targets), `due` and `defer` (date), `park`/`unpark`,
`abandon` (modal form → `defer` with reason) / `reopen`, and a
`dependencies` surface. `action` and `surface` frames get one `result`
each. Vocabulary maps onto existing state: due = `Target::due`; defer =
`postponed_until` (`op=postpone`, cleared by `op=wake`); park =
`op=postpone` with only the predicate `Parked in T3 Code` (any predicate
shows as parked); abandon = set_aside; reopen = apply
`set_aside → identified`. Every write is a `handler::handle_commit` /
`handle_apply` call built from MCP-shaped JSON, so locks, CAS retries,
validation and repo guards are the MCP ones — never ad-hoc YAML — and a
successful write refreshes that connection's subscriptions at once.
Subscriptions read through `store::discover_anywhere_readonly`, which
finds the same ledger as MCP discovery but never performs the path-keyed →
repo-keyed move (a write, being an MCP-path call, may). Changes made
elsewhere are found by a 1 s poll per connection because the CLI, other
agents and hand edits write ledgers outside this process. Local-only by
construction: startup refuses a non-loopback `--addr`, and any request
with an `Origin` header gets 403 — that refusal also guards the write
path. Bounds: 1 MiB frames, 2000 rows, 16 connections, 128 subscriptions
per connection, 1000 projects per environment frame; oversized panels and
surface lists truncate with a "more" item. Malformed frames close the
socket with 1008, except a request with a usable `requestId`, which gets
an error result. A plain GET of the route (no `Upgrade`) is a context-free
probe returning
`{"protocol":1,"id":"github.com/marcelocantos/bullseye","name":"Bullseye","scopes":["thread","environment"]}`
plus an `x-bullseye-instance` header. Discovery (`src/t3_discovery.rs`): once the
probe shows this process owns the listener, the daemon atomically writes
`$XDG_DATA_HOME/t3code/plugins/github.com+marcelocantos+bullseye.json` (home fallback
`~/.local/share`, relative XDG ignored; file 0600, dir 0700; no instance
suffix, so one slot where the latest publisher wins and the port lives
only in `baseUrl`; T3 would also accept `+<instance>`) and removes
it on SIGINT/SIGTERM and return, only if the file is still the one it
wrote (same device/inode/mtime and contents). The T3 side consents per user; T3 owns that UI and persistence,
Bullseye owns the manifest and probe. Supervised daemon:
`BULLSEYE_T3_PLUGIN=1 launchd/install.sh` renders the variable into the
LaunchAgent plist as an override. Without that variable the daemon
uses `t3_plugin` from its YAML configuration. Tests: `tests/t3_plugin_test.rs` boots the binary with
`BULLSEYE_DATA_DIR`/`HOME` in a tempdir on a free port, mutates
ledgers with the real CLI and through row actions, and checks panels,
surfaces, results, manifest publication, probe, withdrawal and
single-slot takeover; it runs under `make gate` via `cargo test`.

**Thread subscriptions (🎯T231).** The probe also declares the `post` scope.
T3 then holds the plugin socket open, sends `grants` (threads that allow
Bullseye, with their workspaces) and accepts `post` frames;
`src/t3_posts.rs` holds that connection and `src/attention/subscribers.rs`
turns grants into subscribers that hear their workspace ledger's target
changes. Writes record their author (`src/actor.rs`: `T3CODE_THREAD_ID` in
the CLI, the `x-t3-thread-id` header over MCP via the
`ThreadHeaderMiddleware`) in `src/write_journal.rs`, so a thread is not told
about changes only it made. Details: `docs/owner-attention.md`.

`--default-location` is process-wide, so under the daemon it is a
machine-wide default rather than a per-invocation choice.

A single daemon does **not** make bullseye a single writer: the CLI,
other repos' agents, and hand edits still mutate the file concurrently,
so the flock + CAS + `content_hash` machinery stays load-bearing.

## Delivery

Committed to master. Work lands as ordinary commits on `master` — no
pull requests, no merge commits, no CI gate.

`make gate` is the push oracle: fmt, clippy, tests, and declared ledger
checks. On success it writes `.git/gate-attestation` naming the tree it
measured (`scripts/gate-attest.sh`). `scripts/hooks/pre-push` does not
re-run the gate; it runs `cargo fmt --check` and refuses a push unless a
clean attestation names the tree of each pushed tip. So: commit, run
`make gate`, push. `make bullseye` is that plus the
in-repo TLA+ Convergence check (`./formal/check`, ~13–22 min) and the
advisory dirty-tree report. Nothing about "green" is expressible only
on a server. Each step prints its diagnostic on failure rather than a
bare exit code. `make hooks` sets `core.hooksPath=scripts/hooks`.

## Code signing

Every macOS bullseye program is signed with Canticode's Developer ID
(`Developer ID Application: Canticode Pty Ltd (N29CRQ669R)`) under the fixed
identifier `com.marcelocantos.<binary file name>`, through `scripts/sign.sh
<identifier> <path>`. An ad hoc signature changes with every build, so macOS
re-asks each privacy grant (a pending removable-volume prompt stalls
`/Volumes/Storage`); the Developer ID designated requirement (identifier plus
team) survives rebuilds. Dev and release builds use the same identifier.

- `bullseye` is `com.marcelocantos.bullseye`; `make build` signs
  `target/debug/bullseye`, and `scripts/release-package.sh` signs the darwin
  binary before it is tarred and refuses to package one without
  `TeamIdentifier=N29CRQ669R`. The release is built locally, not in CI.
- `~/.local/libexec/bullseye-t3-preview` (LaunchAgent
  `com.marcelocantos.bullseye-t3-preview`) is copied there by hand; no script
  in this repo builds or installs it. Sign it as
  `scripts/sign.sh com.marcelocantos.bullseye-t3-preview <path>` when copying.
- A missing identity or signing failure never fails a build: the binary stays
  ad hoc and the output says `could not sign`. `SIGN_IDENTITY=<name>` overrides
  the identity (use a bogus one to test that path). Say so when it happens.
  `scripts/install-pinned.sh` is the live path and does not follow that rule:
  it publishes only when the signature verifies.

## Release

Local, from the dev Mac. There is no release workflow:

```bash
make release-dist   # dist/bullseye-<ver>-{darwin-arm64,linux-amd64,linux-arm64}.tar.gz
make release-tap    # push the formula to marcelocantos/homebrew-tap (release must exist)
make release        # gate + dist + gh release create + tap + brew upgrade + launchd restart + verify
```

The Linux tarballs cross-compile here through `cargo-zigbuild`, which
supplies the cross linker and glibc headers the bundled SQLite needs.
**Cross builds require rustup's toolchain, not Homebrew's rust** —
Homebrew ships only the host target and sits earlier on `PATH`, so a
plain `cargo` reports "target may not be installed" for a target
`rustup target list` says is installed. `scripts/release-common.sh`
resolves `~/.cargo/bin/cargo` explicitly to avoid this.

Version bumps are MINOR-only and go through the `/release` skill.
