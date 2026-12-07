// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Local;
use rust_mcp_sdk::McpServer;
use rust_mcp_sdk::mcp_server::ServerHandler;
use rust_mcp_sdk::schema::schema_utils::CallToolError;
use rust_mcp_sdk::schema::{
    CallToolRequestParams, CallToolResult, ListToolsResult, PaginatedRequestParams, RpcError,
};

use crate::api;
use crate::config::{self, LOCATION_PROMPT, Location};
use crate::github;
use crate::graph;
use crate::id_alloc;
use crate::import;
use crate::ops;
use crate::portfolio;
use crate::repo_guard;
use crate::schema::{Status, Target};
use crate::store;
use crate::tools::TargetTools;

#[derive(Default)]
pub struct TargetHandler;

#[async_trait]
impl ServerHandler for TargetHandler {
    async fn handle_list_tools_request(
        &self,
        _request: Option<PaginatedRequestParams>,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ListToolsResult, RpcError> {
        Ok(ListToolsResult {
            tools: TargetTools::tools(),
            meta: None,
            next_cursor: None,
        })
    }

    async fn handle_call_tool_request(
        &self,
        params: CallToolRequestParams,
        runtime: Arc<dyn McpServer>,
    ) -> Result<CallToolResult, CallToolError> {
        let tool: TargetTools = TargetTools::try_from(params)?;
        // The calling T3 thread, if its client named one (🎯T231).
        let actor = runtime
            .auth_info_cloned()
            .await
            .and_then(|info| info.user_id)
            .and_then(|id| crate::actor::normalize(&id));
        run_blocking_call(CALL_DEADLINE, move || {
            crate::actor::run_as(actor, || dispatch(tool))
        })
        .await
    }
}

/// Lifts the calling T3 thread from the [`crate::actor::HEADER`] request
/// header into the session's `AuthInfo` (🎯T231), where
/// [`TargetHandler::handle_call_tool_request`] reads it per call. Bullseye
/// serves without authentication, so nothing else populates `AuthInfo`; the
/// thread id rides in `user_id`. A request without the header clears it, so
/// a session never keeps a stale author.
pub struct ThreadHeaderMiddleware;

#[async_trait]
impl rust_mcp_sdk::mcp_http::Middleware for ThreadHeaderMiddleware {
    async fn handle<'req>(
        &self,
        mut req: rust_mcp_sdk::mcp_http::http::Request<&'req str>,
        state: Arc<rust_mcp_sdk::mcp_http::McpAppState>,
        next: rust_mcp_sdk::mcp_http::MiddlewareNext<'req>,
    ) -> rust_mcp_sdk::mcp_server::error::TransportServerResult<
        rust_mcp_sdk::mcp_http::http::Response<rust_mcp_sdk::mcp_http::GenericBody>,
    > {
        let thread = req
            .headers()
            .get(crate::actor::HEADER)
            .and_then(|value| value.to_str().ok())
            .and_then(crate::actor::normalize);
        if let Some(thread) = thread
            && req
                .extensions()
                .get::<rust_mcp_sdk::auth::AuthInfo>()
                .is_none()
        {
            req.extensions_mut().insert(rust_mcp_sdk::auth::AuthInfo {
                token_unique_id: format!("t3-thread:{thread}"),
                client_id: None,
                user_id: Some(thread),
                scopes: None,
                expires_at: None,
                audience: None,
                extra: None,
            });
        }
        next(req, state).await
    }
}

/// How long the daemon waits for one tool call before answering with an
/// error and abandoning it. Below the 300 s after which MCP clients have
/// been seen to give up, so the caller hears the outcome (D7).
pub const CALL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(240);

/// Sets the abandon flag if the awaiting future is dropped (the request
/// task was cancelled) or the deadline passes before the handler answers.
struct AbandonUnlessAnswered {
    flag: Arc<std::sync::atomic::AtomicBool>,
    answered: bool,
}

impl Drop for AbandonUnlessAnswered {
    fn drop(&mut self) {
        if !self.answered {
            self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Run a synchronous handler on tokio's blocking pool, never on a worker
/// thread, and answer within `deadline` (analysis 2026-11-22, D7).
///
/// Handlers block on file and subprocess I/O. Run on a worker, a hung one
/// removed that worker from every other call, and with as many hung calls
/// as workers the daemon answered nothing. A handler that misses the
/// deadline keeps its blocking thread — it cannot be interrupted — but
/// is abandoned: [`crate::call_scope`] refuses any ledger write it
/// reaches afterwards, so it does not land after its caller was told it
/// failed.
pub async fn run_blocking_call<F>(deadline: std::time::Duration, f: F) -> ToolResult
where
    F: FnOnce() -> ToolResult + Send + 'static,
{
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut guard = AbandonUnlessAnswered {
        flag: flag.clone(),
        answered: false,
    };
    // `CallToolError` is not `Send`; carry its text across the thread.
    let task = tokio::task::spawn_blocking(move || {
        crate::call_scope::run_abandonable(flag, f).map_err(|e| e.to_string())
    });
    match tokio::time::timeout(deadline, task).await {
        Ok(Ok(result)) => {
            guard.answered = true;
            result.map_err(CallToolError::from_message)
        }
        Ok(Err(join_error)) => {
            guard.answered = true;
            Err(tool_err(format!("the tool handler failed: {join_error}")))
        }
        Err(_elapsed) => {
            drop(guard);
            coded_err(
                api::ErrorCode::Conflict,
                format!(
                    "the call did not finish within {}s and was abandoned; it was \
                     probably waiting on a file that does not answer. A write that had \
                     not yet been saved will not be saved. Re-read the ledger before \
                     retrying.",
                    deadline.as_secs()
                ),
            )
        }
    }
}

/// Route one parsed tool call to its synchronous handler.
fn dispatch(tool: TargetTools) -> ToolResult {
    match tool {
        // Core surface (🎯T45)
        TargetTools::OpenTool(t) => handle_open(t),
        TargetTools::GithubLinkTool(t) => {
            match crate::attention::link::request(&t.cwd, t.op.as_deref().unwrap_or("status")) {
                Ok(text) => text_result(text),
                Err(error) => Err(tool_err(error)),
            }
        }
        TargetTools::AttentionTool(t) => match crate::attention::request(
            &t.cwd,
            t.op.as_deref().unwrap_or("status"),
            t.config.as_deref(),
        ) {
            Ok(text) => text_result(text),
            Err(error) => Err(tool_err(error)),
        },
        TargetTools::QueryTool(t) => handle_query(t),
        TargetTools::CommitTool(t) => handle_commit(t),
        TargetTools::ApplyTool(t) => handle_apply(t),
        TargetTools::PlanChecksTool(t) => handle_plan_checks(t),
        // Compatibility shims + extended tools
        TargetTools::ListTool(t) => handle_list(t),
        TargetTools::GetTool(t) => handle_get(t),
        TargetTools::PutTool(t) => handle_put(t),
        TargetTools::RetireTool(t) => handle_retire(t),
        TargetTools::RevertTool(t) => handle_revert(t),
        TargetTools::SetAsideTool(t) => handle_set_aside(t),
        TargetTools::SubdivideTool(t) => handle_subdivide(t),
        TargetTools::FrontierTool(t) => handle_frontier(t),
        TargetTools::ValidateTool(t) => handle_validate(t),
        TargetTools::GraphTool(t) => handle_graph(t),
        TargetTools::InitTool(t) => handle_init(t),
        TargetTools::ImportTool(t) => handle_import(t),
        TargetTools::ResolveTool(t) => handle_resolve(t),
        TargetTools::StartupContextTool(t) => handle_startup_context(t),
        TargetTools::PortfolioTool(t) => handle_portfolio(t),
        TargetTools::SummaryTool(t) => handle_summary(t),
        TargetTools::VerifyTool(t) => handle_verify(t),
        TargetTools::ConvergenceTool(t) => handle_convergence(t),
        TargetTools::GithubSyncTool(t) => handle_github_sync(t),
        TargetTools::SyncPrioritiesTool(t) => handle_sync_priorities(t),
    }
}

type ToolResult = Result<CallToolResult, CallToolError>;

fn text_result(text: String) -> ToolResult {
    Ok(CallToolResult::text_content(vec![text.into()]))
}

/// Prefer coded errors so agents can branch on `code=` without scraping.
fn tool_err(msg: impl Into<String>) -> CallToolError {
    let msg = msg.into();
    if msg.starts_with("code=") {
        return CallToolError::from_message(msg);
    }
    let code = api::classify_message(&msg);
    CallToolError::from_message(api::format_error(code, msg))
}

fn err(msg: impl Into<String>) -> ToolResult {
    Err(tool_err(msg))
}

fn coded_err(code: api::ErrorCode, msg: impl Into<String>) -> ToolResult {
    Err(CallToolError::from_message(api::format_error(
        code,
        msg.into(),
    )))
}

/// [`store::MutationError`] to a coded [`CallToolError`] via its own
/// [`store::MutationError::code`] — never `classify_message` (🎯T74.14).
fn mutation_tool_err(e: store::MutationError) -> CallToolError {
    CallToolError::from_message(api::format_error(e.code(), e.to_string()))
}

/// Mutation success envelope: structured header + human body + frontier.
fn mutation_text(
    path: &Path,
    op: &str,
    ids: &[String],
    changed: &[String],
    body: String,
) -> ToolResult {
    let frontier = api::frontier_ids_from_path(path);
    text_result(api::format_mutation_result(
        op, ids, changed, &frontier, path, &body,
    ))
}

/// Build [`github::GithubArgs`] from the MCP tool params. `pull_only` /
/// `push_only` invert into the `pull` / `push` enables (default: both on).
pub fn github_args_for(t: &crate::tools::GithubSyncTool) -> github::GithubArgs {
    github::GithubArgs {
        cwd: std::path::PathBuf::from(&t.cwd),
        repo: t.repo.clone(),
        label: t.label.clone(),
        assignee: t.assignee.clone(),
        pull: !t.push_only,
        push: !t.pull_only,
        dry_run: t.dry_run,
    }
}

/// MCP twin of `bullseye github sync` — mirrors GitHub issues ⇄ targets
/// via the shared [`github::run_with`] entry point.
pub fn handle_github_sync(t: crate::tools::GithubSyncTool) -> ToolResult {
    let args = github_args_for(&t);
    let today = Local::now().date_naive();
    let client = github::RealGh::new(args.cwd.clone());
    match github::run_with(&client, &args, today) {
        Ok(report) => text_result(report.summary()),
        Err(e) => err(format!("github sync failed: {e}")),
    }
}

/// MCP twin of `bullseye sync-priorities` — reuses the shared
/// [`crate::priorities::run_sync`] entry point so the two surfaces can't drift.
pub fn handle_sync_priorities(t: crate::tools::SyncPrioritiesTool) -> ToolResult {
    #[cfg(not(feature = "sqlite"))]
    {
        let _ = t;
        return err(
            "sync-priorities unavailable: this binary was built without the `sqlite` feature \
             (cargo build --no-default-features). Rebuild with default features or \
             `--features sqlite`.",
        );
    }
    #[cfg(feature = "sqlite")]
    {
        let mut args: Vec<String> = Vec::new();
        if let Some(db) = &t.db {
            args.push("--db".to_string());
            args.push(db.clone());
        }
        if let Some(root) = &t.root {
            args.push("--root".to_string());
            args.push(root.clone());
        }
        args.push("--horizon".to_string());
        args.push(t.horizon.clone());
        args.push("--max-depth".to_string());
        args.push(t.max_depth.to_string());
        match crate::priorities::run_sync(&args) {
            Ok(msg) => text_result(msg),
            Err(e) => err(format!("sync-priorities failed: {e}")),
        }
    }
}

fn load_file(cwd: &str) -> Result<(std::path::PathBuf, crate::schema::TargetsFile), CallToolError> {
    let dir = Path::new(cwd);
    let path =
        store::discover_anywhere(dir).ok_or_else(|| tool_err(no_targets_file_message(dir)))?;
    let file = store::load(&path).map_err(|e| tool_err(e.to_string()))?;
    Ok((path, file))
}

/// Explanatory text when `discover_anywhere` finds nothing. Routes
/// the agent to `bullseye_init` with the locked location prompt.
fn no_targets_file_message(cwd: &Path) -> String {
    format!(
        "no bullseye.yaml found for {} (checked in-repo walk-up from cwd and shadow tree under {}).\n\n{}",
        cwd.display(),
        config::external_root().display(),
        LOCATION_PROMPT,
    )
}

/// Substrings that uniquely identify a leaked Claude tool-call XML
/// envelope. They have no place in any caller-controlled string that
/// `bullseye` persists, so seeing one in a parameter value means the
/// agent serialised the tool call as XML and the harness's wrapper-
/// stripping was incomplete (🎯T20). Detecting them at the write
/// boundary keeps malformed envelopes from landing in `bullseye.yaml`
/// and forcing an unrelated future agent to debug a stray tag.
///
/// Generic tags like `<context>`/`</tags>` are NOT included — those
/// appear in legitimate prose. The four below are unambiguous markers
/// of the `<invoke name="..."><parameter name="...">…</parameter></invoke>`
/// protocol shape.
const TOOL_CALL_ENVELOPE_MARKERS: &[&str] =
    &["<invoke ", "</invoke>", "<parameter ", "</parameter>"];

/// Reject `value` if it contains any tool-call envelope marker. The
/// error names the field and the marker so the caller (and any human
/// reading the log) sees exactly what leaked. See 🎯T20.
fn check_no_envelope_leak(field: &str, value: &str) -> Result<(), String> {
    for marker in TOOL_CALL_ENVELOPE_MARKERS {
        if value.contains(marker) {
            return Err(format!(
                "{field} contains tool-call envelope marker `{marker}` — looks \
                 like XML tool-call syntax leaked into the parameter value. \
                 This usually means the agent serialised the call as XML and \
                 the closing tags weren't stripped. Re-issue the call with \
                 well-formed JSON parameters."
            ));
        }
    }
    Ok(())
}

/// Reject non-whitespace C0 controls in caller-controlled strings
/// before they can be serialised into `bullseye.yaml` (🎯T40). Newline,
/// carriage return, and tab remain allowed because existing prose
/// fields and YAML block scalars legitimately use them; bytes like
/// U+0001 are almost always terminal/editor/control-protocol damage.
fn check_no_invalid_control_chars(field: &str, value: &str) -> Result<(), String> {
    for ch in value.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            return Err(format!(
                "{field} contains invalid control character U+{:04X} — \
                 refusing to write malformed target text to bullseye.yaml",
                ch as u32
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_persisted_string(field: &str, value: &str) -> Result<(), String> {
    check_no_envelope_leak(field, value)?;
    check_no_invalid_control_chars(field, value)?;
    Ok(())
}

fn id_ends_in_zero_dotted_segment(id: &str) -> bool {
    id.strip_prefix('T')
        .and_then(|rest| rest.rsplit('.').next().filter(|_| rest.contains('.')))
        == Some("0")
}

fn check_explicit_target_id(field: &str, id: &str) -> Result<(), String> {
    check_persisted_string(field, id)?;
    if id_ends_in_zero_dotted_segment(id) {
        return Err(format!(
            "{field} `{id}` is ambiguous — dotted target IDs whose final segment is zero \
             are disallowed because humans conflate `T4` and `T4.0`. Omit `id` and let \
             Bullseye allocate the next child, or choose a non-zero child segment."
        ));
    }
    Ok(())
}

/// Walk every caller-controlled string on a parsed `Target` and run
/// the envelope-leak check. Used by `handle_import`, where the input
/// is bulk-parsed from markdown and we don't have a per-field handler
/// signature to validate against.
pub(crate) fn check_target_no_envelope_leaks(
    id: &str,
    target: &crate::schema::Target,
) -> Result<(), String> {
    check_explicit_target_id("target id", id)?;
    check_persisted_string(&format!("{id}.name"), &target.name)?;
    check_persisted_string(&format!("{id}.context"), &target.context)?;
    check_persisted_string(&format!("{id}.origin"), &target.origin)?;
    if let Some(r) = &target.set_aside_reason {
        check_persisted_string(&format!("{id}.set_aside_reason"), r)?;
    }
    if let Some(a) = &target.attestation {
        check_persisted_string(&format!("{id}.attestation"), a)?;
    }
    if let Some(ob) = &target.owned_by {
        check_persisted_string(&format!("{id}.owned_by.owner"), &ob.owner)?;
        check_persisted_string(&format!("{id}.owned_by.reason"), &ob.reason)?;
    }
    for (i, a) in target.acceptance.iter().enumerate() {
        check_persisted_string(&format!("{id}.acceptance[{i}]"), a)?;
    }
    for (i, t) in target.tags.iter().enumerate() {
        check_persisted_string(&format!("{id}.tags[{i}]"), t)?;
    }
    for (i, e) in target.cross_depends.iter().enumerate() {
        if let Some(n) = &e.note {
            check_persisted_string(&format!("{id}.cross_depends[{i}].note"), n)?;
        }
    }
    for (i, e) in target.cross_enables.iter().enumerate() {
        if let Some(n) = &e.note {
            check_persisted_string(&format!("{id}.cross_enables[{i}].note"), n)?;
        }
    }
    Ok(())
}

/// Discover the `bullseye.yaml` path for `cwd` without loading its
/// contents. Mutating handlers call this first so they can enter the
/// locked read-modify-write block without holding the parse cache's
/// copy across the lock boundary.
fn discover_path(cwd: &str) -> Result<std::path::PathBuf, CallToolError> {
    let dir = Path::new(cwd);
    store::discover_anywhere(dir).ok_or_else(|| tool_err(no_targets_file_message(dir)))
}

/// Refuse the mutation when the repo containing `targets_path` is in
/// a state that would silently lose the write (submodule clone,
/// detached HEAD). See [`crate::repo_guard`] for the full rationale
/// and the two unsafe states. `cwd` is the caller-supplied working
/// directory, used only in the error message — the structural check
/// runs against the *repo containing* `targets_path`, not `cwd`,
/// because `cwd` may sit deeper in the tree.
pub(crate) fn ensure_mutation_allowed(targets_path: &Path, cwd: &str) -> Result<(), CallToolError> {
    let repo_root = targets_path.parent().unwrap_or(Path::new("."));
    repo_guard::check_mutation_allowed(repo_root)
        .map_err(|guard| tool_err(guard.message(Path::new(cwd))))?;
    if store::persist_enabled_for(targets_path) {
        let ref_name = crate::commit_mode::integration_ref_name();
        repo_guard::check_commit_mode_integration_ref(repo_root, &ref_name)
            .map_err(|guard| tool_err(guard.message(Path::new(cwd))))?;
    }
    Ok(())
}

// ─── Core surface (🎯T45) ─────────────────────────────────────────────

/// Discover / init / session snapshot.
pub fn handle_open(t: crate::tools::OpenTool) -> ToolResult {
    let dir = Path::new(&t.cwd);
    if store::discover_anywhere(dir).is_some() {
        return handle_startup_context(crate::tools::StartupContextTool {
            cwd: t.cwd,
            recent_days: t.recent_days,
        });
    }
    // Create when per-call location is set, or when server default_location
    // can supply one (🎯T61). Otherwise probe-only → not_initialized.
    let can_create = t
        .location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
        || config::default_location().is_some();
    if can_create {
        handle_init(crate::tools::InitTool {
            cwd: t.cwd.clone(),
            location: t.location,
            project_name: t.project_name,
        })?;
        return handle_startup_context(crate::tools::StartupContextTool {
            cwd: t.cwd,
            recent_days: t.recent_days,
        });
    }
    coded_err(api::ErrorCode::NotInitialized, no_targets_file_message(dir))
}

/// Unified read path.
pub fn handle_query(t: crate::tools::QueryTool) -> ToolResult {
    let view = t.view.as_deref().unwrap_or("context");
    let format = t.format.as_deref().unwrap_or("text");
    if !matches!(format, "text" | "json") {
        return coded_err(api::ErrorCode::InvalidArgs, "format must be text or json");
    }
    if t.model_class.is_some() && view != "frontier" {
        return coded_err(
            api::ErrorCode::InvalidArgs,
            "model_class requires view=frontier",
        );
    }
    if format == "json" && !matches!(view, "frontier" | "target") {
        return coded_err(
            api::ErrorCode::InvalidArgs,
            "format=json requires view=target or frontier",
        );
    }
    if view == "frontier" || format == "json" {
        return handle_model_query(&t);
    }
    match view {
        "context" => handle_startup_context(crate::tools::StartupContextTool {
            cwd: t.cwd,
            recent_days: t.recent_days,
        }),
        "target" => {
            let id = t.id.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "view=target requires `id`",
                ))
            })?;
            handle_get(crate::tools::GetTool { cwd: t.cwd, id })
        }
        "list" => handle_list(crate::tools::ListTool {
            cwd: t.cwd,
            filter: t.filter.unwrap_or_else(|| "active".to_string()),
        }),
        "summary" => handle_summary(crate::tools::SummaryTool {
            cwd: t.cwd,
            momentum: t.momentum,
            frontier_details: t.frontier_details,
        }),
        "graph" => handle_graph(crate::tools::GraphTool {
            cwd: t.cwd,
            scope: t.scope,
            nodes: t.nodes,
            seeds: t.seeds,
            expand: t.expand,
        }),
        "validate" => handle_validate(crate::tools::ValidateTool { cwd: t.cwd }),
        other => coded_err(
            api::ErrorCode::InvalidArgs,
            format!(
                "unknown view: {other} (use context, frontier, target, list, summary, graph, validate)"
            ),
        ),
    }
}

/// Machine-readable preference contract, sharing graph computation with the text views.
fn handle_model_query(t: &crate::tools::QueryTool) -> ToolResult {
    let available: Option<crate::models::ModelClass> = t
        .model_class
        .as_ref()
        .map(|s| serde_json::from_value(serde_json::Value::String(s.clone())))
        .transpose()
        .map_err(|e| tool_err(format!("invalid model_class: {e}")))?;
    let (path, file) = load_file(&t.cwd)?;
    let json = t.format.as_deref() == Some("json");
    if t.view.as_deref() == Some("target") {
        let id =
            t.id.as_ref()
                .ok_or_else(|| tool_err("view=target requires id"))?;
        if let Some(failure) = file.load_parse_failures.get(id) {
            return coded_err(api::ErrorCode::Validation, format!("🎯{id}: {failure}"));
        }
        let target = file
            .targets
            .get(id)
            .ok_or_else(|| tool_err(format!("target {id} not found")))?;
        return text_result(serde_json::to_string(&serde_json::json!({"file": path, "id": id, "target": target,
            "issues": graph::validate_issues(&file).iter().filter(|i| &i.target == id).map(ToString::to_string).collect::<Vec<_>>()
        })).map_err(|e| tool_err(e.to_string()))?);
    }
    let tolerant = graph::frontier_tolerant(&file);
    let ranked = graph::rank_frontier(&file, &tolerant.targets);
    let selected: Vec<_> = ranked
        .iter()
        .filter(|rf| {
            available.is_none_or(|class| {
                file.targets[&rf.target.id]
                    .models
                    .as_ref()
                    .is_none_or(|m| m.accepts(class))
            })
        })
        .collect();
    if json {
        return text_result(serde_json::to_string(&serde_json::json!({
            "file": path,
            "targets": selected.iter().map(|rf| serde_json::json!({"id": rf.target.id, "fanout": rf.fanout, "target": file.targets[&rf.target.id]})).collect::<Vec<_>>(),
            "issues": tolerant.issues.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "excluded": tolerant.excluded,
        })).map_err(|e| tool_err(e.to_string()))?);
    }
    let mut out = format!("# Frontier\nFile: {}\n\n", path.display());
    out.push_str(&graph::degraded_read_banner(&tolerant));
    out.push_str(graph::REPO_SCOPE_BANNER);
    if let Some(class) = available {
        out.push_str(&format!(
            "Available executor class: {} (minimum capability filter)\n\n",
            serde_json::to_value(class)
                .expect("enum serializes")
                .as_str()
                .expect("enum string")
        ));
    }
    if selected.is_empty() {
        out.push_str("(no targets ready for work)\n");
    }
    for rf in &selected {
        let ft = rf.target;
        out.push_str(&format!(
            "🎯{} {}  [{:?}] — fanout={}\n",
            ft.id, ft.name, ft.status, rf.fanout
        ));
        if !ft.tags.is_empty() {
            out.push_str(&format!("  tags: {}\n", ft.tags.join(", ")));
        }
        crate::models::render_preferences(&mut out, file.targets[&ft.id].models.as_ref());
        out.push('\n');
    }
    out.push_str(&format!("{} target(s) ready for work", selected.len()));
    text_result(out)
}

/// Build and run a single-target apply, reporting `op` in the envelope.
/// The `commit` verbs are sugar: each assembles the fragment its name
/// implies and hands it to the one engine (🎯T76).
fn commit_sugar(
    cwd: &str,
    id: String,
    frag: crate::apply::Fragment,
    op: &str,
    base: Option<String>,
) -> ToolResult {
    commit_sugar_adopting(cwd, id, frag, op, false, base)
}

/// [`commit_sugar`] carrying the 🎯T86 adoption acknowledgement through to
/// `apply`, which owns the rollout gate.
fn commit_sugar_adopting(
    cwd: &str,
    id: String,
    frag: crate::apply::Fragment,
    op: &str,
    adopt_command_checks: bool,
    base: Option<String>,
) -> ToolResult {
    let mut targets = std::collections::BTreeMap::new();
    targets.insert(id, frag);
    apply_request_as(
        cwd,
        crate::apply::ApplyRequest {
            base,
            targets,
            adopt_command_checks,
            ..Default::default()
        },
        op,
    )
}

/// Required `id` for the verbs that address an existing target.
fn require_id(id: Option<String>, op: &str) -> Result<String, CallToolError> {
    id.ok_or_else(|| {
        tool_err(api::format_error(
            api::ErrorCode::InvalidArgs,
            format!("op={op} requires `id`"),
        ))
    })
}

/// Unified mutation path: the named verbs, each sugar over `apply`.
pub fn handle_commit(t: crate::tools::CommitTool) -> ToolResult {
    if t.models.is_some() && t.op != "track" {
        return coded_err(api::ErrorCode::InvalidArgs, "models requires op=track");
    }
    if t.op == "migrate-model-tags" && (t.id.is_some() || t.child_of.is_some()) {
        return coded_err(
            api::ErrorCode::InvalidArgs,
            "migrate-model-tags is ledger-wide; omit id and child_of",
        );
    }
    match t.op.as_str() {
        "migrate-model-tags" => {
            let path = discover_path(&t.cwd)?;
            ensure_mutation_allowed(&path, &t.cwd)?;
            let changed = store::with_locked_mutation(&path, |file| {
                let changed = crate::models::migrate_tags(file, t.adopt_model_preferences)?;
                let issues = graph::validate_blocking(file);
                if !issues.is_empty() {
                    return Err(api::CodedError::new(
                        api::ErrorCode::Validation,
                        issues.join("\n"),
                    ));
                }
                Ok::<_, api::CodedError>(changed)
            })
            .map_err(mutation_tool_err)?;
            mutation_text(
                &path,
                "migrate-model-tags",
                &[],
                &changed,
                format!(
                    "Migrated model/review tags on {} target(s); lifecycle and prose preserved.",
                    changed.len()
                ),
            )
        }
        "track" => handle_track(
            crate::tools::PutTool {
                reason: t.reason.clone(),
                cwd: t.cwd,
                id: t.id,
                child_of: t.child_of,
                name: t.name,
                value: t.value,
                cost: t.cost,
                acceptance: t.acceptance,
                checks: t.checks,
                adopt_command_checks: t.adopt_command_checks,
                context: t.context,
                status: t.status,
                depends_on: t.depends_on,
                blocks: t.blocks,
                origin: t.origin,
                tags: t.tags,
            },
            t.due.as_deref(),
            t.models.as_deref(),
            t.adopt_model_preferences,
        ),
        "block" => {
            let id = t.id.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=block requires `id` (the blocking target)",
                ))
            })?;
            let blocks = t.blocks.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=block requires `blocks` (targets that gain this dependency)",
                ))
            })?;
            handle_put(crate::tools::PutTool {
                reason: None,
                cwd: t.cwd,
                id: Some(id),
                child_of: None,
                name: None,
                value: None,
                cost: None,
                acceptance: None,
                checks: None,
                adopt_command_checks: false,
                context: None,
                status: None,
                depends_on: None,
                blocks: Some(blocks),
                origin: None,
                tags: None,
            })
        }
        "split" => {
            let parent = t.parent.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=split requires `parent`",
                ))
            })?;
            let mode = t.mode.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=split requires `mode` (add, aggregate, retire)",
                ))
            })?;
            let children = t.children.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=split requires non-empty `children`",
                ))
            })?;
            handle_subdivide(crate::tools::SubdivideTool {
                cwd: t.cwd,
                parent,
                mode,
                children,
                retire_reason: t.retire_reason,
                tail: t.tail,
            })
        }
        "achieve" => {
            let id = require_id(t.id, "achieve")?;
            let attestation = t.attestation.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=achieve requires non-empty `attestation` — a short note on how you \
                     believe the target is met (SHA, test name, persona oracle, owner smoke, \
                     residual risk). Not formal proof.",
                ))
            })?;
            commit_sugar(
                &t.cwd,
                id,
                crate::apply::Fragment {
                    status: Some("achieved".to_string()),
                    attestation: Some(attestation),
                    actual_cost: t.actual_cost,
                    ..Default::default()
                },
                "achieve",
                t.base.clone(),
            )
        }
        "defer" => {
            let id = require_id(t.id, "defer")?;
            let reason = t.reason.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=defer requires non-empty `reason`",
                ))
            })?;
            commit_sugar(
                &t.cwd,
                id,
                crate::apply::Fragment {
                    status: Some("set_aside".to_string()),
                    reason: Some(reason),
                    ..Default::default()
                },
                "defer",
                None,
            )
        }
        "reopen" => {
            let id = require_id(t.id, "reopen")?;
            let reason = t.reason.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=reopen requires non-empty `reason`",
                ))
            })?;
            let result = commit_sugar(
                &t.cwd,
                id.clone(),
                crate::apply::Fragment {
                    if_status: Some("achieved".to_string()),
                    status: Some("converging".to_string()),
                    reason: Some(reason),
                    ..Default::default()
                },
                "reopen",
                None,
            );
            // The engine reports a generic precondition failure; this
            // verb has always explained the specific case, so restore
            // its wording rather than regress the message.
            result.map_err(|e| {
                let msg = e.to_string();
                if msg.contains("requires it to be Achieved") {
                    tool_err(api::format_error(
                        api::ErrorCode::Conflict,
                        format!(
                            "🎯{id} is not Achieved — `bullseye_revert` re-opens \
                             previously-retired targets. To resume a set-aside target, or to \
                             move an active one backwards, use `bullseye_apply` with \
                             `status: identified` and a `reason`."
                        ),
                    ))
                } else {
                    e
                }
            })
        }
        "assign" => {
            let id = require_id(t.id, "assign")?;
            let owner = t.owner.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=assign requires `owner`",
                ))
            })?;
            let reason = t.reason.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=assign requires non-empty `reason`",
                ))
            })?;
            commit_sugar(
                &t.cwd,
                id,
                crate::apply::Fragment {
                    owner: Some(owner),
                    reason: Some(reason),
                    ..Default::default()
                },
                "assign",
                None,
            )
        }
        "unassign" => {
            let id = require_id(t.id, "unassign")?;
            commit_sugar(
                &t.cwd,
                id,
                crate::apply::Fragment {
                    clear: Some(vec!["owner".to_string()]),
                    ..Default::default()
                },
                "unassign",
                None,
            )
        }
        "postpone" => handle_postpone(&t),
        "wake" => {
            let id = require_id(t.id, "wake")?;
            commit_sugar(
                &t.cwd,
                id,
                crate::apply::Fragment {
                    clear: Some(vec![
                        "postponed_until".to_string(),
                        "postpone_predicate".to_string(),
                    ]),
                    ..Default::default()
                },
                "wake",
                None,
            )
        }
        "rehash" => {
            let reason = t.reason.ok_or_else(|| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    "op=rehash requires non-empty `reason` (audit trail for authorized direct edit)",
                ))
            })?;
            handle_rehash(&t.cwd, &reason)
        }
        other => coded_err(
            api::ErrorCode::InvalidArgs,
            format!(
                "unknown op: {other} (use track, block, split, achieve, defer, reopen, assign, unassign, postpone, wake, rehash, migrate-model-tags)"
            ),
        ),
    }
}

fn handle_postpone(t: &crate::tools::CommitTool) -> ToolResult {
    let id = t.id.clone().ok_or_else(|| {
        tool_err(api::format_error(
            api::ErrorCode::InvalidArgs,
            "op=postpone requires `id`",
        ))
    })?;
    let until = match t
        .postponed_until
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => Some(
            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| {
                tool_err(api::format_error(
                    api::ErrorCode::InvalidArgs,
                    format!("postponed_until must be YYYY-MM-DD: {e}"),
                ))
            })?,
        ),
        None => None,
    };
    let pred = t
        .postpone_predicate
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if until.is_none() && pred.is_none() {
        return coded_err(
            api::ErrorCode::InvalidArgs,
            "op=postpone requires postponed_until and/or postpone_predicate",
        );
    }
    // postpone replaces the whole wake condition rather than merging
    // into it, so whichever half was not supplied is cleared.
    let mut clear = Vec::new();
    if until.is_none() {
        clear.push("postponed_until".to_string());
    }
    if pred.is_none() {
        clear.push("postpone_predicate".to_string());
    }
    commit_sugar(
        &t.cwd,
        id,
        crate::apply::Fragment {
            postponed_until: until,
            postpone_predicate: pred,
            clear: (!clear.is_empty()).then_some(clear),
            ..Default::default()
        },
        "postpone",
        None,
    )
}

fn handle_rehash(cwd: &str, reason: &str) -> ToolResult {
    let path = discover_path(cwd)?;
    ensure_mutation_allowed(&path, cwd)?;
    let reason = reason.trim();
    if reason.is_empty() {
        return coded_err(
            api::ErrorCode::InvalidArgs,
            "op=rehash requires non-empty reason",
        );
    }
    check_persisted_string("reason", reason).map_err(tool_err)?;
    // Parse without heal, then heal explicitly so `changed:` names every
    // target whose record is normalised (🎯T82). Use the locked path so
    // rehash cannot clobber concurrent writers (🎯T96 / jevons 🎯T1138).
    let (changed, hash) = store::with_locked_mutation(&path, |file| {
        let before = file.targets.clone();
        crate::schema::heal_status_scoped_residue(file);
        let changed = store::targets_differing(&before, &file.targets);
        let hash = store::compute_content_hash(file);
        Ok::<_, api::CodedError>((changed, hash))
    })
    .map_err(mutation_tool_err)?;
    let front = api::frontier_ids_from_path(&path);
    text_result(api::format_mutation_result(
        "rehash",
        &[],
        &changed,
        &front,
        &path,
        &format!(
            "Recomputed content_hash=sha256:{hash} after authorized direct edit.
Reason: {reason}"
        ),
    ))
}

/// Plan-only check expansion (rename of verify semantics).
pub fn handle_plan_checks(t: crate::tools::PlanChecksTool) -> ToolResult {
    handle_verify(crate::tools::VerifyTool {
        cwd: t.cwd,
        id: t.id,
    })
}

// ─── Compatibility shims & extended tools ─────────────────────────────

pub fn handle_list(t: crate::tools::ListTool) -> ToolResult {
    let (path, file) = load_file(&t.cwd)?;

    let targets: Vec<(&str, &Target)> = match t.filter.as_str() {
        "active" => file.active().into_iter().collect(),
        "achieved" => file.achieved().into_iter().collect(),
        "set_aside" => file.set_aside().into_iter().collect(),
        "all" => file.targets.iter().map(|(k, v)| (k.as_str(), v)).collect(),
        other => {
            return err(format!(
                "unknown filter: {other} (use active, achieved, set_aside, all)"
            ));
        }
    };

    let mut sorted: Vec<_> = targets;
    sorted.sort_by(|a, b| a.0.cmp(b.0));

    let include_parse_failures = matches!(t.filter.as_str(), "active" | "all");
    let mut row_ids: std::collections::BTreeSet<String> =
        sorted.iter().map(|(id, _)| (*id).to_string()).collect();
    if include_parse_failures {
        row_ids.extend(file.load_parse_failures.keys().cloned());
    }

    // 🎯T64: list answers regardless of validation state, but an
    // invalid target is called out inline so a reader who never runs
    // `view=validate` still sees it.
    let mut issues_by_target: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for issue in graph::validate_issues(&file) {
        issues_by_target
            .entry(issue.target)
            .or_default()
            .push(issue.message);
    }

    let mut out = format!("# Targets ({})\nFile: {}\n\n", t.filter, path.display());
    for id in &row_ids {
        if let Some(target) = file.targets.get(id) {
            out.push_str(&format!(
                "🎯{id} {name}\n  status: {status:?}  value: {v}, cost: {c}\n",
                name = target.name,
                status = target.status,
                v = target.value,
                c = target.cost,
            ));
            if !target.status.is_terminal() {
                let blockers = graph::open_blockers(&file, target);
                if !blockers.is_empty() {
                    out.push_str(&format!(
                        "  BLOCKED — not workable until achieved: {}\n",
                        blockers
                            .iter()
                            .map(|b| format!("🎯{b}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            if let Some(due) = target.due {
                out.push_str(&format!("  due: {due}\n"));
            }
            if let Some(reason) = &target.set_aside_reason {
                out.push_str(&format!("  reason: {reason}\n"));
            }
            if let Some(att) = &target.attestation {
                out.push_str(&format!("  attestation: {att}\n"));
            }
            if !target.tags.is_empty() {
                out.push_str(&format!("  tags: {}\n", target.tags.join(", ")));
            }
        } else {
            out.push_str(&format!("🎯{id}\n  status: (schema parse failed)\n"));
        }
        for message in issues_by_target.get(id).into_iter().flatten() {
            out.push_str(&format!("  INVALID: {message}\n"));
        }
        out.push('\n');
    }
    out.push_str(&format!("{} target(s)", row_ids.len()));

    text_result(out)
}

fn handle_get(t: crate::tools::GetTool) -> ToolResult {
    let (_path, file) = load_file(&t.cwd)?;

    if let Some(message) = file.load_parse_failures.get(&t.id) {
        return text_result(format!(
            "🎯{id}\n\nINVALID:\n- schema parse: {message}\n",
            id = t.id,
            message = message,
        ));
    }

    let target = file
        .targets
        .get(&t.id)
        .ok_or_else(|| tool_err(format!("target {} not found", t.id)))?;

    let yaml = serde_yaml_ng::to_string(target).map_err(|e| tool_err(e.to_string()))?;
    // 🎯T64: a single-target read always answers. Errors on *this*
    // target are appended as a note; errors elsewhere are irrelevant here.
    // 🎯T80: lead with workability. `status: identified` on a blocked
    // target reads as "ready to start", which is how a dependency chain
    // gets skipped — the reader would otherwise have to fetch every
    // entry in depends_on and compare statuses to learn otherwise.
    let blockers = if target.status.is_terminal() {
        Vec::new()
    } else {
        graph::open_blockers(&file, target)
    };
    let banner = if blockers.is_empty() {
        String::new()
    } else {
        format!(
            "\n⛔ BLOCKED — do not work this target yet.\n\
             Open blocker(s) that must be achieved or set_aside first: {}\n\
             `depends_on` is a hard edge: bullseye refuses to record this target as\n\
             achieved while they are open. Work the blockers, or drop the edge if it\n\
             no longer holds.\n",
            blockers
                .iter()
                .map(|b| format!("🎯{b}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut out = format!("🎯{} {}\n{banner}\n{yaml}", t.id, target.name);
    let own_issues: Vec<String> = graph::validate_issues(&file)
        .into_iter()
        .filter(|i| i.target == t.id)
        .map(|i| i.message)
        .collect();
    if !own_issues.is_empty() {
        out.push_str(&format!("\nINVALID:\n- {}\n", own_issues.join("\n- ")));
    }
    text_result(out)
}

pub fn handle_put(t: crate::tools::PutTool) -> ToolResult {
    handle_track(t, None, None, false)
}

/// `track` with the commit-only `due` parameter (🎯T116): `None` leaves
/// the date alone, an empty string clears it, anything else must be a
/// calendar date.
fn handle_track(
    t: crate::tools::PutTool,
    due: Option<&str>,
    models: Option<&str>,
    adopt_model_preferences: bool,
) -> ToolResult {
    // Sugar over `apply` (🎯T76). `track` was always an upsert; the
    // engine is now the only thing that knows how to perform one, so
    // this reduces to naming the target and forwarding the fields.
    if t.id.is_some() && t.child_of.is_some() {
        return coded_err(
            api::ErrorCode::InvalidArgs,
            "`id` and `child_of` are mutually exclusive — provide `id` only when the exact \
             target ID is intentional, or omit it and set `child_of` to let Bullseye \
             allocate the next child",
        );
    }
    // A key beginning with `_` asks the engine to allocate; an explicit
    // id addresses that target directly.
    let key = t.id.clone().unwrap_or_else(|| "_new".to_string());
    let checks = match parse_checks_param(t.checks.as_deref()) {
        Ok(c) => c,
        Err(e) => return coded_err(api::ErrorCode::InvalidArgs, e),
    };
    let frag = crate::apply::Fragment {
        name: t.name,
        status: t.status,
        value: t.value,
        cost: t.cost,
        acceptance: t.acceptance,
        checks,
        context: t.context,
        tags: t.tags,
        depends_on: t.depends_on,
        blocks: t.blocks,
        origin: t.origin,
        child_of: t.child_of,
        reason: t.reason,
        ..Default::default()
    };
    let mut frag = frag;
    if let Some(raw) = models {
        if raw.trim().is_empty() {
            frag.clear
                .get_or_insert_with(Vec::new)
                .push("models".into());
        } else {
            frag.models = Some(
                serde_yaml_ng::from_str(raw)
                    .map_err(|e| tool_err(format!("invalid models block: {e}")))?,
            );
        }
    }
    match due.map(str::trim) {
        None => {}
        Some("") => frag.clear.get_or_insert_with(Vec::new).push("due".into()),
        Some(s) => {
            frag.due = Some(
                chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| {
                    tool_err(api::format_error(
                        api::ErrorCode::InvalidArgs,
                        format!("due must be YYYY-MM-DD: {e}"),
                    ))
                })?,
            )
        }
    }
    apply_request_as(
        &t.cwd,
        crate::apply::ApplyRequest {
            targets: std::collections::BTreeMap::from([(key, frag)]),
            adopt_command_checks: t.adopt_command_checks,
            adopt_model_preferences,
            ..Default::default()
        },
        "track",
    )
}

/// Parse the `checks` tool parameter (🎯T83).
///
/// Taken as a string rather than a typed list because MCP tool schemas
/// are flat, and a check is a tagged union. YAML is accepted, which
/// makes JSON work too — every JSON document is valid YAML — so callers
/// can paste either the ledger form or a JSON literal.
///
/// An empty string clears the list, matching how the other
/// list-replacing fields behave.
fn parse_checks_param(raw: Option<&str>) -> Result<Option<Vec<crate::schema::Check>>, String> {
    let Some(raw) = raw else { return Ok(None) };
    if raw.trim().is_empty() {
        return Ok(Some(Vec::new()));
    }
    serde_yaml_ng::from_str::<Vec<crate::schema::Check>>(raw)
        .map(Some)
        .map_err(|e| {
            format!(
                "`checks` must be a YAML or JSON list of check objects \
             (e.g. [{{command: {{run: \"cargo test --workspace\"}}}}]): {e}"
            )
        })
}

pub fn handle_retire(t: crate::tools::RetireTool) -> ToolResult {
    let path = discover_path(&t.cwd)?;
    ensure_mutation_allowed(&path, &t.cwd)?;

    // Write-boundary guards (🎯T20 / 🎯T40) before trim/empty check.
    check_explicit_target_id("id", &t.id).map_err(tool_err)?;
    check_persisted_string("attestation", &t.attestation).map_err(tool_err)?;

    let attestation = match crate::apply::normalize_attestation(&t.attestation) {
        Ok(a) => a,
        Err(msg) => {
            return Err(tool_err(api::format_error(
                api::ErrorCode::InvalidArgs,
                msg,
            )));
        }
    };

    // Already-achieved is a no-op report (agents-guide), not a second
    // write. Check before apply so a leftover `actual_cost` cannot
    // trip 🎯T8 immutability on an idempotent retire.
    let file = store::load(&path).map_err(|e| tool_err(e.to_string()))?;
    match file.targets.get(&t.id) {
        None => {
            return Err(tool_err(api::format_error(
                api::ErrorCode::NotFound,
                format!("target {} not found", t.id),
            )));
        }
        Some(existing) if existing.status == Status::Achieved => {
            return text_result(format!("🎯{} is already achieved", t.id));
        }
        Some(_) => {}
    }

    // One engine: same fragment as `op=achieve`, so 🎯T79's
    // refuse_open_dependencies binds here too (Fable F1).
    commit_sugar(
        &t.cwd,
        t.id,
        crate::apply::Fragment {
            status: Some("achieved".to_string()),
            attestation: Some(attestation),
            actual_cost: t.actual_cost,
            ..Default::default()
        },
        "achieve",
        t.base.clone(),
    )
}

/// Re-open a previously-retired target (🎯T25). Replaces the v4
/// verify→rework retry-budget loop. Refuses to revert a target that
/// is not currently achieved — the operation is achievement-only.
/// To resume a set-aside target, or to move an active one backwards,
/// use `bullseye_apply` with `status: identified` and a `reason`.
pub fn handle_revert(t: crate::tools::RevertTool) -> ToolResult {
    let path = discover_path(&t.cwd)?;
    ensure_mutation_allowed(&path, &t.cwd)?;

    // Write-boundary guards (🎯T20 / 🎯T40). Validate before
    // trim/empty check so a reason that's "just a leaked tag" or
    // control byte reports the actionable corruption.
    check_explicit_target_id("id", &t.id).map_err(tool_err)?;
    check_persisted_string("reason", &t.reason).map_err(tool_err)?;

    let reason = t.reason.trim().to_string();
    if reason.is_empty() {
        return Err(tool_err(
            "bullseye_revert requires a non-empty `reason` describing what changed since \
             retirement (e.g. \"regression detected in CI run 42\", \"acceptance criterion \
             #3 was never actually checked\")."
                .to_string(),
        ));
    }

    let result = store::with_locked_mutation(&path, |file| {
        ops::revert(file, &t.id, &reason).map_err(|e| api::CodedError::new(e.code(), e.to_string()))
    })
    .map_err(mutation_tool_err)?;

    let body = format!(
        "Reverted 🎯{} \"{}\" — status moved Achieved → Converging.\nReason: {reason}\nFile: {}",
        t.id,
        result.name,
        path.display(),
    );
    mutation_text(
        &path,
        "reopen",
        std::slice::from_ref(&t.id),
        std::slice::from_ref(&t.id),
        body,
    )
}

/// Set a target aside (🎯T18). Distinct from retirement: the target
/// is not delivered, but it is removed from the active set / frontier
/// and unblocks its dependents the same way an achieved target would.
/// Requires a non-empty trimmed `reason`. Refuses to set aside a
/// target that is already achieved (would be lying about delivery)
/// or already set aside with the same reason (no-op).
pub fn handle_set_aside(t: crate::tools::SetAsideTool) -> ToolResult {
    let path = discover_path(&t.cwd)?;
    ensure_mutation_allowed(&path, &t.cwd)?;

    // Write-boundary guards (🎯T20 / 🎯T40). Validate before
    // trim/empty check so a reason that's "just a leaked tag" or
    // control byte reports the actionable corruption.
    check_explicit_target_id("id", &t.id).map_err(tool_err)?;
    check_persisted_string("reason", &t.reason).map_err(tool_err)?;

    let reason = t.reason.trim().to_string();
    if reason.is_empty() {
        return Err(tool_err(
            "bullseye_set_aside requires a non-empty `reason` describing why the target is being \
             parked / deferred / wont-fixed (e.g. \"deferred to v2.0\", \"won't fix — superseded \
             by 🎯T57\")."
                .to_string(),
        ));
    }

    let outcome = store::with_locked_mutation(&path, |file| {
        ops::set_aside(file, &t.id, &reason)
            .map_err(|e| api::CodedError::new(e.code(), e.to_string()))
    })
    .map_err(mutation_tool_err)?;

    match outcome {
        ops::SetAsideOutcome::AlreadyAchieved => Err(tool_err(format!(
            "🎯{id} is already achieved — `bullseye_set_aside` is for targets that were not \
             delivered. To revise the achievement record, reopen it and patch in one \
             `bullseye_apply`: `targets: {{{id}: {{status: identified, reason: <why>, \
             ...}}}}`.",
            id = t.id,
        ))),
        ops::SetAsideOutcome::AlreadySetAside { existing_reason } => text_result(format!(
            "🎯{id} is already set aside.\nExisting reason: {existing_reason}\nNew reason \
             (not applied): {reason}",
            id = t.id,
        )),
        ops::SetAsideOutcome::SetAside { name, prior } => {
            let out = format!(
                "Set aside 🎯{id} \"{name}\" (was {prior:?})\nReason: {reason}",
                id = t.id,
            );
            mutation_text(
                &path,
                "defer",
                std::slice::from_ref(&t.id),
                std::slice::from_ref(&t.id),
                out,
            )
        }
    }
}

/// Split a parent target into children with one of three dependent
/// -rewiring modes (🎯T27.1). See `ops::subdivide` for full semantics.
pub fn handle_subdivide(t: crate::tools::SubdivideTool) -> ToolResult {
    let path = discover_path(&t.cwd)?;
    ensure_mutation_allowed(&path, &t.cwd)?;

    // Write-boundary guards (🎯T20 / 🎯T40): every caller-controlled
    // string, including those nested inside child specs, must be clean
    // before we enter the locked mutation.
    check_explicit_target_id("parent", &t.parent).map_err(tool_err)?;
    check_persisted_string("mode", &t.mode).map_err(tool_err)?;
    if let Some(s) = &t.retire_reason {
        check_persisted_string("retire_reason", s).map_err(tool_err)?;
    }
    if let Some(items) = &t.tail {
        for (j, s) in items.iter().enumerate() {
            check_explicit_target_id(&format!("tail[{j}]"), s).map_err(tool_err)?;
        }
    }
    for (idx, child) in t.children.iter().enumerate() {
        if let Some(s) = &child.id {
            check_explicit_target_id(&format!("children[{idx}].id"), s).map_err(tool_err)?;
        }
        check_persisted_string(&format!("children[{idx}].name"), &child.name).map_err(tool_err)?;
        for (j, a) in child.acceptance.iter().enumerate() {
            check_persisted_string(&format!("children[{idx}].acceptance[{j}]"), a)
                .map_err(tool_err)?;
        }
        if let Some(s) = &child.context {
            check_persisted_string(&format!("children[{idx}].context"), s).map_err(tool_err)?;
        }
        if let Some(items) = &child.tags {
            for (j, s) in items.iter().enumerate() {
                check_persisted_string(&format!("children[{idx}].tags[{j}]"), s)
                    .map_err(tool_err)?;
            }
        }
        if let Some(items) = &child.depends_on {
            for (j, s) in items.iter().enumerate() {
                check_explicit_target_id(&format!("children[{idx}].depends_on[{j}]"), s)
                    .map_err(tool_err)?;
            }
        }
    }

    let mode = ops::SubdivideMode::parse(&t.mode).map_err(tool_err)?;

    let child_specs: Vec<ops::ChildSpec> = t
        .children
        .into_iter()
        .map(|c| ops::ChildSpec {
            id: c.id,
            name: c.name,
            acceptance: c.acceptance,
            context: c.context,
            tags: c.tags,
            depends_on: c.depends_on,
        })
        .collect();
    let retire_reason = t.retire_reason.clone();
    let tail = t.tail.clone();

    let _allocation_lock = store::acquire_allocation_lock(&path).map_err(mutation_tool_err)?;
    // 🎯T28: pull historical IDs from git before entering the locked
    // mutation so sub-target auto-assignment sees every slot ever
    // taken across branches, not just the current tree.
    let scan = match id_alloc::scan_ids(&path) {
        Ok(s) => s,
        Err(e) => return coded_err(e.code(), e.to_string()),
    };
    let historical = &scan.ids;

    let gate_store =
        crate::gatecheck::FsGateStore::new(path.parent().unwrap_or_else(|| Path::new(".")));
    let result = store::with_locked_mutation(&path, |file| {
        // Retirement achieves the parent. Check its evidence before creating
        // children or rewiring dependencies, using the same verdict as achieve.
        let retire_reason = if mode == ops::SubdivideMode::Retire
            && let Ok(text) =
                crate::apply::normalize_attestation(retire_reason.as_deref().unwrap_or(""))
        {
            let verdict = crate::gatecheck::check_attestation(&text, &gate_store);
            if let crate::gatecheck::AchieveVerdict::Refused { reasons } = &verdict {
                return Err(api::CodedError::new(
                    api::ErrorCode::Validation,
                    format!(
                        "retire_reason cites a gate that does not hold — {}",
                        reasons.join("; ")
                    ),
                ));
            }
            Some(crate::gatecheck::persisted_attestation(&text, &verdict))
        } else {
            // Invalid reasons are still refused by ops before any mutation.
            // Leave their validation there to preserve structural diagnostics
            // (such as an empty tail) that precede the reason requirement.
            // Cloned because a commit-mode conflict re-runs this closure.
            retire_reason.clone()
        };
        ops::subdivide(
            file,
            &t.parent,
            mode,
            child_specs.clone(),
            retire_reason.as_deref(),
            tail.as_deref(),
            historical,
        )
        .map_err(|e| api::CodedError::new(e.code(), e.to_string()))
    })
    .map_err(mutation_tool_err)?;

    let mut out = format!(
        "Subdivided 🎯{parent} \"{name}\" — mode `{mode}`\nCreated: {created}",
        parent = result.parent_id,
        name = result.parent_name,
        mode = result.mode.as_str(),
        created = result
            .created_children
            .iter()
            .map(|id| format!("🎯{id}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    if !result.rewired_dependents.is_empty() {
        out.push_str(&format!(
            "\nRewired dependents: {}",
            result
                .rewired_dependents
                .iter()
                .map(|id| format!("🎯{id}"))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    if result.parent_status_changed {
        let new_status = match result.mode {
            ops::SubdivideMode::Aggregate => "converging",
            ops::SubdivideMode::Retire => "achieved",
            ops::SubdivideMode::Add => "(no change)",
        };
        out.push_str(&format!("\nParent status: {new_status}"));
    }
    for note in scan.notes() {
        out.push_str(&format!("\n{note}"));
    }
    out.push_str(&format!("\nFile: {}", path.display()));
    let mut ids = result.created_children.clone();
    ids.insert(0, result.parent_id.clone());
    let mut changed = result.created_children.clone();
    changed.push(result.parent_id.clone());
    changed.extend(result.rewired_dependents.iter().cloned());
    mutation_text(&path, "split", &ids, &changed, out)
}

fn handle_frontier(t: crate::tools::FrontierTool) -> ToolResult {
    handle_model_query(&crate::tools::QueryTool {
        model_class: None,
        format: None,
        cwd: t.cwd,
        view: Some("frontier".into()),
        id: None,
        filter: None,
        recent_days: None,
        momentum: None,
        frontier_details: None,
        scope: None,
        nodes: None,
        seeds: None,
        expand: None,
    })
}

fn handle_validate(t: crate::tools::ValidateTool) -> ToolResult {
    let (path, file) = load_file(&t.cwd)?;

    let errors = graph::validate_blocking(&file);
    let warnings = graph::validate_warnings(&file);
    if errors.is_empty() && warnings.is_empty() {
        return text_result(format!(
            "Valid: {} ({} targets)",
            path.display(),
            file.targets.len()
        ));
    }
    let mut out = format!("# Validation report for {}\n", path.display());
    if !errors.is_empty() {
        out.push_str(&format!(
            "\n## Errors (block frontier/convergence)\n\n{}\n",
            errors.join("\n")
        ));
    }
    if !warnings.is_empty() {
        out.push_str(&format!(
            "\n## Warnings (advisory; non-blocking)\n\n{}\n",
            warnings.join("\n")
        ));
    }
    text_result(out)
}

fn handle_graph(t: crate::tools::GraphTool) -> ToolResult {
    let (_path, file) = load_file(&t.cwd)?;
    let opts = mermaid_opts_from_params(t.scope.as_deref(), t.nodes, t.seeds, t.expand)
        .map_err(tool_err)?;
    let mermaid = graph::mermaid_with_opts(&file, &opts);
    text_result(format!("```mermaid\n{mermaid}\n```"))
}

/// Build [`graph::MermaidOpts`] from MCP/CLI graph params (🎯T57).
fn mermaid_opts_from_params(
    scope: Option<&str>,
    nodes: Option<Vec<String>>,
    seeds: Option<Vec<String>>,
    expand: Option<Vec<String>>,
) -> Result<graph::MermaidOpts, String> {
    let scope = match scope {
        Some(s) => graph::MermaidScope::parse(s)?,
        None => graph::MermaidScope::default(),
    };
    let expand = match expand {
        Some(parts) if !parts.is_empty() => {
            let joined = parts.join(",");
            graph::MermaidExpand::parse_list(&joined)?
        }
        _ => graph::MermaidExpand::default(),
    };
    Ok(graph::MermaidOpts {
        scope,
        nodes: nodes.unwrap_or_default(),
        seeds: seeds.unwrap_or_default(),
        expand,
    })
}

pub fn handle_init(t: crate::tools::InitTool) -> ToolResult {
    let dir = Path::new(&t.cwd);

    // Per-call location overrides server default_location; omit both → prompt (🎯T61).
    let location = config::resolve_create_location(t.location.as_deref()).map_err(tool_err)?;

    // Refuse if a targets file already exists in *either* location.
    // Two files for the same repo would make discovery ambiguous; the
    // user must resolve before init can proceed.
    if let Some(existing) = store::discover_anywhere(dir) {
        return err(format!(
            "bullseye.yaml already exists at {} — use bullseye_put to add targets",
            existing.display(),
        ));
    }

    let project = t.project_name.unwrap_or_else(|| {
        dir.file_name()
            .map_or("my-project".into(), |n| n.to_string_lossy().into_owned())
    });

    // Guard 🎯T24 against the would-be repo root *before* writing the
    // file. For in-repo init, that's `dir`; for external init, the
    // shadow path isn't a git repo so the guard naturally passes.
    let probe_root = match location {
        Location::InRepo => dir.to_path_buf(),
        Location::External => store::target_path_for_new(dir, location)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dir.to_path_buf()),
    };
    repo_guard::check_mutation_allowed(&probe_root)
        .map_err(|guard| tool_err(guard.message(dir)))?;

    let path = store::create_at(dir, location, &project).map_err(tool_err)?;
    let _ = store::load(&path).map_err(|e| tool_err(e.to_string()))?;

    text_result(format!(
        "Created starter targets file at {} (location: {}).\n\
         Contains 1 sample target (🎯T1) — edit or replace it with your own.",
        path.display(),
        location.as_str(),
    ))
}

pub fn handle_import(t: crate::tools::ImportTool) -> ToolResult {
    let dir = Path::new(&t.cwd);

    // Same create-location resolution as init (🎯T61).
    let location = config::resolve_create_location(t.location.as_deref()).map_err(tool_err)?;

    // Refuse to overwrite unless force is set. Look in both locations
    // — an existing file anywhere is a collision.
    if !t.force
        && let Some(existing) = store::discover_anywhere(dir)
    {
        return err(format!(
            "bullseye.yaml already exists at {} — use force: true to overwrite, \
             or use bullseye_put to modify existing targets",
            existing.display(),
        ));
    }

    // The import source must be an explicit path — no auto-discovery.
    let md_path = t
        .path
        .as_ref()
        .map(std::path::PathBuf::from)
        .ok_or_else(|| tool_err("path is required — specify the markdown file to import from"))?;

    let content = std::fs::read_to_string(&md_path)
        .map_err(|e| tool_err(format!("failed to read {}: {e}", md_path.display())))?;

    let file = import::parse_markdown(&content).map_err(tool_err)?;

    // Envelope-leak guard (🎯T20). The parsed markdown can carry
    // arbitrary string content into every target field; refuse to
    // persist any target whose content shows leaked tool-call syntax.
    for (id, target) in &file.targets {
        check_target_no_envelope_leaks(id, target).map_err(tool_err)?;
    }

    // Validate the parsed result.
    let errors = graph::validate(&file);
    if !errors.is_empty() {
        return err(format!(
            "Parsed {} targets but validation failed:\n{}",
            file.targets.len(),
            errors.join("\n")
        ));
    }

    // Write to the requested target path (in-repo or shadow).
    let yaml_path = store::target_path_for_new(dir, location);

    // Guard 🎯T24 against the would-be repo root before any write.
    // For in-repo writes this is the cwd; for external writes the
    // shadow tree is not a git repo so the guard passes.
    let probe_root = match location {
        Location::InRepo => dir.to_path_buf(),
        Location::External => yaml_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dir.to_path_buf()),
    };
    repo_guard::check_mutation_allowed(&probe_root)
        .map_err(|guard| tool_err(guard.message(dir)))?;

    if let Some(parent) = yaml_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| tool_err(format!("failed to create {}: {e}", parent.display())))?;
    }
    store::with_locked_write(&yaml_path, &file).map_err(|e| tool_err(e.to_string()))?;

    text_result(format!(
        "Imported {} targets from {}\n\
         Written to {} (location: {})\n\
         Validation: OK",
        file.targets.len(),
        md_path.display(),
        yaml_path.display(),
        location.as_str(),
    ))
}

fn handle_startup_context(t: crate::tools::StartupContextTool) -> ToolResult {
    // Unlike most tools, startup_context is meant to be called
    // automatically at session start — possibly from a harness hook
    // that runs before the agent knows whether the repo uses bullseye
    // or whether its targets file is in a usable state. A raw error
    // would disrupt the session start and tell the agent nothing
    // useful, so degrade gracefully for the three "not my problem
    // right now" cases:
    //
    //   - no bullseye.yaml at all               → info message
    //   - bullseye.yaml present but unreadable  → info message + detail
    //   - bullseye.yaml present but won't parse → info message + detail
    //
    // The exception is [`store::LoadError::VersionTooNew`]: a newer
    // schema version is a correctness hazard that the user must
    // resolve (by upgrading bullseye), so we deliberately keep that
    // as a hard tool-call error. Silently degrading it would hide
    // the whole point of the version check.
    let dir = Path::new(&t.cwd);
    let Some(path) = store::discover_anywhere(dir) else {
        return text_result(graph::startup_context_no_file(&dir.display().to_string()));
    };
    match store::load(&path) {
        Ok(file) => {
            let recent_days = t.recent_days.unwrap_or(14);
            let mut out = graph::startup_context(&file, &path.display().to_string(), recent_days);
            // 🎯T41 content-hash check
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let check = store::check_content_hash(&raw, &file);
                if let Some(w) = store::hash_mismatch_warning(&path, &check) {
                    out.push_str("## Store integrity\n\n");
                    out.push_str(&w);
                    out.push_str("\n\n");
                }
            }
            // 🎯T52 issuepipe env UX
            out.push_str(&issuepipe_env_status());
            // 🎯T54 binary/schema already in startup_context header
            text_result(out)
        }
        Err(e @ store::LoadError::VersionTooNew { .. }) => err(e.to_string()),
        Err(e @ (store::LoadError::Io(_) | store::LoadError::Parse(_))) => text_result(
            graph::startup_context_broken_file(&path.display().to_string(), &e.to_string()),
        ),
    }
}

/// Report complete / half / absent issuepipe event-path env (🎯T52).
fn issuepipe_env_status() -> String {
    let url = std::env::var("BULLSEYE_ISSUEPIPE_URL").unwrap_or_default();
    let token = std::env::var("BULLSEYE_ISSUEPIPE_TOKEN")
        .or_else(|_| std::env::var("GITHUB_TOKEN"))
        .unwrap_or_default();
    let opt_in = std::env::var("BULLSEYE_ISSUEPIPE_OPT_IN").unwrap_or_default();
    let interval = std::env::var("BULLSEYE_ISSUEPIPE_INTERVAL").unwrap_or_else(|_| "5".into());
    issuepipe_env_status_from(&url, &token, &opt_in, &interval)
}

/// Pure issuepipe env UX (testable without mutating process env).
fn issuepipe_env_status_from(url: &str, token: &str, opt_in: &str, interval: &str) -> String {
    let set = [
        (!url.is_empty(), "BULLSEYE_ISSUEPIPE_URL"),
        (!token.is_empty(), "BULLSEYE_ISSUEPIPE_TOKEN|GITHUB_TOKEN"),
        (!opt_in.is_empty(), "BULLSEYE_ISSUEPIPE_OPT_IN"),
    ];
    let n = set.iter().filter(|(ok, _)| *ok).count();
    if n == 0 {
        return String::new();
    }
    let mut out = String::from("## Issuepipe event-path env\n\n");
    if n == 3 {
        let interval = if interval.is_empty() { "5" } else { interval };
        out.push_str(&format!(
            "Complete: continuous consumer should run (default interval {interval}s; \
             `bullseye issues-poll --interval {interval}` or MCP spawn with `--features github-issues`).\n\n"
        ));
    } else {
        let missing: Vec<&str> = set.iter().filter(|(ok, _)| !*ok).map(|(_, n)| *n).collect();
        out.push_str(&format!(
            "HALF-CONFIGURED WARNING: missing {} — continuous consumer will not start; \
             silent no-op avoided. Set all of URL, token, and OPT_IN.\n\n",
            missing.join(", ")
        ));
    }
    out
}

pub fn handle_resolve(t: crate::tools::ResolveTool) -> ToolResult {
    use crate::resolve;
    let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/marcelo".to_string());
    let default_root = std::path::PathBuf::from(format!("{home}/work"));
    let root = t
        .workspace_root
        .as_deref()
        .map(|s| config::expand_tilde(Path::new(s)))
        .unwrap_or(default_root);
    if !root.is_dir() {
        return err(format!(
            "workspace_root {} is not a directory",
            root.display()
        ));
    }
    match resolve::resolve(&root, &t.reference) {
        Ok(path) => text_result(path.display().to_string()),
        Err(e) => err(e.to_string()),
    }
}

pub fn handle_portfolio(t: crate::tools::PortfolioTool) -> ToolResult {
    // Default root is the user's workspace (`~/work`). Callers
    // wanting to scan external-mode repos pass the external shadow
    // root explicitly (e.g. `~/.local/share/bullseye`).
    let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/marcelo".to_string());
    let default_root = std::path::PathBuf::from(format!("{home}/work"));
    let root = t
        .root
        .as_deref()
        .map(|s| config::expand_tilde(Path::new(s)))
        .unwrap_or(default_root);

    if !root.is_dir() {
        return err(format!("{} is not a directory", root.display()));
    }

    let max_depth = t.max_depth.unwrap_or(5) as usize;
    let momentum: Vec<portfolio::Momentum> = t
        .momentum
        .unwrap_or_default()
        .into_iter()
        .map(|m| portfolio::Momentum {
            id: m.id,
            multiplier: m.multiplier,
        })
        .collect();
    let scan = portfolio::discover_repos(&root, max_depth, &momentum);
    text_result(portfolio::format_portfolio(&scan))
}

/// Repo root is the parent of `bullseye.yaml`.
pub(crate) fn repo_root_from_targets_path(path: &Path, fallback: &Path) -> std::path::PathBuf {
    path.parent().unwrap_or(fallback).to_path_buf()
}

pub fn handle_convergence(
    t: crate::tools::ConvergenceTool,
) -> Result<CallToolResult, CallToolError> {
    use crate::convergence;

    let dir = Path::new(&t.cwd);
    let Some(path) = store::discover_anywhere(dir) else {
        return text_result(graph::startup_context_no_file(&dir.display().to_string()));
    };
    let repo_root = repo_root_from_targets_path(&path, dir);

    // Convergence handles missing-hook / parse-error / etc. internally
    // — no short-circuits here. The only hard-error path is the schema
    // version check, which must always be surfaced loudly.
    let file = store::load(&path).map_err(|e| tool_err(e.to_string()))?;
    let momentum_map: Option<std::collections::BTreeMap<String, f64>> =
        t.momentum.as_ref().map(|entries| {
            let mut map = std::collections::BTreeMap::new();
            for entry in entries {
                map.insert(entry.id.clone(), entry.multiplier);
            }
            map
        });

    let out = convergence::convergence(
        &file,
        &path,
        &repo_root,
        momentum_map.as_ref(),
        t.skip_invariants.unwrap_or(false),
    );
    text_result(out)
}

fn handle_summary(t: crate::tools::SummaryTool) -> ToolResult {
    let (path, file) = load_file(&t.cwd)?;
    // The wire format is a list of `{id, multiplier}` entries (because
    // the rust-mcp-sdk derive can't schema-ify a keyed map), but
    // `graph::summary` still takes the canonical keyed form. Flatten
    // here. Duplicate ids keep the last multiplier — documented on
    // `MomentumEntry`.
    let momentum_map: Option<std::collections::BTreeMap<String, f64>> =
        t.momentum.as_ref().map(|entries| {
            let mut map = std::collections::BTreeMap::new();
            for entry in entries {
                map.insert(entry.id.clone(), entry.multiplier);
            }
            map
        });
    let out = if t.frontier_details.unwrap_or(false) {
        graph::summary(
            &file,
            &path.display().to_string(),
            momentum_map.as_ref(),
            true,
        )
    } else {
        graph::bounded_summary(&file, &path.display().to_string())
    };
    text_result(out)
}

fn handle_verify(t: crate::tools::VerifyTool) -> ToolResult {
    let (path, file) = load_file(&t.cwd)?;

    let plan = ops::verify_plan(&file, &t.id).map_err(|e| tool_err(e.to_string()))?;

    // The tool returns both a JSON payload (machine-readable plan +
    // report template) and a human-readable summary. Bundle them as a
    // single markdown document so both audiences are served from one
    // text block — callers that want the JSON parse the fenced code
    // block, callers that want a quick scan read the bullet list.
    let json =
        serde_json::to_string_pretty(&plan).map_err(|e| tool_err(format!("serialize: {e}")))?;

    let mut out = format!(
        "# Verification plan for 🎯{} \"{}\"\nFile: {}\n\n\
         Bullseye executes nothing. Run each planned check yourself in order — \
         sawmill checks via the sawmill MCP server, `shell` checks by running the \
         command — then populate the report template with outcomes and \
         file/line-level failures.\n\n\
         ## Planned checks ({} total)\n\n",
        plan.target_id,
        plan.target_name,
        path.display(),
        plan.checks.len(),
    );

    for check in &plan.checks {
        let via = match check.tool {
            ops::CheckTool::Shell => "shell".to_string(),
            ops::CheckTool::Unsupported => "UNSUPPORTED".to_string(),
            other => format!("sawmill tool `{}`", check_tool_name(other)),
        };
        out.push_str(&format!(
            "{}. {via} — {}\n",
            check.index + 1,
            check.description
        ));
    }

    out.push_str("\n## Plan and report template (JSON)\n\n```json\n");
    out.push_str(&json);
    out.push_str("\n```\n");

    text_result(out)
}

fn check_tool_name(tool: ops::CheckTool) -> &'static str {
    match tool {
        ops::CheckTool::CheckConventions => "check_conventions",
        ops::CheckTool::Query => "query",
        ops::CheckTool::CheckInvariants => "check_invariants",
        ops::CheckTool::Shell => "shell",
        ops::CheckTool::Unsupported => "unsupported",
    }
}

/// Validate every caller-controlled string in an apply request before
/// the locked mutation, so the file is never written with protocol or
/// control-byte corruption (🎯T20 / 🎯T40). `apply` must not become a
/// bypass of the guards the per-verb handlers apply.
fn check_apply_strings(req: &crate::apply::ApplyRequest) -> Result<(), String> {
    for (key, frag) in &req.targets {
        if !crate::apply::is_allocation_slot(key) {
            check_explicit_target_id("target key", key)?;
        }
        let label = |f: &str| format!("{key}.{f}");
        for (field, value) in [
            ("name", &frag.name),
            ("context", &frag.context),
            ("origin", &frag.origin),
            ("attestation", &frag.attestation),
            ("reason", &frag.reason),
            ("owner", &frag.owner),
            ("postpone_predicate", &frag.postpone_predicate),
        ] {
            if let Some(s) = value {
                check_persisted_string(&label(field), s)?;
            }
        }
        for (field, items) in [("acceptance", &frag.acceptance), ("tags", &frag.tags)] {
            if let Some(items) = items {
                for (i, s) in items.iter().enumerate() {
                    check_persisted_string(&format!("{key}.{field}[{i}]"), s)?;
                }
            }
        }
        for (field, items) in [("depends_on", &frag.depends_on), ("blocks", &frag.blocks)] {
            if let Some(items) = items {
                for (i, s) in items.iter().enumerate() {
                    check_explicit_target_id(&format!("{key}.{field}[{i}]"), s)?;
                }
            }
        }
        if let Some(parent) = &frag.child_of {
            check_explicit_target_id(&label("child_of"), parent)?;
        }
    }
    for (i, id) in req.remove.iter().enumerate() {
        check_explicit_target_id(&format!("remove[{i}]"), id)?;
    }
    Ok(())
}

/// Run an apply request against the ledger discovered from `cwd`.
///
/// The one write path. Both surfaces — the MCP `bullseye_apply` tool
/// and `bullseye apply` — funnel through here, which is what makes
/// surface parity structural rather than a thing to remember (🎯T76).
pub fn apply_request(cwd: &str, req: crate::apply::ApplyRequest) -> ToolResult {
    apply_request_as(cwd, req, "apply")
}

/// Re-insert targets absent live but present at a pinned git revision (🎯T105).
pub fn restore_request(cwd: &str, req: crate::restore::RestoreRequest) -> ToolResult {
    if let Err(e) = crate::restore::validate_request(&req) {
        return coded_err(e.code, e.message);
    }
    let path = discover_path(cwd)?;
    ensure_mutation_allowed(&path, cwd)?;
    for (i, id) in req.ids.iter().enumerate() {
        check_explicit_target_id(&format!("id[{i}]"), id).map_err(tool_err)?;
    }
    check_persisted_string("reason", req.reason.trim()).map_err(tool_err)?;

    let repo = match store::git_toplevel_for_ledger(&path) {
        Ok(r) => r,
        Err(e) => {
            return coded_err(
                api::ErrorCode::UnsafeRepo,
                format!("cannot locate git repository for ledger: {e}"),
            );
        }
    };
    let source_rev = match crate::restore::resolve_pinned_source_revision(&repo, &req.source_rev) {
        Ok(r) => r,
        Err(e) => return coded_err(e.code, e.message),
    };
    let source_text = match crate::commit_mode::read_ledger_at_ref(&repo, &source_rev, &path) {
        Ok(t) => t,
        Err(e) => {
            return coded_err(
                api::ErrorCode::NotFound,
                format!("cannot read ledger at `{source_rev}`: {e}"),
            );
        }
    };
    let source_file = match store::parse_targets_content_strict(&source_text, &path) {
        Ok(f) => f,
        Err(e) => return coded_err(api::ErrorCode::Validation, e.to_string()),
    };

    const MAX_ATTEMPTS: usize = 8;
    let mut last_conflict: Option<String> = None;
    let report = {
        let mut landed: Option<crate::restore::RestoreReport> = None;
        for attempt in 0..MAX_ATTEMPTS {
            match store::with_locked_mutation(&path, |file| {
                crate::restore::restore_absent(
                    file,
                    &source_file,
                    &source_rev,
                    &req.ids,
                    &req.reason,
                )
            }) {
                Ok(r) => {
                    landed = Some(r);
                    break;
                }
                Err(e) if mutation_error_retriable(&e) && attempt + 1 < MAX_ATTEMPTS => {
                    last_conflict = Some(e.to_string());
                    continue;
                }
                Err(e) => return Err(mutation_tool_err(e)),
            }
        }
        match landed {
            Some(r) => r,
            None => {
                return coded_err(
                    api::ErrorCode::Conflict,
                    last_conflict.unwrap_or_else(|| {
                        "ledger changed under concurrent writers — retry".to_string()
                    }),
                );
            }
        }
    };

    let mut lines: Vec<String> = Vec::new();
    for id in &report.restored {
        let name = read_target_name(&path, id);
        lines.push(format!("Restored 🎯{id}{name} from `{source_rev}`"));
    }
    lines.push(format!("Reason: {}", req.reason.trim()));
    lines.push(format!("File: {}", path.display()));
    mutation_text(
        &path,
        "restore",
        &report.restored,
        &report.restored,
        lines.join("\n"),
    )
}

pub fn context_indent_repair_request(
    cwd: &str,
    req: crate::context_indent_repair::ContextIndentRepairRequest,
) -> ToolResult {
    if let Err(e) = crate::context_indent_repair::validate_request(&req) {
        return coded_err(e.code, e.message);
    }
    let path = discover_path(cwd)?;
    ensure_mutation_allowed(&path, cwd)?;
    check_persisted_string("reason", req.reason.trim()).map_err(tool_err)?;

    let raw = std::fs::read_to_string(&path).map_err(|e| tool_err(e.to_string()))?;
    let (repaired, lines, file) =
        match crate::context_indent_repair::prepare_repaired_ledger(&raw, &req.pre_repair_sha256) {
            Ok(v) => v,
            Err(e) => return coded_err(e.code, e.message),
        };
    let post_hash = crate::context_indent_repair::sha256_hex(repaired.as_bytes());
    let target_count = file.targets.len();

    if req.dry_run {
        let body = format!(
            "Dry-run context-indent repair: would fix lines {:?}
pre-repair sha256={}
post-repair sha256={}
reason={}
targets={}",
            lines,
            req.pre_repair_sha256.trim(),
            post_hash,
            req.reason.trim(),
            target_count,
        );
        return text_result(body);
    }

    store::with_locked_raw_ledger_write(&path, &req.pre_repair_sha256, &repaired)
        .map_err(mutation_tool_err)?;

    let body = format!(
        "Repaired context literal indentation on lines {:?}
pre-repair sha256={}
post-repair sha256={}
reason={}
targets={}
File: {}",
        lines,
        req.pre_repair_sha256.trim(),
        post_hash,
        req.reason.trim(),
        target_count,
        path.display(),
    );
    mutation_text(&path, "repair-context-indent", &[], &[], body)
}

fn mutation_error_retriable(e: &store::MutationError) -> bool {
    matches!(
        e,
        store::MutationError::Conflict { .. } | store::MutationError::VerifyFailed { .. }
    )
}

fn achieve_landed_on_disk(path: &Path, updated: &[String]) -> bool {
    let file = match store::load(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    updated.iter().all(|id| {
        file.targets
            .get(id)
            .is_some_and(|t| t.status == Status::Achieved)
    })
}

/// [`apply_request`], reporting `op` in the result envelope.
///
/// The eleven `commit --op` verbs are sugar over apply, but each keeps
/// its own label so a caller (and the test suite) still sees the verb
/// it asked for rather than the mechanism underneath.
pub fn apply_request_as(cwd: &str, req: crate::apply::ApplyRequest, op: &str) -> ToolResult {
    let path = discover_path(cwd)?;
    ensure_mutation_allowed(&path, cwd)?;
    check_apply_strings(&req).map_err(tool_err)?;

    // Scan outside the per-ledger lock, but hold the repository allocation
    // lock across the fresh scan and persistence so another worktree cannot
    // allocate from the same snapshot. Only a create needs it, and the
    // scan reads every sibling worktree's ledger, which may sit on a
    // volume that does not answer (D3) — so a request with an allocation
    // slot scans up front, and any other scans only if the locked parse
    // shows it creates a target after all.
    let allocates = req
        .targets
        .keys()
        .any(|k| crate::apply::is_allocation_slot(k));
    let mut allocation_lock = if allocates {
        store::acquire_allocation_lock(&path).map_err(mutation_tool_err)?
    } else {
        None
    };
    let mut scan: Option<id_alloc::IdScan> = if allocates {
        match id_alloc::scan_ids(&path) {
            Ok(s) => Some(s),
            Err(e) => return coded_err(e.code(), e.to_string()),
        }
    } else {
        None
    };
    let no_history = std::collections::HashSet::new();

    // `apply::apply` already returns `ApplyError` (= `api::CodedError`),
    // and `with_locked_mutation`'s bound accepts it directly, so the
    // code survives the closure boundary without a side-channel local
    // to carry it — the workaround this comment used to describe.
    // 🎯T94: real writes enforce the achieve-time gate check, so a
    // fabricated/unknown/misquoted/non-green/dirty-tree/precedes-fix
    // citation is refused here rather than merely flagged by a later
    // audit walk. `path`'s parent is the ledger's own git checkout,
    // which is also the tree the cited gate's fix commit must be an
    // ancestor in.
    let gate_store = crate::gatecheck::FsGateStore::new(
        path.parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::path::PathBuf::from(".")),
    );
    let mut req = req;
    const MAX_ATTEMPTS: usize = 8;
    let mut last_conflict: Option<String> = None;
    let report = {
        let mut landed: Option<crate::apply::ApplyReport> = None;
        for attempt in 0..MAX_ATTEMPTS {
            let needs_scan = std::cell::Cell::new(false);
            match store::with_locked_mutation(&path, |file| {
                if scan.is_none() && crate::apply::request_creates(file, &req) {
                    needs_scan.set(true);
                    return Err(api::CodedError::new(
                        api::ErrorCode::Conflict,
                        "this request creates a target; scanning ID history first",
                    ));
                }
                let historical = scan.as_ref().map_or(&no_history, |s| &s.ids);
                crate::apply::apply_with_gate(file, &req, historical, &gate_store)
            }) {
                Err(_) if needs_scan.get() => {
                    allocation_lock =
                        store::acquire_allocation_lock(&path).map_err(mutation_tool_err)?;
                    match id_alloc::scan_ids(&path) {
                        Ok(s) => scan = Some(s),
                        Err(e) => return coded_err(e.code(), e.to_string()),
                    }
                    continue;
                }
                Ok(r) => {
                    if op == "achieve"
                        && !r.updated.is_empty()
                        && !achieve_landed_on_disk(&path, &r.updated)
                    {
                        if attempt + 1 < MAX_ATTEMPTS {
                            req.base = None;
                            last_conflict = Some("achieve did not land on disk".to_string());
                            continue;
                        }
                        return coded_err(
                            api::ErrorCode::Conflict,
                            "achieve reported success but the target is not achieved on disk — retry",
                        );
                    }
                    landed = Some(r);
                    break;
                }
                Err(e) if mutation_error_retriable(&e) && attempt + 1 < MAX_ATTEMPTS => {
                    req.base = None;
                    last_conflict = Some(e.to_string());
                    continue;
                }
                Err(e) => return Err(mutation_tool_err(e)),
            }
        }
        match landed {
            Some(r) => r,
            None => {
                return coded_err(
                    api::ErrorCode::Conflict,
                    last_conflict.unwrap_or_else(|| {
                        "ledger changed under concurrent writers — retry".to_string()
                    }),
                );
            }
        }
    };

    drop(allocation_lock);

    let mut lines: Vec<String> = Vec::new();
    for id in &report.created {
        let name = read_target_name(&path, id);
        lines.push(format!("Created 🎯{id}{name}"));
    }
    for id in &report.updated {
        let name = read_target_name(&path, id);
        lines.push(format!("Updated 🎯{id}{name}"));
    }
    for id in &report.removed {
        lines.push(format!("Removed 🎯{id}"));
    }
    for (blocker, blocked) in &report.injected {
        lines.push(format!(
            "🎯{blocker} injected as a dependency of 🎯{blocked}"
        ));
    }
    if lines.is_empty() {
        lines.push("No changes — the fragment already matched the ledger.".to_string());
    }
    if let Some(scan) = &scan {
        lines.extend(scan.notes());
    }
    lines.push(format!("File: {}", path.display()));

    let ids = report.created.clone();
    mutation_text(&path, op, &ids, &report.changed(), lines.join("\n"))
}

/// Best-effort target name for the result body. A missing name is a
/// display concern only, never a reason to fail a completed write.
fn read_target_name(path: &Path, id: &str) -> String {
    match store::load(path) {
        Ok(file) => file
            .targets
            .get(id)
            .map(|t| format!(" \"{}\"", t.name))
            .unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// MCP entry point for the single write verb (🎯T76). Parses the
/// fragment text, then hands off to the shared [`apply_request`] that
/// the CLI also calls.
pub fn handle_apply(t: crate::tools::ApplyTool) -> ToolResult {
    let mut req: crate::apply::ApplyRequest =
        serde_yaml_ng::from_str(&t.fragment).map_err(|e| {
            tool_err(api::format_error(
                api::ErrorCode::InvalidArgs,
                format!(
                    "fragment is not a valid apply document: {e}\n\
                     Expected shape: targets: {{T55: {{value: 8}}}} — see the tool \
                     description for the full field list."
                ),
            ))
        })?;
    if t.base.is_some() {
        req.base = t.base;
    }
    if t.reason.is_some() {
        req.reason = t.reason;
    }
    apply_request(&t.cwd, req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::PutTool;

    /// Minimal targets.yaml with one achieved target (T1) and one
    /// identified target (T2). Exercises the achieved-immutability
    /// rule in [`handle_put`] (see 🎯T8).
    const FIXTURE_YAML: &str = r#"schema_version: 5
targets:
  T1:
    name: Old achieved target
    status: achieved
    value: 5
    cost: 3
    acceptance:
      - Did the thing
    context: Historical target, should be immutable
    attestation: green on abc123
    origin: manual
    discovered: 2026-01-01
    achieved: 2026-02-01
  T2:
    name: Active target
    status: identified
    value: 8
    cost: 5
    acceptance:
      - Do the other thing
    origin: manual
    discovered: 2026-03-01
"#;

    /// RAII guard: redirects the external shadow root to an isolated
    /// tempdir so any external-mode discovery attempts can't touch the
    /// developer's real `~/.local/share/bullseye`. Cleared on drop.
    pub(super) struct ShadowScope {
        _shadow_tmp: tempfile::TempDir,
    }

    impl Drop for ShadowScope {
        fn drop(&mut self) {
            config::set_external_root_override(None);
        }
    }

    /// Stand up an in-repo fixture at a fresh tempdir and isolate the
    /// external shadow root so both discovery branches are deterministic.
    fn fixture() -> (tempfile::TempDir, ShadowScope, String) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("bullseye.yaml"), FIXTURE_YAML).unwrap();
        let cwd = tmp.path().to_string_lossy().to_string();

        let shadow_tmp = tempfile::tempdir().unwrap();
        config::set_external_root_override(Some(shadow_tmp.path().to_path_buf()));

        (
            tmp,
            ShadowScope {
                _shadow_tmp: shadow_tmp,
            },
            cwd,
        )
    }

    fn put(cwd: &str, id: &str) -> PutTool {
        PutTool {
            reason: None,
            cwd: cwd.to_string(),
            id: Some(id.to_string()),
            child_of: None,
            name: None,
            value: None,
            cost: None,
            acceptance: None,
            checks: None,
            adopt_command_checks: false,
            context: None,
            status: None,
            depends_on: None,
            blocks: None,
            origin: None,
            tags: None,
        }
    }

    fn load_target(cwd: &str, id: &str) -> Target {
        let dir = Path::new(cwd);
        let path = store::discover(dir).unwrap();
        let file = store::load(&path).unwrap();
        file.targets.get(id).unwrap().clone()
    }

    fn result_text(result: CallToolResult) -> String {
        use rust_mcp_sdk::schema::ContentBlock;
        result
            .content
            .into_iter()
            .map(|block| match block {
                ContentBlock::TextContent(t) => t.text,
                other => panic!("expected TextContent, got {other:?}"),
            })
            .collect::<Vec<_>>()
            .join("")
    }

    #[test]
    fn achieved_content_patch_is_rejected() {
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T1");
        t.name = Some("Sneaky rename".to_string());
        let result = handle_put(t);
        let err = result.expect_err("content patch on achieved must be rejected");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("achieved") && msg.contains("immutable"),
            "error should mention achieved + immutable: {msg}"
        );
        // File unchanged.
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.name, "Old achieved target");
        assert_eq!(t1.status, Status::Achieved);
    }

    fn apply_set(cwd: &str, id: &str, frag: crate::apply::Fragment) -> ToolResult {
        let mut targets = std::collections::BTreeMap::new();
        targets.insert(id.to_string(), frag);
        apply_request(
            cwd,
            crate::apply::ApplyRequest {
                targets,
                ..Default::default()
            },
        )
    }

    #[test]
    fn differing_attestation_on_achieved_is_refused_not_reported_as_no_change() {
        let (_tmp, _cfg, cwd) = fixture();
        let err = apply_set(
            &cwd,
            "T1",
            crate::apply::Fragment {
                attestation: Some("corrected: the Makefile does wipe bin/".into()),
                ..Default::default()
            },
        )
        .expect_err("differing attestation on achieved must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("immutable_achieved"),
            "expected immutable_achieved code: {msg}"
        );
        assert!(
            msg.contains("status: identified") && msg.contains("reason"),
            "refusal must name the reopen path: {msg}"
        );
        assert!(
            !msg.contains("already matched the ledger"),
            "refused write must not use the no-change message: {msg}"
        );
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.attestation.as_deref(), Some("green on abc123"));
    }

    #[test]
    fn identical_attestation_on_achieved_reports_no_change() {
        let (_tmp, _cfg, cwd) = fixture();
        let result = apply_set(
            &cwd,
            "T1",
            crate::apply::Fragment {
                attestation: Some("green on abc123".into()),
                ..Default::default()
            },
        )
        .expect("byte-identical attestation is a no-op");
        let body = result_text(result);
        assert!(
            body.contains("already matched the ledger"),
            "identical write must use the no-change message: {body}"
        );
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.attestation.as_deref(), Some("green on abc123"));
    }

    #[test]
    fn re_achieve_with_differing_attestation_is_refused_not_reported_as_no_change() {
        let (_tmp, _cfg, cwd) = fixture();
        let err = handle_commit(crate::tools::CommitTool {
            models: None,
            adopt_model_preferences: false,
            cwd: cwd.clone(),
            op: "achieve".to_string(),
            id: Some("T1".to_string()),
            child_of: None,
            name: None,
            value: None,
            cost: None,
            acceptance: None,
            checks: None,
            adopt_command_checks: false,
            context: None,
            status: None,
            depends_on: None,
            blocks: None,
            origin: None,
            tags: None,
            actual_cost: None,
            attestation: Some("corrected: the Makefile does wipe bin/".into()),
            reason: None,
            postponed_until: None,
            postpone_predicate: None,
            parent: None,
            mode: None,
            children: None,
            retire_reason: None,
            tail: None,
            owner: None,
            base: None,
            due: None,
        })
        .expect_err("re-achieve with a new attestation must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("immutable_achieved"),
            "expected immutable_achieved code: {msg}"
        );
        assert!(
            !msg.contains("already matched the ledger"),
            "refused write must not use the no-change message: {msg}"
        );
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.attestation.as_deref(), Some("green on abc123"));
        assert_eq!(t1.status, Status::Achieved);
    }

    #[test]
    fn identified_content_patch_is_allowed() {
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T2");
        t.name = Some("Renamed active target".to_string());
        handle_put(t).expect("content patch on identified must succeed");
        let t2 = load_target(&cwd, "T2");
        assert_eq!(t2.name, "Renamed active target");
        assert_eq!(t2.status, Status::Identified);
    }

    #[test]
    fn achieved_status_only_transition_is_allowed() {
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T1");
        t.status = Some("identified".to_string());
        // 🎯T76 tightened this: re-opening an achieved target requires a
        // reason on every path. `put --status identified` used to be a
        // back door around the rule `commit --op reopen` always applied.
        t.reason = Some("acceptance turned out to be wrong".to_string());
        handle_put(t).expect("status-only transition on achieved must succeed");
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.status, Status::Identified);
        // Name and other content fields preserved.
        assert_eq!(t1.name, "Old achieved target");
    }

    #[test]
    fn achieved_atomic_reopen_with_content_is_allowed() {
        // A single call that both re-opens an achieved target AND
        // applies content edits is allowed — the reopen is applied
        // first, and the content edits land on the now-identified
        // target. This is the recovery path for a fat-fingered
        // historical ID: one call instead of two.
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T1");
        t.status = Some("identified".to_string());
        t.name = Some("Re-opened and renamed".to_string());
        t.reason = Some("fat-fingered historical ID".to_string());
        handle_put(t).expect("atomic reopen + content must succeed");
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.status, Status::Identified);
        assert_eq!(t1.name, "Re-opened and renamed");
    }

    #[test]
    fn blocks_injection_into_achieved_target_is_rejected() {
        // `blocks: [T1]` mutates T1.depends_on — a content edit on
        // an achieved target, just via the sugar. Same rule applies.
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T2");
        t.blocks = Some(vec!["T1".to_string()]);
        let result = handle_put(t);
        let err = result.expect_err("blocks into achieved must be rejected");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("achieved"),
            "error should mention achieved: {msg}"
        );
        // T1's depends_on unchanged.
        let t1 = load_target(&cwd, "T1");
        assert!(t1.depends_on.is_empty());
    }

    #[test]
    fn repo_root_is_parent_of_bullseye_yaml() {
        let path = Path::new("/tmp/myrepo/bullseye.yaml");
        let fallback = Path::new("/tmp/myrepo");
        let repo_root = repo_root_from_targets_path(path, fallback);
        assert_eq!(repo_root, Path::new("/tmp/myrepo"));
    }

    // --- revert (🎯T25) ----------------------------------------------------

    #[test]
    fn revert_reopens_achieved_target() {
        let (_tmp, _cfg, cwd) = fixture();
        let tool = crate::tools::RevertTool {
            cwd: cwd.clone(),
            id: "T1".to_string(),
            reason: "regression detected in nightly run".to_string(),
        };
        handle_revert(tool).expect("revert should succeed");
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.status, Status::Converging);
        assert!(t1.achieved.is_none(), "achieved date should be cleared");
        assert!(
            t1.context.contains("Reverted ") && t1.context.contains("regression detected"),
            "context should record the reason: {:?}",
            t1.context,
        );
        // Earlier context is preserved (appended, not replaced).
        assert!(t1.context.contains("Historical target"));
    }

    #[test]
    fn revert_rejects_active_target() {
        let (_tmp, _cfg, cwd) = fixture();
        let tool = crate::tools::RevertTool {
            cwd,
            id: "T2".to_string(),
            reason: "trying to revert an active target".to_string(),
        };
        let err = handle_revert(tool).expect_err("revert of active target must be rejected");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("not achieved"),
            "error should mention `not achieved`: {msg}"
        );
    }

    #[test]
    fn revert_requires_reason() {
        let (_tmp, _cfg, cwd) = fixture();
        let tool = crate::tools::RevertTool {
            cwd,
            id: "T1".to_string(),
            reason: "   ".to_string(),
        };
        let err = handle_revert(tool).expect_err("empty reason must be rejected");
        let msg = format!("{err:?}");
        assert!(msg.contains("reason"), "error should mention reason: {msg}");
    }

    // --- envelope-leak guard (🎯T20) -------------------------------------

    #[test]
    fn envelope_marker_in_string_is_rejected() {
        for marker in TOOL_CALL_ENVELOPE_MARKERS {
            let value = format!("prose with {marker} leaked in");
            let err = check_no_envelope_leak("ctx", &value).unwrap_err();
            assert!(
                err.contains(marker),
                "error should name marker {marker}: {err}"
            );
            assert!(err.contains("ctx"), "error should name field: {err}");
        }
    }

    #[test]
    fn envelope_clean_string_passes() {
        // Generic angle brackets and `<context>` substrings (without
        // the protocol-specific tags) are legitimate prose.
        check_no_envelope_leak("ctx", "see <context> for details").unwrap();
        check_no_envelope_leak("ctx", "compare a < b vs a > b").unwrap();
        check_no_envelope_leak("ctx", "</context> mentioned in a doc").unwrap();
        check_no_envelope_leak("ctx", "").unwrap();
    }

    #[test]
    fn envelope_leak_in_put_context_is_rejected() {
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T2");
        t.context = Some("good prose\n</invoke>\nmore".to_string());
        let err = handle_put(t).expect_err("envelope leak in context must be rejected");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("context") && msg.contains("</invoke>"),
            "error should name field and marker: {msg}"
        );
        // T2 unchanged.
        let t2 = load_target(&cwd, "T2");
        assert!(!t2.context.contains("</invoke>"));
    }

    #[test]
    fn envelope_leak_in_put_acceptance_is_rejected() {
        let (_tmp, _cfg, cwd) = fixture();
        let mut t = put(&cwd, "T2");
        t.acceptance = Some(vec![
            "fine".to_string(),
            "bad <parameter name=\"x\">".to_string(),
        ]);
        let err = handle_put(t).expect_err("envelope leak in acceptance must be rejected");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("acceptance[1]"),
            "error should name index: {msg}"
        );
        assert!(
            msg.contains("<parameter "),
            "error should name marker: {msg}"
        );
    }

    #[test]
    fn legacy_set_aside_persists_once_and_keeps_shim_envelopes() {
        let (_tmp, _cfg, cwd) = fixture();
        let tool = crate::tools::SetAsideTool {
            cwd: cwd.clone(),
            id: "T2".into(),
            reason: "park for later".into(),
        };
        let first = result_text(
            handle_set_aside(crate::tools::SetAsideTool {
                cwd: cwd.clone(),
                id: "T2".into(),
                reason: "park for later".into(),
            })
            .expect("set aside"),
        );
        assert!(
            first.contains("op: defer") && first.contains("changed: T2"),
            "{first}"
        );
        assert_eq!(
            load_target(&cwd, "T2").set_aside_reason.as_deref(),
            Some("park for later")
        );
        let again = result_text(handle_set_aside(tool).expect("no-op"));
        assert!(
            again.contains("already set aside") && again.contains("park for later"),
            "{again}"
        );
        let achieved = handle_set_aside(crate::tools::SetAsideTool {
            cwd: cwd.clone(),
            id: "T1".into(),
            reason: "not delivered".into(),
        })
        .expect_err("achieved target cannot be set aside");
        assert!(format!("{achieved:?}").contains("already achieved"));
        assert_eq!(load_target(&cwd, "T1").status, Status::Achieved);
    }

    #[test]
    fn envelope_leak_in_set_aside_reason_is_rejected() {
        let (_tmp, _cfg, cwd) = fixture();
        let tool = crate::tools::SetAsideTool {
            cwd: cwd.clone(),
            id: "T2".to_string(),
            reason: "won't fix </invoke>".to_string(),
        };
        let err = handle_set_aside(tool).expect_err("envelope leak must be rejected");
        let msg = format!("{err:?}");
        assert!(msg.contains("reason"), "error should name field: {msg}");
        assert!(msg.contains("</invoke>"), "error should name marker: {msg}");
        // T2 unchanged (still identified, no set_aside_reason).
        let t2 = load_target(&cwd, "T2");
        assert_eq!(t2.status, Status::Identified);
        assert!(t2.set_aside_reason.is_none());
    }

    #[test]
    fn envelope_leak_in_revert_reason_is_rejected() {
        let (_tmp, _cfg, cwd) = fixture();
        let tool = crate::tools::RevertTool {
            cwd: cwd.clone(),
            id: "T1".to_string(),
            reason: "regression </invoke>".to_string(),
        };
        let err = handle_revert(tool).expect_err("envelope leak in reason must be rejected");
        let msg = format!("{err:?}");
        assert!(msg.contains("reason"), "error should name field: {msg}");
        assert!(msg.contains("</invoke>"), "error should name marker: {msg}");
        // T1 unchanged — still achieved with original context.
        let t1 = load_target(&cwd, "T1");
        assert_eq!(t1.status, Status::Achieved);
    }

    #[test]
    fn check_target_walker_finds_leak_in_cross_depends_note() {
        use crate::schema::{CrossEdge, Status, Target};
        let target = Target {
            name: "ok".into(),
            status: Status::Identified,
            value: 0.0,
            cost: 0.0,
            actual_cost: None,
            set_aside_reason: None,
            attestation: None,
            acceptance: vec!["fine".into()],
            checks: Vec::new(),
            context: "fine".into(),
            gates: Vec::new(),
            depends_on: Vec::new(),
            cross_depends: vec![CrossEdge {
                repo: "marcelocantos/foo".into(),
                target: None,
                capability: Some("x".into()),
                note: Some("</parameter> leaked".into()),
            }],
            cross_enables: Vec::new(),
            tags: Vec::new(),
            strategy: None,
            models: None,
            origin: "manual".into(),
            discovered: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            achieved: None,
            owned_by: None,
            postponed_until: None,
            postpone_predicate: None,
            due: None,
        };
        let err = check_target_no_envelope_leaks("T99", &target).unwrap_err();
        assert!(err.contains("T99.cross_depends[0].note"), "got: {err}");
        assert!(err.contains("</parameter>"), "got: {err}");
    }

    #[test]
    fn issuepipe_env_half_config_warns() {
        let msg = super::issuepipe_env_status_from("https://example.invalid/events", "", "", "5");
        assert!(
            msg.contains("HALF-CONFIGURED"),
            "expected half-config warning, got: {msg}"
        );
        assert!(msg.contains("BULLSEYE_ISSUEPIPE_OPT_IN"), "{msg}");
        assert!(
            msg.contains("BULLSEYE_ISSUEPIPE_TOKEN|GITHUB_TOKEN"),
            "{msg}"
        );
    }

    #[test]
    fn issuepipe_env_complete_recommends_continuous() {
        let msg =
            super::issuepipe_env_status_from("https://example.invalid/events", "tok", "1", "7");
        assert!(
            msg.contains("Complete:") && msg.contains("continuous") && msg.contains("interval 7s"),
            "expected complete continuous recommend, got: {msg}"
        );
    }

    #[test]
    fn issuepipe_env_absent_is_silent() {
        assert_eq!(super::issuepipe_env_status_from("", "", "", "5"), "");
    }

    // 🎯T94 (jevons 🎯T765.1): the achieve-time gate check exercised
    // through the REAL write path — `handle_commit(op="achieve")`, the
    // same entry point a fleet agent's `bullseye commit --op achieve`
    // CLI call reaches — not just the pure `gatecheck`/`apply` unit
    // tests above. A fabricated/unknown gate id is refused before
    // anything is written; a real GREEN clean-tree record whose commit
    // matches (or, by `FsGateStore::contains`'s fast exact-match path,
    // equals) the cited fix is accepted.

    /// RAII guard: points `JEVONS_HOME` at an isolated tempdir gate
    /// store for the lifetime of one test, restoring (or clearing) the
    /// prior value on drop so this test cannot leak state into another.
    struct GateHomeScope {
        _tmp: tempfile::TempDir,
        prior: Option<String>,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    /// `cargo test` runs this file's tests concurrently in one process,
    /// and `JEVONS_HOME` is process-global state — without this lock two
    /// gate-home tests racing would each see the other's tempdir. Only
    /// this handful of achieve-gate tests ever touches the env var, so
    /// serializing just them (not the whole suite) is enough.
    static GATE_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl GateHomeScope {
        fn new() -> Self {
            let guard = GATE_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let tmp = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(tmp.path().join("gates")).unwrap();
            let prior = std::env::var("JEVONS_HOME").ok();
            // SAFETY: serialized by GATE_HOME_LOCK above — no other test
            // in this process reads or writes JEVONS_HOME concurrently.
            unsafe { std::env::set_var("JEVONS_HOME", tmp.path()) };
            Self {
                _tmp: tmp,
                prior,
                _guard: guard,
            }
        }

        fn write_gate(&self, id: &str, json: &str) {
            std::fs::write(
                self._tmp.path().join("gates").join(format!("{id}.json")),
                json,
            )
            .unwrap();
        }
    }

    impl Drop for GateHomeScope {
        fn drop(&mut self) {
            // SAFETY: see `new`.
            unsafe {
                match &self.prior {
                    Some(v) => std::env::set_var("JEVONS_HOME", v),
                    None => std::env::remove_var("JEVONS_HOME"),
                }
            }
        }
    }

    fn achieve_commit(cwd: &str, id: &str, attestation: &str) -> ToolResult {
        handle_commit(crate::tools::CommitTool {
            models: None,
            adopt_model_preferences: false,
            cwd: cwd.to_string(),
            op: "achieve".to_string(),
            id: Some(id.to_string()),
            child_of: None,
            name: None,
            value: None,
            cost: None,
            acceptance: None,
            checks: None,
            adopt_command_checks: false,
            context: None,
            status: None,
            depends_on: None,
            blocks: None,
            origin: None,
            tags: None,
            actual_cost: None,
            attestation: Some(attestation.to_string()),
            reason: None,
            postponed_until: None,
            postpone_predicate: None,
            parent: None,
            mode: None,
            children: None,
            retire_reason: None,
            tail: None,
            owner: None,
            base: None,
            due: None,
        })
    }

    fn retire_tool(cwd: &str, reason: &str) -> crate::tools::SubdivideTool {
        crate::tools::SubdivideTool {
            cwd: cwd.to_string(),
            parent: "T2".to_string(),
            mode: "retire".to_string(),
            children: vec![crate::tools::SubdivisionChild {
                id: None,
                name: "Spillover".to_string(),
                acceptance: vec!["Spillover is resolved".to_string()],
                context: None,
                tags: None,
                depends_on: None,
            }],
            retire_reason: Some(reason.to_string()),
            tail: None,
        }
    }

    fn assert_retire_refused(cwd: &str, reason: &str, field: &str) {
        let path = Path::new(cwd).join("bullseye.yaml");
        let before = std::fs::read(&path).unwrap();
        let err = handle_subdivide(retire_tool(cwd, reason)).expect_err("retire must refuse");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("retire_reason") && msg.contains(field),
            "{msg}"
        );
        assert_eq!(
            before,
            std::fs::read(path).unwrap(),
            "refusal must not write children, parent or dependencies"
        );
    }

    #[test]
    fn retire_gate_refusal_matrix_leaves_ledger_byte_identical() {
        let gates = GateHomeScope::new();
        gates.write_gate("cafe9501", r#"{"verdict":"RED","exit_status":1,"tree":{"commit":"1111111111111111111111111111111111111111","clean":true,"dirty_files":0}}"#);
        gates.write_gate("cafe9502", r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"1111111111111111111111111111111111111111","clean":false,"dirty_files":1}}"#);
        let (_tmp, _cfg, cwd) = fixture();
        for (reason, field) in [
            ("GATE test GREEN id=cafe9599", "gate id unknown"),
            ("GATE test GREEN", "gate id missing"),
            ("GATE test GREEN id=cafe9501", "verdict misquoted"),
            ("GATE test RED id=cafe9501", "not GREEN"),
            ("GATE test GREEN id=cafe9502", "tree.clean:false"),
            (
                "GATE test GREEN id=cafe9599 — accepted-risk: gate unavailable",
                "gate id unknown",
            ),
            (
                "GATE test GREEN id=cafe9501 — accepted-risk: gate failed",
                "verdict misquoted",
            ),
        ] {
            assert_retire_refused(&cwd, reason, field);
        }
    }

    #[test]
    fn retire_gate_accepted_risk_marks_attestation_and_context_after_normalization() {
        let gates = GateHomeScope::new();
        gates.write_gate("cafe9503", r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"1111111111111111111111111111111111111111","clean":false,"dirty_files":1}}"#);
        let (_tmp, _cfg, cwd) = fixture();
        let raw = "GATE test GREEN id=cafe9503 — accepted-risk: gate ran dirty";
        handle_subdivide(retire_tool(&cwd, &format!("  {raw}  "))).unwrap();
        let parent = load_target(&cwd, "T2");
        let marked = format!("{}: {raw}", crate::gatecheck::ACCEPTED_RISK_MARKER);
        assert_eq!(parent.status, Status::Achieved);
        assert_eq!(parent.attestation.as_deref(), Some(marked.as_str()));
        assert!(parent.context.ends_with(&marked), "{}", parent.context);
        assert_eq!(load_target(&cwd, "T2.1").name, "Spillover");
    }

    #[test]
    fn retire_gate_ungated_reasons_remain_unmarked_and_other_modes_ignore_gate_claims() {
        let _gates = GateHomeScope::new();
        for reason in [
            "Original scope met; spillover remains",
            "Accepted-risk: manual review only (class-3)",
        ] {
            let (_tmp, _cfg, cwd) = fixture();
            handle_subdivide(retire_tool(&cwd, reason)).unwrap();
            let parent = load_target(&cwd, "T2");
            assert_eq!(parent.status, Status::Achieved);
            assert_eq!(parent.attestation.as_deref(), Some(reason));
            assert!(
                !parent
                    .context
                    .contains(crate::gatecheck::ACCEPTED_RISK_MARKER)
            );
        }
        for mode in ["add", "aggregate"] {
            let (_tmp, _cfg, cwd) = fixture();
            let mut tool = retire_tool(&cwd, "GATE test GREEN id=cafe9599");
            tool.mode = mode.to_string();
            handle_subdivide(tool).unwrap();
            let parent = load_target(&cwd, "T2");
            assert_ne!(parent.status, Status::Achieved);
            assert!(parent.attestation.is_none());
            assert!(!parent.context.contains("cafe9599"));
        }
    }

    #[test]
    fn retire_gate_checks_real_git_ancestry_in_both_directions() {
        let gates = GateHomeScope::new();
        let (_tmp, _cfg, cwd) = fixture();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&cwd)
                .args([
                    "-c",
                    "user.name=T95 test",
                    "-c",
                    "user.email=t95@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["add", "bullseye.yaml"]);
        git(&["commit", "-qm", "fix"]);
        let fix = git(&["rev-parse", "HEAD"]);
        git(&["commit", "--allow-empty", "-qm", "measured"]);
        let measured = git(&["rev-parse", "HEAD"]);
        assert_ne!(fix, measured);
        gates.write_gate("cafe9504", &serde_json::json!({"verdict":"GREEN", "exit_status":0, "tree":{"commit":fix, "clean":true, "dirty_files":0}}).to_string());
        assert_retire_refused(
            &cwd,
            &format!("GATE test GREEN id=cafe9504 fixes {measured}"),
            "is not an ancestor",
        );
        gates.write_gate("cafe9505", &serde_json::json!({"verdict":"GREEN", "exit_status":0, "tree":{"commit":measured, "clean":true, "dirty_files":0}}).to_string());
        let reason = format!("GATE test GREEN id=cafe9505 fixes {fix}");
        handle_subdivide(retire_tool(&cwd, &reason)).unwrap();
        let parent = load_target(&cwd, "T2");
        assert_eq!(parent.status, Status::Achieved);
        assert_eq!(parent.attestation.as_deref(), Some(reason.as_str()));
        assert!(
            !parent
                .context
                .contains(crate::gatecheck::ACCEPTED_RISK_MARKER)
        );
    }

    #[test]
    fn achieve_with_unknown_gate_id_is_refused_through_the_real_write_path() {
        let _gate_home = GateHomeScope::new();
        let (_tmp, _cfg, cwd) = fixture();
        let before = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();

        let err = achieve_commit(&cwd, "T2", "GATE make-test GREEN id=deadbeef01")
            .expect_err("an achieve citing a gate id that does not exist must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("gate id unknown"),
            "refusal must name the specific failing field: {msg}"
        );

        let after = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert_eq!(
            before, after,
            "a refused achieve must leave the ledger byte-identical"
        );
        let t2 = load_target(&cwd, "T2");
        assert_eq!(
            t2.status,
            Status::Identified,
            "T2 must not have become achieved"
        );
    }

    #[test]
    fn achieve_with_red_gate_is_refused_through_the_real_write_path() {
        let gate_home = GateHomeScope::new();
        gate_home.write_gate(
            "cafe0001",
            r#"{"verdict":"RED","exit_status":1,"tree":{"commit":"deadbeefcafebabedeadbeefcafebabedeadbeef","clean":true,"dirty_files":0}}"#,
        );
        let (_tmp, _cfg, cwd) = fixture();
        let before = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();

        let err = achieve_commit(&cwd, "T2", "GATE make-test id=cafe0001")
            .expect_err("an achieve citing a RED gate must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("not GREEN"),
            "refusal must name the verdict field: {msg}"
        );

        let after = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert_eq!(
            before, after,
            "a refused achieve must leave the ledger byte-identical"
        );
    }

    #[test]
    fn achieve_with_dirty_tree_gate_is_refused_through_the_real_write_path() {
        let gate_home = GateHomeScope::new();
        gate_home.write_gate(
            "cafe0002",
            r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"deadbeefcafebabedeadbeefcafebabedeadbeef","clean":false,"dirty_files":4}}"#,
        );
        let (_tmp, _cfg, cwd) = fixture();
        let before = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();

        let err = achieve_commit(&cwd, "T2", "GATE make-test GREEN id=cafe0002")
            .expect_err("an achieve citing a dirty-tree gate must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("tree.clean:false"),
            "refusal must name the tree field: {msg}"
        );

        let after = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert_eq!(
            before, after,
            "a refused achieve must leave the ledger byte-identical"
        );
    }

    #[test]
    fn achieve_with_misquoted_verdict_is_refused_through_the_real_write_path() {
        let gate_home = GateHomeScope::new();
        gate_home.write_gate(
            "cafe0003",
            r#"{"verdict":"RED","exit_status":1,"tree":{"commit":"deadbeefcafebabedeadbeefcafebabedeadbeef","clean":true,"dirty_files":0}}"#,
        );
        let (_tmp, _cfg, cwd) = fixture();
        let before = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();

        let err = achieve_commit(&cwd, "T2", "GATE make-test GREEN id=cafe0003")
            .expect_err("an achieve that misquotes a RED record as GREEN must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("verdict misquoted"),
            "refusal must name the misquote: {msg}"
        );

        let after = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert_eq!(
            before, after,
            "a refused achieve must leave the ledger byte-identical"
        );
    }

    #[test]
    fn achieve_with_gate_precedes_fix_is_refused_through_the_real_write_path() {
        let gate_home = GateHomeScope::new();
        gate_home.write_gate(
            "cafe0004",
            r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"1111111111111111111111111111111111111a","clean":true,"dirty_files":0}}"#,
        );
        let (_tmp, _cfg, cwd) = fixture();
        let before = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();

        let err = achieve_commit(
            &cwd,
            "T2",
            "GATE make-test GREEN id=cafe0004 fixes 2222222222222222222222222222222222222b",
        )
        .expect_err("a gate that did not measure the named fix commit must be refused");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("is not an ancestor"),
            "refusal must name the ancestry failure: {msg}"
        );

        let after = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert_eq!(
            before, after,
            "a refused achieve must leave the ledger byte-identical"
        );
    }

    #[test]
    fn achieve_with_gate_claim_but_no_id_is_refused_through_the_real_write_path() {
        let _gate_home = GateHomeScope::new();
        let (_tmp, _cfg, cwd) = fixture();
        let before = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();

        let err = achieve_commit(&cwd, "T2", "GATE make-test GREEN, every suite passed")
            .expect_err("a GATE line with its id= missing claims a run nothing can resolve");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("gate id missing"),
            "refusal must name the missing field: {msg}"
        );

        let after = std::fs::read(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert_eq!(
            before, after,
            "a refused achieve must leave the ledger byte-identical"
        );
    }

    #[test]
    fn achieve_with_real_green_clean_gate_on_the_named_commit_succeeds() {
        let gate_home = GateHomeScope::new();
        gate_home.write_gate(
            "cafe0005",
            r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"1234567890abcdef1234567890abcdef12345678","clean":true,"dirty_files":0}}"#,
        );
        let (_tmp, _cfg, cwd) = fixture();

        achieve_commit(
            &cwd,
            "T2",
            "GATE make-test GREEN id=cafe0005 fixes 1234567890abcdef1234567890abcdef12345678",
        )
        .expect("a real GREEN clean-tree gate on the cited fix commit must be accepted");
        let t2 = load_target(&cwd, "T2");
        assert_eq!(t2.status, Status::Achieved);

        let yaml =
            std::fs::read_to_string(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert!(
            !yaml.contains(crate::gatecheck::ACCEPTED_RISK_MARKER),
            "a verified achieve must never carry the accepted-risk marker: {yaml}"
        );
    }

    /// Acceptance 4 (🎯T94): an accepted-risk achieve on gate evidence
    /// that does not verify is written — but visibly marked, so the
    /// ledger row can never be mistaken for a verified green by a
    /// reader, a grep, or jevons' audit walk.
    #[test]
    fn achieve_with_accepted_risk_on_dirty_gate_is_written_with_the_unverified_marker() {
        let gate_home = GateHomeScope::new();
        gate_home.write_gate(
            "cafe0006",
            r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"deadbeefcafebabedeadbeefcafebabedeadbeef","clean":false,"dirty_files":1}}"#,
        );
        let (_tmp, _cfg, cwd) = fixture();
        let raw = "GATE make-test GREEN id=cafe0006 — accepted-risk: gate ran dirty, the tree \
                   structurally cannot go clean here";

        achieve_commit(&cwd, "T2", raw)
            .expect("an accepted-risk attestation naming the dirt must remain writable");

        let yaml =
            std::fs::read_to_string(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert!(
            yaml.contains(crate::gatecheck::ACCEPTED_RISK_MARKER),
            "the written ledger must carry the visible marker: {yaml}"
        );
        let t2 = load_target(&cwd, "T2");
        assert_eq!(t2.status, Status::Achieved);
        assert_eq!(
            t2.attestation.as_deref(),
            Some(format!("{}: {raw}", crate::gatecheck::ACCEPTED_RISK_MARKER).as_str()),
            "the marker prefixes the attestation the caller wrote, unchanged"
        );
        assert!(
            t2.context.contains(crate::gatecheck::ACCEPTED_RISK_MARKER),
            "the Achieved audit line in context carries the marker too: {}",
            t2.context
        );

        // Re-sending the same accepted-risk text is the same claim: a
        // no-op, not a 🎯T8 immutability refusal against the marked row.
        let result = achieve_commit(&cwd, "T2", raw)
            .expect("re-achieving with the identical accepted-risk text is a no-op");
        let body = result_text(result);
        assert!(
            body.contains("already matched the ledger"),
            "identical re-achieve must use the no-change message: {body}"
        );
    }

    #[test]
    fn achieve_with_accepted_risk_prose_and_no_gate_citation_still_succeeds() {
        // Acceptance 4: explicit accepted-risk / class-3 achieves with
        // no gate citation at all remain writable (this check is scoped
        // to *cited* gates, same as jevons' internal/gate.CheckAchieve).
        let (_tmp, _cfg, cwd) = fixture();
        achieve_commit(
            &cwd,
            "T2",
            "Accepted-risk: manually smoke-tested in the running cockpit, no automated oracle \
             for this UI-only change (class-3).",
        )
        .expect("an accepted-risk attestation with no gate citation must still be writable");
        let t2 = load_target(&cwd, "T2");
        assert_eq!(t2.status, Status::Achieved);

        // Ungated is outside the gate check: nothing was checked, so
        // nothing is marked — the marker means "a cited gate did not
        // hold", never "no gate was cited".
        let yaml =
            std::fs::read_to_string(std::path::Path::new(&cwd).join("bullseye.yaml")).unwrap();
        assert!(
            !yaml.contains(crate::gatecheck::ACCEPTED_RISK_MARKER),
            "an ungated achieve must not carry the accepted-risk marker: {yaml}"
        );
    }
}
