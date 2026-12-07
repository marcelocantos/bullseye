// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

use std::process;

use bullseye::handler::{
    TargetHandler, handle_commit, handle_convergence, handle_import, handle_open,
    handle_plan_checks, handle_portfolio, handle_query, handle_resolve,
};
use bullseye::tools::{
    CommitTool, ConvergenceTool, ImportTool, MomentumEntry, OpenTool, PlanChecksTool,
    PortfolioTool, QueryTool, ResolveTool,
};
use rust_mcp_sdk::mcp_server::{HyperServerOptions, hyper_server};
use rust_mcp_sdk::schema::{
    CallToolResult, ContentBlock, Implementation, InitializeResult, ProtocolVersion,
    ServerCapabilities, ServerCapabilitiesTools,
};
use rust_mcp_sdk::{ToMcpServerHandler, error::SdkResult};

const AGENT_GUIDE: &str = include_str!("../docs/agents-guide.md");

/// Restore the default SIGPIPE disposition for CLI paths (🎯T77).
///
/// Rust's runtime sets SIGPIPE to `SIG_IGN`, so a write to a closed
/// pipe returns EPIPE and `println!` panics — `bullseye query … | head`
/// prints a panic and a backtrace note where every other Unix tool
/// exits quietly. Agents pipe CLI output into `head`/`grep` constantly,
/// and that panic reads as a bullseye failure rather than a truncated
/// read.
///
/// Deliberately NOT applied to `serve`, which returns before this is
/// called. A server running with the default disposition is *killed* by
/// a client that disconnects mid-write — which is the reason Rust
/// ignores the signal in the first place. The right disposition depends
/// on whether the process is a filter or a server, and bullseye is both.
fn restore_default_sigpipe() {
    // SAFETY: called once, on the CLI path only, before any output.
    // Setting a signal disposition is async-signal-safe and there are
    // no other threads running at this point.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Loopback address the HTTP MCP daemon binds by default (🎯T78).
/// Loopback only, deliberately: the ledger is a local artifact and the
/// server has no authentication of its own.
const DEFAULT_SERVE_ADDR: &str = bullseye::settings::DEFAULT_ADDR;

/// The MCP server identity and capability advertisement.
///
/// Shared by both transports (🎯T78): stdio and the HTTP daemon must
/// present the identical tool set, so there is exactly one definition
/// and no second registration list to drift.
fn server_details() -> InitializeResult {
    InitializeResult {
        server_info: Implementation {
            name: "bullseye".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            title: Some("Bullseye — Intent Ledger MCP Server".to_string()),
            description: Some(
                "Shared intent ledger: desired states, dependencies, and claim lifecycle. \
                 Core tools: bullseye_open, bullseye_query, bullseye_commit, bullseye_plan_checks."
                    .to_string(),
            ),
            icons: vec![],
            website_url: None,
        },
        capabilities: ServerCapabilities {
            tools: Some(ServerCapabilitiesTools { list_changed: None }),
            ..Default::default()
        },
        meta: None,
        instructions: Some(
            "Bullseye is an intent ledger (git-for-intent), not a task assigner. \
             Core tools: bullseye_open (discover/init/context), bullseye_query \
             (views: context|frontier|target|list|summary|graph|validate), \
             bullseye_commit (ops: track|block|split|achieve|defer|reopen), \
             bullseye_plan_checks (plan only). User intent overrides the frontier. \
             Commit at boundaries for lasting work; do not gate one-shot tasks on the graph. \
             Legacy tools remain as shims; portfolio/github/convergence/import/resolve are extended (L2)."
                .to_string(),
        ),
        protocol_version: ProtocolVersion::V2025_11_25.into(),
    }
}

#[tokio::main]
async fn main() -> SdkResult<()> {
    bullseye::config::use_product_external_root();
    let args: Vec<String> = std::env::args().collect();
    let mut overrides = bullseye::settings::Overrides::default();
    let rest =
        bullseye::settings::peel_args(&args[1..], &mut overrides, true).unwrap_or_else(|e| {
            eprintln!("configuration: {e}");
            process::exit(1)
        });

    // `serve` starts the HTTP transport and never returns; it is handled
    // before the subcommand table because it is async and the table's
    // arms all exit the process (🎯T78).
    // CLI writes are attributed to the T3 thread that ran them (🎯T231). The
    // daemon never reads this: its callers name themselves per request.
    if rest.first().is_none_or(|a| a != "serve") {
        bullseye::actor::adopt_process_env();
    }
    if rest.first().is_some_and(|a| a == "serve") {
        let serve_args = &rest[1..];
        if has_flag(serve_args, "--help") {
            println!(
                "bullseye serve [--config FILE | --no-config] [--addr HOST:PORT] [--t3-plugin | --no-t3-plugin]\n\
                 \n\
                 Start the HTTP MCP server. Endpoint: /mcp\n\
                 Configuration: $XDG_CONFIG_HOME/bullseye/config.yaml (fallback ~/.config/bullseye/config.yaml).\n\
                 Precedence: built-in defaults < YAML file < environment < command line.\n\
                 --config FILE (or BULLSEYE_CONFIG) selects a file; --no-config bypasses files.\n\
                 Default address: {DEFAULT_SERVE_ADDR} (addr / BULLSEYE_ADDR / --addr)\n\
                 --t3-plugin (or BULLSEYE_T3_PLUGIN=1) also serves the T3 Code sidebar\n\
                 panel WebSocket at /plugins/t3 on the same listener (off by default;\n\
                 loopback only).\n\
                 --no-t3-plugin disables a configured plugin; --t3-plugin=false also works.\n\
                 Commit mode (process-wide): BULLSEYE_COMMIT=1 and optional\n\
                 BULLSEYE_INTEGRATION_REF=refs/heads/master, or --commit-mode / --no-commit-mode.\n\
                 Other startup overrides: --data-dir PATH, --default-location in_repo|external,\n\
                 --integration-ref refs/heads/master, --cache-ttl-secs N.\n\
                 --print-addr prints the effective listener address and exits without starting a daemon.\n\
                 \n\
                 This is the only MCP transport; a bare `bullseye` invocation is a\n\
                 stale stdio registration and exits with instructions.\n\
                 \n\
                 Verify with: lsof -iTCP:<port> -sTCP:LISTEN\n\
                 Do NOT probe /mcp with bare curl — MCP answers JSON-RPC POSTs, so a\n\
                 plain GET returns nothing and reads as \"server down\"."
            );
            process::exit(0);
        }
        let remainder = bullseye::settings::peel_args(serve_args, &mut overrides, false)
            .unwrap_or_else(|e| {
                eprintln!("configuration: {e}");
                process::exit(1)
            });
        if let Err(msg) = reject_unknown_flags(&remainder, SERVE_FLAGS, "serve") {
            eprintln!("{msg}");
            process::exit(1);
        }
        if remainder.iter().any(|a| !a.starts_with('-')) {
            eprintln!("serve: unexpected positional argument");
            process::exit(1);
        }
        let settings = configure(overrides);
        if has_flag(&remainder, "--print-addr") {
            println!("{}", settings.addr);
            return Ok(());
        }
        return serve_http(&settings.addr, settings.t3_plugin).await;
    }

    // Help/version and stale stdio registrations remain diagnosable even with a broken config.
    if rest
        .first()
        .is_some_and(|s| !matches!(s.as_str(), "--help" | "--help-agent" | "--version"))
        && !has_flag(&rest, "--help")
    {
        configure(overrides);
    }

    // 🎯T77: from here down we are a CLI, so behave like one when a
    // reader goes away.
    restore_default_sigpipe();

    if !rest.is_empty() {
        match rest[0].as_str() {
            "--version" => {
                println!("bullseye {}", bullseye::version::VERSION);
                process::exit(0);
            }
            "--help" => {
                print_help();
                process::exit(0);
            }
            "--help-agent" => {
                print_help();
                println!();
                print!("{AGENT_GUIDE}");
                process::exit(0);
            }
            "open" => cli_exit(cli_open(&rest[1..])),
            "query" => cli_exit(cli_query(&rest[1..])),
            "github-link" => {
                let args = &rest[1..];
                if has_flag(args, "--help") {
                    println!(
                        "bullseye github-link [--cwd DIR] [--op status|retry]\nAutomatic GitHub linking follows the ledger's origin. Every linked issue remains synchronized; local rejection is recorded on its target. See docs/github-auto-link.md."
                    );
                    process::exit(0);
                }
                if let Err(error) = reject_unknown_flags(
                    args,
                    &[("--cwd", true), ("--op", true), ("--help", false)],
                    "github-link",
                ) {
                    eprintln!("{error}");
                    process::exit(1);
                }
                let mut i = 0;
                while i < args.len() {
                    let flag = args[i].split('=').next().unwrap();
                    if !["--cwd", "--op"].contains(&flag)
                        || flag_value(&args[i..], flag)
                            .is_none_or(|v| v.is_empty() || v.starts_with("--"))
                    {
                        eprintln!("github-link: unexpected or incomplete argument {}", args[i]);
                        process::exit(1);
                    }
                    i += if args[i].contains('=') { 1 } else { 2 };
                }
                cli_exit(bullseye::attention::link::request(
                    &default_cwd(args),
                    &flag_value(args, "--op").unwrap_or_else(|| "status".into()),
                ));
            }
            "attention" => {
                let args = &rest[1..];
                if let Err(error) = reject_unknown_flags(
                    args,
                    &[
                        ("--cwd", true),
                        ("--op", true),
                        ("--config-file", true),
                        ("--help", false),
                    ],
                    "attention",
                ) {
                    eprintln!("{error}");
                    process::exit(1);
                }
                if has_flag(args, "--help") {
                    println!(
                        "bullseye attention [--cwd DIR] [--op status|configure|disable|disposition] [--config-file FILE]\nConfigure a ledger-scoped PO webhook or record a report disposition. Configure supplies owner_thread, webhook_file, optional due_soon_days, min_interval_secs, check_ins and mirror. Disposition supplies target, report_id, decision, reason, optional evidence and wake_id. See docs/owner-attention.md."
                    );
                    process::exit(0);
                }
                let mut i = 0;
                while i < args.len() {
                    let flag = args[i].split('=').next().unwrap();
                    if !["--cwd", "--op", "--config-file"].contains(&flag) {
                        eprintln!("attention: unexpected argument {}", args[i]);
                        process::exit(1);
                    }
                    if flag_value(&args[i..], flag)
                        .is_none_or(|value| value.is_empty() || value.starts_with("--"))
                    {
                        eprintln!("attention: {flag} requires a value");
                        process::exit(1);
                    }
                    i += if args[i].contains('=') { 1 } else { 2 };
                }
                let config = flag_value(args, "--config-file")
                    .map(std::fs::read_to_string)
                    .transpose()
                    .unwrap_or_else(|error| {
                        eprintln!("attention: {error}");
                        process::exit(1)
                    });
                cli_exit(bullseye::attention::request(
                    &default_cwd(args),
                    &flag_value(args, "--op").unwrap_or_else(|| "status".into()),
                    config.as_deref(),
                ));
            }
            "commit" => cli_exit(cli_commit(&rest[1..])),
            "apply" => cli_exit(cli_apply(&rest[1..])),
            "restore" => cli_exit(cli_restore(&rest[1..])),
            "repair-context-indent" => cli_exit(cli_repair_context_indent(&rest[1..])),
            "plan-checks" => cli_exit(cli_plan_checks(&rest[1..])),
            "run-checks" => process::exit(cli_run_checks(&rest[1..])),
            "convergence" => cli_exit(cli_convergence(&rest[1..])),
            "portfolio" => cli_exit(cli_portfolio(&rest[1..])),
            "import" => cli_exit(cli_import(&rest[1..])),
            "resolve" => cli_exit(cli_resolve(&rest[1..])),
            "sync-priorities" => {
                #[cfg(feature = "sqlite")]
                match bullseye::priorities::run_sync(&rest[1..]) {
                    Ok(msg) => {
                        println!("{msg}");
                        process::exit(0);
                    }
                    Err(e) => {
                        eprintln!("sync-priorities: {e}");
                        process::exit(1);
                    }
                }
                #[cfg(not(feature = "sqlite"))]
                {
                    eprintln!(
                        "sync-priorities: this binary was built without the `sqlite` feature \
                         (cargo build --no-default-features). Rebuild with default features \
                         or `--features sqlite`."
                    );
                    process::exit(1);
                }
            }
            "github" => match bullseye::github::run(&rest[1..]) {
                Ok(msg) => {
                    println!("{msg}");
                    process::exit(0);
                }
                Err(e) => {
                    eprintln!("github: {e}");
                    process::exit(1);
                }
            },
            "issues-poll" => {
                #[cfg(feature = "github-issues")]
                match bullseye::github_issues::http::run(&rest[1..]) {
                    Ok(msg) => {
                        println!("{msg}");
                        process::exit(0);
                    }
                    Err(e) => {
                        eprintln!("issues-poll: {e}");
                        process::exit(1);
                    }
                }
                #[cfg(not(feature = "github-issues"))]
                {
                    eprintln!(
                        "issues-poll: rebuild with `--features github-issues` \
                         (event-path consumer; 🎯T33)."
                    );
                    process::exit(1);
                }
            }
            // A leading `-` is the only thing that distinguishes a mistyped
            // flag from a mistyped subcommand, and the two send the reader
            // looking in different places (🎯T67).
            other if other.starts_with('-') => {
                eprintln!("unknown flag: {other}");
                eprintln!();
                print_help();
                process::exit(1);
            }
            other => {
                eprintln!("unknown subcommand: {other}");
                eprintln!();
                print_help();
                process::exit(1);
            }
        }
    }

    // Bare invocation used to start an stdio MCP server (🎯T81). HTTP is
    // now the only transport, so this shape is almost always a stale
    // stdio registration pointing at the binary.
    //
    // Fail here rather than printing usage. A registration that spawns
    // this expects an MCP handshake on stdout; usage text would be read
    // as protocol noise and the client would hang waiting — far harder
    // to diagnose than a process that exits saying what to do instead.
    eprintln!(
        "bullseye no longer speaks stdio — HTTP is the only MCP transport.\n\
         \n\
         Start the server:   bullseye serve   (listens on {DEFAULT_SERVE_ADDR}, endpoint /mcp)\n\
         Under launchd:      launchd/install.sh   (from a clone of the repo)\n\
         \n\
         Then register the URL rather than this binary:\n\
         \x20 claude mcp add --scope user --transport http bullseye http://{DEFAULT_SERVE_ADDR}/mcp\n\
         \x20 grok   mcp add --transport http bullseye http://{DEFAULT_SERVE_ADDR}/mcp\n\
         \n\
         If you reached this from an MCP client, its config still names the\n\
         binary as a command; change it to a url entry and restart the session.\n\
         \n\
         `bullseye --help` lists the CLI subcommands."
    );
    process::exit(2);
}

fn configure(overrides: bullseye::settings::Overrides) -> &'static bullseye::settings::Settings {
    let settings = bullseye::settings::load(overrides).unwrap_or_else(|e| {
        eprintln!("configuration: {e}");
        process::exit(1)
    });
    if let Some(file) = &settings.file {
        eprintln!("bullseye: configuration {}", file.display());
    }
    bullseye::settings::install(settings).unwrap_or_else(|e| {
        eprintln!("configuration: {e}");
        process::exit(1)
    });
    bullseye::settings::current().expect("settings installed")
}

fn print_help() {
    println!(
        "bullseye {} — Intent Ledger MCP Server",
        bullseye::version::VERSION
    );
    println!();
    println!("USAGE:");
    println!("    bullseye [--config FILE | --no-config] [startup overrides] <command>");
    println!(
        "    Default config: $XDG_CONFIG_HOME/bullseye/config.yaml or ~/.config/bullseye/config.yaml"
    );
    println!("    Precedence: defaults < config file < environment < command line");
    println!("    bullseye github-link [--cwd DIR] [--op status|retry]");
    println!(
        "                               GitHub origins link automatically; every known issue remains synchronized."
    );
    println!(
        "    --[no-]github-auto-link, --issuepipe-url URL, --issuepipe-token-file PATH override github settings."
    );
    println!("    bullseye serve [startup overrides] [--print-addr]");
    println!("                               Start the HTTP MCP server (default 127.0.0.1:18743,");
    println!("                               endpoint /mcp; env BULLSEYE_ADDR). --t3-plugin or");
    println!(
        "                               BULLSEYE_T3_PLUGIN=1 adds the T3 panel at /plugins/t3"
    );
    println!(
        "    bullseye --commit-mode serve   # or BULLSEYE_COMMIT=1 — process-wide commit mode"
    );
    println!("    bullseye open [--cwd DIR] [--location in_repo|external]");
    println!(
        "    bullseye attention [--cwd DIR] [--op status|configure|disable] [--config-file FILE]"
    );
    println!("    bullseye query --view VIEW [--cwd DIR] [--id ID] [--filter F]");
    println!(
        "                               [--format json] [--model-class economy|standard|frontier]"
    );
    println!("    bullseye apply [--cwd DIR] (-f FILE | - | --id ID --set k=v ...)");
    println!("                               The single write verb — see bullseye apply --help");
    println!("    bullseye restore --from REV --id ID[,ID] --reason TEXT [--cwd DIR]");
    println!(
        "    bullseye repair-context-indent --pre-repair-sha256 HEX --reason TEXT [--cwd DIR] [--dry-run]"
    );
    println!("    bullseye commit --op OP [flags]   # sugar over apply; see commit --help");
    println!("                               [--models YAML] [--adopt-model-preferences]");
    println!("    bullseye plan-checks --id ID [--cwd DIR]");
    println!(
        "    bullseye convergence [--cwd DIR] [--skip-invariants] [--momentum ID=MULT,...]\n\
         \x20                              Extended: invariants + frontier + recommendation"
    );
    println!(
        "    bullseye portfolio [--root DIR] [--max-depth N] [--momentum ID=MULT,...]\n\
         \x20                              Extended: cross-repo WSJF ranking"
    );
    println!(
        "    bullseye import --path FILE.md [--cwd DIR] [--location L] [--force]\n\
         \x20                              Extended: markdown targets → bullseye.yaml"
    );
    println!(
        "    bullseye resolve --reference REF [--workspace-root DIR]\n\
         \x20                              Extended: repo reference → absolute path"
    );
    println!("    bullseye sync-priorities ...   Extended: portfolio frontier → SQLite");
    println!(
        "    bullseye run-checks (--id ID | --all) [--cwd DIR]   Explicitly execute declared checks"
    );
    println!("    bullseye github sync ...       Extended: GitHub issues ⇄ targets");
    println!(
        "    bullseye issues-poll ...       Extended: issuepipe Master → targets (feature github-issues)"
    );
    println!(
        "        [--interval SECS]          continuous consumer (0=once; env BULLSEYE_ISSUEPIPE_INTERVAL)"
    );
    println!();
    println!("FLAGS:");
    println!("    --version             Print version");
    println!("    --help                Print this help");
    println!("    --help-agent          Print help and agent guide");
    println!("    --config FILE         Select startup YAML (also BULLSEYE_CONFIG)");
    println!(
        "    --no-config           Bypass startup files; retain environment and CLI overrides"
    );
    println!("    --addr HOST:PORT      Override listener address");
    println!("    --t3-plugin / --no-t3-plugin     Enable/disable the T3 panel endpoint");
    println!("    --commit-mode / --no-commit-mode Enable/disable process-wide commit mode");
    println!("    --data-dir PATH       Override the external ledger root");
    println!("    --integration-ref REF Override the commit-mode integration ref");
    println!("    --cache-ttl-secs N    Override cache lifetime (zero disables caching)");
    println!(
        "    --default-location L  Create default when location omitted (in_repo|external; 🎯T61)"
    );
    println!(
        "                           Also: config default_location / env BULLSEYE_DEFAULT_LOCATION."
    );
    println!();
    println!("Core contract: docs/api-v1-core.md");
    println!(
        "Startup settings: docs/configuration.md (global flags precede commands; serve accepts them after)"
    );
}

fn cli_exit(result: Result<String, String>) -> ! {
    match result {
        Ok(msg) => {
            print!("{msg}");
            if !msg.ends_with('\n') {
                println!();
            }
            process::exit(0);
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(1);
        }
    }
}

fn tool_result_text(
    result: Result<CallToolResult, rust_mcp_sdk::schema::schema_utils::CallToolError>,
) -> Result<String, String> {
    match result {
        Ok(r) => Ok(text_from_result(r)),
        Err(e) => Err(e.to_string()),
    }
}

fn text_from_result(result: CallToolResult) -> String {
    result
        .content
        .into_iter()
        .map(|block| match block {
            ContentBlock::TextContent(t) => t.text,
            other => format!("{other:?}"),
        })
        .collect::<Vec<_>>()
        .join("")
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{name}=")) {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn default_cwd(args: &[String]) -> String {
    flag_value(args, "--cwd").unwrap_or_else(|| {
        std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| ".".to_string())
    })
}

fn cli_open(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok(
            "bullseye open [--cwd DIR] [--location in_repo|external] [--project-name NAME]\n"
                .to_string(),
        );
    }
    tool_result_text(handle_open(OpenTool {
        cwd: default_cwd(args),
        location: flag_value(args, "--location"),
        project_name: flag_value(args, "--project-name"),
        recent_days: flag_value(args, "--recent-days").and_then(|s| s.parse().ok()),
    }))
}

fn cli_query(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok(
            "bullseye query --view VIEW [--cwd DIR] [--id ID] [--filter active|achieved|set_aside|all]\n\
             views: context|frontier|target|list|summary|graph|validate\n\
             frontier: [--model-class economy|standard|frontier] (minimum capability)\n\
             target/frontier: [--format text|json] (structured target records for dispatchers)\n\
             summary: --frontier-details (full unbounded summary with frontier detail)\n\
             graph (🎯T57): [--scope active|all|achieved|set_aside] [--nodes ID,ID]\n\
                           [--seeds ID,ID] [--expand ancestors,descendants,children,parents,frontier]\n\
               default: whole active graph (depends_on edges). nodes= explicit set;\n\
               seeds+expand= intelligent neighborhood. Disjoint components OK.\n"
                .to_string(),
        );
    }
    let nodes = flag_value(args, "--nodes").map(|s| {
        s.split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
    });
    let seeds = flag_value(args, "--seeds").map(|s| {
        s.split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
    });
    let expand = flag_value(args, "--expand").map(|s| {
        s.split(|c: char| c == ',' || c.is_whitespace())
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
    });
    tool_result_text(handle_query(QueryTool {
        model_class: flag_value(args, "--model-class"),
        format: flag_value(args, "--format"),
        cwd: default_cwd(args),
        view: flag_value(args, "--view"),
        id: flag_value(args, "--id"),
        filter: flag_value(args, "--filter"),
        recent_days: flag_value(args, "--recent-days").and_then(|s| s.parse().ok()),
        momentum: None,
        frontier_details: Some(has_flag(args, "--frontier-details")),
        scope: flag_value(args, "--scope"),
        nodes,
        seeds,
        expand,
    }))
}

/// Flags `bullseye commit` accepts, and whether each takes a value.
/// Declared for the same reason as [`APPLY_FLAGS`]: an unrecognised
/// flag must fail rather than return `ok: true` (🎯T76).
const COMMIT_FLAGS: &[(&str, bool)] = &[
    ("--models", true),
    ("--adopt-model-preferences", false),
    ("--cwd", true),
    ("--op", true),
    ("--id", true),
    ("--child-of", true),
    ("--name", true),
    ("--value", true),
    ("--cost", true),
    ("--acceptance", true),
    ("--checks", true),
    ("--adopt-command-checks", false),
    ("--all", false),
    ("--context", true),
    ("--status", true),
    ("--depends-on", true),
    ("--blocks", true),
    ("--origin", true),
    ("--tags", true),
    ("--actual-cost", true),
    ("--attestation", true),
    ("--reason", true),
    ("--owner", true),
    ("--postponed-until", true),
    ("--postpone-predicate", true),
    ("--parent", true),
    ("--mode", true),
    ("--children-file", true),
    ("--retire-reason", true),
    ("--tail", true),
    ("--base", true),
    ("--due", true),
    ("--help", false),
];

fn cli_commit(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") || args.is_empty() {
        return Ok("bullseye commit --op OP [--cwd DIR] [fields]\n\
             ops: track|block|split|achieve|defer|reopen|assign|unassign|postpone|wake|rehash|migrate-model-tags\n\
             track:  --name NAME --acceptance A [--acceptance A2] [--id ID] [--child-of P]\n\
             \x20      [--checks YAML]  (executable checks, e.g.\n\
             \x20      '[{command: {run: cargo test --workspace}}]')\n\
             \x20      [--due YYYY-MM-DD]  (calendar deadline; --due '' clears)\n\
             \x20      [--models YAML] [--adopt-model-preferences] (execute/review preferences; '' clears)\n\
             migrate-model-tags: [--adopt-model-preferences] (lossless legacy model/review tag migration)\n\
             block:  --id ID --blocks T1[,T2]\n\
             achieve: --id ID --attestation TEXT [--actual-cost N] [--base sha256:…]\n\
             defer/reopen/rehash: --id ID --reason TEXT (rehash: reason only)\n\
             postpone: --id ID [--postponed-until YYYY-MM-DD] [--postpone-predicate TEXT]\n\
             wake: --id ID\n\
             assign: --id ID --owner HANDLE --reason TEXT\n\
             split: --parent P --mode add|aggregate|retire --children-file F|- \n\
             \x20      (children: YAML list of {name, acceptance[, id, context, tags, depends_on]})\n\
             \x20      [--retire-reason TEXT] [--tail T1,T2]\n\
             \n\
             Every op above is sugar over `bullseye apply`, which reaches the same\n\
             fields directly and in bulk. See `bullseye apply --help`.\n"
            .to_string());
    }
    reject_unknown_flags(args, COMMIT_FLAGS, "commit")?;
    let op = flag_value(args, "--op").ok_or_else(|| "commit requires --op".to_string())?;

    // 🎯T76: `split` children are structured, which is why the CLI
    // route used to send callers to MCP. They are read here as a YAML
    // list from a file or stdin, so split is reachable from both
    // surfaces like every other capability.
    let children = match flag_value(args, "--children-file") {
        Some(src) => {
            let text = if src == "-" {
                let mut buf = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
                    .map_err(|e| format!("commit: cannot read stdin: {e}"))?;
                buf
            } else {
                std::fs::read_to_string(&src)
                    .map_err(|e| format!("commit: cannot read {src}: {e}"))?
            };
            let parsed: Vec<bullseye::tools::SubdivisionChild> = serde_yaml_ng::from_str(&text)
                .map_err(|e| {
                    format!(
                        "commit: --children-file must be a YAML list of \
                         {{name, acceptance[, id, context, tags, depends_on]}}: {e}"
                    )
                })?;
            Some(parsed)
        }
        None => None,
    };
    let mut acceptance = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--acceptance"
            && let Some(v) = args.get(i + 1)
        {
            acceptance.push(v.clone());
            i += 2;
            continue;
        }
        i += 1;
    }
    let blocks = flag_value(args, "--blocks").map(|s| {
        s.split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
    });
    tool_result_text(handle_commit(CommitTool {
        models: flag_value(args, "--models"),
        adopt_model_preferences: has_flag(args, "--adopt-model-preferences"),
        cwd: default_cwd(args),
        op,
        id: flag_value(args, "--id"),
        child_of: flag_value(args, "--child-of"),
        name: flag_value(args, "--name"),
        value: flag_value(args, "--value").and_then(|s| s.parse().ok()),
        cost: flag_value(args, "--cost").and_then(|s| s.parse().ok()),
        acceptance: if acceptance.is_empty() {
            None
        } else {
            Some(acceptance)
        },
        checks: flag_value(args, "--checks"),
        adopt_command_checks: has_flag(args, "--adopt-command-checks"),
        context: flag_value(args, "--context"),
        status: flag_value(args, "--status"),
        depends_on: flag_value(args, "--depends-on").map(|s| {
            s.split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect()
        }),
        blocks,
        origin: flag_value(args, "--origin"),
        tags: flag_value(args, "--tags").map(|s| {
            s.split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect()
        }),
        actual_cost: flag_value(args, "--actual-cost").and_then(|s| s.parse().ok()),
        attestation: flag_value(args, "--attestation"),
        reason: flag_value(args, "--reason"),
        postponed_until: flag_value(args, "--postponed-until"),
        postpone_predicate: flag_value(args, "--postpone-predicate"),
        parent: flag_value(args, "--parent"),
        mode: flag_value(args, "--mode"),
        children,
        retire_reason: flag_value(args, "--retire-reason"),
        tail: None,
        owner: flag_value(args, "--owner"),
        base: flag_value(args, "--base"),
        due: flag_value(args, "--due"),
    }))
}

fn cli_plan_checks(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok("bullseye plan-checks --id ID [--cwd DIR]\n".to_string());
    }
    let id = flag_value(args, "--id").ok_or_else(|| "plan-checks requires --id".to_string())?;
    tool_result_text(handle_plan_checks(PlanChecksTool {
        cwd: default_cwd(args),
        id,
    }))
}

/// Run a target's declared command checks and exit non-zero if any is
/// red (🎯T85) — the verb that turns a declared check into a gate.
///
/// CLI-only on purpose. `bullseye.yaml` is a checked-in file agents
/// write, so executing strings from it must be an act a human or agent
/// deliberately performs, never something an MCP tool does while
/// answering a read. Each command is printed before it runs.
///
/// Exit codes: 0 all checks passed; 1 at least one failed; 2 nothing
/// failed but something could not be run here (a sawmill kind, or a kind
/// this build does not understand). 2 is deliberately not 0 — "not
/// checked" must never read as "checked".
fn cli_run_checks(args: &[String]) -> i32 {
    if has_flag(args, "--help") {
        println!(
            "bullseye run-checks (--id ID | --all) [--cwd DIR]\n\
             \n\
             --id ID   Run one target's declared checks. Exit 0 = all passed,\n\
             \x20         1 = a check failed, 2 = a check could not be run here\n\
             \x20         (sawmill kind, or an unknown kind from a newer bullseye).\n\
             \x20         2 is deliberately not 0: 'not checked' is not 'checked'.\n\
             \n\
             --all     Gate mode. Run every declared command check in the ledger\n\
             \x20         and exit 1 if any is RED. Checks this build cannot run are\n\
             \x20         counted and printed, but do not fail the gate — so the\n\
             \x20         claim is precisely 'no declared command check is red',\n\
             \x20         never 'everything is verified'.\n"
        );
        return 0;
    }
    if bullseye::ops::already_inside_a_check_run() {
        eprintln!(
            "refusing to run checks from inside a check run (🎯T86).\n\
             \n\
             A declared check invoked bullseye's own check runner, which would \
             recurse without bound — every level spawning the next until the \
             timeout. Declare the underlying command the gate would run (a test \
             binary, a make target) rather than the gate itself."
        );
        return 2;
    }
    if has_flag(args, "--all") {
        return cli_run_checks_all(args);
    }
    let Some(id) = flag_value(args, "--id") else {
        eprintln!("run-checks requires --id or --all");
        return 2;
    };
    let cwd = default_cwd(args);
    let path = match bullseye::store::discover_anywhere(std::path::Path::new(&cwd)) {
        Some(p) => p,
        None => {
            eprintln!("no bullseye.yaml found from {cwd}");
            return 2;
        }
    };
    let file = match bullseye::store::load(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let plan = match bullseye::ops::verify_plan(&file, &id) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };

    println!(
        "Running checks for 🎯{} \"{}\"",
        plan.target_id, plan.target_name
    );
    for check in &plan.checks {
        println!("  {}. {}", check.index + 1, check.description);
    }
    println!();

    let repo_root = path.parent().unwrap_or(std::path::Path::new("."));
    let ran = bullseye::ops::run_command_checks(&plan, repo_root);
    for r in &ran {
        let mark = match r.outcome {
            bullseye::ops::CheckOutcome::Pass => "PASS",
            bullseye::ops::CheckOutcome::Fail => "FAIL",
            bullseye::ops::CheckOutcome::Unsupported => "SKIP",
            bullseye::ops::CheckOutcome::Pending => "....",
        };
        print!("{mark}  {}. {}", r.index + 1, r.description);
        match &r.detail {
            Some(d) => println!(" — {d}"),
            None => println!(),
        }
    }

    match bullseye::ops::ran_verdict(&ran) {
        bullseye::ops::CheckOutcome::Pass => {
            println!("\nAll {} check(s) passed.", ran.len());
            0
        }
        bullseye::ops::CheckOutcome::Fail => {
            println!("\nFAILED.");
            1
        }
        _ => {
            println!(
                "\nNOT VERIFIED — one or more checks could not be run here. \
                 This is not a pass."
            );
            2
        }
    }
}

/// Gate mode: run every declared command check in the ledger (🎯T86).
///
/// Fails only on a RED check. Checks this build cannot run — sawmill
/// kinds, or a kind from a newer bullseye — are counted and printed but
/// do not fail the gate, because a repo that legitimately mixes kinds
/// would otherwise be unable to use this at all. The summary states
/// exactly what was adjudicated so the result cannot be read as a
/// broader claim than it is.
fn cli_run_checks_all(args: &[String]) -> i32 {
    let cwd = default_cwd(args);
    let path = match bullseye::store::discover_anywhere(std::path::Path::new(&cwd)) {
        Some(p) => p,
        None => {
            eprintln!("no bullseye.yaml found from {cwd}");
            return 2;
        }
    };
    let file = match bullseye::store::load(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };

    let with_checks: Vec<&String> = file
        .targets
        .iter()
        .filter(|(_, t)| !t.checks.is_empty())
        .map(|(id, _)| id)
        .collect();

    if with_checks.is_empty() {
        println!("No target declares checks — nothing to run.");
        return 0;
    }

    let repo_root = path.parent().unwrap_or(std::path::Path::new("."));
    let (mut passed, mut failed, mut skipped) = (0usize, 0usize, 0usize);
    for id in &with_checks {
        let plan = match bullseye::ops::verify_plan(&file, id) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{id}: {e}");
                failed += 1;
                continue;
            }
        };
        for r in bullseye::ops::run_command_checks(&plan, repo_root) {
            let mark = match r.outcome {
                bullseye::ops::CheckOutcome::Pass => {
                    passed += 1;
                    "PASS"
                }
                bullseye::ops::CheckOutcome::Fail => {
                    failed += 1;
                    "FAIL"
                }
                _ => {
                    skipped += 1;
                    "SKIP"
                }
            };
            print!("{mark}  🎯{id}  {}", r.description);
            match &r.detail {
                Some(d) => println!(" — {d}"),
                None => println!(),
            }
        }
    }

    println!(
        "\n{passed} passed, {failed} failed, {skipped} not runnable here \
         (across {} target(s) declaring checks).",
        with_checks.len()
    );
    if failed > 0 {
        println!("GATE FAILED — a declared check is red.");
        return 1;
    }
    if skipped > 0 {
        println!(
            "Gate passed: no declared command check is red. \
             {skipped} check(s) were NOT adjudicated here."
        );
    } else {
        println!("Gate passed: every declared check ran and passed.");
    }
    0
}

/// `--momentum T1=1.5,T2=0.5` → the wire shape the tools take.
fn momentum_entries(args: &[String]) -> Result<Option<Vec<MomentumEntry>>, String> {
    let Some(raw) = flag_value(args, "--momentum") else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (id, mult) = part
            .split_once('=')
            .ok_or_else(|| format!("--momentum: expected ID=MULTIPLIER, got {part:?}"))?;
        let multiplier: f64 = mult
            .trim()
            .parse()
            .map_err(|_| format!("--momentum: {mult:?} is not a number"))?;
        out.push(MomentumEntry {
            id: id.trim().to_string(),
            multiplier,
        });
    }
    Ok(if out.is_empty() { None } else { Some(out) })
}

/// A `--cwd` that does not exist is an operator error, not an empty
/// ledger — the shared handlers report the latter as an ordinary result,
/// so scripts driving these subcommands need the distinction up front.
fn require_dir(cwd: &str) -> Result<(), String> {
    if std::path::Path::new(cwd).is_dir() {
        return Ok(());
    }
    Err(format!("--cwd {cwd}: not a directory"))
}

fn cli_convergence(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok("bullseye convergence [--cwd DIR] [--skip-invariants] \
             [--momentum ID=MULT,...]\n\
             Runs the project's `make bullseye` invariants (unless --skip-invariants),\n\
             scans for unreleased fixes, and prints the target summary plus a\n\
             next-action recommendation. Exits non-zero on error.\n"
            .to_string());
    }
    let cwd = default_cwd(args);
    require_dir(&cwd)?;
    tool_result_text(handle_convergence(ConvergenceTool {
        cwd,
        momentum: momentum_entries(args)?,
        skip_invariants: Some(has_flag(args, "--skip-invariants")),
    }))
}

fn cli_portfolio(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok(
            "bullseye portfolio [--root DIR] [--max-depth N] [--momentum ID=MULT,...]\n\
             Scans the workspace root (default ~/work) for repos with targets and\n\
             ranks them by aggregate WSJF score.\n"
                .to_string(),
        );
    }
    tool_result_text(handle_portfolio(PortfolioTool {
        root: flag_value(args, "--root"),
        max_depth: flag_value(args, "--max-depth").and_then(|s| s.parse().ok()),
        momentum: momentum_entries(args)?,
    }))
}

fn cli_import(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok(
            "bullseye import --path FILE.md [--cwd DIR] [--location in_repo|external] [--force]\n\
             Imports targets from a /cv-style markdown file into bullseye.yaml.\n\
             Refuses to overwrite an existing bullseye.yaml without --force.\n"
                .to_string(),
        );
    }
    let cwd = default_cwd(args);
    require_dir(&cwd)?;
    tool_result_text(handle_import(ImportTool {
        cwd,
        path: flag_value(args, "--path"),
        location: flag_value(args, "--location"),
        force: has_flag(args, "--force"),
    }))
}

fn cli_resolve(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") {
        return Ok("bullseye resolve --reference REF [--workspace-root DIR]\n\
             Resolves a leaf name, org/repo fragment, or absolute path to a repo root.\n\
             Ambiguous or unmatched references exit non-zero.\n"
            .to_string());
    }
    let reference = flag_value(args, "--reference")
        .or_else(|| args.first().filter(|a| !a.starts_with('-')).cloned())
        .ok_or_else(|| "resolve requires --reference REF".to_string())?;
    tool_result_text(handle_resolve(ResolveTool {
        reference,
        workspace_root: flag_value(args, "--workspace-root"),
    }))
}

/// Flags `bullseye apply` accepts, and whether each takes a value.
///
/// Declared rather than discovered so an unrecognised flag can be an
/// error. The old hand-rolled parsing accepted anything and returned
/// `ok: true`, which meant a typo'd flag looked like a successful
/// write — a documented reason agents gave up on the CLI and edited
/// the YAML by hand (🎯T76).
const APPLY_FLAGS: &[(&str, bool)] = &[
    ("--adopt-model-preferences", false),
    ("--cwd", true),
    ("--file", true),
    ("-f", true),
    ("--id", true),
    ("--set", true),
    ("--base", true),
    ("--remove", true),
    ("--reason", true),
    ("--help", false),
];

/// Reject any flag the subcommand does not declare.
fn reject_unknown_flags(
    args: &[String],
    spec: &[(&str, bool)],
    subcommand: &str,
) -> Result<(), String> {
    let mut i = 0;
    while i < args.len() {
        let tok = &args[i];
        // A bare "-" means stdin; anything else starting with "-" is a
        // flag we must recognise. Values are skipped explicitly below,
        // so a value that happens to look like a flag is not misread.
        if tok == "-" || !tok.starts_with('-') {
            i += 1;
            continue;
        }
        let (name, inline_value) = match tok.split_once('=') {
            Some((n, _)) => (n, true),
            None => (tok.as_str(), false),
        };
        match spec.iter().find(|(f, _)| *f == name) {
            Some((_, takes_value)) => {
                i += if *takes_value && !inline_value { 2 } else { 1 };
            }
            None => {
                let accepted = spec.iter().map(|(f, _)| *f).collect::<Vec<_>>().join(", ");
                return Err(format!(
                    "{subcommand}: unrecognised flag `{name}`.\nAccepted flags: {accepted}\n\
                     Run `bullseye {subcommand} --help` for the full field list."
                ));
            }
        }
    }
    Ok(())
}

/// All values given for a repeatable flag, in order.
fn flag_values(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            if let Some(v) = args.get(i + 1) {
                out.push(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{name}=")) {
            out.push(rest.to_string());
        }
        i += 1;
    }
    out
}

/// `bullseye apply` help, with the field list generated from
/// [`bullseye::apply::FIELD_HELP`] so the documented surface cannot
/// drift from the schema (🎯T76).
fn apply_help() -> String {
    let mut s = String::from(
        "bullseye apply [--cwd DIR] (-f FILE | - | --id ID --set k=v ...)\n\
         \n\
         Applies a partial desired-state fragment. Fields you do not mention are\n\
         left alone, and targets you do not mention are never removed — removal is\n\
         explicit via `remove:` (fragment) or --remove ID[,ID] (flags).\n\
         \n\
         Fragment form (YAML on stdin or -f FILE):\n\
         \x20 base: sha256:…            # optional CAS token; mismatch = code=conflict\n\
         \x20 targets:\n\
         \x20   T55: {value: 8}         # patch an existing target\n\
         \x20   _new: {name: …, acceptance: [ … ]}   # `_` prefix allocates an ID\n\
         \x20 remove: [T99]\n\
         \x20 adopt_model_preferences: true  # required for first schema-v7 models block\n\
         \n\
         Flag form:\n\
         \x20 bullseye apply --id T55 --set value=8 --set cost=5\n\
         \x20 --adopt-model-preferences acknowledges first models adoption in either form\n\
         \n\
         Prose fields (name, acceptance, context, attestation) are markdown.\n\
         Downstream renderers interpret HTML. Cite tags as entities or code\n\
         spans. Bullseye stores the text as written and does not escape.\n\
         \n\
         Fields:\n",
    );
    for f in bullseye::apply::FIELD_HELP {
        s.push_str(&format!("\x20 {:<19} {}\n", f.name, f.blurb));
    }
    s.push_str("\nEvidence required by transition:\n");
    for ob in bullseye::apply::POLICY {
        s.push_str(&format!(
            "\x20 {:<28} requires `{}`\n",
            ob.transition, ob.requires
        ));
    }
    s
}

fn parse_cli_bool(value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => Err(format!("expected true or false, got `{other}`")),
    }
}

/// Build a one-target request from `--id` plus repeated `--set k=v`.
///
/// Values are typed by field rather than by parsing each as YAML:
/// target prose routinely contains colons and commas, and a
/// YAML-parsed `--set name="T5: do the thing"` would silently become a
/// map. Unknown keys still fail, because the assembled mapping is
/// deserialized into `Fragment`, which denies unknown fields.
fn fragment_from_sets(sets: &[String]) -> Result<bullseye::apply::Fragment, String> {
    use serde_yaml_ng::Value;
    let mut map = serde_yaml_ng::Mapping::new();
    let mut acceptance: Vec<Value> = Vec::new();
    for pair in sets {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| format!("--set expects key=value, got `{pair}`"))?;
        match key {
            "value" | "cost" | "actual_cost" => {
                let n: f64 = value
                    .parse()
                    .map_err(|_| format!("--set {key}={value}: expected a number"))?;
                map.insert(Value::from(key), Value::from(n));
            }
            // Repeatable: each --set acceptance=… appends one criterion,
            // because criteria contain commas and must not be split.
            "acceptance" => acceptance.push(Value::from(value)),
            "context_replace" => {
                let b = parse_cli_bool(value)
                    .map_err(|e| format!("--set context_replace={value}: {e}"))?;
                map.insert(Value::from(key), Value::from(b));
            }
            "tags" | "depends_on" | "blocks" => {
                let items: Vec<Value> = value
                    .split(',')
                    .map(|p| p.trim())
                    .filter(|p| !p.is_empty())
                    .map(Value::from)
                    .collect();
                map.insert(Value::from(key), Value::Sequence(items));
            }
            _ => {
                map.insert(Value::from(key), Value::from(value));
            }
        }
    }
    if !acceptance.is_empty() {
        map.insert(Value::from("acceptance"), Value::Sequence(acceptance));
    }
    // serde's own error already enumerates the legal fields.
    serde_yaml_ng::from_value(Value::Mapping(map)).map_err(|e| e.to_string())
}

const RESTORE_FLAGS: &[(&str, bool)] = &[
    ("--cwd", true),
    ("--from", true),
    ("--id", true),
    ("--reason", true),
    ("--help", false),
];

fn restore_help() -> String {
    "bullseye restore --from REV --id ID[,ID] --reason TEXT [--cwd DIR]\n\
     Re-insert target rows absent from the live ledger but present at REV\n\
     (commit SHA or ref) of bullseye.yaml. Refuses to overwrite live ids.\n\
     Routes through the locked atomic writer (commit mode when enabled).\n"
        .to_string()
}

fn cli_restore(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") || args.is_empty() {
        return Ok(restore_help());
    }
    reject_unknown_flags(args, RESTORE_FLAGS, "restore")?;
    let from = flag_value(args, "--from")
        .ok_or_else(|| "restore requires --from REV (source git revision)".to_string())?;
    let id_raw = flag_value(args, "--id")
        .ok_or_else(|| "restore requires --id ID or ID,ID,...".to_string())?;
    let reason =
        flag_value(args, "--reason").ok_or_else(|| "restore requires --reason TEXT".to_string())?;
    let ids: Vec<String> = id_raw
        .split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if ids.is_empty() {
        return Err("restore requires at least one id in --id".to_string());
    }
    let req = bullseye::restore::RestoreRequest {
        source_rev: from,
        ids,
        reason,
    };
    tool_result_text(bullseye::handler::restore_request(&default_cwd(args), req))
}

const REPAIR_CONTEXT_INDENT_FLAGS: &[(&str, bool)] = &[
    ("--cwd", true),
    ("--pre-repair-sha256", true),
    ("--reason", true),
    ("--dry-run", false),
    ("--help", false),
];

fn repair_context_indent_help() -> String {
    "bullseye repair-context-indent --pre-repair-sha256 HEX --reason TEXT [--cwd DIR] [--dry-run]
     Re-indent dedented lines inside `context: |` literal blocks so a unloadable
     bullseye.yaml parses again without a whole-file rewrite. Records pre/post
     file SHA256 and refuses when the on-disk hash does not match --pre-repair-sha256.
"
    .to_string()
}

fn cli_repair_context_indent(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") || args.is_empty() {
        return Ok(repair_context_indent_help());
    }
    reject_unknown_flags(args, REPAIR_CONTEXT_INDENT_FLAGS, "repair-context-indent")?;
    let pre = flag_value(args, "--pre-repair-sha256")
        .ok_or_else(|| "repair-context-indent requires --pre-repair-sha256 HEX".to_string())?;
    let reason = flag_value(args, "--reason")
        .ok_or_else(|| "repair-context-indent requires --reason TEXT".to_string())?;
    let dry_run = has_flag(args, "--dry-run");
    let req = bullseye::context_indent_repair::ContextIndentRepairRequest {
        pre_repair_sha256: pre,
        reason,
        dry_run,
    };
    tool_result_text(bullseye::handler::context_indent_repair_request(
        &default_cwd(args),
        req,
    ))
}

fn cli_apply(args: &[String]) -> Result<String, String> {
    if has_flag(args, "--help") || args.is_empty() {
        return Ok(apply_help());
    }
    reject_unknown_flags(args, APPLY_FLAGS, "apply")?;

    let from_file = flag_value(args, "-f").or_else(|| flag_value(args, "--file"));
    let from_stdin = args.iter().any(|a| a == "-");

    let mut req: bullseye::apply::ApplyRequest = if let Some(path) = from_file {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("apply: cannot read {path}: {e}"))?;
        serde_yaml_ng::from_str(&text).map_err(|e| format!("apply: {path}: {e}"))?
    } else if from_stdin {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .map_err(|e| format!("apply: cannot read stdin: {e}"))?;
        serde_yaml_ng::from_str(&text).map_err(|e| format!("apply: stdin: {e}"))?
    } else {
        let id = flag_value(args, "--id").ok_or_else(|| {
            "apply: give either a fragment (-f FILE or -) or --id ID with --set k=v".to_string()
        })?;
        let frag = fragment_from_sets(&flag_values(args, "--set"))?;
        let mut targets = std::collections::BTreeMap::new();
        targets.insert(id, frag);
        bullseye::apply::ApplyRequest {
            targets,
            ..Default::default()
        }
    };

    // Flags layer over a fragment so `-f frag.yaml --base <hash>` works.
    if has_flag(args, "--adopt-model-preferences") {
        req.adopt_model_preferences = true;
    }
    if let Some(base) = flag_value(args, "--base") {
        req.base = Some(base);
    }
    if let Some(reason) = flag_value(args, "--reason") {
        req.reason = Some(reason);
    }
    if let Some(remove) = flag_value(args, "--remove") {
        req.remove.extend(
            remove
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty()),
        );
    }

    tool_result_text(bullseye::handler::apply_request(&default_cwd(args), req))
}

/// Flags `bullseye serve` accepts.
const SERVE_FLAGS: &[(&str, bool)] = &[("--print-addr", false), ("--help", false)];

/// Run the HTTP MCP server until terminated (🎯T78).
///
/// Same handler and same `server_details` as the stdio path — only the
/// transport differs, which is what keeps the two surfaces honest.
async fn serve_http(addr: &str, t3_plugin: bool) -> SdkResult<()> {
    let (host, port) = bullseye::settings::parse_addr(addr).expect("startup validated address");
    let host = host.to_owned();

    // 🎯T114: the panel endpoint serves an unauthenticated local ledger, so
    // refuse to pair it with a non-loopback listener rather than expose it.
    if t3_plugin && let Err(msg) = bullseye::t3_plugin::require_loopback(&host) {
        eprintln!("serve: {msg}");
        process::exit(1);
    }

    eprintln!(
        "bullseye {} serving MCP on http://{host}:{port}/mcp",
        bullseye::version::VERSION
    );
    if t3_plugin {
        eprintln!(
            "bullseye T3 panel endpoint enabled on ws://{host}:{port}{}",
            bullseye::t3_plugin::PATH
        );
    }
    eprintln!("{}", bullseye::commit_mode::startup_status_line());

    let mut server = hyper_server::create_server(
        server_details(),
        TargetHandler.to_mcp_server_handler(),
        HyperServerOptions {
            host: host.clone(),
            port,
            middlewares: vec![std::sync::Arc::new(
                bullseye::handler::ThreadHeaderMiddleware,
            )],
            ..Default::default()
        },
    );
    // The advertiser publishes only once this process answers its own
    // probe, and withdraws on SIGINT/SIGTERM; dropping it covers a
    // normal return. A bind failure returns before anything is published.
    let advertisement = if t3_plugin {
        server = server.with_route(bullseye::t3_plugin::PATH, bullseye::t3_plugin::route());
        bullseye::t3_discovery::spawn_advertiser(&host, port)
    } else {
        None
    };
    let listener = server.server_handle();
    let serving = server.start();
    tokio::pin!(serving);
    let attention_worker = tokio::select! {
        result = &mut serving => return result,
        ready = listener.listening() => {
            if ready.is_none() { return serving.await; }
            bullseye::attention::spawn()
        },
    };
    // Background writers start only after this process owns the listener.
    #[cfg(feature = "github-issues")]
    bullseye::github_issues::http::maybe_spawn_background_from_env();
    let result = serving.await;
    attention_worker.abort();
    if let Some(advertisement) = advertisement {
        advertisement
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .withdraw();
    }
    result
}

#[cfg(test)]
mod commit_flag_tests {
    use std::collections::BTreeSet;

    use super::{COMMIT_FLAGS, cli_commit};

    fn flags_named_in_commit_help() -> BTreeSet<String> {
        let help = cli_commit(&["--help".to_string()]).expect("commit help");
        let mut flags = BTreeSet::new();
        for line in help.lines() {
            // Example YAML embeds unrelated CLI flags (e.g. cargo test --workspace).
            if line.contains("cargo test") {
                continue;
            }
            for word in line.split_whitespace() {
                if !word.starts_with("--") {
                    continue;
                }
                let bare = word.trim_start_matches('-');
                let end = bare
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .unwrap_or(bare.len());
                let name = bare[..end].trim_end_matches('-');
                if !name.is_empty() {
                    flags.insert(format!("--{name}"));
                }
            }
        }
        flags
    }

    #[test]
    fn every_flag_named_in_commit_help_is_accepted_by_commit_whitelist() {
        let flags = flags_named_in_commit_help();
        assert!(
            flags.contains("--owner"),
            "commit help must document --owner for assign"
        );
        for flag in flags {
            assert!(
                COMMIT_FLAGS.iter().any(|(accepted, _)| *accepted == flag),
                "commit help documents {flag} but COMMIT_FLAGS rejects it"
            );
        }
    }
}
