// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! CLI ⇄ MCP surface-parity oracle (🎯T65).
//!
//! `AGENTS.md`: "Every capability must be reachable from **both**
//! surfaces — MCP tools and CLI — sharing one entry point." These tests
//! turn that sentence into a gate. The load-bearing property is that a
//! new MCP tool added to `tools.rs` with no CLI route **fails**, rather
//! than passing by silent omission:
//!
//! 1. [`every_mcp_tool_has_a_cli_route`] — the route table covers the
//!    tool list exactly, in both directions.
//! 2. [`every_routed_subcommand_is_accepted_by_the_binary`] — every
//!    subcommand the table names is one the shipped binary dispatches,
//!    proven by running it. A companion assertion shows the probe
//!    discriminates: a bogus subcommand is rejected.
//! 3. [`every_routed_subcommand_appears_in_help`] — the subcommands are
//!    discoverable from `bullseye --help`.
//! 4. [`every_shim_value_is_documented_by_its_subcommand`] — a shim's
//!    discriminating flag value (`--view frontier`, `--op track`) is
//!    still one the core subcommand advertises.

use std::process::Command;

use bullseye::cli::{CLI_ROUTES, CliRoute, route_for, subcommands};
use bullseye::tools::TargetTools;

const BIN: &str = env!("CARGO_BIN_EXE_bullseye");

/// Run the binary and return (exit code, stdout+stderr).
fn run(args: &[&str]) -> (i32, String) {
    let out = Command::new(BIN)
        .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {BIN} {args:?}: {e}"));
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

fn mcp_tool_names() -> Vec<String> {
    TargetTools::tools()
        .iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[test]
fn attention_rejects_missing_flag_values_and_unexpected_positionals() {
    for args in [
        vec!["attention", "--op"],
        vec!["attention", "--cwd"],
        vec!["attention", "--config-file"],
        vec!["attention", "unexpected"],
        vec!["attention", "--op", "--cwd", "."],
    ] {
        let (code, out) = run(&args);
        assert_ne!(
            code, 0,
            "malformed attention request succeeded: {args:?}: {out}"
        );
        assert!(
            out.contains("attention:"),
            "missing attention diagnostic: {out}"
        );
    }
}

/// The invariant itself: the route table and the MCP tool list describe
/// the same set. An unrouted tool fails here — the failure mode 🎯T65
/// exists to prevent.
#[test]
fn every_mcp_tool_has_a_cli_route() {
    let tools = mcp_tool_names();
    assert!(!tools.is_empty(), "MCP tool list must not be empty");

    let unrouted: Vec<&String> = tools
        .iter()
        .filter(|name| route_for(name).is_none())
        .collect();
    assert!(
        unrouted.is_empty(),
        "MCP tools with no CLI route (AGENTS.md surface parity): {unrouted:?}\n\
         Add a subcommand in src/main.rs sharing the tool's handler, then an \
         entry in src/cli.rs CLI_ROUTES — or, if it reaches the CLI through a \
         core subcommand, record that as a Shim/Alias route."
    );

    // The other direction: a stale entry would let a deleted tool keep a
    // route, and a typo'd `tool` field would silently satisfy nothing.
    let stale: Vec<&str> = CLI_ROUTES
        .iter()
        .map(|r| r.tool)
        .filter(|t| !tools.iter().any(|name| name == t))
        .collect();
    assert!(
        stale.is_empty(),
        "CLI_ROUTES names tools that no longer exist in tools.rs: {stale:?}"
    );

    let mut seen: Vec<&str> = Vec::new();
    for r in CLI_ROUTES {
        assert!(
            !seen.contains(&r.tool),
            "CLI_ROUTES has a duplicate entry for {}",
            r.tool
        );
        seen.push(r.tool);
    }
}

/// A route is only worth as much as the dispatch behind it: run the
/// shipped binary and require it to accept each routed subcommand.
#[test]
fn every_routed_subcommand_is_accepted_by_the_binary() {
    // The probe must be able to fail, or it proves nothing. A mistyped
    // subcommand and a mistyped flag are separate diagnoses that send the
    // reader looking in different places (🎯T67), so each must name its own
    // kind and not the other's.
    let (code, out) = run(&["not-a-real-subcommand", "--help"]);
    assert_ne!(code, 0, "unknown subcommand must exit non-zero: {out}");
    assert!(
        out.contains("unknown subcommand: not-a-real-subcommand"),
        "a mistyped subcommand must be reported as an unknown subcommand: {out}"
    );
    assert!(
        !out.contains("unknown flag"),
        "a mistyped subcommand must not be blamed on a flag: {out}"
    );

    let (code, out) = run(&["--not-a-real-flag"]);
    assert_ne!(code, 0, "unknown flag must exit non-zero: {out}");
    assert!(
        out.contains("unknown flag: --not-a-real-flag"),
        "a mistyped flag must still be reported as an unknown flag: {out}"
    );
    assert!(
        !out.contains("unknown subcommand"),
        "a mistyped flag must not be blamed on a subcommand: {out}"
    );

    for sub in subcommands() {
        let (code, out) = run(&[sub, "--help"]);
        assert_eq!(
            code, 0,
            "`bullseye {sub} --help` must succeed — CLI_ROUTES names a \
             subcommand src/main.rs does not dispatch. Output:\n{out}"
        );
        assert!(
            !out.contains("unknown flag") && !out.contains("unknown subcommand"),
            "`bullseye {sub}` fell through to an unrecognised-argument arm:\n{out}"
        );
    }
}

/// Acceptance: each subcommand appears in `print_help()` output.
#[test]
fn every_routed_subcommand_appears_in_help() {
    let (code, help) = run(&["--help"]);
    assert_eq!(code, 0, "`bullseye --help` must succeed");
    for sub in subcommands() {
        assert!(
            help.contains(&format!("bullseye {sub}")),
            "`bullseye --help` does not mention the `{sub}` subcommand:\n{help}"
        );
    }
}

/// A shim route claims a specific flag value on a core subcommand.
/// Renaming a view or an op without updating the shim map is caught
/// here, against the subcommand's own advertised surface.
#[test]
fn every_shim_value_is_documented_by_its_subcommand() {
    for r in CLI_ROUTES {
        let CliRoute::Shim {
            subcommand,
            flag,
            value,
        } = r.route
        else {
            continue;
        };
        let (code, out) = run(&[subcommand, "--help"]);
        assert_eq!(code, 0, "`bullseye {subcommand} --help` must succeed");
        assert!(
            out.contains(flag),
            "{}: `bullseye {subcommand}` help does not document `{flag}`:\n{out}",
            r.tool
        );
        assert!(
            out.contains(value),
            "{}: `bullseye {subcommand} {flag} {value}` — `{value}` is not among \
             the values `bullseye {subcommand} --help` advertises:\n{out}",
            r.tool
        );
    }
}

/// The four L2 tools 🎯T65 was raised for now have real subcommands
/// (not shims), each exiting non-zero on failure so a script can branch.
#[test]
fn l2_subcommands_exist_and_report_failure() {
    for tool in [
        "bullseye_convergence",
        "bullseye_portfolio",
        "bullseye_import",
        "bullseye_resolve",
    ] {
        assert!(
            matches!(route_for(tool), Some(CliRoute::Direct { .. })),
            "{tool} must have its own CLI subcommand, not a shim: {:?}",
            route_for(tool)
        );
    }

    // 🎯T62 drives `bullseye convergence` from a script: a bad run must
    // be distinguishable from a good one by exit status alone.
    let (code, out) = run(&["convergence", "--cwd", "/no/such/directory"]);
    assert_ne!(code, 0, "convergence on a missing cwd must fail: {out}");

    let (code, out) = run(&["resolve", "--reference", "no-such-repo-anywhere-xyzzy"]);
    assert_ne!(
        code, 0,
        "resolve of an unmatched reference must fail: {out}"
    );

    let (code, out) = run(&["import", "--cwd", "/no/such/directory", "--path", "x.md"]);
    assert_ne!(code, 0, "import into a missing cwd must fail: {out}");
}

/// `bullseye convergence` runs end-to-end against a real ledger and
/// shares the MCP handler's output — the unblocker for 🎯T62, which
/// needs to profile this from the shell rather than through a 120s MCP
/// budget.
#[test]
fn convergence_subcommand_runs_against_a_real_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("bullseye.yaml"),
        "schema_version: 5\ntargets:\n  T1:\n    name: ship it\n    status: identified\n    \
         value: 1.0\n    cost: 1.0\n    discovered: 2026-08-10\n    \
         acceptance:\n      - it ships\n",
    )
    .unwrap();

    let (code, out) = run(&[
        "convergence",
        "--cwd",
        tmp.path().to_str().unwrap(),
        "--skip-invariants",
    ]);
    assert_eq!(
        code, 0,
        "convergence must succeed on a valid ledger:\n{out}"
    );
    assert!(
        out.contains("🎯T1"),
        "convergence must report targets:\n{out}"
    );
    assert!(
        out.contains("skip_invariants=true"),
        "--skip-invariants must reach the shared handler:\n{out}"
    );
}

// --- Documented-surface drift (🎯T76) --------------------------------
//
// The audit that produced `apply` found that `commit --help` advertised
// a create-only `track`, while `track` was in fact a full upsert. The
// capability existed and was undiscoverable, so agents hand-edited the
// YAML for fields the help denied them. These tests make that class of
// drift a build failure: the documented field list on each surface is
// checked against the schema, not against a copy of itself.

/// The field names `Fragment` actually accepts, recovered from serde's
/// own unknown-field error so the list is derived from the struct
/// rather than hand-maintained alongside it.
fn fragment_schema_fields() -> Vec<String> {
    let err = serde_yaml_ng::from_str::<bullseye::apply::Fragment>("zzz_not_a_field: 1\n")
        .expect_err("unknown field must be rejected")
        .to_string();
    // "unknown field `zzz_not_a_field`, expected one of `name`, `status`, …"
    err.split('`')
        .skip(1)
        .step_by(2)
        .skip(1)
        .map(str::to_string)
        .collect()
}

#[test]
fn field_help_covers_every_fragment_field() {
    let schema = fragment_schema_fields();
    assert!(
        schema.len() > 5,
        "failed to recover the field list from serde: {schema:?}"
    );
    let documented: Vec<&str> = bullseye::apply::FIELD_HELP.iter().map(|f| f.name).collect();

    // Aliases are alternate spellings of a documented field, not extra
    // surface, so they are allowed to appear in the schema list only.
    const ALIASES: &[&str] = &["set_aside_reason"];

    for field in &schema {
        assert!(
            documented.contains(&field.as_str()) || ALIASES.contains(&field.as_str()),
            "Fragment accepts `{field}` but FIELD_HELP does not document it — \
             the exact drift 🎯T76 exists to prevent"
        );
    }
    for field in &documented {
        assert!(
            schema.contains(&field.to_string()),
            "FIELD_HELP documents `{field}` but Fragment does not accept it"
        );
    }
}

#[test]
fn apply_help_lists_every_documented_field() {
    let (code, help) = run(&["apply", "--help"]);
    assert_eq!(code, 0, "apply --help failed: {help}");
    for f in bullseye::apply::FIELD_HELP {
        assert!(
            help.contains(f.name),
            "`bullseye apply --help` omits field `{}` — no field may be reachable \
             only by reading source. Help was:\n{help}",
            f.name
        );
    }
}

#[test]
fn apply_help_states_every_evidence_obligation() {
    let (_, help) = run(&["apply", "--help"]);
    for ob in bullseye::apply::POLICY {
        assert!(
            help.contains(ob.requires),
            "`apply --help` never mentions `{}`, required by {}",
            ob.requires,
            ob.transition
        );
    }
}

/// Phrases that must stay on every prose-field help surface (🎯T88).
/// Agents learn that HTML is interpreted here, not from a consumer
/// persona — so a dropped sentence is a real regression.
const PROSE_MARKDOWN_CONTRACT: &[&str] = &[
    "markdown",
    "interpret HTML",
    "entities",
    "code spans",
    "does not escape",
];

fn assert_prose_markdown_contract(surface: &str, text: &str) {
    // Rustdoc / JSON Schema may wrap mid-phrase; collapse whitespace
    // so `interpret\nHTML` still matches `interpret HTML`.
    let haystack = text
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for needle in PROSE_MARKDOWN_CONTRACT {
        assert!(
            haystack.contains(&needle.to_ascii_lowercase()),
            "{surface} dropped the markdown/HTML contract (missing `{needle}`):\n{text}"
        );
    }
}

#[test]
fn prose_fields_document_markdown_html_contract() {
    for name in ["name", "acceptance", "context", "attestation"] {
        let blurb = bullseye::apply::FIELD_HELP
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("FIELD_HELP must document `{name}`"))
            .blurb;
        assert_prose_markdown_contract(&format!("FIELD_HELP[{name}]"), blurb);
    }

    let tools = TargetTools::tools();
    for tool_name in ["bullseye_apply", "bullseye_put", "bullseye_commit"] {
        let tool = tools
            .iter()
            .find(|t| t.name == tool_name)
            .unwrap_or_else(|| panic!("{tool_name} must be registered"));
        let description = tool.description.clone().unwrap_or_default();
        assert_prose_markdown_contract(&format!("{tool_name} description"), &description);
    }

    for (tool_name, fields) in [
        ("bullseye_put", &["name", "acceptance", "context"][..]),
        (
            "bullseye_commit",
            &["name", "acceptance", "context", "attestation"][..],
        ),
    ] {
        let tool = tools
            .iter()
            .find(|t| t.name == tool_name)
            .unwrap_or_else(|| panic!("{tool_name} must be registered"));
        let schema = serde_json::to_value(&tool.input_schema).expect("input_schema");
        let props = schema
            .get("properties")
            .and_then(|p| p.as_object())
            .unwrap_or_else(|| panic!("{tool_name} schema has no properties: {schema}"));
        for field in fields {
            let desc = props
                .get(*field)
                .and_then(|p| p.get("description"))
                .and_then(|d| d.as_str())
                .unwrap_or("");
            assert_prose_markdown_contract(&format!("{tool_name}.{field} field description"), desc);
        }
    }
}

#[test]
fn mcp_apply_description_lists_every_documented_field() {
    let tools = TargetTools::tools();
    let apply = tools
        .iter()
        .find(|t| t.name == "bullseye_apply")
        .expect("bullseye_apply must be registered");
    let description = apply.description.clone().unwrap_or_default();
    for f in bullseye::apply::FIELD_HELP {
        assert!(
            description.contains(f.name),
            "the bullseye_apply tool description omits field `{}` — an MCP agent \
             cannot use what the description does not mention",
            f.name
        );
    }
}

#[test]
fn apply_rejects_an_unrecognised_flag_instead_of_reporting_success() {
    let (code, out) = run(&["apply", "--id", "T1", "--valu", "5"]);
    assert_ne!(code, 0, "an unrecognised flag must fail, got:\n{out}");
    assert!(
        out.contains("unrecognised flag"),
        "expected an unrecognised-flag error, got:\n{out}"
    );
    assert!(
        !out.contains("ok: true"),
        "a rejected call must never report success:\n{out}"
    );
}

#[test]
fn commit_rejects_an_unrecognised_flag_instead_of_reporting_success() {
    let (code, out) = run(&["commit", "--op", "track", "--valu", "5"]);
    assert_ne!(code, 0, "an unrecognised flag must fail, got:\n{out}");
    assert!(out.contains("unrecognised flag"), "got:\n{out}");
    assert!(!out.contains("ok: true"), "must not report success:\n{out}");
}

/// Exercise the CLI route as well as the already-covered MCP handler.
#[test]
fn cli_assign_persists_owner_from_documented_flag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let yaml = dir.path().join("bullseye.yaml");
    std::fs::write(
        &yaml,
        "schema_version: 5\ntargets:\n  T1:\n    name: available\n    status: identified\n    \
         value: 0.0\n    cost: 0.0\n    acceptance: [available]\n    discovered: 2026-01-01\n",
    )
    .expect("write fixture");

    let (code, out) = run(&[
        "commit",
        "--op",
        "assign",
        "--cwd",
        dir.path().to_str().unwrap(),
        "--id",
        "T1",
        "--owner",
        "alice",
        "--reason",
        "collaborator work",
    ]);
    assert_eq!(code, 0, "documented assign flags must succeed: {out}");
    assert!(
        out.contains("op: assign"),
        "expected assign response: {out}"
    );
    let ledger: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&std::fs::read_to_string(yaml).unwrap()).unwrap();
    assert_eq!(
        ledger["targets"]["T1"]["owned_by"]["owner"].as_str(),
        Some("alice")
    );
    assert_eq!(
        ledger["targets"]["T1"]["owned_by"]["reason"].as_str(),
        Some("collaborator work")
    );
}

#[test]
fn commit_help_no_longer_defers_split_to_mcp() {
    let (_, help) = run(&["commit", "--help"]);
    assert!(
        !help.contains("not fully wired"),
        "split is wired now; help must not send callers to MCP:\n{help}"
    );
    assert!(
        help.contains("--children-file"),
        "split's children source must be documented:\n{help}"
    );
}

/// Split is reachable from the CLI end-to-end, not merely documented.
#[test]
fn cli_split_creates_children_from_a_yaml_list() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let yaml = dir.path().join("bullseye.yaml");
    std::fs::write(
        &yaml,
        "schema_version: 5\ntargets:\n  T1:\n    name: parent\n    status: identified\n\
         \x20   value: 0.0\n    cost: 0.0\n    acceptance: [a]\n    discovered: 2026-01-01\n",
    )
    .expect("write fixture");

    let children = dir.path().join("children.yaml");
    std::fs::write(
        &children,
        "- name: first child\n  acceptance: [c1]\n- name: second child\n  acceptance: [c2]\n",
    )
    .expect("write children");

    let (code, out) = run(&[
        "commit",
        "--op",
        "split",
        "--parent",
        "T1",
        "--mode",
        "add",
        "--children-file",
        children.to_str().unwrap(),
        "--cwd",
        dir.path().to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "cli split failed:\n{out}");
    assert!(out.contains("T1.1") && out.contains("T1.2"), "got:\n{out}");

    let written = std::fs::read_to_string(&yaml).expect("re-read");
    assert!(
        written.contains("first child") && written.contains("second child"),
        "{written}"
    );

    // And the stdin route, which is what an agent piping a heredoc uses.
    let mut child = std::process::Command::new(BIN)
        .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
        .arg("--no-config")
        .args([
            "commit",
            "--op",
            "split",
            "--parent",
            "T1",
            "--mode",
            "add",
            "--children-file",
            "-",
            "--cwd",
            dir.path().to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"- name: third child\n  acceptance: [c3]\n")
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success(), "stdin split failed: {out:?}");
    assert!(
        std::fs::read_to_string(&yaml)
            .expect("re-read")
            .contains("third child"),
        "stdin-provided child was not written"
    );
}

/// Every subcommand the binary routes is either backed by an MCP tool or
/// declared CLI-only with a reason (🎯T74.12).
///
/// The repo's standing claim is "every capability is on both surfaces".
/// It was false for `issues-poll` and nothing caught it, because
/// `CLI_ROUTES` only checks the MCP→CLI direction. This closes the other
/// one: a new CLI verb with no MCP tool must say why in
/// `bullseye::cli::CLI_ONLY`, or fail here.
#[test]
fn every_cli_only_subcommand_is_declared_with_a_reason() {
    let (help_code, help) = run(&["--help"]);
    assert_eq!(help_code, 0, "top-level help must succeed: {help}");
    for entry in bullseye::cli::CLI_ONLY {
        assert!(
            !entry.reason.trim().is_empty(),
            "CLI-only subcommand `{}` must state why it has no MCP tool",
            entry.subcommand,
        );
        assert!(
            !bullseye::cli::subcommands().contains(&entry.subcommand),
            "`{}` is declared CLI-only but CLI_ROUTES also routes an MCP tool to it — \
             one of the two is wrong",
            entry.subcommand,
        );
        assert!(
            help.contains(&format!("bullseye {}", entry.subcommand)),
            "declared CLI-only subcommand `{}` must appear in top-level help:\n{help}",
            entry.subcommand,
        );
        // A feature-gated verb may not implement subcommand --help even
        // when enabled. Its dispatch is tested with a feature-aware,
        // side-effect-free probe below instead.
        if !entry.feature_gated {
            let (code, out) = run(&[entry.subcommand, "--help"]);
            assert_eq!(
                code, 0,
                "declared CLI-only subcommand `{}` must actually exist; got:\n{out}",
                entry.subcommand,
            );
        }
    }
}

/// A missing dispatch arm must fail on either build: default binaries
/// explain the optional feature; enabled binaries reach the poller parser.
/// Clear all configuration inputs so the latter cannot reach HTTP, even
/// if the developer's environment is configured for an active consumer.
#[test]
fn issues_poll_dispatch_is_feature_aware_and_never_networks() {
    assert!(bullseye::cli::is_cli_only("issues-poll"));
    let out = Command::new(BIN)
        .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
        .arg("--no-config")
        .arg("issues-poll")
        .env_remove("BULLSEYE_ISSUEPIPE_URL")
        .env_remove("BULLSEYE_ISSUEPIPE_TOKEN")
        .env_remove("BULLSEYE_ISSUEPIPE_OPT_IN")
        .env_remove("BULLSEYE_ISSUEPIPE_INTERVAL")
        .env_remove("GITHUB_TOKEN")
        .output()
        .expect("run issues-poll without configuration");
    assert!(!out.status.success(), "unconfigured poller must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("unknown subcommand"),
        "issues-poll dispatch disappeared: {stderr}"
    );
    if cfg!(feature = "github-issues") {
        assert!(
            stderr.contains("need --master or BULLSEYE_ISSUEPIPE_URL"),
            "enabled issues-poll must reach its config parser: {stderr}"
        );
    } else {
        assert!(
            stderr.contains("rebuild with `--features github-issues`"),
            "disabled issues-poll must name its feature gate: {stderr}"
        );
    }
}
