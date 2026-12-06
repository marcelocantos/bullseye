// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! HTTP transport oracle (🎯T78).
//!
//! HTTP is the only MCP transport (🎯T81), so this test carries the
//! whole server surface: if a tool is registered but not advertised
//! here, it is not reachable by any agent at all. It refuses to take
//! that on trust and boots the shipped binary to read back what the
//! server actually advertises.
//!
//! Uses `curl` rather than an HTTP crate on purpose — enabling
//! `hyper-server` already cost 76 crates (docs/build-perf-2026-04-11.md),
//! and a test client has no business adding more.

use std::process::{Child, Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_bullseye");

/// A port high enough to avoid the fleet's daemons (spyder 3030,
/// vellum-view 18742, bullseye's own default 18743).
const TEST_PORT: u16 = 18797;

struct Server {
    process: Child,
    _data: Option<tempfile::TempDir>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn post(port: u16, body: &str) -> String {
    post_with_session(port, body, None).0
}

/// POST to /mcp, optionally carrying a session id, returning
/// `(body, session_id_from_response_headers)`.
///
/// Streamable HTTP is session-oriented: `initialize` mints an
/// `Mcp-Session-Id` and every later call must present it, or the server
/// answers "Session not found". Discovered by this test failing that
/// way, which is exactly what it is for.
fn post_with_session(port: u16, body: &str, session: Option<&str>) -> (String, Option<String>) {
    let url = format!("http://127.0.0.1:{port}/mcp");
    let mut cmd = Command::new("curl");
    cmd.args([
        "-s",
        "-D",
        "-",
        "--max-time",
        "10",
        "-X",
        "POST",
        &url,
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json, text/event-stream",
    ]);
    if let Some(id) = session {
        cmd.args(["-H", &format!("Mcp-Session-Id: {id}")]);
    }
    cmd.args(["-d", body]);
    let out = cmd.output().expect("curl runs");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();

    let session_id = text
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("mcp-session-id:"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_string());

    // Split headers from body at the blank line so assertions match on
    // payload rather than on header text.
    let body_text = match text.find("\r\n\r\n") {
        Some(i) => text[i + 4..].to_string(),
        None => match text.find("\n\n") {
            Some(i) => text[i + 2..].to_string(),
            None => text.clone(),
        },
    };
    (body_text, session_id)
}

fn start(port: u16) -> Server {
    start_with_gate_home(port, None)
}

fn start_with_gate_home(port: u16, gate_home: Option<&std::path::Path>) -> Server {
    let data = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(BIN);
    cmd.env("BULLSEYE_GITHUB_AUTO_LINK", "0");
    cmd.env("BULLSEYE_DATA_DIR", data.path());
    cmd.args(["--no-config", "--no-t3-plugin", "--no-commit-mode"]);
    if let Some(home) = gate_home {
        cmd.env("JEVONS_HOME", home);
    }
    let child = cmd
        .args(["serve", "--addr", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bullseye serve");
    let server = Server {
        process: child,
        _data: Some(data),
    };

    // Wait for the listener rather than sleeping a fixed amount.
    for _ in 0..100 {
        if !post(port, r#"{"jsonrpc":"2.0","id":0,"method":"ping"}"#).is_empty() {
            return server;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("bullseye serve never answered on port {port}");
}

fn initialize(port: u16) -> (String, String) {
    let (body, session) = post_with_session(
        port,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        None,
    );
    let session = session.expect("initialize must mint an Mcp-Session-Id");
    // The spec requires this before any other request.
    post_with_session(
        port,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        Some(&session),
    );
    (body, session)
}

#[test]
fn server_helpers_never_open_inherited_attention_state() {
    const PROBE_ROOT: &str = "BULLSEYE_TEST_INHERITED_DATA_PROBE";
    const CANARY: &str =
        "# Parent state must remain untouched.\nversion: 1\nsequence: 77\nroutes: {}\n";
    if let Some(root) = std::env::var_os(PROBE_ROOT) {
        let _server = start(TEST_PORT + 20);
        for _ in 0..50 {
            assert!(
                std::fs::read_to_string(std::path::Path::new(&root).join("attention/routes.yaml"))
                    .unwrap()
                    == CANARY,
                "test daemon opened and rewrote inherited attention state; it could load production routes"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        return;
    }
    // A separate test process makes the inherited-default-root trap explicit
    // without changing this parallel test process's environment.
    let inherited = tempfile::tempdir().unwrap();
    std::fs::create_dir(inherited.path().join("attention")).unwrap();
    std::fs::write(inherited.path().join("attention/routes.yaml"), CANARY).unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "server_helpers_never_open_inherited_attention_state",
            "--nocapture",
        ])
        .env(PROBE_ROOT, inherited.path())
        .env("BULLSEYE_DATA_DIR", inherited.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "probe did not run"
    );
    assert_eq!(
        std::fs::read_to_string(inherited.path().join("attention/routes.yaml")).unwrap(),
        CANARY
    );
    assert_eq!(
        std::fs::read_dir(inherited.path().join("attention"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn http_transport_serves_mcp_and_advertises_every_registered_tool() {
    let port = TEST_PORT;
    let _server = start(port);

    let (init, session) = initialize(port);
    assert!(
        init.contains("\"name\":\"bullseye\""),
        "initialize should identify the server, got:\n{init}"
    );
    assert!(
        init.contains("protocolVersion"),
        "initialize should negotiate a protocol version, got:\n{init}"
    );

    // Every tool the binary registers must be reachable over HTTP.
    // With stdio gone there is no second path that could compensate for
    // a gap here.
    let (listed, _) = post_with_session(
        port,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        Some(&session),
    );
    for tool in bullseye::tools::TargetTools::tools() {
        assert!(
            listed.contains(tool.name.as_str()),
            "tool `{}` is registered but not advertised over HTTP:\n{listed}",
            tool.name
        );
    }
    // And the write verb specifically, since that is the one 🎯T76 added.
    assert!(listed.contains("bullseye_apply"), "got:\n{listed}");
}

/// 🎯T107 product journey: planner writes over CLI and MCP, dispatcher reads
/// typed preferences over both surfaces, and the real ledger preserves them.
#[test]
fn model_preferences_cli_and_live_mcp_share_persistence_and_filtering() {
    use serde_json::{Value, json};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("repo");
    std::fs::create_dir(&cwd).unwrap();
    let cli = |args: &[&str]| {
        Command::new(BIN)
            .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
            .arg("--no-config")
            .args(args)
            .arg("--cwd")
            .arg(&cwd)
            .env("BULLSEYE_DATA_DIR", tmp.path().join("data"))
            .env("HOME", tmp.path())
            .env_remove("BULLSEYE_COMMIT")
            .output()
            .unwrap()
    };
    assert!(cli(&["open", "--location", "in_repo"]).status.success());
    for (id, models) in [
        ("T1", "{execute: {class: economy}}"),
        (
            "T2",
            "{execute: {class: frontier}, review: {class: standard}}",
        ),
    ] {
        let output = cli(&[
            "commit",
            "--op",
            "track",
            "--id",
            id,
            "--name",
            "Contract test",
            "--acceptance",
            "Preserves preferences",
            "--models",
            models,
            "--adopt-model-preferences",
        ]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut server = Server {
        process: Command::new(BIN)
            .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
            .arg("--no-config")
            .args(["serve", "--addr", &format!("127.0.0.1:{port}")])
            .env("BULLSEYE_DATA_DIR", tmp.path().join("data"))
            .env("HOME", tmp.path())
            .env_remove("BULLSEYE_COMMIT")
            .env_remove("BULLSEYE_T3_PLUGIN")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        _data: None,
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            server.process.try_wait().unwrap().is_none(),
            "daemon exited"
        );
        assert!(Instant::now() < deadline, "daemon never listened");
        std::thread::sleep(Duration::from_millis(25));
    }
    let (_, session) = initialize(port);
    let call = |name: &str, mut arguments: Value| -> Value {
        arguments["cwd"] = json!(cwd);
        let request = json!({"jsonrpc":"2.0","id":107,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let (body, _) = post_with_session(port, &request.to_string(), Some(&session));
        let payload = body
            .lines()
            .find_map(|l| l.strip_prefix("data: "))
            .unwrap_or(&body);
        let response: Value = serde_json::from_str(payload).unwrap();
        assert!(response.get("error").is_none(), "{response}");
        assert_ne!(response["result"]["isError"], true, "{response}");
        let content = response["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(content).unwrap_or_else(|_| json!(content))
    };
    let query = json!({"view":"frontier","model_class":"standard","format":"json"});
    let mcp = call("bullseye_query", query.clone());
    let cli_result = cli(&[
        "query",
        "--view",
        "frontier",
        "--model-class",
        "standard",
        "--format",
        "json",
    ]);
    assert!(cli_result.status.success());
    let cli_json: Value = serde_json::from_slice(&cli_result.stdout).unwrap();
    assert_eq!(mcp, cli_json);
    assert_eq!(mcp["targets"].as_array().unwrap().len(), 1);
    assert_eq!(mcp["targets"][0]["id"], "T1");
    assert_eq!(
        mcp["targets"][0]["target"]["models"]["execute"]["class"],
        "economy"
    );

    let preferences = json!({"execute":{"class":"standard","effort":"high","pins":{"codex":"owner-selected-id"}},"review":{"class":"frontier"}});
    call(
        "bullseye_commit",
        json!({"op":"track","id":"T2","models":preferences.to_string()}),
    );
    let frontier = call("bullseye_query", query);
    assert_eq!(frontier["targets"].as_array().unwrap().len(), 2);
    let target = call(
        "bullseye_query",
        json!({"view":"target","id":"T2","format":"json"}),
    );
    assert_eq!(target["target"]["models"], preferences);
    let stored = bullseye::store::load(&cwd.join("bullseye.yaml")).unwrap();
    assert_eq!(
        serde_json::to_value(stored.targets["T2"].models.as_ref().unwrap()).unwrap(),
        preferences
    );

    call(
        "bullseye_apply",
        json!({"fragment":json!({"targets":{"T2":{"clear":["models"]}}}).to_string()}),
    );
    let cleared = cli(&[
        "query", "--view", "target", "--id", "T2", "--format", "json",
    ]);
    let cleared: Value = serde_json::from_slice(&cleared.stdout).unwrap();
    assert!(cleared["target"].get("models").is_none());
}

#[test]
fn serve_rejects_a_malformed_address_rather_than_binding_something_unexpected() {
    let out = Command::new(BIN)
        .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
        .arg("--no-config")
        .args(["serve", "--addr", "127.0.0.1:not-a-port"])
        .output()
        .expect("runs");
    assert!(!out.status.success(), "malformed --addr must fail");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("HOST:PORT"), "got: {err}");
}

#[test]
fn serve_rejects_an_unrecognised_flag() {
    let out = Command::new(BIN)
        .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
        .arg("--no-config")
        .args(["serve", "--not-a-flag", "1"])
        .output()
        .expect("runs");
    assert!(!out.status.success(), "unknown flag must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unrecognised flag"),
        "got: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A bare invocation is the shape a stale stdio registration uses. It
/// must fail, and it must fail *silently on stdout* (🎯T81): an MCP
/// client spawning this expects a handshake there, so usage text would
/// be read as protocol noise and hang the client waiting — a far worse
/// failure than a process that exits explaining what to do.
#[test]
fn a_bare_invocation_fails_loudly_on_stderr_and_writes_nothing_to_stdout() {
    let out = Command::new(BIN)
        .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
        .output()
        .expect("runs");
    assert!(!out.status.success(), "bare invocation must not succeed");
    assert!(
        out.stdout.is_empty(),
        "stdout must stay empty so an MCP client sees no protocol noise, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no longer speaks stdio"), "got: {err}");
    assert!(
        err.contains("bullseye serve"),
        "must name the replacement: {err}"
    );
    assert!(
        err.contains("/mcp"),
        "must name the endpoint to register: {err}"
    );
}

/// T95: observe both executable entry points on disposable ledgers. The
/// HTTP process uses a private gate store and an ephemeral loopback port,
/// never the machine's shared Homebrew daemon.
#[test]
fn retire_gate_cli_and_http_refuse_bad_evidence_and_persist_risk_marker() {
    let gates = tempfile::tempdir().unwrap();
    std::fs::create_dir(gates.path().join("gates")).unwrap();
    std::fs::write(gates.path().join("gates/cafe9506.json"),
        r#"{"verdict":"GREEN","exit_status":0,"tree":{"commit":"1111111111111111111111111111111111111111","clean":false,"dirty_files":1}}"#).unwrap();
    let reason = "GATE test GREEN id=cafe9506 — accepted-risk: gate ran dirty";
    let expected = format!("{}: {reason}", bullseye::gatecheck::ACCEPTED_RISK_MARKER);
    let cli = |cwd: &std::path::Path, args: &[&str]| {
        Command::new(BIN)
            .env("BULLSEYE_GITHUB_AUTO_LINK", "0")
            .arg("--no-config")
            .env("JEVONS_HOME", gates.path())
            .args(args)
            .arg("--cwd")
            .arg(cwd)
            .output()
            .unwrap()
    };
    let seed = |cwd: &std::path::Path| {
        for args in [
            vec!["open", "--location", "in_repo"],
            vec![
                "commit",
                "--op",
                "track",
                "--id",
                "T1",
                "--name",
                "Original scope",
                "--acceptance",
                "Original scope met",
            ],
        ] {
            let out = cli(cwd, &args);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    };
    let check_marked = |cwd: &std::path::Path| {
        let file = bullseye::store::load(&cwd.join("bullseye.yaml")).unwrap();
        let parent = &file.targets["T1"];
        assert_eq!(parent.status, bullseye::schema::Status::Achieved);
        assert_eq!(parent.attestation.as_deref(), Some(expected.as_str()));
        assert!(parent.context.ends_with(&expected));
        assert!(file.targets.contains_key("T1.1"));
    };

    let cli_dir = tempfile::tempdir().unwrap();
    seed(cli_dir.path());
    let children = cli_dir.path().join("children.json");
    std::fs::write(
        &children,
        r#"[{"name":"Spillover","acceptance":["Resolved"]}]"#,
    )
    .unwrap();
    let split = |reason: &str| {
        cli(
            cli_dir.path(),
            &[
                "commit",
                "--op",
                "split",
                "--parent",
                "T1",
                "--mode",
                "retire",
                "--children-file",
                children.to_str().unwrap(),
                "--retire-reason",
                reason,
            ],
        )
    };
    let path = cli_dir.path().join("bullseye.yaml");
    let before = std::fs::read(&path).unwrap();
    let refused = split("GATE test GREEN id=cafe9599");
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("gate id unknown"));
    assert_eq!(before, std::fs::read(&path).unwrap());
    let accepted = split(reason);
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    check_marked(cli_dir.path());

    let http_dir = tempfile::tempdir().unwrap();
    seed(http_dir.path());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_ne!(port, 18743);
    drop(listener);
    let _server = start_with_gate_home(port, Some(gates.path()));
    let (_, session) = initialize(port);
    let retire = |reason: &str| {
        let request = serde_json::json!({
            "jsonrpc": "2.0", "id": 95, "method": "tools/call",
            "params": {"name": "bullseye_subdivide", "arguments": {
                "cwd": http_dir.path(), "parent": "T1", "mode": "retire",
                "children": [{"name": "Spillover", "acceptance": ["Resolved"]}],
                "retire_reason": reason
            }}
        });
        let (body, _) = post_with_session(port, &request.to_string(), Some(&session));
        // The transport can return JSON or a server-sent event containing JSON.
        let json = body
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap_or(&body);
        serde_json::from_str::<serde_json::Value>(json).expect("MCP JSON response")
    };
    let path = http_dir.path().join("bullseye.yaml");
    let before = std::fs::read(&path).unwrap();
    let refused = retire("GATE test GREEN id=cafe9599");
    assert!(refused.to_string().contains("gate id unknown"), "{refused}");
    assert!(
        refused.get("error").is_some() || refused["result"]["isError"] == true,
        "{refused}"
    );
    assert_eq!(before, std::fs::read(&path).unwrap());
    let accepted = retire(reason);
    assert!(
        accepted.get("error").is_none() && accepted["result"]["isError"] != true,
        "{accepted}"
    );
    check_marked(http_dir.path());
}
