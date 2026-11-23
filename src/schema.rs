// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

pub use crate::models::ModelPreferences;

/// Current schema version written by this build of bullseye.
///
/// Bumped whenever a breaking schema change lands (new required field,
/// edge-type rework, semantic change to an existing field). Callers
/// that need format stability should read this constant instead of
/// hard-coding the number.
///
/// Versions in the wild:
/// - `None` on disk → legacy pre-v0.9.0 file; treated as v1 on load.
/// - `Some(1)` → v0.9.0+ format: single `depends_on` edge type,
///   `verifies`/`rework` edges, optional `momentum` parameter on
///   `bullseye_summary`.
/// - `Some(2)` → v0.19.0+ format: the work-target `observable: true`
///   flag is renamed to `showcase: true` (with semantic strengthening
///   — retirement of a showcase target now requires a `demonstration`
///   string recorded via `bullseye_retire`). The legacy field name
///   continues to deserialise via `#[serde(alias = "observable")]`,
///   so older files load cleanly and are rewritten under the new name
///   on next save. The gates-field and parent-field migrations from
///   v0.4.0 and v0.8.0 continue to run transparently on load.
/// - `Some(3)` → 🎯T18: introduces the `set_aside` status (parked /
///   deferred / wont_fix) with a required `set_aside_reason` field.
///   Set-aside targets are terminal for graph traversal (they unblock
///   dependents) but distinct from achieved in summary output. Older
///   binaries reading a v3 file fail at load with a "schema_version
///   too new" error rather than silently dropping the new variant.
/// - `Some(4)` → 🎯T23: the `showcase` construct is removed entirely.
///   The boolean field on `Target` (and its legacy `observable` alias)
///   is gone, the `demonstration` field is gone, and `bullseye_put` /
///   `bullseye_retire` no longer accept the corresponding parameters.
///   Only verify-kind targets are checkpoints now. Pre-v4 YAML files
///   continue to load — `showcase` and `demonstration` keys are
///   ignored on parse via serde's default behaviour and are stripped
///   on the next save. Older binaries reading a v4 file fail at load
///   with a "schema_version too new" error.
/// - `Some(5)` → 🎯T25: the `kind` enum is removed entirely, along
///   with the `verifies` / `rework` / `retry_budget` / `retries`
///   fields and the whole checkpoint / tunnel apparatus that grew up
///   around `kind: verify`. Targets are now uniform: every node has
///   acceptance criteria, every node retires when those are met,
///   regardless of whether the pass signal comes from CI, a human ack,
///   or a smoke test (the signal source is free text on the
///   acceptance, not a node-type discriminator). Failed retirements
///   route through the new `bullseye_revert` operation. Pre-v5 YAML
///   files load unchanged — `kind`, `verifies`, `rework`,
///   `retry_budget`, and `retries` keys are silently dropped by serde
///   on parse and stripped on the next save (one-shot migration,
///   same shape as the v3→v4 showcase removal). Older binaries
///   reading a v5 file fail at load with a "schema_version too new"
///   error.
/// - **v6** (🎯T86) adds the `command` check kind. A ledger is stamped
///   v6 only when it actually contains one — see
///   [`required_schema_version`]. That keeps every ledger that has not
///   adopted the kind readable by older binaries, while a ledger that
///   HAS adopted it fails on an old binary with the actionable
///   "schema_version too new, upgrade bullseye" error instead of an
///   opaque `data did not match any variant of untagged enum Check`.
/// - **v7** (🎯T107) adds optional `models` preferences. Stamped only
///   when a block is present, so old writers cannot silently erase it.
pub const CURRENT_SCHEMA_VERSION: u32 = 7;

/// Optional executor/reviewer model preferences (🎯T107).
pub const MODEL_PREFERENCES_SCHEMA_VERSION: u32 = 7;

/// Schema version at which the `command` check kind was introduced.
pub const COMMAND_CHECK_SCHEMA_VERSION: u32 = 6;

/// The lowest schema version that can faithfully represent `file`
/// (🎯T86).
///
/// Stamping is content-derived rather than "always the newest" for one
/// reason: an unconditional bump would make every ledger this binary
/// touches unreadable to every binary in the field, whether or not it
/// used anything new. A ledger pays the compatibility cost only when it
/// actually adopts the feature that requires it.
pub fn required_schema_version(file: &TargetsFile) -> u32 {
    if file.targets.values().any(|t| t.models.is_some()) {
        return MODEL_PREFERENCES_SCHEMA_VERSION;
    }
    let uses_command_check = file
        .targets
        .values()
        .any(|t| t.checks.iter().any(|c| matches!(c, Check::Command { .. })));
    if uses_command_check {
        COMMAND_CHECK_SCHEMA_VERSION
    } else {
        // Everything else this build writes is v5-compatible. An unknown
        // kind carried through from a newer writer is deliberately NOT
        // counted: this build cannot know what version it needs, and
        // guessing high would strand the ledger further than necessary.
        5
    }
}

/// Top-level targets file structure.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TargetsFile {
    /// Schema version. Written by bullseye on every save so that an
    /// older binary loading a file produced by a newer binary can
    /// detect the mismatch and refuse to proceed rather than
    /// silently misinterpreting new fields. Absent on legacy files
    /// from before v0.9.0; those are treated as v1 at load time and
    /// upgraded in place on the next save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,

    /// Git SHA at which targets were last evaluated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_evaluated: Option<String>,

    /// Optional globs of paths that constitute the **shipped surface**
    /// for this repo (🎯T42). When set, `bullseye_convergence` only
    /// treats fix commits as release-blocking when their diff since the
    /// last tag intersects one of these prefixes/globs. Absent → all
    /// fix commits count (legacy behaviour).
    ///
    /// Matching is path-prefix oriented: each entry is compared as a
    /// string prefix of paths from `git show --name-only` (trailing `/`
    /// optional). Examples: `src/`, `dist/`, `include/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_surface: Vec<String>,

    /// All targets keyed by ID (e.g., "T1", "T1.1").
    #[serde(default, deserialize_with = "unique_targets")]
    pub targets: BTreeMap<String, Target>,

    /// Per-target YAML/schema deserialize failures from the last load (🎯T99).
    /// In-memory only; not written to disk.
    #[serde(skip, default)]
    pub load_parse_failures: BTreeMap<String, String>,
}

// BTreeMap's default deserializer overwrites duplicate keys. A merge that
// keeps both target blocks must fail instead of discarding an accepted row.
fn unique_targets<'de, D>(deserializer: D) -> Result<BTreeMap<String, Target>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct TargetsVisitor;
    impl<'de> serde::de::Visitor<'de> for TargetsVisitor {
        type Value = BTreeMap<String, Target>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a mapping of unique target IDs")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut targets = BTreeMap::new();
            while let Some(id) = map.next_key::<String>()? {
                if targets.contains_key(&id) {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate target key {id}"
                    )));
                }
                targets.insert(id, map.next_value::<Target>()?);
            }
            Ok(targets)
        }
    }
    deserializer.deserialize_map(TargetsVisitor)
}

/// Ownership exclusion — this target is driven by someone else (🎯T43).
///
/// Distinct from [`Status::SetAside`]: status stays active
/// (identified/converging), dependents remain blocked, and the target
/// is excluded only from *this* owner's frontier / next-action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedBy {
    /// Who is driving the work (free text handle / name).
    pub owner: String,
    /// Why this owner exclusion applies (required non-empty when set).
    pub reason: String,
}

/// Convergence strategy for a target — how the executor daemon should
/// drive this target toward its desired state without human intervention.
///
/// The schema is intentionally minimal: `command` and `trigger` are
/// the only required fields. The executor daemon (crosshair/bullseye-agent,
/// a separate repo) interprets all fields; bullseye itself only parses,
/// validates, and persists them. See 🎯T15.2.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Strategy {
    /// Shell command (or path to script) the executor runs to attempt
    /// convergence. Must be non-empty.
    pub command: String,

    /// When to run — free-form trigger expression the executor parses.
    /// Examples: `"cron:0 * * * *"`, `"fswatch:/path/to/watch"`,
    /// `"on_wake"`, `"manual"`. Must be non-empty.
    pub trigger: String,

    /// Hard ceiling per attempt, expressed as a human duration
    /// (`"30m"`, `"2h"`). The executor kills the command when this
    /// elapses. Optional; omit to let the executor use its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,

    /// Retry and backoff policy. Optional; omit to use executor defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryPolicy>,
}

/// Retry and backoff policy for a [`Strategy`].
///
/// Both fields are optional and interpreted by the executor daemon.
/// Bullseye stores them verbatim without semantic validation beyond
/// structural presence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetryPolicy {
    /// Maximum number of consecutive attempts before the executor
    /// circuit-breaks. Optional; executor uses its own default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u32>,

    /// Backoff algorithm and parameters — free-form string the executor
    /// parses. Examples: `"exponential"`, `"linear:30m"`.
    /// Optional; executor uses its own default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff: Option<String>,
}

/// A single target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    /// Short assertion describing the desired state.
    pub name: String,

    /// Current status.
    pub status: Status,

    /// Portfolio-scope value on Fibonacci scale (1, 2, 3, 5, 8, 13, 20).
    ///
    /// **Optional.** Omit / store `0.0` for unscored repo-scope work.
    /// Consumed only by cross-repo portfolio WSJF ranking — *not* by
    /// repo-level frontier ordering (which uses `depends_on` fanout).
    pub value: f64,

    /// Portfolio-scope cost on Fibonacci scale.
    ///
    /// **Optional.** Same scoping rule as [`Target::value`]: omit or
    /// `0.0` when unscored; portfolio ranking skips zero-cost terms.
    pub cost: f64,

    /// Actual cost recorded on retirement, for calibration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_cost: Option<f64>,

    /// Rationale recorded when the target's status is set to
    /// [`Status::SetAside`] — the free-text "why we decided not to
    /// pursue this" note. Required (non-empty) whenever
    /// `status == set_aside`; omitted for all other statuses.
    /// Validation flags missing or empty reasons.
    ///
    /// Free text by design: the prose carries the parked / deferred
    /// / wont_fix nuance without requiring the schema to commit to a
    /// fixed taxonomy. See 🎯T18.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_aside_reason: Option<String>,

    /// Short free-text note recorded when the target is achieved
    /// (🎯T58) — how the agent/owner believes the target is met
    /// (SHA, test name, persona oracle, owner smoke, residual risk).
    /// Required (non-empty) by `op=achieve` / `bullseye_retire`; not a
    /// formal proof. Optional on legacy achieved targets written
    /// before this field existed. Named `attestation` (not evidence /
    /// proof / verify) so agents are not steered into formal-proof
    /// theatre. Same class as [`Target::set_aside_reason`]: words in a
    /// box, persisted, visible later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,

    /// How to verify the desired state is achieved.
    pub acceptance: Vec<String>,

    /// Optional executable acceptance checks.
    ///
    /// Each entry names a sawmill verification primitive. Bullseye
    /// never calls sawmill directly (MCP servers can't call each
    /// other), so these are consumed by `bullseye_verify`, which
    /// returns a structured plan for the agent (or `/cv` skill) to
    /// execute against sawmill and feed results back into a report.
    ///
    /// See `docs/mcp-triad.md` §1 for the phasing: today's sawmill
    /// supports `convention` and `query`; `invariant` is reserved
    /// for phase 2 once sawmill T19 lands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Check>,

    /// Why this target matters, how it was discovered.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,

    /// Transient field: legacy `gates` edges read from old targets files.
    /// Always empty after [`migrate_gates_to_depends_on`] runs; never serialized.
    /// Retained only so old YAMLs deserialize without error.
    #[serde(default, skip_serializing)]
    pub gates: Vec<LegacyGateEdge>,

    /// Targets that must be achieved before work on this one begins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,

    /// Cross-repo dependencies: capabilities or targets in other repos
    /// that this target depends on. Advisory only — does NOT block
    /// frontier computation (the dependency lives outside this repo's
    /// target graph, so bullseye can't authoritatively know when it's
    /// satisfied). Surfaced in `bullseye_portfolio` so the human sees
    /// the coupling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cross_depends: Vec<CrossEdge>,

    /// Cross-repo enablers: targets or capabilities in other repos
    /// that this target unblocks. Used for value propagation — targets
    /// with non-empty `cross_enables` get a priority boost in the
    /// portfolio view since completing them unblocks work elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cross_enables: Vec<CrossEdge>,

    /// Freeform tags (e.g., "visual").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,

    /// Convergence strategy — how the executor daemon should drive this
    /// target toward its desired state. Parsed and persisted by bullseye;
    /// executed by the separate executor daemon (see 🎯T15.2). Absent
    /// on most targets; executor-driven targets set this to declare their
    /// automation contract alongside their acceptance criteria.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,

    /// Planner preferences for dispatchers; Bullseye never chooses or runs a model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<ModelPreferences>,

    /// How this target was created.
    #[serde(default = "default_origin")]
    pub origin: String,

    /// Date the target was discovered.
    pub discovered: NaiveDate,

    /// Date the target was achieved (filled on retirement).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub achieved: Option<NaiveDate>,

    /// When set, this target is owned by another agent/human and is
    /// excluded from the local frontier without unblocking dependents
    /// (🎯T43). Cleared with `bullseye_commit op=unassign`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<OwnedBy>,

    /// When set, this active target is excluded from the frontier until
    /// this calendar date (inclusive wake: on/after this date the date
    /// gate lifts). 🎯T50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postponed_until: Option<NaiveDate>,

    /// Opaque agent-evaluated wake condition. Bullseye stores and
    /// surfaces it but never interprets it. 🎯T50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postpone_predicate: Option<String>,

    /// Calendar date the target is due (🎯T116). A deadline, not a
    /// gate: it never affects the frontier, only how views flag and
    /// order work. Legal on any status — on a terminal target it is
    /// history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<NaiveDate>,
}

/// A cross-repo edge — a link from a target in this repo to a target
/// or capability in another repo. Used for both `cross_depends` (this
/// target needs something from another repo) and `cross_enables`
/// (completing this target unblocks work in another repo).
///
/// Either `target` (a specific target ID like `"T1.4"`) or `capability`
/// (a free-form description of an API or feature) must be set — both
/// are optional in the struct so callers can pick the shape that fits
/// the reality of the reference, but [`crate::graph::validate`]
/// rejects edges where neither is set. Setting both is allowed for
/// edges that point at a specific target that also provides a named
/// capability.
///
/// Cross-repo refs are intentionally not validated against a scanned
/// portfolio: the reference may point at a repo the user hasn't asked
/// bullseye to scan, or at a target that doesn't yet exist. Dangling
/// refs stay valid; they just don't light up any cross-checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossEdge {
    /// Repository identifier (e.g. `"marcelocantos/jevon"`). Required;
    /// `bullseye_portfolio` uses this to group edges and to match
    /// against discovered repos.
    pub repo: String,

    /// Specific target ID in the referenced repo (e.g. `"T1.4"`).
    /// Optional — leave unset when the reference is to a named
    /// capability rather than a concrete target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,

    /// Free-form capability name (e.g. `"Manager API"`). Optional —
    /// leave unset when the reference is to a specific target ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,

    /// Human-readable note explaining the edge. Optional, free-form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl CrossEdge {
    /// Human-readable reference: `target` if present, else `capability`,
    /// else `"?"`. Used for rendering and error messages.
    pub fn reference(&self) -> String {
        match (&self.target, &self.capability) {
            (Some(t), Some(c)) => format!("🎯{t} ({c})"),
            (Some(t), None) => format!("🎯{t}"),
            (None, Some(c)) => c.clone(),
            (None, None) => "?".to_string(),
        }
    }
}

/// Legacy gate edge from older targets files. The edge is upstream→downstream
/// (A gates B means A enables B), which is the inverse of `depends_on`.
/// Criticality was a soft-blocking weight that no downstream logic ever
/// consumed; it is discarded on migration.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LegacyGateEdge {
    pub target: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub criticality: Option<f64>,
}

/// Fold legacy `gates` edges into `depends_on` on the field-owning target.
///
/// Although the docstring on the old field said "targets this one enables",
/// real-world data across every repo that used it treated `Gates: 🎯X` as
/// **"I am gated by X"** — the natural English reading. Verified against
/// concrete examples (e.g. pairdroid T4 "installable via Homebrew" had
/// `Gates: T1, T3`, which can only mean T4 depends on T1 and T3, since
/// homebrew installation can't possibly be a prerequisite of the app code
/// it packages). Under that reading, `t.gates = [X]` is equivalent to
/// `t.depends_on += [X]`, with the criticality weight discarded.
///
/// Called from [`crate::store::load`] and from markdown import, so every
/// in-memory `TargetsFile` the rest of the codebase sees has `gates` empty.
pub fn migrate_gates_to_depends_on(file: &mut TargetsFile) {
    for target in file.targets.values_mut() {
        let gates = std::mem::take(&mut target.gates);
        for gate in gates {
            if !target.depends_on.contains(&gate.target) {
                target.depends_on.push(gate.target);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Identified,
    Converging,
    Achieved,
    /// Terminal disposition for a target the user has decided not to
    /// pursue (parked indefinitely, deferred, or actively rejected).
    /// Distinct from `Achieved`: the target was not delivered, but it
    /// is no longer a candidate for work and unblocks its dependents
    /// just like an achieved target. The motivation lives in
    /// [`Target::set_aside_reason`], which is required (non-empty)
    /// whenever this status is set. See 🎯T18.
    SetAside,
}

impl Status {
    /// Has this target reached a terminal disposition (achieved or
    /// set aside)? Terminal targets unblock their dependents and are
    /// excluded from the active set / frontier. Distinct from
    /// "achieved" — a set-aside target is terminal but not achieved.
    pub fn is_terminal(self) -> bool {
        matches!(self, Status::Achieved | Status::SetAside)
    }
}

fn default_origin() -> String {
    "manual".to_string()
}

/// One field whose presence is legal only under particular statuses
/// (🎯T64).
///
/// This table is the **single owner** of the "which fields are legal
/// for status X" question. Both halves of the invariant read from it:
/// [`Target::illegal_status_scoped_fields`] (what validation rejects)
/// and [`Target::clear_illegal_status_scoped_fields`] (what a status
/// transition must drop). Adding a new status-scoped field means adding
/// one row here — validation and transition hygiene then cover it
/// automatically, so a future field cannot be forgotten on one side.
///
/// Motivating incident (2026-08-10, jevons ledger): `set_aside_reason`
/// survived a set_aside → reopen → achieve walk because `revert` cleared
/// `attestation` and `achieved` by hand and nobody remembered the third
/// field. Validation then rejected the target permanently.
pub struct StatusScopedField {
    /// Field name as it appears in YAML and in validation messages.
    pub name: &'static str,
    /// Human phrase naming where the field is legal, e.g. `"status
    /// achieved"`. Rendered as "{name} is only valid on {legal_where}".
    pub legal_where: &'static str,
    legal_on: fn(Status) -> bool,
    present: fn(&Target) -> bool,
    clear: fn(&mut Target),
}

impl StatusScopedField {
    /// Whether this field may be set on a target with `status`.
    pub fn is_legal_on(&self, status: Status) -> bool {
        (self.legal_on)(status)
    }

    /// Whether `target` currently carries a value for this field.
    pub fn is_present(&self, target: &Target) -> bool {
        (self.present)(target)
    }

    /// Drop this field's value from `target`.
    pub fn clear(&self, target: &mut Target) {
        (self.clear)(target)
    }
}

/// Every status-scoped field pair the schema enforces (🎯T64).
///
/// Order matters only for the order validation errors are reported in.
pub const STATUS_SCOPED_FIELDS: &[StatusScopedField] = &[
    StatusScopedField {
        name: "set_aside_reason",
        legal_where: "status set_aside",
        legal_on: |s| s == Status::SetAside,
        present: |t| t.set_aside_reason.is_some(),
        clear: |t| t.set_aside_reason = None,
    },
    StatusScopedField {
        name: "attestation",
        legal_where: "status achieved",
        legal_on: |s| s == Status::Achieved,
        present: |t| t.attestation.is_some(),
        clear: |t| t.attestation = None,
    },
    StatusScopedField {
        name: "achieved",
        legal_where: "status achieved",
        legal_on: |s| s == Status::Achieved,
        present: |t| t.achieved.is_some(),
        clear: |t| t.achieved = None,
    },
    StatusScopedField {
        name: "owned_by",
        legal_where: "active targets",
        legal_on: |s| !s.is_terminal(),
        present: |t| t.owned_by.is_some(),
        clear: |t| t.owned_by = None,
    },
    StatusScopedField {
        name: "postponed_until",
        legal_where: "active targets",
        legal_on: |s| !s.is_terminal(),
        present: |t| t.postponed_until.is_some(),
        clear: |t| t.postponed_until = None,
    },
    StatusScopedField {
        name: "postpone_predicate",
        legal_where: "active targets",
        legal_on: |s| !s.is_terminal(),
        present: |t| t.postpone_predicate.is_some(),
        clear: |t| t.postpone_predicate = None,
    },
];

impl Target {
    /// Whether this target is active — neither achieved nor set
    /// aside. Active targets are the ones the frontier can surface
    /// and that count toward "still in flight" reporting.
    pub fn is_active(&self) -> bool {
        !self.status.is_terminal()
    }

    /// Fields this target carries that its current status forbids
    /// (🎯T64). Empty for a well-formed target.
    pub fn illegal_status_scoped_fields(&self) -> Vec<&'static StatusScopedField> {
        STATUS_SCOPED_FIELDS
            .iter()
            .filter(|f| f.is_present(self) && !f.is_legal_on(self.status))
            .collect()
    }

    /// Drop every field the current status forbids, returning the
    /// names cleared (🎯T64).
    ///
    /// Call this **after** setting `status`, from every op that moves a
    /// target between statuses. It is the one place transition hygiene
    /// lives: an op that sets a status and calls this cannot leave
    /// residue behind, whatever fields the schema grows later.
    ///
    /// The dropped values are not relocated. A `set_aside_reason` on an
    /// achieved target, or an `attestation` on a reverted one, describes
    /// a disposition that no longer holds; the audit trail lives in the
    /// target's `context` (which `achieve` / `revert` / `defer` append
    /// to) and in the git history of `bullseye.yaml`.
    pub fn clear_illegal_status_scoped_fields(&mut self) -> Vec<&'static str> {
        let mut cleared = Vec::new();
        for field in STATUS_SCOPED_FIELDS {
            if field.is_present(self) && !field.is_legal_on(self.status) {
                field.clear(self);
                cleared.push(field.name);
            }
        }
        cleared
    }
}

/// Self-heal status-scoped residue already on disk (🎯T64).
///
/// Called from [`crate::store::load`] so reads validate and frontier
/// compute over a healthy in-memory view. Mutations do **not** call this
/// ledger-wide (🎯T82): a single-target patch must not rewrite unrelated
/// records. Persisting the repair is explicit via
/// `bullseye_commit op=rehash`, which heals then saves.
///
/// Returns one note per cleared field, for callers that want to report
/// the repair.
pub fn heal_status_scoped_residue(file: &mut TargetsFile) -> Vec<String> {
    let mut notes = Vec::new();
    for (id, target) in file.targets.iter_mut() {
        let status = target.status;
        for name in target.clear_illegal_status_scoped_fields() {
            notes.push(format!(
                "{id}: cleared {name} — not legal on status {status:?} (🎯T64 self-heal)"
            ));
        }
    }
    notes
}

/// A single executable check attached to a target.
///
/// Serialized form matches `docs/mcp-triad.md` §1 exactly: each list
/// entry is a single-key map where the key names the variant.
///
/// ```yaml
/// checks:
///   - convention: no-platform-ifdefs
///   - query:
///       kind: preprocessor_directive
///       pattern: "ifdef|ifndef|if defined"
///       exclude_path: src/platform/
///       expect: 0
///   - invariant: platform-isolation
/// ```
///
/// This is the external-tagging shape serde produces for an enum by
/// default; `rename_all = "lowercase"` gives us the doc-accurate
/// discriminator names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Check {
    /// Reference a named sawmill convention via `check_conventions`.
    Convention {
        /// Name of the sawmill convention to run.
        convention: String,
    },
    /// Run a structural sawmill `query` and assert a result count.
    Query {
        /// Query parameters the sawmill `query` tool accepts.
        query: QueryCheck,
    },
    /// Reference a named sawmill structural invariant (phase 2,
    /// sawmill 🎯T19).
    Invariant {
        /// Name of the sawmill invariant to run.
        invariant: String,
    },
    /// Run a command and assert its exit status (🎯T83).
    ///
    /// The other three kinds are sawmill structural queries, which
    /// adjudicate *shape*: no `#ifdef` outside `platform/`, no
    /// deprecated API left. That is a real slice but a narrow one. The
    /// 2026-09-06 fleet survey found V-coverage at 0 of 995 active
    /// targets, and named the cause: 218 acceptance clauses assert
    /// something like "`go test ./...` passes", and the schema had no
    /// way to say it. This kind closes that gap.
    Command {
        /// The command to run and the exit status it must produce.
        command: CommandCheck,
    },
    /// A check this build does not understand — a kind added by a newer
    /// bullseye (🎯T85).
    ///
    /// This variant must stay LAST: serde tries untagged variants in
    /// order, so an earlier catch-all would swallow the real kinds.
    ///
    /// **Why it exists.** Without it, one unknown check kind anywhere in
    /// a ledger fails the parse of the *entire file*, so every unrelated
    /// target becomes unreadable. That happened for real: a 0.52.0
    /// binary reading a ledger with a `command:` check reported
    /// `data did not match any variant of untagged enum Check` and
    /// loaded nothing. A tool whose new field bricks older readers is a
    /// trap for exactly the fleet that has to migrate.
    ///
    /// The cost is that a *typo* in a known kind (`quer:` for `query:`)
    /// now parses as Unknown instead of erroring. That trade is only
    /// safe because an Unknown check can never pass: it plans as
    /// [`CheckKind::Unknown`] with outcome
    /// [`CheckOutcome::Unsupported`], and verification refuses to call
    /// the target checked. Silence would be the dangerous option; a
    /// loud "cannot honour this" is not.
    Unknown(serde_yaml_ng::Value),
}

/// Parameters for a `command`-kind check (🎯T83).
///
/// ```yaml
/// checks:
///   - command:
///       run: cargo test --workspace
///       expect_exit: 0
/// ```
///
/// **Bullseye never runs this.** Like the sawmill kinds, a command check
/// is *planned* and handed to the caller, which executes it and reports
/// the outcome back. Two reasons, and the second is the load-bearing
/// one:
///
/// 1. It preserves the constraint the sawmill kinds already honour —
///    the server plans, the orchestrating layer executes.
/// 2. `bullseye.yaml` is a checked-in file that agents write. A server
///    that shelled out to strings from it would turn every ledger into
///    an arbitrary-code-execution vector, reachable by anyone who can
///    land a commit. Planning keeps a human or agent in the loop with
///    the command in plain sight before it runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandCheck {
    /// The command line to run, as the caller's shell would see it
    /// (e.g. `cargo test --workspace`, `make check`, `go test ./...`).
    pub run: String,
    /// Directory to run it in, relative to the repo root. Defaults to
    /// the repo root when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Exit status the command must produce to pass. Defaults to 0,
    /// which is what almost every check wants; set it when asserting
    /// that something *fails*, e.g. a guard script that must reject a
    /// bad input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_exit: Option<i32>,
}

impl CommandCheck {
    /// The exit status this check requires, applying the default.
    pub fn required_exit(&self) -> i32 {
        self.expect_exit.unwrap_or(0)
    }
}

/// Parameters for a `query`-kind check. Mirrors the fields sawmill's
/// `query` tool accepts today: a node kind, an optional regex pattern,
/// an optional path-exclusion glob, and an expected match count.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryCheck {
    /// Tree-sitter node kind sawmill should look for (e.g.
    /// `preprocessor_directive`).
    pub kind: String,
    /// Optional regex or substring the matching nodes must contain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Optional path glob to exclude from the search (e.g. a directory
    /// where the pattern is allowed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_path: Option<String>,
    /// Expected number of matches; the check passes when the observed
    /// count equals this number.
    pub expect: u32,
}

impl TargetsFile {
    /// Active targets only.
    pub fn active(&self) -> BTreeMap<&str, &Target> {
        self.targets
            .iter()
            .filter(|(_, t)| t.is_active())
            .map(|(id, t)| (id.as_str(), t))
            .collect()
    }

    /// Achieved targets only — strictly `Status::Achieved`. Set-aside
    /// targets are terminal but not achieved and are excluded here.
    pub fn achieved(&self) -> BTreeMap<&str, &Target> {
        self.targets
            .iter()
            .filter(|(_, t)| t.status == Status::Achieved)
            .map(|(id, t)| (id.as_str(), t))
            .collect()
    }

    /// Set-aside targets only — `Status::SetAside`. Rendered in their
    /// own group so reviewers can see what was decided not to do and
    /// why, separate from the achievements record.
    pub fn set_aside(&self) -> BTreeMap<&str, &Target> {
        self.targets
            .iter()
            .filter(|(_, t)| t.status == Status::SetAside)
            .map(|(id, t)| (id.as_str(), t))
            .collect()
    }
}
