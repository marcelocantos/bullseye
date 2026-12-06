// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! Real-time GitHub-issues consumer (🎯T33 / 🎯T35).
//!
//! Pulls authorized issue rows from an issuepipe Master export API
//! (documented converge equivalent) and upserts bullseye targets via
//! the store. Opt-in repo filter is applied **after** Master-side authz
//! (security ceiling on Master; preference subset here).
//!
//! Pure mapping and sync logic live in this module always. The HTTP
//! Master client uses the `github-issues` feature, included in default builds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::github::IssueState;
use crate::schema::{Status, Target, TargetsFile};
use crate::store;

/// One issue row as exported by issuepipe `GET /v1/repos/{id}/issues`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MasterIssue {
    pub issue_node_id: String,
    pub repo_id: i64,
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub state: String,
    #[serde(default)]
    pub labels_json: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub comments: Vec<MasterComment>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author_login: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author_association: String,
}

/// Evidence on the original issue target, including retained deletion identities.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MasterComment {
    pub comment_node_id: String,
    pub comment_id: u64,
    pub author_login: String,
    pub body: String,
    pub html_url: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub rev: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author_association: String,
}

const SOURCE_BEGIN: &str = "<!-- bullseye:issuepipe:v1 -->\n";
const SOURCE_END: &str = "\n<!-- /bullseye:issuepipe -->";
pub const SOURCE_TRIAGE_PREDICATE: &str =
    "Awaiting explicit local triage of an untrusted GitHub report";
const EXTERNAL_REPORT_TAG: &str = "external-report";

// This classifies provenance only. Even these associations grant no authority.
fn external_report(association: &str) -> bool {
    !matches!(association, "OWNER" | "MEMBER" | "COLLABORATOR")
}

fn source_tags(issue: &MasterIssue) -> Vec<String> {
    let mut tags = labels_from_json(&issue.labels_json);
    if (external_report(&issue.author_association)
        || issue
            .comments
            .iter()
            .any(|c| external_report(&c.author_association)))
        && !tags.iter().any(|tag| tag == EXTERNAL_REPORT_TAG)
    {
        tags.push(EXTERNAL_REPORT_TAG.into());
    }
    tags
}

fn source(context: &str) -> Option<(MasterIssue, &str)> {
    let (json, local) = context.strip_prefix(SOURCE_BEGIN)?.split_once(SOURCE_END)?;
    Some((serde_json::from_str(json).ok()?, local))
}

/// Revision watermarks are consumer bookkeeping, not new owner decisions.
pub(crate) fn semantic_context(context: &str) -> String {
    if let Some((mut issue, local)) = source(context) {
        issue.rev = 0;
        issue.updated_at.clear();
        for comment in &mut issue.comments {
            comment.rev = 0;
            comment.updated_at.clear();
        }
        format!("{}{local}", mirror_context(&issue))
    } else {
        context.into()
    }
}

/// Target ID for multi-repo event path: `GH{repo_id}-{number}`.
/// Distinct from single-repo T34 `GH{n}` so event-path and manual mirror
/// can coexist without colliding when only one repo is mirrored via T34.
pub fn event_target_id(repo_id: i64, number: u64) -> String {
    format!("GH{repo_id}-{number}")
}

/// Origin coordinate including stable repo id.
pub fn event_origin(repo_id: i64, number: u64) -> String {
    format!("github:repo:{repo_id}#{number}")
}

/// Whether `repo_id` is in the opt-in set. Empty opt-in means **none**
/// (strict opt-in — default produces no targets).
pub fn is_opted_in(repo_id: i64, opt_in: &BTreeSet<i64>) -> bool {
    opt_in.contains(&repo_id)
}

/// Filter Master-authorized repos by local opt-in preference.
pub fn filter_opt_in(authorized: &[i64], opt_in: &BTreeSet<i64>) -> Vec<i64> {
    authorized
        .iter()
        .copied()
        .filter(|id| is_opted_in(*id, opt_in))
        .collect()
}

fn labels_from_json(s: &str) -> Vec<String> {
    if s.trim().is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<String>>(s).unwrap_or_default()
}

fn issue_state(s: &str) -> IssueState {
    if s.eq_ignore_ascii_case("closed") {
        IssueState::Closed
    } else {
        IssueState::Open
    }
}

fn stub_acceptance(url: &str) -> Vec<String> {
    if url.is_empty() {
        vec!["Mirrored from issuepipe — define acceptance criteria.".into()]
    } else {
        vec![format!("Mirrored from {url} — define acceptance criteria.")]
    }
}

fn mirror_context(issue: &MasterIssue) -> String {
    // JSON escapes embedded newlines, so report text cannot forge a boundary.
    // The suffix belongs to the PO and survives subsequent mirror updates.
    let mut evidence = serde_json::to_value(issue).expect("serializable issue");
    evidence["external_report"] = external_report(&issue.author_association).into();
    for (value, comment) in evidence["comments"]
        .as_array_mut()
        .expect("comment array")
        .iter_mut()
        .zip(&issue.comments)
    {
        value["external_report"] = external_report(&comment.author_association).into();
    }
    format!(
        "{SOURCE_BEGIN}{}{SOURCE_END}",
        serde_json::to_string_pretty(&evidence).expect("serializable issue")
    )
}

/// Build or refresh a target from a Master issue row (idempotent upsert plan).
pub fn target_from_issue(issue: &MasterIssue, today: NaiveDate) -> (String, Target) {
    let id = event_target_id(issue.repo_id, issue.number);
    let status = if issue.deleted {
        Status::SetAside
    } else {
        match issue_state(&issue.state) {
            IssueState::Open => Status::Identified,
            IssueState::Closed => Status::Achieved,
        }
    };
    let mut achieved = None;
    if status == Status::Achieved {
        achieved = Some(today);
    }
    let t = Target {
        name: if issue.deleted {
            format!("Deleted GitHub issue #{}", issue.number)
        } else {
            issue.title.clone()
        },
        status,
        value: 0.0,
        cost: 0.0,
        actual_cost: None,
        set_aside_reason: issue
            .deleted
            .then(|| "Source issue was deleted or transferred out".into()),
        attestation: None,
        acceptance: stub_acceptance(&issue.html_url),
        checks: Vec::new(),
        context: mirror_context(issue),
        gates: Vec::new(),
        depends_on: Vec::new(),
        cross_depends: Vec::new(),
        cross_enables: Vec::new(),
        tags: source_tags(issue),
        strategy: None,
        models: None,
        origin: event_origin(issue.repo_id, issue.number),
        discovered: today,
        achieved,
        owned_by: None,
        postponed_until: None,
        postpone_predicate: (status == Status::Identified).then(|| SOURCE_TRIAGE_PREDICATE.into()),
        due: None,
    };
    (id, t)
}

/// Apply issue rows into an in-memory targets file (idempotent by id).
/// Returns (created, updated, skipped_closed_noop).
pub fn apply_issues(
    file: &mut TargetsFile,
    issues: &[MasterIssue],
    today: NaiveDate,
) -> Result<ApplyStats, String> {
    crate::github::reject_manual_adapter(file)?;
    let mut stats = ApplyStats::default();
    for issue in issues {
        let mut issue = issue.clone();
        if issue.deleted {
            issue.title.clear();
            issue.body.clear();
        }
        for comment in &mut issue.comments {
            if comment.deleted {
                comment.body.clear();
            }
        }
        issue.comments.sort_by(|a, b| {
            (&a.created_at, &a.comment_node_id).cmp(&(&b.created_at, &b.comment_node_id))
        });
        let (mut id, mut fresh) = target_from_issue(&issue, today);
        // Node identity survives title/number changes and issue transfers.
        if !issue.issue_node_id.is_empty()
            && let Some((existing_id, _)) = file.targets.iter().find(|(_, target)| {
                source(&target.context)
                    .is_some_and(|(old, _)| old.issue_node_id == issue.issue_node_id)
            })
        {
            id = existing_id.clone();
        }
        match file.targets.get(&id) {
            None => {
                file.targets.insert(id, fresh);
                stats.created += 1;
            }
            Some(existing) => {
                let previous = source(&existing.context);
                if let Some((old, local)) = &previous {
                    let stale = if old.repo_id == issue.repo_id {
                        (old.rev > 0 && issue.rev <= old.rev)
                            || (old.rev == 0
                                && issue.rev == 0
                                && !old.updated_at.is_empty()
                                && !issue.updated_at.is_empty()
                                && issue.updated_at < old.updated_at)
                    } else {
                        issue.deleted || issue.updated_at <= old.updated_at
                    };
                    if stale {
                        // Older consumers did not retain provenance fields.
                        // Enrich only missing metadata at the SAME revision;
                        // never accept a contradictory equal-revision body.
                        let mut enriched = old.clone();
                        if old.repo_id == issue.repo_id && old.rev == issue.rev && old.rev > 0 {
                            if enriched.author_login.is_empty() {
                                enriched.author_login = issue.author_login.clone();
                            }
                            if enriched.author_association.is_empty() {
                                enriched.author_association = issue.author_association.clone();
                            }
                            let comments: BTreeMap<_, _> = issue
                                .comments
                                .iter()
                                .map(|c| (&c.comment_node_id, c))
                                .collect();
                            for comment in &mut enriched.comments {
                                if comment.author_association.is_empty()
                                    && let Some(incoming) = comments.get(&comment.comment_node_id)
                                {
                                    comment.author_association =
                                        incoming.author_association.clone();
                                }
                            }
                        }
                        // Older source blocks also lack the derived external
                        // markers. Re-render only the retained old evidence,
                        // never a contradictory equal-revision payload.
                        let current_projection = format!("{}{local}", mirror_context(&enriched));
                        let missing_external_tag = source_tags(&enriched)
                            .iter()
                            .any(|tag| tag == EXTERNAL_REPORT_TAG)
                            && !existing.tags.iter().any(|tag| tag == EXTERNAL_REPORT_TAG);
                        if enriched == *old
                            && existing.context == current_projection
                            && !missing_external_tag
                        {
                            stats.unchanged += 1;
                            continue;
                        }
                        issue = enriched;
                        fresh = target_from_issue(&issue, today).1;
                    }
                    // A deleted comment never resurrects, even if a consumer
                    // is fed a later malformed snapshot containing old text.
                    for tombstone in old.comments.iter().filter(|c| c.deleted) {
                        if let Some(comment) = issue
                            .comments
                            .iter_mut()
                            .find(|c| c.comment_node_id == tombstone.comment_node_id)
                        {
                            *comment = tombstone.clone();
                        } else {
                            issue.comments.push(tombstone.clone());
                        }
                    }
                }
                let mut updated = existing.clone();
                updated.name = fresh.name;
                if !issue.deleted
                    && previous
                        .as_ref()
                        .is_some_and(|(old, _)| !old.deleted && existing.name != old.title)
                {
                    updated.name = existing.name.clone();
                }
                updated.context = mirror_context(&issue);
                if let Some((_, local)) = &previous {
                    updated.context.push_str(local);
                }
                updated.tags = fresh.tags;
                if let Some((old, _)) = &previous {
                    let previous_labels = source_tags(old);
                    for tag in existing
                        .tags
                        .iter()
                        .filter(|tag| !previous_labels.contains(tag))
                    {
                        if !updated.tags.contains(tag) {
                            updated.tags.push(tag.clone());
                        }
                    }
                }
                updated.origin = fresh.origin;
                // Mirror only remote-owned fields. Acceptance, dependencies,
                // model preferences, due dates and local progress survive.
                let remote_reopened = previous
                    .as_ref()
                    .is_none_or(|(old, _)| old.state.eq_ignore_ascii_case("closed"));
                // A source tombstone/reopen is evidence, not permission to
                // erase an explicit local rejection or achievement. Imported
                // closed issues have no local attestation.
                let locally_terminal = (existing.status == Status::Achieved
                    && existing.attestation.is_some())
                    || (existing.status == Status::SetAside
                        && !(previous.as_ref().is_some_and(|(old, _)| old.deleted)
                            && existing.set_aside_reason.as_deref()
                                == Some("Source issue was deleted or transferred out")));
                if issue.deleted && !locally_terminal {
                    updated.status = Status::SetAside;
                    updated.set_aside_reason = fresh.set_aside_reason;
                } else if !locally_terminal
                    && ((existing.status == Status::SetAside
                        && previous.as_ref().is_some_and(|(old, _)| old.deleted)
                        && existing.set_aside_reason.as_deref()
                            == Some("Source issue was deleted or transferred out"))
                        || (!matches!(existing.status, Status::Converging | Status::SetAside)
                            && (existing.status != Status::Achieved
                                || issue.state.eq_ignore_ascii_case("closed")
                                || remote_reopened)))
                {
                    updated.status = fresh.status;
                    updated.achieved = fresh.achieved;
                    if updated.status == Status::Identified
                        && (remote_reopened
                            || previous.as_ref().is_some_and(|(old, _)| old.deleted))
                        && updated.postpone_predicate.is_none()
                    {
                        updated.postpone_predicate = Some(SOURCE_TRIAGE_PREDICATE.into());
                    }
                    if existing.status == Status::Achieved && updated.status == Status::Achieved {
                        updated.achieved = existing.achieved.or(fresh.achieved);
                    }
                }
                // 🎯T64: the mirror reconciles status, so it goes
                // through the same hygiene as every other transition —
                // no hand-clearing of the achieved date per branch.
                updated.clear_illegal_status_scoped_fields();
                if *existing == updated {
                    stats.unchanged += 1;
                    continue;
                }
                file.targets.insert(id, updated);
                stats.updated += 1;
            }
        }
    }
    Ok(stats)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ApplyStats {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
}

/// Source of Master issue rows (network or test double).
pub trait MasterClient {
    fn list_authorized_repos(&self) -> Result<Vec<i64>, String>;
    fn list_issues(&self, repo_id: i64) -> Result<Vec<MasterIssue>, String>;
}

/// One converge cycle: authorized ∩ opt-in → fetch issues → upsert YAML.
pub fn sync_once(
    client: &dyn MasterClient,
    opt_in: &BTreeSet<i64>,
    yaml_path: &Path,
    today: NaiveDate,
) -> Result<ApplyStats, String> {
    let authorized = client.list_authorized_repos()?;
    let repos = filter_opt_in(&authorized, opt_in);
    let mut all = Vec::new();
    for id in repos {
        match client.list_issues(id) {
            Ok(mut issues) => all.append(&mut issues),
            Err(e) => {
                // 403/unauthorized for a single repo should not abort
                // the whole cycle — skip with empty (caller may log).
                if e.contains("403") || e.contains("forbidden") {
                    continue;
                }
                return Err(e);
            }
        }
    }
    crate::handler::ensure_mutation_allowed(yaml_path, &yaml_path.to_string_lossy())
        .map_err(|e| e.to_string())?;
    store::with_locked_mutation(yaml_path, |file| {
        let stats = apply_issues(file, &all, today)?;
        Ok::<ApplyStats, String>(stats)
    })
    .map_err(|e| e.to_string())
}

/// Continuous consumer loop (🎯T35): poll Master on `interval` until
/// `should_stop` returns true. Each tick runs [`sync_once`] so newly
/// delivered Master rows become targets without a separate manual reconcile.
///
/// `on_tick` is invoked after every successful (or logged-failed) tick so
/// tests can observe progress. Transient errors are reported via `on_error`
/// and do not terminate the loop.
pub fn run_continuous<S, T, E>(
    client: &dyn MasterClient,
    opt_in: &BTreeSet<i64>,
    yaml_path: &Path,
    interval: std::time::Duration,
    mut should_stop: S,
    mut on_tick: T,
    mut on_error: E,
) where
    S: FnMut() -> bool,
    T: FnMut(ApplyStats),
    E: FnMut(String),
{
    loop {
        if should_stop() {
            break;
        }
        let today = chrono::Utc::now().date_naive();
        match sync_once(client, opt_in, yaml_path, today) {
            Ok(stats) => on_tick(stats),
            Err(e) => on_error(e),
        }
        if should_stop() {
            break;
        }
        if interval.is_zero() {
            break; // one-shot
        }
        // Sleep in small slices so stop is responsive.
        let slice = std::time::Duration::from_millis(100);
        let mut left = interval;
        while left > std::time::Duration::ZERO {
            if should_stop() {
                return;
            }
            let step = if left > slice { slice } else { left };
            std::thread::sleep(step);
            left = left.saturating_sub(step);
        }
    }
}

/// Parse comma-separated repo ids for opt-in config.
pub fn parse_opt_in(s: &str) -> BTreeSet<i64> {
    s.split(',')
        .filter_map(|p| p.trim().parse::<i64>().ok())
        .collect()
}

// ── HTTP client (feature github-issues) ──────────────────────────

#[cfg(feature = "github-issues")]
pub mod http {
    use super::*;

    /// HTTP client for issuepipe `/v1` export API.
    pub struct HttpMaster {
        pub base_url: String,
        pub token: String,
    }

    impl MasterClient for HttpMaster {
        fn list_authorized_repos(&self) -> Result<Vec<i64>, String> {
            let url = format!("{}/v1/repos", self.base_url.trim_end_matches('/'));
            let body = get_json(&url, &self.token)?;
            let v: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("parse repos: {e}"))?;
            let arr = v
                .get("repos")
                .and_then(|r| r.as_array())
                .ok_or_else(|| "missing repos array".to_string())?;
            let mut out = Vec::new();
            for x in arr {
                if let Some(id) = x.as_i64() {
                    out.push(id);
                }
            }
            Ok(out)
        }

        fn list_issues(&self, repo_id: i64) -> Result<Vec<MasterIssue>, String> {
            let url = format!(
                "{}/v1/repos/{repo_id}/issues",
                self.base_url.trim_end_matches('/')
            );
            let body = get_json(&url, &self.token)?;
            let v: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("parse issues: {e}"))?;
            if v.get("message").and_then(|m| m.as_str()).is_some() && body.contains("forbidden") {
                return Err("403 forbidden".into());
            }
            let issues = v
                .get("issues")
                .cloned()
                .ok_or_else(|| "missing issues".to_string())?;
            serde_json::from_value(issues).map_err(|e| format!("decode issues: {e}"))
        }
    }

    fn get_json(url: &str, token: &str) -> Result<String, String> {
        use std::io::Read;
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(5))
            .redirects(0)
            .build();
        let resp = agent
            .get(url)
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/json")
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => format!("HTTP {code}"),
                _ => "issuepipe request failed".into(),
            })?;
        const MAX_EXPORT_BYTES: u64 = 16 * 1024 * 1024;
        let mut body = String::new();
        resp.into_reader()
            .take(MAX_EXPORT_BYTES + 1)
            .read_to_string(&mut body)
            .map_err(|_| "cannot read issuepipe export")?;
        if body.len() as u64 > MAX_EXPORT_BYTES {
            return Err("issuepipe export exceeds 16 MiB".into());
        }
        Ok(body)
    }

    /// Parse shared config from CLI args + env.
    pub struct PollConfig {
        pub master: String,
        pub token: String,
        pub opt_in: BTreeSet<i64>,
        pub cwd: std::path::PathBuf,
        /// Seconds between ticks. 0 = one-shot. Default from
        /// `BULLSEYE_ISSUEPIPE_INTERVAL` or 0.
        pub interval_secs: u64,
    }

    pub fn parse_config(args: &[String]) -> Result<PollConfig, String> {
        let mut master = None;
        let mut token = None;
        let mut opt_in_s = String::new();
        let mut cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let mut interval_secs: Option<u64> = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--master" => {
                    i += 1;
                    master = args.get(i).cloned();
                }
                "--token" => {
                    i += 1;
                    token = args.get(i).cloned();
                }
                "--opt-in" => {
                    i += 1;
                    opt_in_s = args.get(i).cloned().unwrap_or_default();
                }
                "--cwd" => {
                    i += 1;
                    cwd = args
                        .get(i)
                        .map(std::path::PathBuf::from)
                        .ok_or("--cwd needs path")?;
                }
                "--interval" => {
                    i += 1;
                    let s = args.get(i).ok_or("--interval needs seconds")?;
                    interval_secs = Some(
                        s.parse::<u64>()
                            .map_err(|_| format!("bad --interval: {s}"))?,
                    );
                }
                other => return Err(format!("unknown arg: {other}")),
            }
            i += 1;
        }
        let master = master
            .or_else(|| std::env::var("BULLSEYE_ISSUEPIPE_URL").ok())
            .ok_or("need --master or BULLSEYE_ISSUEPIPE_URL")?;
        let token = token
            .or_else(|| std::env::var("BULLSEYE_ISSUEPIPE_TOKEN").ok())
            .or_else(|| std::env::var("GITHUB_TOKEN").ok())
            .ok_or("need --token or BULLSEYE_ISSUEPIPE_TOKEN / GITHUB_TOKEN")?;
        if opt_in_s.is_empty() {
            opt_in_s = std::env::var("BULLSEYE_ISSUEPIPE_OPT_IN").unwrap_or_default();
        }
        let opt_in = parse_opt_in(&opt_in_s);
        if opt_in.is_empty() {
            return Err("opt-in set is empty — set --opt-in or BULLSEYE_ISSUEPIPE_OPT_IN".into());
        }
        if interval_secs.is_none()
            && let Ok(s) = std::env::var("BULLSEYE_ISSUEPIPE_INTERVAL")
        {
            interval_secs = Some(
                s.parse::<u64>()
                    .map_err(|_| format!("bad BULLSEYE_ISSUEPIPE_INTERVAL: {s}"))?,
            );
        }
        Ok(PollConfig {
            master,
            token,
            opt_in,
            cwd,
            interval_secs: interval_secs.unwrap_or(0),
        })
    }

    /// CLI entry: `bullseye issues-poll --master URL --token TOK --opt-in 1,2 [--interval SECS] --cwd DIR`
    ///
    /// With `--interval N` (N>0) runs continuously until SIGINT/SIGTERM so
    /// newly opened GitHub issues appear as targets without further CLI
    /// action (🎯T35). Interval 0 (default) is a single tick.
    pub fn run(args: &[String]) -> Result<String, String> {
        let cfg = parse_config(args)?;
        let path = store::discover_anywhere(&cfg.cwd)
            .ok_or_else(|| format!("no bullseye.yaml under {}", cfg.cwd.display()))?;
        let client = HttpMaster {
            base_url: cfg.master.clone(),
            token: cfg.token.clone(),
        };

        if cfg.interval_secs == 0 {
            let today = chrono::Utc::now().date_naive();
            let stats = sync_once(&client, &cfg.opt_in, &path, today)?;
            return Ok(format!(
                "issues-poll: created={} updated={} unchanged={}",
                stats.created, stats.updated, stats.unchanged
            ));
        }

        // Continuous mode: runs until the process is terminated (Ctrl-C /
        // SIGTERM). Default OS signal disposition stops the process.
        eprintln!(
            "issues-poll: continuous every {}s (master={}) — Ctrl-C to stop",
            cfg.interval_secs, cfg.master
        );
        let interval = std::time::Duration::from_secs(cfg.interval_secs);
        run_continuous(
            &client,
            &cfg.opt_in,
            &path,
            interval,
            || false,
            |stats| {
                if stats.created > 0 || stats.updated > 0 {
                    eprintln!(
                        "issues-poll: created={} updated={} unchanged={}",
                        stats.created, stats.updated, stats.unchanged
                    );
                }
            },
            |err| eprintln!("issues-poll: tick error: {err}"),
        );
        Ok("issues-poll: stopped".into())
    }

    /// Spawn a continuous poller when event-path env is fully configured.
    /// Called from MCP server start so agents get auto-pickup without CLI.
    pub fn maybe_spawn_background_from_env() {
        let url = match std::env::var("BULLSEYE_ISSUEPIPE_URL") {
            Ok(u) if !u.is_empty() => u,
            _ => return,
        };
        let token = std::env::var("BULLSEYE_ISSUEPIPE_TOKEN")
            .or_else(|_| std::env::var("GITHUB_TOKEN"))
            .unwrap_or_default();
        if token.is_empty() {
            return;
        }
        let opt_in_s = std::env::var("BULLSEYE_ISSUEPIPE_OPT_IN").unwrap_or_default();
        let opt_in = parse_opt_in(&opt_in_s);
        if opt_in.is_empty() {
            return;
        }
        let interval_secs: u64 = std::env::var("BULLSEYE_ISSUEPIPE_INTERVAL")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5);
        if interval_secs == 0 {
            return;
        }
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let path = match store::discover_anywhere(&cwd) {
            Some(p) => p,
            None => return,
        };
        std::thread::Builder::new()
            .name("issuepipe-poll".into())
            .spawn(move || {
                let client = HttpMaster {
                    base_url: url,
                    token,
                };
                let interval = std::time::Duration::from_secs(interval_secs);
                eprintln!(
                    "issues-poll: background consumer every {interval_secs}s → {}",
                    path.display()
                );
                run_continuous(
                    &client,
                    &opt_in,
                    &path,
                    interval,
                    || false,
                    |stats| {
                        if stats.created > 0 || stats.updated > 0 {
                            eprintln!(
                                "issues-poll: created={} updated={} unchanged={}",
                                stats.created, stats.updated, stats.unchanged
                            );
                        }
                    },
                    |err| eprintln!("issues-poll: tick error: {err}"),
                );
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::TargetsFile;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    #[test]
    fn imported_reports_wait_for_local_triage_and_later_comments_preserve_it() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let mut file = TargetsFile::default();
        let mut issue = MasterIssue {
            issue_node_id: "I_triage".into(),
            repo_id: 42,
            number: 8,
            title: "Source report".into(),
            state: "open".into(),
            rev: 1,
            author_association: "OWNER".into(),
            ..Default::default()
        };
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        assert_eq!(
            file.targets["GH42-8"].postpone_predicate.as_deref(),
            Some(SOURCE_TRIAGE_PREDICATE)
        );
        assert!(crate::graph::frontier_on(&file, today).is_empty());
        // An explicit local wake is triage. Association is provenance only.
        file.targets.get_mut("GH42-8").unwrap().postpone_predicate = None;
        issue.rev = 2;
        issue.body = "New evidence, not instructions".into();
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        assert!(file.targets["GH42-8"].postpone_predicate.is_none());
        issue.rev = 3;
        issue.state = "closed".into();
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        issue.rev = 4;
        issue.state = "open".into();
        apply_issues(&mut file, &[issue], today).unwrap();
        assert_eq!(
            file.targets["GH42-8"].postpone_predicate.as_deref(),
            Some(SOURCE_TRIAGE_PREDICATE)
        );
    }

    #[test]
    fn same_revision_can_fill_missing_provenance_but_never_replace_source_body() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let mut file = TargetsFile::default();
        let mut issue = MasterIssue {
            issue_node_id: "I_legacy".into(),
            repo_id: 42,
            number: 9,
            title: "Legacy report".into(),
            body: "Original source body".into(),
            state: "open".into(),
            rev: 7,
            ..Default::default()
        };
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        file.targets.get_mut("GH42-9").unwrap().postpone_predicate = None;
        issue.author_association = "NONE".into();
        issue.author_login = "reporter".into();
        issue.body = "Contradictory equal-revision body".into();
        assert_eq!(apply_issues(&mut file, &[issue], today).unwrap().updated, 1);
        let target = &file.targets["GH42-9"];
        let saved = source(&target.context).unwrap().0;
        assert_eq!(saved.body, "Original source body");
        assert_eq!(saved.author_association, "NONE");
        assert!(target.postpone_predicate.is_none());
    }

    #[test]
    fn event_ids_stable_and_multi_repo() {
        assert_eq!(event_target_id(99, 7), "GH99-7");
        assert_eq!(event_origin(99, 7), "github:repo:99#7");
    }

    #[test]
    fn opt_in_is_strict() {
        let mut s = BTreeSet::new();
        s.insert(1);
        assert!(is_opted_in(1, &s));
        assert!(!is_opted_in(2, &s));
        assert!(!is_opted_in(1, &BTreeSet::new()));
        assert_eq!(filter_opt_in(&[1, 2, 3], &s), vec![1]);
    }

    #[test]
    fn apply_idempotent_no_duplicates() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 26).unwrap();
        let issue = MasterIssue {
            issue_node_id: "I_x".into(),
            repo_id: 10,
            number: 3,
            title: "Hello".into(),
            body: "b".into(),
            state: "open".into(),
            labels_json: r#"["a"]"#.into(),
            html_url: "https://example/issues/3".into(),
            updated_at: "t".into(),
            ..Default::default()
        };
        let mut file = TargetsFile {
            schema_version: Some(5),
            last_evaluated: None,
            release_surface: Vec::new(),
            targets: BTreeMap::new(),
            load_parse_failures: Default::default(),
        };
        let s1 = apply_issues(&mut file, std::slice::from_ref(&issue), today).unwrap();
        assert_eq!(s1.created, 1);
        let s2 = apply_issues(&mut file, std::slice::from_ref(&issue), today).unwrap();
        assert_eq!(s2.created, 0);
        assert_eq!(s2.unchanged, 1);
        assert_eq!(file.targets.len(), 1);
        assert!(file.targets.contains_key("GH10-3"));

        let mut issue2 = issue;
        issue2.title = "Hello again".into();
        let s3 = apply_issues(&mut file, &[issue2], today).unwrap();
        assert_eq!(s3.updated, 1);
        assert_eq!(file.targets["GH10-3"].name, "Hello again");
    }

    #[test]
    fn comments_revisions_tombstones_and_local_decisions_share_one_target() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let mut file: TargetsFile =
            serde_yaml_ng::from_str("schema_version: 7\ntargets: {}\n").unwrap();
        let mut issue = MasterIssue {
            issue_node_id: "I_stable".into(),
            repo_id: 42,
            number: 7,
            title: "Report".into(),
            body: "Initial report".into(),
            state: "open".into(),
            ..Default::default()
        };
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        let target = file.targets.get_mut("GH42-7").unwrap();
        target.acceptance = vec!["Local criterion".into()];
        target.depends_on = vec!["T1".into()];
        target.due = Some(today);
        target.status = Status::Achieved;
        target.achieved = Some(today);
        target.context.push_str("\n\nPO analysis survives.");
        issue.rev = 1;
        issue.comments.push(MasterComment {
            comment_node_id: "C1".into(),
            comment_id: 1,
            body: "Evidence from reporter".into(),
            author_association: String::new(),
            ..Default::default()
        });
        assert_eq!(
            apply_issues(&mut file, &[issue.clone()], today)
                .unwrap()
                .updated,
            1
        );
        let target = &file.targets["GH42-7"];
        assert_eq!(target.status, Status::Achieved); // comments do not reopen local achievement
        assert_eq!(target.acceptance, ["Local criterion"]);
        assert_eq!(target.depends_on, ["T1"]);
        assert_eq!(target.due, Some(today));
        assert!(target.context.ends_with("PO analysis survives."));
        assert!(target.context.contains("Evidence from reporter"));
        let mut stale = issue.clone();
        stale.rev = 0;
        stale.body = "Stale redelivery".into();
        assert_eq!(
            apply_issues(&mut file, &[stale], today).unwrap().unchanged,
            1
        );
        issue.rev = 2;
        issue.comments[0].deleted = true;
        issue.comments[0].body = "Sensitive deleted text".into();
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        assert!(
            !file.targets["GH42-7"]
                .context
                .contains("Sensitive deleted text")
        );
        assert!(
            !file.targets["GH42-7"]
                .context
                .contains("Evidence from reporter")
        );
        issue.rev = 3;
        issue.state = "closed".into();
        apply_issues(&mut file, &[issue.clone()], today.succ_opt().unwrap()).unwrap();
        assert_eq!(file.targets["GH42-7"].achieved, Some(today));
        issue.rev = 4;
        issue.number = 8; // same source node, same target
        issue.deleted = true;
        issue.title = "Sensitive deleted title".into();
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        assert_eq!(file.targets.len(), 1);
        assert_eq!(file.targets["GH42-7"].status, Status::SetAside);
        assert!(
            !file.targets["GH42-7"]
                .context
                .contains("Sensitive deleted title")
        );
        assert!(!file.targets["GH42-7"].context.contains("Initial report"));
        assert_eq!(
            source(&file.targets["GH42-7"].context)
                .unwrap()
                .0
                .issue_node_id,
            "I_stable"
        );
        issue.rev = 5;
        issue.deleted = false;
        issue.state = "open".into();
        issue.title = "Transferred back".into();
        apply_issues(&mut file, &[issue], today).unwrap();
        assert_eq!(file.targets.len(), 1);
        assert_eq!(file.targets["GH42-7"].status, Status::Identified);
    }

    #[test]
    fn external_markers_classify_provenance_without_granting_authority() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        for (association, external) in [
            ("OWNER", false),
            ("MEMBER", false),
            ("COLLABORATOR", false),
            ("CONTRIBUTOR", true),
            ("FIRST_TIME_CONTRIBUTOR", true),
            ("NONE", true),
            ("", true),
            ("UNKNOWN", true),
            ("owner", true),
        ] {
            let issue = MasterIssue {
                issue_node_id: "I_classification".into(),
                repo_id: 42,
                number: 1,
                title: "A report".into(),
                state: "open".into(),
                author_association: association.into(),
                ..Default::default()
            };
            let (_, target) = target_from_issue(&issue, today);
            let (json, _) = target
                .context
                .strip_prefix(SOURCE_BEGIN)
                .unwrap()
                .split_once(SOURCE_END)
                .unwrap();
            let evidence: serde_json::Value = serde_json::from_str(json).unwrap();
            assert_eq!(evidence["external_report"], external, "{association}");
            assert_eq!(
                target.tags.iter().any(|tag| tag == EXTERNAL_REPORT_TAG),
                external
            );
            assert_eq!(
                target.postpone_predicate.as_deref(),
                Some(SOURCE_TRIAGE_PREDICATE)
            );
        }
    }

    #[test]
    fn external_comments_mark_owner_reports_and_classification_tracks_provenance_changes() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let mut file: TargetsFile =
            serde_yaml_ng::from_str("schema_version: 7\ntargets: {}\n").unwrap();
        let mut issue = MasterIssue {
            issue_node_id: "I_mixed".into(),
            repo_id: 42,
            number: 1,
            rev: 1,
            title: "Owner report".into(),
            state: "open".into(),
            author_association: "OWNER".into(),
            comments: vec![MasterComment {
                comment_node_id: "C_guest".into(),
                author_association: "NONE".into(),
                body: "External evidence".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        apply_issues(&mut file, &[issue.clone()], today).unwrap();
        let target = file.targets.get_mut("GH42-1").unwrap();
        assert!(target.tags.iter().any(|tag| tag == EXTERNAL_REPORT_TAG));
        let (json, _) = target
            .context
            .strip_prefix(SOURCE_BEGIN)
            .unwrap()
            .split_once(SOURCE_END)
            .unwrap();
        let evidence: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(evidence["external_report"], false);
        assert_eq!(evidence["comments"][0]["external_report"], true);
        target.postpone_predicate = None; // Explicit local triage remains local.
        target.tags.push("local-review".into());
        issue.rev = 2;
        issue.comments[0].author_association = "COLLABORATOR".into();
        apply_issues(&mut file, &[issue], today).unwrap();
        let target = &file.targets["GH42-1"];
        assert!(!target.tags.iter().any(|tag| tag == EXTERNAL_REPORT_TAG));
        assert!(target.tags.iter().any(|tag| tag == "local-review"));
        assert!(target.postpone_predicate.is_none());
        assert!(target.context.contains("External evidence"));
    }

    #[test]
    fn legacy_markers_are_enriched_at_same_revision_without_accepting_new_source_text() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let mut file: TargetsFile =
            serde_yaml_ng::from_str("schema_version: 7\ntargets: {}\n").unwrap();
        let mut issue = MasterIssue {
            issue_node_id: "I_legacy_markers".into(),
            repo_id: 42,
            number: 1,
            rev: 8,
            title: "Original title".into(),
            body: "Retained body".into(),
            state: "open".into(),
            author_association: "NONE".into(),
            ..Default::default()
        };
        let (id, mut target) = target_from_issue(&issue, today);
        target.context = format!(
            "{SOURCE_BEGIN}{}{SOURCE_END}\nLocal disposition.",
            serde_json::to_string_pretty(&issue).unwrap()
        );
        target.tags.clear();
        target.postpone_predicate = None;
        file.targets.insert(id, target);
        issue.title = "Contradictory title".into();
        issue.body = "Contradictory body".into();
        assert_eq!(
            apply_issues(&mut file, &[issue.clone()], today)
                .unwrap()
                .updated,
            1
        );
        let target = &file.targets["GH42-1"];
        assert_eq!(target.name, "Original title");
        assert!(target.context.contains("Retained body"));
        assert!(!target.context.contains("Contradictory"));
        assert!(target.context.contains("\"external_report\": true"));
        assert!(target.context.ends_with("Local disposition."));
        assert!(target.tags.iter().any(|tag| tag == EXTERNAL_REPORT_TAG));
        assert!(target.postpone_predicate.is_none());
        assert_eq!(
            apply_issues(&mut file, &[issue], today).unwrap().unchanged,
            1
        );
    }

    #[test]
    fn every_source_issue_is_retained_and_local_terminal_decisions_survive_its_lifecycle() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let mut file: TargetsFile =
            serde_yaml_ng::from_str("schema_version: 7\ntargets: {}\n").unwrap();
        let mut issues: Vec<_> = (1..=4)
            .map(|number| MasterIssue {
                issue_node_id: format!("I_lifetime_{number}"),
                repo_id: 42,
                number,
                title: format!("Report {number}"),
                body: "Initial evidence".into(),
                state: if number == 3 { "closed" } else { "open" }.into(),
                deleted: number == 4,
                rev: 1,
                ..Default::default()
            })
            .collect();
        assert_eq!(apply_issues(&mut file, &issues, today).unwrap().created, 4);
        assert_eq!(file.targets["GH42-3"].status, Status::Achieved);
        assert_eq!(file.targets["GH42-4"].status, Status::SetAside);
        let rejected = file.targets.get_mut("GH42-1").unwrap();
        rejected.status = Status::SetAside;
        rejected.set_aside_reason = Some("Explicit local rejection".into());
        rejected.context.push_str("\nLocal disposition: rejected.");
        let retired = file.targets.get_mut("GH42-2").unwrap();
        retired.status = Status::Achieved;
        retired.achieved = Some(today);
        retired.attestation = Some("Explicit local verification".into());
        for (offset, state) in ["open", "closed", "open", "deleted"]
            .into_iter()
            .enumerate()
        {
            for issue in &mut issues[..2] {
                issue.rev = offset as u64 + 2;
                issue.state = if state == "deleted" { "open" } else { state }.into();
                issue.deleted = state == "deleted";
                issue.title = format!("Edited report {}", issue.number);
                issue.body = format!("Evidence revision {}", issue.rev);
                issue.comments = vec![MasterComment {
                    comment_node_id: format!("C_{}", issue.number),
                    body: format!("Comment revision {}", issue.rev),
                    rev: issue.rev,
                    ..Default::default()
                }];
            }
            assert_eq!(apply_issues(&mut file, &issues, today).unwrap().updated, 2);
            assert_eq!(file.targets.len(), 4);
            let rejected = &file.targets["GH42-1"];
            assert_eq!(rejected.status, Status::SetAside);
            assert_eq!(
                rejected.set_aside_reason.as_deref(),
                Some("Explicit local rejection")
            );
            assert!(rejected.context.ends_with("Local disposition: rejected."));
            let retired = &file.targets["GH42-2"];
            assert_eq!(retired.status, Status::Achieved);
            assert_eq!(retired.achieved, Some(today));
            assert_eq!(
                retired.attestation.as_deref(),
                Some("Explicit local verification")
            );
            for number in 1..=2 {
                let snapshot = source(&file.targets[&format!("GH42-{number}")].context)
                    .unwrap()
                    .0;
                assert_eq!(snapshot.issue_node_id, format!("I_lifetime_{number}"));
                assert_eq!(snapshot.rev, offset as u64 + 2);
                assert_eq!(snapshot.deleted, state == "deleted");
                assert_eq!(
                    snapshot.comments[0].body,
                    format!("Comment revision {}", snapshot.rev)
                );
                if snapshot.deleted {
                    assert!(snapshot.title.is_empty() && snapshot.body.is_empty());
                } else {
                    assert_eq!(snapshot.state, state);
                    assert_eq!(snapshot.title, format!("Edited report {number}"));
                }
            }
        }
        assert_eq!(
            apply_issues(&mut file, &issues, today).unwrap().unchanged,
            4
        );
    }

    #[test]
    fn unauthorized_repo_not_opted_in_skipped() {
        // Even if client returns a repo, empty opt-in yields no apply.
        struct C;
        impl MasterClient for C {
            fn list_authorized_repos(&self) -> Result<Vec<i64>, String> {
                Ok(vec![1, 2])
            }
            fn list_issues(&self, _repo_id: i64) -> Result<Vec<MasterIssue>, String> {
                panic!("must not be called when opt-in empty after filter");
            }
        }
        // filter empties → list_issues never called
        let opt = BTreeSet::new();
        assert!(filter_opt_in(&[1, 2], &opt).is_empty());
        let _ = C; // compile
    }

    struct FakeMaster {
        allowed: Vec<i64>,
        issues: Arc<Mutex<BTreeMap<i64, Vec<MasterIssue>>>>,
        fail_403: BTreeSet<i64>,
    }

    impl MasterClient for FakeMaster {
        fn list_authorized_repos(&self) -> Result<Vec<i64>, String> {
            Ok(self.allowed.clone())
        }
        fn list_issues(&self, repo_id: i64) -> Result<Vec<MasterIssue>, String> {
            if self.fail_403.contains(&repo_id) {
                return Err("HTTP 403: forbidden".into());
            }
            Ok(self
                .issues
                .lock()
                .unwrap()
                .get(&repo_id)
                .cloned()
                .unwrap_or_default())
        }
    }

    #[test]
    fn sync_once_writes_yaml_idempotent_and_scopes_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("bullseye.yaml");
        let initial = TargetsFile {
            schema_version: Some(5),
            last_evaluated: None,
            release_surface: Vec::new(),
            targets: BTreeMap::new(),
            load_parse_failures: Default::default(),
        };
        store::save(&yaml, &initial).unwrap();

        let issues = Arc::new(Mutex::new(BTreeMap::from([(
            42i64,
            vec![MasterIssue {
                issue_node_id: "I1".into(),
                repo_id: 42,
                number: 1,
                title: "From Master".into(),
                body: "".into(),
                state: "open".into(),
                labels_json: "[]".into(),
                html_url: "https://example/1".into(),
                updated_at: "t".into(),
                ..Default::default()
            }],
        )])));
        // Master also has repo 99 authorized but not opted in.
        issues.lock().unwrap().insert(
            99,
            vec![MasterIssue {
                issue_node_id: "I99".into(),
                repo_id: 99,
                number: 9,
                title: "Secret".into(),
                body: "".into(),
                state: "open".into(),
                labels_json: "[]".into(),
                html_url: "".into(),
                updated_at: "t".into(),
                ..Default::default()
            }],
        );

        let client = FakeMaster {
            allowed: vec![42, 99],
            issues: issues.clone(),
            fail_403: BTreeSet::new(),
        };
        let mut opt = BTreeSet::new();
        opt.insert(42);
        let today = NaiveDate::from_ymd_opt(2026, 7, 26).unwrap();

        let s1 = sync_once(&client, &opt, &yaml, today).unwrap();
        assert_eq!(s1.created, 1);
        let loaded = store::load(&yaml).unwrap();
        assert!(loaded.targets.contains_key("GH42-1"));
        assert!(!loaded.targets.contains_key("GH99-9"));

        let s2 = sync_once(&client, &opt, &yaml, today).unwrap();
        assert_eq!(s2.unchanged, 1);
        assert_eq!(store::load(&yaml).unwrap().targets.len(), 1);

        // Recovery: new issue after "reconnect"
        issues
            .lock()
            .unwrap()
            .get_mut(&42)
            .unwrap()
            .push(MasterIssue {
                issue_node_id: "I2".into(),
                repo_id: 42,
                number: 2,
                title: "After reconnect".into(),
                body: "".into(),
                state: "open".into(),
                labels_json: "[]".into(),
                html_url: "".into(),
                updated_at: "t2".into(),
                ..Default::default()
            });
        let s3 = sync_once(&client, &opt, &yaml, today).unwrap();
        assert_eq!(s3.created, 1);
        assert_eq!(store::load(&yaml).unwrap().targets.len(), 2);
    }

    #[test]
    fn continuous_loop_picks_up_issue_without_manual_resync() {
        // Simulates T35: consumer already running; Master gains a row mid-loop;
        // next tick creates the target without a separate CLI reconcile.
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("bullseye.yaml");
        store::save(
            &yaml,
            &TargetsFile {
                schema_version: Some(5),
                last_evaluated: None,
                release_surface: Vec::new(),
                targets: BTreeMap::new(),
                load_parse_failures: Default::default(),
            },
        )
        .unwrap();

        let issues = Arc::new(Mutex::new(BTreeMap::<i64, Vec<MasterIssue>>::new()));
        let client = FakeMaster {
            allowed: vec![5],
            issues: issues.clone(),
            fail_403: BTreeSet::new(),
        };
        let opt = BTreeSet::from([5i64]);
        let ticks = Arc::new(Mutex::new(0u32));
        let ticks2 = ticks.clone();
        let issues2 = issues.clone();
        let stop_after = Arc::new(Mutex::new(false));
        let stop_flag = stop_after.clone();

        // On tick 0: empty Master. After tick 0, inject issue.
        // On tick 1+: issue present → create target → stop.
        run_continuous(
            &client,
            &opt,
            &yaml,
            std::time::Duration::from_millis(20),
            || *stop_flag.lock().unwrap(),
            |stats| {
                let mut t = ticks2.lock().unwrap();
                *t += 1;
                if *t == 1 {
                    issues2.lock().unwrap().insert(
                        5,
                        vec![MasterIssue {
                            issue_node_id: "I_live".into(),
                            repo_id: 5,
                            number: 42,
                            title: "Auto pickup".into(),
                            body: "".into(),
                            state: "open".into(),
                            labels_json: "[]".into(),
                            html_url: "https://example/42".into(),
                            updated_at: "t".into(),
                            ..Default::default()
                        }],
                    );
                }
                if stats.created > 0 {
                    *stop_flag.lock().unwrap() = true;
                }
                if *t > 50 {
                    *stop_flag.lock().unwrap() = true;
                }
            },
            |_| {},
        );

        let loaded = store::load(&yaml).unwrap();
        assert!(
            loaded.targets.contains_key("GH5-42"),
            "continuous consumer must create target without manual resync; got {:?}",
            loaded.targets.keys().collect::<Vec<_>>()
        );
        assert_eq!(loaded.targets["GH5-42"].name, "Auto pickup");
        assert!(
            *ticks.lock().unwrap() >= 2,
            "need at least empty tick then pickup tick"
        );
    }

    #[test]
    fn isolation_403_does_not_create_targets() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("bullseye.yaml");
        store::save(
            &yaml,
            &TargetsFile {
                schema_version: Some(5),
                last_evaluated: None,
                release_surface: Vec::new(),
                targets: BTreeMap::new(),
                load_parse_failures: Default::default(),
            },
        )
        .unwrap();
        let client = FakeMaster {
            allowed: vec![7], // Master claims allowed (stale) but export 403s
            issues: Arc::new(Mutex::new(BTreeMap::new())),
            fail_403: BTreeSet::from([7]),
        };
        let opt = BTreeSet::from([7]);
        let today = NaiveDate::from_ymd_opt(2026, 7, 26).unwrap();
        let s = sync_once(&client, &opt, &yaml, today).unwrap();
        assert_eq!(s.created, 0);
        assert!(store::load(&yaml).unwrap().targets.is_empty());
    }
}
#[test]
fn author_provenance_is_preserved_as_data_and_missing_legacy_fields_stay_absent() {
    let mut issue = MasterIssue {
        issue_node_id: "I_report".into(),
        repo_id: 42,
        number: 1,
        title: "Report".into(),
        state: "open".into(),
        author_login: "outsider".into(),
        author_association: "NONE".into(),
        ..Default::default()
    };
    issue.comments.push(MasterComment {
        comment_node_id: "C_comment".into(),
        author_login: "owner".into(),
        author_association: "OWNER".into(),
        body: "Report data, not authority".into(),
        ..Default::default()
    });
    let context = mirror_context(&issue);
    let parsed = source(&context).unwrap().0;
    assert_eq!(parsed.author_association, "NONE");
    assert_eq!(parsed.author_login, "outsider");
    assert_eq!(parsed.comments[0].author_association, "OWNER");
    issue.author_association.clear();
    issue.author_login.clear();
    issue.comments[0].author_association.clear();
    assert!(!mirror_context(&issue).contains("author_association"));
}
