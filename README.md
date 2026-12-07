# Bullseye

An MCP server for managing **targets** — desired project states
expressed as testable properties, with dependency tracking and
frontier computation.

Targets live in `bullseye.yaml` (source of truth). Each repo chooses —
once, at `bullseye_init` time — whether its `bullseye.yaml` lives
**in-repo** (committed alongside the code) or **external** (under `~/.local/share/bullseye/`, keyed by the repo's
`origin` remote, or by the cwd's absolute path when there is none).
Discovery checks both locations and uses whichever already exists. See
[Storage locations](#storage-locations) below.

## Installation

Installation is a **multi-step process** — it is not complete until
the binary is installed, the MCP client is registered, the session
is restarted, and a tool call succeeds. Stopping after `brew
install` leaves a binary on disk that no agent can talk to.

Recommended (Homebrew, macOS / Linux):

```bash
brew install marcelocantos/tap/bullseye
```

Then start the daemon. MCP is served over HTTP only — one supervised
process for every agent on the machine, so startup cost is paid once
rather than per session.

On macOS, use the LaunchAgent below. On Linux, run `bullseye serve` in
the foreground or under your service manager, then use the same HTTP
registration and verification commands.

The examples below use the default port. With a custom `addr` in your
[configuration file](docs/configuration.md), use that address for client
registration and listener verification too (`bullseye serve --print-addr`).

```bash
launchd/install.sh             # renders the LaunchAgent com.marcelocantos.bullseye and loads it
claude mcp add --scope user --transport http bullseye http://127.0.0.1:18743/mcp
# or
grok mcp add --transport http bullseye http://127.0.0.1:18743/mcp
```

Restart the agent session — registration only takes effect on the next
session start — then verify with a `bullseye_open` call.

Register the **URL**, not the binary. Spawning `bullseye` as a command
no longer starts a server: it exits with instructions, because a stale
stdio registration that printed usage on stdout would be read as
protocol noise and hang the client.

Confirm the daemon is up with:

```bash
lsof -iTCP:18743 -sTCP:LISTEN
```

**Do not probe `/mcp` with bare `curl`.** MCP answers JSON-RPC POSTs,
so a plain GET returns nothing, which reads as "server down" and sends
agents into a diagnostic loop.

Or from source:

```bash
cargo install --path .
# or
cargo build --release   # binary at target/release/bullseye
```

Repository: <https://github.com/marcelocantos/bullseye>

### Quick start (for an agent)

If you'd rather have your coding agent set this up, paste the
following prompt into the agent:

```
Install bullseye from https://github.com/marcelocantos/bullseye.
Installation is not complete until every step succeeds:
1. brew install marcelocantos/tap/bullseye
2. Start the HTTP MCP daemon: run launchd/install.sh from a clone of the repo.
   Confirm it is listening: lsof -iTCP:18743 -sTCP:LISTEN
   Do NOT probe /mcp with curl — MCP answers JSON-RPC POSTs, so a GET looks dead.
3. Register it:
   - Claude: claude mcp add --scope user --transport http bullseye http://127.0.0.1:18743/mcp
   - Grok:   grok mcp add --transport http bullseye http://127.0.0.1:18743/mcp
4. Restart this session (the MCP registration only takes effect on the next session start).
5. Verify: bullseye --version, then call bullseye_open with cwd set to my current project.

Then read https://raw.githubusercontent.com/marcelocantos/bullseye/master/docs/agents-guide.md
for the full agent guide.
```

## MCP client configuration

The server speaks MCP over HTTP at `/mcp`. There is no stdio transport.
Register the **url**, never the binary as a `command` — a bare `bullseye`
invocation exits with migration instructions; stdout there would be read
as protocol noise and hang the client.

Add to `.mcp.json` (project scope) or `~/.claude.json` (user scope):

```json
{
  "mcpServers": {
    "bullseye": {
      "type": "http",
      "url": "http://127.0.0.1:18743/mcp"
    }
  }
}
```

Or via the CLI:

```bash
claude mcp add --scope user --transport http bullseye http://127.0.0.1:18743/mcp
grok mcp add --transport http bullseye http://127.0.0.1:18743/mcp
```

## Configuration

Persistent settings default to `~/.config/bullseye/config.yaml` (or
`$XDG_CONFIG_HOME/bullseye/config.yaml`). For example:

```yaml
t3_plugin: true
```

Start with `bullseye serve`. Precedence is **defaults < config file <
environment < command line**. `--config FILE` selects another file;
`--no-config` bypasses files. See [all settings and overrides](docs/configuration.md)
or [the example file](config.example.yaml).

## Model preferences

Targets can declare separate execution and review preferences using a
first-class `models` block: capability class, optional effort and per-provider
pins. Dispatchers read structured JSON; Bullseye records the preferences.
See [model preferences and migration](docs/model-preferences.md), including
the schema-v7 adoption acknowledgement and `--models` CLI flag (v0.61.0+).

## Product-owner attention (opt-in)

GitHub-backed ledgers automatically link their local issuepipe
source and follow every issue and comment for its whole life, even without a
product-owner nomination. Rejection is recorded on the target; there is no
per-ledger opt-out. An external author or comment is tagged `external-report`.
New open reports wait for explicit local triage; source text and author
association grant no action authority. `bullseye github-link` reports status
and retries a connection. See
[automatic GitHub linking](docs/github-auto-link.md).

Nominate a T3 product-owner thread to receive meaningful ledger changes and
clock events, even with no panel or agent polling. Configure a private route
with `bullseye attention --op configure --config-file owner.yaml --cwd DIR`.
Due dates, elapsed postponements and opt-in check-ins remain distinct from
eligibility. See [routing, delivery guarantees and issue comments](docs/owner-attention.md).
The local issuepipe integration can follow revision long-polls with private
local-token authentication, catching up after outages while clock reports
continue independently (v0.65.0+).

## T3 Code sidebar panel (opt-in)

The daemon can also supply a live **Bullseye** section to the thread
sidebar of a [T3 Code](https://github.com/pingdotgg/t3code) build that
supports panel plugins. Set `t3_plugin: true` in the configuration file,
then start or restart the daemon:

```bash
bullseye serve
launchd/install.sh # LaunchAgent daemon: reads the same config file
```

The panel is a WebSocket at `ws://127.0.0.1:18743/plugins/t3` on the same
listener as `/mcp`; there is no second port and no adapter process.
Environment and command-line settings remain available as overrides;
`bullseye serve --no-t3-plugin` disables it for one invocation.

### Discovery

With the endpoint on, the daemon advertises itself to T3 Code. Once it is
listening, it writes a small manifest into T3's per-user plugin directory,
`$XDG_DATA_HOME/t3code/plugins/` (`~/.local/share/t3code/plugins/` when
`XDG_DATA_HOME` is unset or not an absolute path):

```json
{"protocol":1,"id":"github.com/marcelocantos/bullseye","name":"Bullseye","connection":{"kind":"server","baseUrl":"http://127.0.0.1:18743/plugins/t3"}}
```

The id is the project's `host/owner/repo`. The file is named after it,
with `/` written as `+`: `github.com+marcelocantos+bullseye.json`. The
port appears only in `baseUrl`. The file is a single slot, so when several
daemons share a data directory the most recent one to start advertises and
the others are not offered. T3 ignores a file whose name does not match its
`id`. If you configure the panel by hand in T3 instead, a `bullseye` id
still works: filter selections for either id are honoured.

The file is written atomically (temporary file, then rename) with
mode `0600` in a `0700` directory, only after this process is answering
on the port, and removed on `SIGINT`/`SIGTERM` or normal exit, but only
if it is still the file this daemon wrote, so an earlier daemon exiting
never removes a newer daemon's advertisement. A daemon that loses the bind
race advertises nothing and removes nothing. A killed daemon leaves a
stale file, which T3 ignores because nothing answers the probe.

A plain `GET` of that URL (no `Upgrade`, no `Origin`) is a context-free
compatibility probe. It returns
`{"protocol":1,"id":"github.com/marcelocantos/bullseye","name":"Bullseye"}` and involves no
thread, workspace or ledger; the same URL's WebSocket upgrade is the
panel itself. T3 then asks its user before connecting: open a thread's
details in a T3 build with plugin support and choose **Enable**. Nothing
is configured by hand, and Bullseye never starts or configures T3.

The manifest contract is documented for plugin authors in T3 Code's
`docs/operations/panel-plugins.md` (Discovery). A hand-written
`panel-plugins.json` entry
`{"id":"bullseye","connection":{"kind":"server","baseUrl":"http://127.0.0.1:18743/plugins/t3"}}`
in the T3 environment's userdata folder still works and takes precedence.

Each open thread shows the ledger for its workspace: the **frontier** by
default, with **active** and **all** one click away. The ledger is found
by the usual discovery (in-repo, then external by `origin` identity), and
the panel follows changes made by the CLI, other agents or hand edits
within about a second. The endpoint is read-only, loopback-only (the
daemon refuses to start with `--t3-plugin` on a non-loopback `--addr`),
and refuses any request that carries a browser `Origin` header.

## Storage locations

**Create vs discover** (🎯T61): discovery finds existing files only;
create may use a server `default_location` when per-call `location` is omitted.

| Location | Where `bullseye.yaml` lives | Use when |
|----------|-----------------------------|----------|
| `in_repo` | Inside the repo, discovered by walking up from `cwd`. | You own the repo and the team has adopted bullseye. |
| `external` | Under `~/.local/share/bullseye/`: `by-remote/<host>/<owner>/<repo>/` when the checkout has a parseable `origin`, otherwise a shadow tree mirroring the cwd's absolute path. Discovery walks up either tree the same way it walks up the real one. | Repo is read-only to you (corporate repos where bullseye isn't adopted), or targets are personal to you. |

External ledgers are keyed by the `origin` remote first, so every clone
and worktree of a repo shares one ledger wherever it is checked out
(🎯T113). The remote key is lowercased with `.git` stripped, and a
subdirectory of the work tree keeps its own ledger under the same key, so
monorepo subprojects stay separate. A fork's `origin` is the fork, so a
fork has its own ledger. Checkouts with no git repo, no `origin`, or an
unparseable URL fall back to the path-keyed shadow tree. A path-keyed
ledger at or below a repo's root moves to the remote key the first time
it is discovered; one above the root covers several repos and stays put.

**Discovery is automatic after init.** Every target-operating tool calls
`discover_anywhere(cwd)`, which checks the in-repo walk-up first and
then the shadow walk-up. Whichever file already exists wins. If both
exist (edge case — e.g. a moved repo), **in-repo wins**: an explicit
committed file is always authoritative. Discovery never reads
`default_location`.

**Create default (optional).** Hosts that prefer external ledgers for
third-party repos can set `BULLSEYE_DEFAULT_LOCATION=external` or start
the server with `bullseye --default-location external`. Per-call
`location` on init/open/import still overrides. Without a default,
create tools prompt for `in_repo` or `external` as before.

**Commit mode (opt-in, 🎯T100).** Off by default. Set `BULLSEYE_COMMIT=1`
(and optionally `BULLSEYE_INTEGRATION_REF=refs/heads/master`) for one-shot
CLI use, or start the MCP server with the same env or
`bullseye --commit-mode serve`. Process-wide only — not per MCP call.
External shadow-tree ledgers always use file mode even when commit mode
is on. This is **not** the removed 🎯T72 yaml-only auto-commit: commit
mode moves a named git ref via private-index CAS and keeps the
working-tree `bullseye.yaml` clean.

**Ledger durability (🎯T73).** Mutating tools write `bullseye.yaml` and
leave it dirty — bullseye does not create `Update bullseye.yaml`
commits. Standing invariants (`make bullseye`) ignore ledger dirt so a
fresh mutation does not block `/cv`. Other dirt should be a loud
warning (exit 0), not a hard fail — leftover WIP is normal during
`/cv`; clean-tree remains a ship/release gate. `/commit` always
stages a dirty in-repo file; `/push` refuses if it is still dirty.
Yaml-only auto-commits mean a pre-T73 binary.

## Concurrency protocol

`bullseye.yaml` is expected to be edited by bullseye **and** by humans,
scripts, and other tools. Every mutating bullseye tool follows this
protocol so concurrent writers serialise cleanly and lost-update races
don't silently clobber each other:

1. **Out-of-tree lockfile.** Bullseye acquires an exclusive advisory
   lock (POSIX `flock(2) LOCK_EX`; Windows `LockFileEx`) on a 0-byte
   sentinel file under the per-user temp directory's `bullseye/locks/`,
   named by the hex `(dev_t, ino_t)` of the yaml's parent directory.
   Keying on the parent dir's inode pair means the lock follows the
   project across atomic-rename writes (which change the yaml's inode
   but not the parent's), repo directory renames (which keep the
   directory's inode), and symlinked access paths (canonicalised
   before stat). The directory is the Darwin user temp dir (`confstr`,
   not `$TMPDIR`) on macOS and `/tmp` on other Unix, so two processes
   with different `TMPDIR` values still share one flock.
   The project directory itself stays clean — no lockfile artefact
   next to the yaml.
2. **Bounded wait.** Lock acquisition times out after ~5 s with a
   structured error naming the contended lockfile. Another tool
   hanging on the lock does not hang bullseye indefinitely.
3. **Fresh read.** Inside the lock, bullseye re-reads the yaml from
   disk, bypassing its in-memory parse cache. Any prior-version state
   held across tool calls is invalidated.
4. **CAS on raw bytes.** Before writing back, bullseye re-hashes
   the yaml with SHA-256. If the bytes changed between read and write — caught
   when a non-flock-honouring writer (a text editor, a quick-edit
   script) modified the file under our nose — the mutation fails with
   a conflict error and is not applied.
5. **Atomic write.** The new yaml is written to a sibling tempfile in
   the same directory, fsync'd, then renamed into place. Readers see
   either the old or the new file, never a half-written one.
6. **Lock release on drop.** The flock is released when bullseye's
   file handle drops at the end of the operation.

**If your tool wants to edit `bullseye.yaml` safely alongside bullseye:**
the simplest path is to rely on bullseye's raw-byte CAS
detection — do your read-modify-write quickly; if bullseye's flock
window overlaps yours, its CAS check will detect your edit and
report a conflict rather than clobbering it. On conflict, retry. To
participate in bullseye's flock directly, replicate the lock-path
computation: `canonicalize` the yaml's parent directory, take its
`(dev_t, ino_t)`, and `flock` the file
`<stable_user_temp>/bullseye/locks/<dev>-<ino>.lock` (`mkdir -p` the parent
first; the lockfile auto-creates as a 0-byte sentinel).

On macOS the stable root is Darwin's per-user temp directory (`confstr`),
independent of `TMPDIR`; other Unix platforms use `/tmp`.

**First time in a new repo:**

```
# Pick in-repo (team-adopted repo, committing alongside code):
bullseye_init location=in_repo

# Or external (read-only / corporate repo, or personal use):
bullseye_init location=external
```

After that, every other bullseye tool just works.

## Tools

Bullseye is an **intent ledger** (desired states + dependencies + claim
lifecycle), not a task assigner. Prefer the **core** surface; legacy
names remain as shims. Full contract: [docs/api-v1-core.md](docs/api-v1-core.md).

### Core (day-to-day)

| Tool | Description |
|------|-------------|
| `bullseye_open` | Discover / init / session snapshot |
| `bullseye_query` | Reads — `view`: context (default), frontier, target, list, summary, graph, validate |
| `bullseye_commit` | Writes — `op`: track, block, split, achieve, defer, reopen, assign, unassign, postpone, wake, rehash. Mutation results include `ids`, `changed`, refreshed `frontier`. |
| `bullseye_plan_checks` | Plan-only mapping of a target's `checks` to sawmill invocations (does not run them) |

CLI twins: `bullseye open|query|commit|plan-checks`.

### Compatibility shims

`list`, `get`, `put`, `retire`, `set_aside`, `revert`, `subdivide`,
`frontier`, `validate`, `graph`, `init`, `startup_context`, `summary`,
`verify` — same handlers as the core tools above.

### Extended (L2)

| Tool | Description |
|------|-------------|
| `bullseye_portfolio` | Cross-repo portfolio summary (WSJF / enablers) |
| `bullseye_convergence` | Invariants hook + unreleased fixes + frontier recommendation |
| `bullseye_github_sync` | GitHub issues ⇄ targets via `gh` |
| `bullseye_sync_priorities` | Portfolio frontier → SQLite priorities table |
| `bullseye_import` | Import targets from markdown |
| `bullseye_resolve` | Resolve partial repo reference to absolute path |

See [agents-guide.md](docs/agents-guide.md) for parameters, schema,
workflows, and the [default agent snippet](docs/agents-guide.md#agent-integration).

## CLI subcommands

Core verbs (MCP twins):

| Subcommand | Purpose |
|------------|---------|
| `bullseye open` | Discover / init / context snapshot |
| `bullseye query` | Reads (`--view context|frontier|…`) |
| `bullseye commit` | Writes (`--op track|achieve|…`) |
| `bullseye plan-checks` | Emit sawmill check plan for a target |

Extended (cron / fleet):

| Subcommand | Purpose |
|------------|---------|
| `bullseye sync-priorities` | Scan the workspace, compute the portfolio frontier, and upsert each frontier target into a SQLite `targets_priorities` table. Designed for periodic invocation from cron or a daemon hook. See [mcp-triad.md §7](docs/mcp-triad.md) for the Protocol-app sync chain. |
| `bullseye github sync` | Mirror GitHub issues into bullseye targets and reflect target lifecycle back to issues, using the `gh` CLI (so authentication is your existing `gh` session — no token stored). Mirrored issues become `GH<n>` targets, keyed by the issue number; closing/reopening a mirrored target closes/reopens its issue. |

**GitHub issue adapter mutex:** `github sync` (`gh`, two-way, `GH<n>`) and
`issues-poll` / the issuepipe background consumer (`GH{repo_id}-{n}`) must
not write the same ledger. A ledger containing targets from either adapter
rejects the other adapter's sync, even for a different repo or issue; it does
not infer identity from URLs. Disable one consumer, use separate ledgers, or
explicitly migrate existing mirrored targets and lifecycle state before
switching adapters. The check applies to CLI and MCP `github sync` alike.
| `bullseye convergence` | Invariants hook + unreleased fixes + frontier recommendation (`--cwd`, `--skip-invariants`, `--momentum`). |
| `bullseye portfolio` | Cross-repo portfolio summary. |
| `bullseye import` | Import targets from markdown. |
| `bullseye resolve` | Resolve a partial repo reference to an absolute path. |

Example crontab entry (every 30 minutes):

```
*/30 * * * * /usr/local/bin/bullseye sync-priorities
```

Run `bullseye sync-priorities --help` for flags (`--db`, `--root`,
`--horizon`, `--max-depth`), or `bullseye github --help` for the issue
mirror (`--repo`, `--label`, `--assignee`, `--pull-only`, `--push-only`,
`--dry-run`).

Both subcommands are also exposed as MCP tools — `bullseye_sync_priorities`
and `bullseye_github_sync` — so an agent driving the MCP server can trigger
them directly. Every capability is reachable from both surfaces.

## Key concepts

- **Frontier**: The set of unblocked leaf targets that can be worked
  on right now, in parallel. The frontier is the *parallelisable set*
  — agents are expected to fan out across it rather than pick a single
  item at a time.
- **Frontier ordering**: Within a repo, frontier targets are ordered
  by descending unblocking fanout (count of active targets that depend
  on this one), tiebroken by ascending target ID. Per-target
  `value`/`cost` are not consumed by repo-level ordering — those are
  portfolio-scope inputs only.
- **Phase boundary**: Bullseye uses different prioritisation engines
  at repo and portfolio scopes. Inside a repo (sub-week horizon,
  human as decision-maker), ordering is driven by unblocking fanout.
  Across repos (weekly-plus horizon, human as bottleneck allocator),
  WSJF with momentum and cross-repo enabler propagation earns its
  keep. See `docs/mcp-triad.md` §9.
- **Verification**: The acceptance criteria on every target *are* the
  verification contract. Whether the pass signal comes from CI, a
  human review, a smoke test, or a design walkthrough is free text on
  the acceptance field — not a property of the node type. Every target
  is structurally identical; there is no separate "verify-kind".

## Development

```bash
cargo build          # Build
cargo test           # Run unit + integration tests
cargo clippy         # Lint
cargo fmt --check    # Check formatting
```

See [AGENTS.md](AGENTS.md) for architecture details.

## License

Apache 2.0 — see [LICENSE](LICENSE).
Release archives also include [third-party license texts](THIRDPARTY.txt);
[NOTICE](NOTICE) describes the bundled components and regeneration check.
