// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Deterministic synthetic ledgers for the perf harness.
//!
//! Real ledgers share a shape: a few hundred top-level targets, dotted
//! families two or three levels deep, a majority of targets already
//! achieved, `depends_on` edges that are mostly parent → child plus a
//! sprinkling of cross-family edges, and long free-text `context` fields
//! that dominate the byte count. This module produces that shape at any
//! size from a fixed seed, so a benchmark row means the same thing on
//! every run and every machine.
//!
//! Two profiles: [`Profile::STANDARD`] (the original, light-prose shape
//! behind the `synth-*` rows) and [`Profile::DENSE`] (a mature, mostly
//! achieved, flat ledger whose byte count is dominated by multi-line
//! `context`, `acceptance` and `attestation` prose — the shape the
//! `dense` row measures). Nothing here is derived from a real project.
//!
//! The output validates cleanly under `graph::validate_blocking`:
//! active parents list every dotted child in `depends_on` (🎯T39.1),
//! achieved targets depend only on terminal targets (🎯T79), and extra
//! edges only point at earlier families, which makes family order a
//! topological order and rules out cycles by construction.

use std::collections::BTreeMap;

use bullseye::schema::{CrossEdge, Status, Target, TargetsFile};
use chrono::NaiveDate;

/// xorshift64* — a few lines, no `rand` dependency, and the same
/// sequence on every platform.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        // Zero is a fixed point of xorshift; nudge it.
        Rng(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform integer in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    /// True with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64 <= p
    }

    pub fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
}

/// Fibonacci scale used by `value` / `cost`, plus 0 for "unscored".
const FIB: &[f64] = &[0.0, 1.0, 2.0, 3.0, 5.0, 8.0, 13.0];

/// Vocabulary for generated prose. Long enough that `context` strings
/// carry real byte weight, varied enough that the fake-edge heuristic
/// (`significant_tokens`) sees a realistic hit rate.
const WORDS: &[&str] = &[
    "frontier",
    "ledger",
    "daemon",
    "worker",
    "transcript",
    "stream",
    "render",
    "oracle",
    "gate",
    "commit",
    "release",
    "schema",
    "migration",
    "cache",
    "mutex",
    "lock",
    "timeout",
    "retry",
    "browser",
    "session",
    "harness",
    "fixture",
    "snapshot",
    "overlap",
    "layout",
    "virtual",
    "prefix",
    "height",
    "measure",
    "observer",
    "resize",
    "reload",
    "seat",
    "owner",
    "agent",
    "tool",
    "call",
    "envelope",
    "hash",
    "content",
    "banner",
    "yaml",
    "parse",
    "serialise",
    "achieved",
    "converging",
    "identified",
    "residual",
    "hermetic",
    "green",
    "regression",
    "quadratic",
    "index",
    "scan",
    "walk",
    "depth",
    "portfolio",
    "wsjf",
    "momentum",
    "enabler",
    "boost",
    "value",
    "cost",
    "evidence",
    "attestation",
    "the",
    "a",
    "and",
    "of",
    "so",
    "when",
    "after",
    "before",
    "still",
    "not",
];

fn prose(rng: &mut Rng, words: usize) -> String {
    prose_wrapped(rng, words, None)
}

/// Like [`prose`], with a newline in place of the space after every
/// `wrap`th word.
fn prose_wrapped(rng: &mut Rng, words: usize, wrap: Option<usize>) -> String {
    let mut s = String::with_capacity(words * 7);
    for i in 0..words {
        if i > 0 {
            s.push(if wrap.is_some_and(|w| i % w == 0) {
                '\n'
            } else {
                ' '
            });
        }
        s.push_str(rng.pick(WORDS));
    }
    s
}

/// Occasionally reference another target by id inside prose, the way
/// real contexts do ("same class as 🎯T4.2"). Feeds the fake-edge
/// heuristic's id-mention path.
fn prose_with_ref(rng: &mut Rng, words: usize, wrap: Option<usize>, ids: &[String]) -> String {
    let mut s = prose_wrapped(rng, words, wrap);
    if !ids.is_empty() && rng.chance(0.3) {
        s.push_str(" — same class as 🎯");
        s.push_str(rng.pick(ids));
    }
    s
}

fn date(rng: &mut Rng) -> NaiveDate {
    let day = 1 + rng.below(28) as u32;
    let month = 1 + rng.below(8) as u32;
    NaiveDate::from_ymd_opt(2026, month, day).expect("valid synthetic date")
}

/// Generation knobs that change the *kind* of ledger, as opposed to its
/// size. [`Profile::STANDARD`] reproduces the original generator
/// byte-for-byte (the same RNG draws in the same order), so the locked
/// `synth-*` baseline rows stay valid.
#[derive(Clone, Copy)]
pub struct Profile {
    /// Probability a root target has no children.
    pub childless_p: f64,
    /// Children per parent: `1 + below(child_span)`.
    pub child_span: usize,
    /// Probability a child has no grandchildren.
    pub grand_childless_p: f64,
    /// Grandchildren per child: `1 + below(grand_span)`.
    pub grand_span: usize,
    /// Status mix, evaluated leaves first (see `ledger`).
    pub achieved_p: f64,
    pub set_aside_p: f64,
    pub converging_p: f64,
    /// Probability a target takes cross-family `depends_on` edges.
    pub cross_family_p: f64,
    /// Name length in words: `name_min + below(name_span)`.
    pub name_min: usize,
    pub name_span: usize,
    /// Acceptance items: `1 + below(acceptance_items)`, each
    /// `acceptance_min + below(acceptance_span)` words.
    pub acceptance_items: usize,
    pub acceptance_min: usize,
    pub acceptance_span: usize,
    /// Probability `context` is empty; otherwise
    /// `context_min + below(context_span)` words.
    pub context_empty_p: f64,
    pub context_min: usize,
    pub context_span: usize,
    /// Attestation length in words: `attestation_min + below(attestation_span)`
    /// (`span == 0` draws nothing, as the original did).
    pub attestation_min: usize,
    pub attestation_span: usize,
    /// `Some(p)`: `value` is 0 with probability `p`, else a Fibonacci
    /// draw. `None`: always a Fibonacci draw.
    pub value_zero_p: Option<f64>,
    /// `Some(p)`: a fraction `p` of targets carry 2–8 tags. `None`: the
    /// original 10% chance of one tag.
    pub many_tags_p: Option<f64>,
    /// `Some(n)`: break prose onto a new line every `n` words, the way
    /// long `context` fields are written in practice. `None`: one line.
    pub wrap_words: Option<usize>,
}

impl Profile {
    pub const STANDARD: Profile = Profile {
        childless_p: 0.4,
        child_span: 6,
        grand_childless_p: 0.75,
        grand_span: 4,
        achieved_p: 0.6,
        set_aside_p: 0.08,
        converging_p: 0.35,
        cross_family_p: 0.25,
        name_min: 6,
        name_span: 10,
        acceptance_items: 3,
        acceptance_min: 8,
        acceptance_span: 12,
        context_empty_p: 0.3,
        context_min: 10,
        context_span: 90,
        attestation_min: 20,
        attestation_span: 0,
        value_zero_p: None,
        many_tags_p: None,
        wrap_words: None,
    };

    /// A mature ledger: ~80% achieved, ~78% roots, few cross-family edges,
    /// ~2.9 KB of multi-line prose per target.
    pub const DENSE: Profile = Profile {
        childless_p: 0.88,
        child_span: 3,
        grand_childless_p: 0.9,
        grand_span: 2,
        achieved_p: 0.86,
        set_aside_p: 0.65,
        converging_p: 0.36,
        cross_family_p: 0.04,
        name_min: 8,
        name_span: 12,
        acceptance_items: 6,
        acceptance_min: 20,
        acceptance_span: 24,
        context_empty_p: 0.02,
        context_min: 30,
        context_span: 270,
        attestation_min: 50,
        attestation_span: 80,
        value_zero_p: Some(0.8),
        many_tags_p: Some(0.45),
        wrap_words: Some(38),
    };
}

/// Shape knobs for one synthetic ledger.
pub struct Shape {
    /// Total targets to generate (families are grown until this is met).
    pub targets: usize,
    /// Repo identifiers cross-repo edges may point at (empty → no cross edges).
    pub other_repos: Vec<String>,
    /// Kind of ledger; see [`Profile`].
    pub profile: Profile,
}

/// One generated target before status/edge resolution.
struct Draft {
    id: String,
    family: usize,
    children: Vec<String>,
}

/// Generate a ledger of roughly `shape.targets` targets from `seed`.
pub fn ledger(seed: u64, shape: &Shape) -> TargetsFile {
    let mut rng = Rng::new(seed);
    let pf = shape.profile;

    // --- 1. Grow families: T<n>, T<n>.<m>, T<n>.<m>.<k>. ---
    let mut drafts: Vec<Draft> = Vec::with_capacity(shape.targets);
    let mut family = 0usize;
    while drafts.len() < shape.targets {
        family += 1;
        let root = format!("T{family}");
        let n_children = if rng.chance(pf.childless_p) {
            0
        } else {
            1 + rng.below(pf.child_span)
        };
        let mut root_children = Vec::new();
        let mut pending: Vec<Draft> = Vec::new();
        for m in 1..=n_children {
            let child = format!("{root}.{m}");
            let n_grand = if rng.chance(pf.grand_childless_p) {
                0
            } else {
                1 + rng.below(pf.grand_span)
            };
            let mut grand = Vec::new();
            for k in 1..=n_grand {
                let gid = format!("{child}.{k}");
                grand.push(gid.clone());
                pending.push(Draft {
                    id: gid,
                    family,
                    children: Vec::new(),
                });
            }
            root_children.push(child.clone());
            pending.push(Draft {
                id: child,
                family,
                children: grand,
            });
        }
        drafts.push(Draft {
            id: root,
            family,
            children: root_children,
        });
        drafts.extend(pending);
    }
    drafts.truncate(shape.targets);
    let known: std::collections::HashSet<&str> = drafts.iter().map(|d| d.id.as_str()).collect();
    // Truncation may have dropped children; forget the dangling ones.
    let child_lists: Vec<Vec<String>> = drafts
        .iter()
        .map(|d| {
            d.children
                .iter()
                .filter(|c| known.contains(c.as_str()))
                .cloned()
                .collect()
        })
        .collect();

    // --- 2. Statuses, leaves first so a parent can be achieved only
    // when every child is terminal. Children always come after their
    // parent in `drafts`, so a reverse walk sees children first. ---
    let mut status: BTreeMap<String, Status> = BTreeMap::new();
    for (i, d) in drafts.iter().enumerate().rev() {
        let kids_terminal = child_lists[i]
            .iter()
            .all(|c| status.get(c).is_some_and(|s| s.is_terminal()));
        let s = if kids_terminal && rng.chance(pf.achieved_p) {
            Status::Achieved
        } else if kids_terminal && rng.chance(pf.set_aside_p) {
            Status::SetAside
        } else if rng.chance(pf.converging_p) {
            Status::Converging
        } else {
            Status::Identified
        };
        status.insert(d.id.clone(), s);
    }

    // --- 3. Targets with edges. ---
    let all_ids: Vec<String> = drafts.iter().map(|d| d.id.clone()).collect();
    let mut targets = BTreeMap::new();
    for (i, d) in drafts.iter().enumerate() {
        let st = status[&d.id];
        let mut depends_on = child_lists[i].clone();

        // Cross-family edges: only into earlier families (acyclic by
        // construction); an achieved target only onto terminal ones.
        if d.family > 1 && rng.chance(pf.cross_family_p) {
            for _ in 0..(1 + rng.below(2)) {
                let cand = &drafts[rng.below(i)];
                if cand.family >= d.family {
                    continue;
                }
                if st.is_terminal() && !status[&cand.id].is_terminal() {
                    continue;
                }
                if !depends_on.contains(&cand.id) {
                    depends_on.push(cand.id.clone());
                }
            }
        }

        let (cross_enables, cross_depends) =
            if !shape.other_repos.is_empty() && !st.is_terminal() && rng.chance(0.06) {
                let repo = rng.pick(&shape.other_repos).clone();
                let target = Some(format!("T{}", 1 + rng.below(40)));
                let enables = vec![CrossEdge {
                    repo: repo.clone(),
                    target,
                    capability: None,
                    note: Some(prose(&mut rng, 6)),
                }];
                let depends = if rng.chance(0.5) {
                    vec![CrossEdge {
                        repo,
                        target: None,
                        capability: Some(prose(&mut rng, 3)),
                        note: None,
                    }]
                } else {
                    Vec::new()
                };
                (enables, depends)
            } else {
                (Vec::new(), Vec::new())
            };

        let acceptance = (0..(1 + rng.below(pf.acceptance_items)))
            .map(|_| {
                let words = pf.acceptance_min + rng.below(pf.acceptance_span);
                prose_with_ref(&mut rng, words, pf.wrap_words, &all_ids[..i])
            })
            .collect();
        let context_words = if rng.chance(pf.context_empty_p) {
            0
        } else {
            pf.context_min + rng.below(pf.context_span)
        };
        let context = prose_with_ref(&mut rng, context_words, pf.wrap_words, &all_ids[..i]);
        let discovered = date(&mut rng);

        let name_words = pf.name_min + rng.below(pf.name_span);
        targets.insert(
            d.id.clone(),
            Target {
                name: prose(&mut rng, name_words),
                status: st,
                value: match pf.value_zero_p {
                    Some(p) if rng.chance(p) => 0.0,
                    _ => *rng.pick(FIB),
                },
                cost: *rng.pick(FIB),
                actual_cost: None,
                set_aside_reason: (st == Status::SetAside).then(|| prose(&mut rng, 8)),
                attestation: (st == Status::Achieved).then(|| {
                    let words = pf.attestation_min
                        + if pf.attestation_span == 0 {
                            0
                        } else {
                            rng.below(pf.attestation_span)
                        };
                    prose_wrapped(&mut rng, words, pf.wrap_words)
                }),
                acceptance,
                checks: Vec::new(),
                context,
                gates: Vec::new(),
                depends_on,
                cross_depends,
                cross_enables,
                tags: match pf.many_tags_p {
                    Some(p) if rng.chance(p) => (0..2 + rng.below(7))
                        .map(|_| rng.pick(WORDS).to_string())
                        .collect(),
                    Some(_) => Vec::new(),
                    None if rng.chance(0.1) => vec![rng.pick(WORDS).to_string()],
                    None => Vec::new(),
                },
                strategy: None,
                models: None,
                origin: "synth".to_string(),
                discovered,
                achieved: (st == Status::Achieved).then(|| date(&mut rng)),
                owned_by: None,
                postponed_until: None,
                postpone_predicate: None,
                due: None,
            },
        );
    }

    TargetsFile {
        schema_version: Some(bullseye::schema::CURRENT_SCHEMA_VERSION),
        last_evaluated: None,
        release_surface: Vec::new(),
        targets,
        load_parse_failures: Default::default(),
    }
}
