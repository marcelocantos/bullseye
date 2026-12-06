# Bullseye core API contract (🎯T45)

Pre-1.0 freeze of the **intent ledger** surface. Agents should live on
these four tools. Everything else is either a compatibility shim or an
**extended** (L2) integration.

## Product posture

Bullseye is a shared, concurrent-safe **ledger of desired states**.
Agents plan; bullseye records, unblocks, and hardens claims.

- **User intent overrides the frontier.** The graph proposes; chat
  disposes.
- **Commit at boundaries** (discover lasting work, finish it, park it,
  reopen a bad claim) — not on every micro-step.
- **Do not treat bullseye as a planning gate** for one-shot tasks that
  already have a clear user objective.

## Core tools

The extended `bullseye_attention` / `bullseye attention` integration configures
ledger-scoped product-owner reports without mutating ledger intent. Its
`status`, `configure`, `disable` and `disposition` operations share one entry point.
`disposition` upserts correlated PO bookkeeping on a target without a self-wake;
other intent and source evidence remain observable. See
[owner attention](owner-attention.md) for the route and event contract.

| Tool | Role |
|------|------|
| `bullseye_open` | Discover / init / session snapshot |
| `bullseye_query` | All reads (`view=…`) |
| `bullseye_apply` | All ledger mutations — one write verb (🎯T76) |
| `bullseye_commit` | Named verbs (`op=…`); sugar over `apply` |
| `bullseye_plan_checks` | Emit sawmill check plan only (does not run checks) |

### `bullseye_open`

- If `bullseye.yaml` exists (in-repo or external via `discover_anywhere`):
  return context view. **Discovery never uses `default_location`.**
- If missing and `location` is set: init at that location, then context.
- If missing and `location` omitted but server `default_location` is set
  (`--default-location` / `BULLSEYE_DEFAULT_LOCATION`, 🎯T61): init using
  that default (create-path only), then context.
- If missing and neither per-call location nor server default: error
  `not_initialized` with the location prompt.

**Collision policy:** when both in-repo and external files exist,
`discover_anywhere` returns the **in-repo** path (v0.16).

### `bullseye_query` views

| `view` | Meaning |
|--------|---------|
| `context` | Session snapshot (default when only `cwd` is given) |
| `frontier` | Unblocked leaves (+ fanout ordering) |
| `target` | Full record for `id` |
| `list` | Filtered index (`filter`: active / achieved / set_aside / all) |
| `summary` | Groups, frontier, blocked, stale |
| `graph` | Mermaid dependency graph (default: whole **active** graph; optional `scope` / `nodes` / `seeds` / `expand` — 🎯T57) |
| `validate` | Schema / graph errors only |

#### Structured model preferences (🎯T107)

`target` and `frontier` also accept `format: json` (CLI `--format json`). The
former returns `{file,id,target,issues}`; the latter returns
`{file,targets:[{id,fanout,target}],issues,excluded}`. A record's optional
`target.models` block has separate `execute`/`review` preferences, each with
`class: economy|standard|frontier`, optional `effort: low|medium|high|max`, and
optional `pins: {provider: model-id-or-alias}`. These are planner preferences
for dispatchers; Bullseye never selects or executes a model (🎯T107).

The frontier accepts `model_class` (CLI `--model-class`) as the executor's
available capability: it retains targets whose minimum execution class is
at most that class, including unspecified execution preferences. It does not
bypass dependencies, ownership, postponement or validation. Other views
refuse `model_class`; views other than target/frontier refuse JSON format.

Set preferences with `commit op=track models=<YAML/JSON string>` or an apply
fragment's structured `models` block. Updates replace the block; use
`clear: [models]` to remove it. First adoption requires explicit
`adopt_model_preferences: true` on the apply request or commit (CLI
`--adopt-model-preferences`), because containing preferences stamps schema v7.
`commit op=migrate-model-tags` is an explicit ledger-wide representation
migration, including historical rows, under the same lock and adoption guard.
See [the model-preference contract](model-preferences.md) for precedence,
provider aliases and migration guarantees.

#### Reads degrade; only `validate` hard-fails (🎯T64)

Every blocking validation error bullseye produces is attributed to a
single target, so an invalid target is a hole in the graph, not a wall
in front of it. Reads behave accordingly:

| `view` | On a validation error somewhere in the file |
|--------|----------------------------------------------|
| `frontier` | Answers. Invalid targets are dropped from the ready set; the errors and the excluded IDs are reported in a `## Validation errors (degraded read)` banner above the answer. |
| `context`, `summary` | Answer, same banner, frontier computed over the healthy graph. |
| `list` | Answers in full; each offending target is annotated inline with `INVALID: <message>`. |
| `target` | Answers in full; errors on *that* target are appended as an `INVALID:` note, errors elsewhere are irrelevant to it. |
| `validate` | **Hard-fails by design** — reporting these errors *is* its contract, so it reports them and nothing else. Degrading it would leave the ledger with no surface that tells the truth about its own health. |

`bullseye_convergence` and `bullseye_portfolio` degrade like `frontier`.

This is the fix for the 2026-08-10 jevons incident: one stale
`set_aside_reason` on one achieved target made *every* call against that
ledger — frontier included — return only the error, and no supported op
could repair it.

Two further guards close that incident:

- **Transition hygiene.** `schema::STATUS_SCOPED_FIELDS` is the single
  owner of "which fields are legal for status X". Every op that changes
  a status calls `Target::clear_illegal_status_scoped_fields`, so
  leaving a status drops what that status owned — `set_aside_reason`,
  `attestation`, the `achieved` date, `owned_by`, and the postpone
  pair — and a newly-added status-scoped field is covered by both
  validation and transition hygiene from one table row.
- **Load-time self-heal.** A file that *already* carries illegal residue
  is normalised in `store::load`, alongside the legacy
  `gates → depends_on` migration and for the same reason: a ledger only
  a hand edit can repair is a ledger the tools have failed. The repair
  persists on the next save; `bullseye_commit op=rehash` is the explicit
  load-and-save round trip that does nothing else. Dropped values are
  not relocated — they describe a disposition that no longer holds, and
  the previous content stays in the git history of `bullseye.yaml`.

#### `view=graph` parameters (🎯T57)

| Param | Default | Meaning |
|-------|---------|---------|
| `scope` | `active` | Status filter: `active` \| `all` \| `achieved` \| `set_aside` |
| `nodes` | — | Explicit node-ID list (naive subgraph; edges only when both ends selected) |
| `seeds` | — | Seed IDs for intelligent expansion |
| `expand` | — | From seeds: `ancestors` (walk `depends_on`), `descendants` (reverse-blocks), `children` / `parents` (ID hierarchy), `frontier` (1-hop frontier neighbors) |

Default with no filters = pre-T57 behaviour (full active graph, `depends_on` edges).
Disjoint components are allowed (no error solely for disconnected selection).
Response is fenced ` ```mermaid ` source suitable for chat renderers (e.g. jevons 🎯T59).
CLI twin: `bullseye query --view graph [--scope …] [--nodes A,B] [--seeds S] [--expand ancestors,…]`.

### `bullseye_apply` (🎯T76)

The single write verb. Takes a **partial desired-state fragment** and
diffs it against the current file, derives the transitions, enforces the
evidence policy, and writes.

```yaml
base: sha256:…            # optional CAS token; mismatch → code=conflict
targets:
  T55: {value: 8}         # patch: unmentioned fields are left alone
  _new:                   # a key beginning with `_` allocates an ID
    name: …
    acceptance: [ … ]
    child_of: T64
remove: [T99]             # explicit; never inferred from absence
```

Two rules that are load-bearing rather than incidental:

- **A fragment is partial-merge and never authoritative for absence.**
  Listing three targets does not delete the other 113. Removal is the
  explicit `remove:` list, and it refuses to dangle a `depends_on` edge.
- **Unknown fields are errors**, not silent drops. The same rule now
  applies to unrecognised CLI flags, which previously returned
  `ok: true` — a typo was indistinguishable from a successful write.

Patchable fields: `name`, `status`, `value`, `cost`, `actual_cost`,
`acceptance`, `context`, `tags`, `depends_on`, `blocks`, `origin`,
`child_of`, `attestation`, `reason`, `owner`, `postponed_until`,
`postpone_predicate`, `due` (calendar deadline, 🎯T116), plus `clear` (a list of fields to reset — omission
means "leave alone", so `clear` is how a field becomes nothing) and
`if_status` (a precondition: refuse unless the target has that status).

The field list in `apply --help` and in the MCP tool description is
pinned to the schema by tests, so a capability can never again exist
while the documentation denies it — the root cause 🎯T76 was filed for.

**Prose fields** (`name`, `acceptance`, `context`, `attestation`) are
markdown. Downstream renderers interpret HTML. Cite tags as entities
or code spans. Bullseye stores the text as written and does not escape.

#### Transition policy

Evidence obligations are a data table (`apply::POLICY`), not rules
scattered across per-verb handlers. They bind on **every** path:

| Transition | Requires |
|------------|----------|
| `status → achieved` | `attestation` (non-trivial; `done` / `ok` rejected) |
| `status → set_aside` | `reason` |
| `achieved → active` (reopen) | `reason` |
| owner assigned | `reason` (clearing needs none) |

Everything else — `name`, `acceptance`, `context`, `tags`, `value`,
`cost`, `depends_on`, `origin` — patches freely on an active target.

CLI twin: `bullseye apply [-f FILE | - | --id ID --set k=v …]`.

### `bullseye_commit` ops

Named verbs, kept because a verb list teaches the lifecycle in a way a
bare `apply` cannot. All except `split` and `rehash` are **sugar**: they
assemble a fragment and call the one engine, so they cannot drift from
it. `split` is a composite domain operation (`ops::subdivide`) built on
the same primitives; `rehash` is an integrity op on the file, not a
ledger mutation.

| `op` | Meaning | Maps to (shim) |
|------|---------|----------------|
| `track` | Create or patch a target | `bullseye_put` |
| `block` | Inject this target into others' `depends_on` (`id` + `blocks`) | `put` with `blocks` |
| `split` | Subdivide parent into children (CLI: `--children-file F\|-`) | `bullseye_subdivide` |
| `achieve` | Retire as achieved (requires `attestation`) | `bullseye_retire` |
| `defer` | Set aside with reason | `bullseye_set_aside` |
| `reopen` | Revert an achieved target | `bullseye_revert` |
| `assign` | Mark owned-by-another (`id` + `owner` + `reason`) | — |
| `unassign` | Clear ownership exclusion | — |
| `postpone` / `wake` | Set / clear the wake condition | — |
| `rehash` | Re-stamp `content_hash` after an authorised hand edit | — |

On **track create**, the allocated ID is knowable **only** from the
result envelope (`ids:`) — never predict it (TOCTOU).

Create requires `name` + `acceptance`. **`value` / `cost` are optional**
(portfolio annex; omit at repo scope → stored as 0.0 unscored).

**`op=achieve` requires `attestation`** (🎯T58): non-empty free text on how
you believe the target is met (SHA, test name, persona oracle, owner smoke,
residual risk). Same class of check as `defer`'s `reason` — words in a box,
not formal proof. Persisted on the target (`attestation` field +
`Achieved YYYY-MM-DD: …` context line). Missing / whitespace-only / trivial
tokens (`done`, `ok`, …) are rejected with a nudge in the error copy.

**A cited gate must hold** (🎯T94). When the attestation cites a
`GATE <name> [exit=N] <VERDICT> id=<id>` line — the line `bin/gate`
prints — the record behind `id=` is resolved from `~/.jevons/gates` and
checked *before* anything is written. An id that is unknown or missing,
a misquoted verdict (cited `GREEN`, record `RED`), a non-GREEN record, a
dirty-tree run (`tree.clean=false`), or a run that measured a commit
not containing a commit the attestation names as the fix (ancestry via
`git merge-base`, not exact match) refuses the write, names the failing
field, and leaves `bullseye.yaml` byte-identical. An attestation that
states an accepted risk about the gate itself (`accepted-risk: gate ran
dirty, …`) is still written, but persisted with the prefix
`UNVERIFIED — ACCEPTED RISK: ` on the `attestation` field and the
context audit line, so the row is never indistinguishable from a
verified green. An unknown id or a misquoted verdict is never marked:
that is a citation of a run that did not happen as described, not a
risk anyone accepted. Prose that merely uses the word "gate" cites
nothing and is outside this check.

### `bullseye_plan_checks`

Same behaviour as legacy `bullseye_verify`: returns a plan of sawmill
invocations. Bullseye never executes the checks.

## Mutation result envelope

Successful mutations return a text payload beginning with a structured
header, then a human summary:

```text
# result
ok: true
op: track
ids: T12
changed: T12
frontier: T10, T12, T15
file: /path/to/bullseye.yaml

Created 🎯T12 "…"
```

- `ids` — primary allocated / operated IDs (comma-separated).
- `changed` — all targets whose records changed (may include dependents
  rewired by `blocks` / `split`).
- `frontier` — refreshed unblocked leaf IDs after the write.

## Error codes

Errors are text messages that include a stable `code=` token:

| Code | When |
|------|------|
| `not_initialized` | No `bullseye.yaml` for this cwd |
| `conflict` | CAS lost update / external edit during write |
| `immutable_achieved` | Content edit on achieved target without reopen |
| `id_reserved` | Explicit create collides with git-history ID |
| `id_history_scan_failed` | Git history scan for ID allocation failed (timeout, etc.) |
| `validation` | Schema / graph validation failure on write path |
| `unsafe_repo` | Repo is a submodule replica or has detached HEAD |
| `not_found` | Target or path not found |
| `invalid_args` | Bad op/view/parameter combination |

Example:

```text
code=immutable_achieved
message: 🎯T1 is achieved — its content is immutable. …
```

## Extended (L2) tools

Not part of the core agent happy path:

- `bullseye_portfolio`, `bullseye_convergence`
- `bullseye_github_sync`, `bullseye_sync_priorities`
- `bullseye_import`, `bullseye_resolve`

Legacy tools (`list`, `get`, `put`, `retire`, …) remain as **shims**
that call the same handlers.

## Create default location (🎯T61)

Server-level **create-only** default — does not affect discovery:

| Mechanism | Example |
|-----------|---------|
| CLI (MCP start) | `bullseye --default-location external` |
| Environment | `BULLSEYE_DEFAULT_LOCATION=external` |

Resolution for create tools (`init`, `open` create, `import`):

1. Per-call `location` → always wins.
2. Else server `default_location` if set.
3. Else location prompt / `not_initialized`.

## CLI twins

```text
bullseye [--default-location in_repo|external]   # MCP server; create default only
bullseye open [--location in_repo|external] [--cwd DIR]
bullseye query --view VIEW [--cwd DIR] [--id ID] [--filter FILTER]
bullseye commit --op OP …   # see --help
bullseye plan-checks --id ID [--cwd DIR]
```

Plus existing L2 subcommands (`github`, `sync-priorities`). Automatic GitHub
source linking has matching `bullseye_github_link {cwd, op}` and
`bullseye github-link --cwd DIR --op status|enable|disable|retry` controls;
see [configuration, policy and recovery](github-auto-link.md).
