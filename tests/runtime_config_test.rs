// Copyright 2026 Marcelo Cantos
// SPDX-License-Identifier: Apache-2.0

//! 🎯T117: config files drive the actual CLI, daemon listener, MCP creation
//! and T3 advertisement. Every HOME, port and ledger is disposable.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_bullseye");
const DEADLINE: Duration = Duration::from_secs(15);

fn command(home: &Path) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("BULLSEYE_GITHUB_AUTO_LINK", "0");
    for key in [
        "BULLSEYE_CONFIG",
        "BULLSEYE_ADDR",
        "BULLSEYE_T3_PLUGIN",
        "BULLSEYE_DATA_DIR",
        "BULLSEYE_DEFAULT_LOCATION",
        "BULLSEYE_COMMIT",
        "BULLSEYE_INTEGRATION_REF",
        "BULLSEYE_CACHE_TTL_SECS",
        "XDG_CONFIG_HOME",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("HOME", home)
        .env("XDG_DATA_HOME", home.join("xdg-data"))
        .current_dir(home);
    cmd
}

fn config(home: &Path, text: &str) -> PathBuf {
    let path = home.join(".config/bullseye/config.yaml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn port() -> u16 {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_ne!(port, 18743, "never use the daily daemon's port");
    port
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(mut cmd: Command, expected_port: u16) -> Daemon {
    let mut child = Daemon(
        cmd.stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + DEADLINE;
    while TcpStream::connect(("127.0.0.1", expected_port)).is_err() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "daemon exited before binding configured port"
        );
        assert!(Instant::now() < deadline, "configured port did not open");
        std::thread::sleep(Duration::from_millis(25));
    }
    child
}

fn http(port: u16, path: &str, request: Option<&Value>, session: Option<&str>) -> (String, String) {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "--max-time",
        "10",
        "-D",
        "-",
        &format!("http://127.0.0.1:{port}{path}"),
    ]);
    if let Some(request) = request {
        cmd.args([
            "-H",
            "Content-Type: application/json",
            "-H",
            "Accept: application/json, text/event-stream",
            "--data",
            &request.to_string(),
        ]);
    }
    if let Some(session) = session {
        cmd.args(["-H", &format!("Mcp-Session-Id: {session}")]);
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "curl: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let (headers, body) = text.split_once("\r\n\r\n").unwrap();
    (headers.into(), body.into())
}

fn response(body: &str) -> Value {
    serde_json::from_str(
        body.lines()
            .find_map(|l| l.strip_prefix("data: "))
            .unwrap_or(body),
    )
    .unwrap()
}

#[test]
fn live_mcp_dispatch_keeps_its_only_worker_free_while_an_import_read_is_parked() {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let home = tempfile::tempdir().unwrap();
    let healthy = home.path().join("healthy");
    let stalled = home.path().join("stalled");
    std::fs::create_dir(&healthy).unwrap();
    std::fs::create_dir(&stalled).unwrap();
    bullseye::store::create_at(&healthy, bullseye::config::Location::InRepo, "healthy").unwrap();
    let ledger =
        bullseye::store::create_at(&stalled, bullseye::config::Location::InRepo, "stalled")
            .unwrap();
    let bytes = std::fs::read(&ledger).unwrap();
    std::fs::remove_file(&ledger).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(&ledger)
            .status()
            .unwrap()
            .success()
    );
    let port = port();
    let _daemon = start(
        {
            let mut cmd = command(home.path());
            cmd.env("TOKIO_WORKER_THREADS", "1")
                .arg("--no-config")
                .args(["serve", "--addr", &format!("127.0.0.1:{port}")]);
            cmd
        },
        port,
    );
    let (headers, _) = http(
        port,
        "/mcp",
        Some(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"blocking-journey","version":"1"}}}),
        ),
        None,
    );
    let session = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .starts_with("mcp-session-id:")
                .then(|| line.split_once(':').unwrap().1.trim().to_string())
        })
        .unwrap();
    http(
        port,
        "/mcp",
        Some(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        Some(&session),
    );
    let parked_session = session.clone();
    let source = ledger.clone();
    let parked = std::thread::spawn(move || {
        http(
            port,
            "/mcp",
            Some(
                &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"bullseye_import","arguments":{"cwd":stalled,"path":source,"location":"in_repo","force":true}}}),
            ),
            Some(&parked_session),
        )
    });
    // A writer can open only after the real MCP reader has reached open(2).
    let deadline = Instant::now() + DEADLINE;
    let mut writer = loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&ledger)
        {
            Ok(writer) => break writer,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {
                assert!(Instant::now() < deadline, "MCP read never reached the FIFO");
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => panic!("open FIFO writer: {e}"),
        }
    };
    let (_, body) = http(
        port,
        "/mcp",
        Some(
            &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bullseye_query","arguments":{"cwd":healthy,"view":"list"}}}),
        ),
        Some(&session),
    );
    let result = response(&body);
    // Restore a normal file before releasing the parked probe's first read.
    std::fs::remove_file(&ledger).unwrap();
    std::fs::write(&ledger, &bytes).unwrap();
    writer.write_all(&bytes).unwrap();
    drop(writer);
    parked.join().unwrap();
    assert!(result.get("error").is_none(), "{result}");
    assert_ne!(result["result"]["isError"], true, "{result}");
    assert!(body.contains("healthy"), "{body}");
}

#[test]
fn duplicate_target_keys_refuse_cli_reads_and_writes_without_changing_bytes() {
    let home = tempfile::tempdir().unwrap();
    let ledger = home.path().join("bullseye.yaml");
    for key in ["T1", "'T1'", "\"T1\""] {
        let bytes = format!(
            "schema_version: 5\ntargets:\n  T1:\n    name: first\n    value: 0\n    cost: 0\n    status: identified\n    acceptance: [a]\n    discovered: 2026-01-01\n  {key}:\n    name: second\n    value: 0\n    cost: 0\n    status: identified\n    acceptance: [b]\n    discovered: 2026-01-01\n"
        );
        std::fs::write(&ledger, &bytes).unwrap();
        for args in [
            vec!["query", "--view", "list", "--filter", "all"],
            vec![
                "commit",
                "--op",
                "rehash",
                "--reason",
                "review duplicate refusal",
            ],
        ] {
            let output = command(home.path())
                .arg("--no-config")
                .args(args)
                .arg("--cwd")
                .arg(home.path())
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "duplicate {key} must be refused");
            assert!(
                error.contains("duplicate") && error.contains("T1"),
                "{error}"
            );
            assert_eq!(std::fs::read(&ledger).unwrap(), bytes.as_bytes());
        }
    }
}

#[test]
fn cli_create_with_utf8_across_hash_probe_boundary_creates_exactly_once() {
    let home = tempfile::tempdir().unwrap();
    let ledger =
        bullseye::store::create_at(home.path(), bullseye::config::Location::InRepo, "boundary")
            .unwrap();
    let mut file = bullseye::store::load(&ledger).unwrap();
    file.targets.get_mut("T1").unwrap().context = "🎯 tail".into();
    bullseye::store::save(&ledger, &file).unwrap();
    let initial = std::fs::read_to_string(&ledger).unwrap();
    let marker = initial.find('🎯').unwrap();
    // Move the context's marker, not one in the banner, to byte 8191.
    let marker = initial[marker..].rfind('🎯').unwrap() + marker;
    let prefix = "x".repeat(8191 - marker);
    file.targets.get_mut("T1").unwrap().context = format!("{prefix}🎯 tail");
    bullseye::store::save(&ledger, &file).unwrap();
    let bytes = std::fs::read(&ledger).unwrap();
    assert_eq!(&bytes[8191..8195], "🎯".as_bytes());

    let output = command(home.path())
        .arg("--no-config")
        .args([
            "commit",
            "--op",
            "track",
            "--name",
            "Exactly one",
            "--acceptance",
            "done",
            "--cwd",
        ])
        .arg(home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let loaded = bullseye::store::load(&ledger).unwrap();
    assert_eq!(
        loaded.targets.len(),
        2,
        "one CLI request must create exactly once"
    );
    assert_eq!(loaded.targets["T2"].name, "Exactly one");
}

#[test]
fn a_plain_serve_reads_the_default_file_and_serves_its_plugin_and_ledger_location() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let port = port();
    let cfg = config(
        home,
        &format!(
            "addr: 127.0.0.1:{port}\nt3_plugin: true\ndata_dir: ./ledgers\ndefault_location: external\ncache_ttl_secs: 0\n"
        ),
    );
    let _daemon = start(
        {
            let mut cmd = command(home);
            cmd.arg("serve");
            cmd
        },
        port,
    );
    let (headers, body) = http(port, "/plugins/t3", None, None);
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert_eq!(
        response(&body)["scopes"],
        json!(["thread", "environment", "links", "completions", "post"])
    );
    let manifest = home.join("xdg-data/t3code/plugins/github.com+marcelocantos+bullseye.json");
    let deadline = Instant::now() + DEADLINE;
    while !manifest.exists() {
        assert!(
            Instant::now() < deadline,
            "configured daemon did not advertise itself"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let advertised: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    assert!(
        advertised
            .to_string()
            .contains(&format!("127.0.0.1:{port}"))
    );

    let (headers, _) = http(
        port,
        "/mcp",
        Some(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"config-journey","version":"1"}}}),
        ),
        None,
    );
    let session = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .starts_with("mcp-session-id:")
                .then(|| line.split_once(':').unwrap().1.trim().to_string())
        })
        .unwrap();
    http(
        port,
        "/mcp",
        Some(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        Some(&session),
    );
    let repo = home.join("project");
    std::fs::create_dir(&repo).unwrap();
    let (_, body) = http(
        port,
        "/mcp",
        Some(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"bullseye_open","arguments":{"cwd":repo}}}),
        ),
        Some(&session),
    );
    let result = response(&body);
    assert!(result.get("error").is_none(), "{result}");
    assert_ne!(result["result"]["isError"], true, "{result}");
    let data = cfg.parent().unwrap().join("ledgers");
    let expected = bullseye::store::shadow_path(&data, &repo).join("bullseye.yaml");
    assert!(
        expected.exists(),
        "MCP creation ignored configured data_dir/default_location: {result}"
    );
    assert!(!repo.join("bullseye.yaml").exists());
    let cli = command(home)
        .args(["query", "--view", "frontier", "--format", "json", "--cwd"])
        .arg(&repo)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let output: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(
        Path::new(output["file"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        expected.canonicalize().unwrap()
    );
}

#[test]
fn environment_overrides_file_and_command_line_overrides_both_with_false_supported() {
    let home = tempfile::tempdir().unwrap();
    config(home.path(), "addr: 127.0.0.1:1\nt3_plugin: true\n");
    let env_port = port();
    let _env = start(
        {
            let mut cmd = command(home.path());
            cmd.arg("serve")
                .env("BULLSEYE_ADDR", format!("127.0.0.1:{env_port}"))
                .env("BULLSEYE_T3_PLUGIN", "false");
            cmd
        },
        env_port,
    );
    assert!(
        http(env_port, "/plugins/t3", None, None)
            .0
            .starts_with("HTTP/1.1 404")
    );
    let cli_port = port();
    let _cli = start(
        {
            let mut cmd = command(home.path());
            cmd.env("BULLSEYE_ADDR", "127.0.0.1:1")
                .env("BULLSEYE_T3_PLUGIN", "false")
                .args([
                    "serve",
                    "--addr",
                    &format!("127.0.0.1:{cli_port}"),
                    "--t3-plugin",
                ]);
            cmd
        },
        cli_port,
    );
    assert!(
        http(cli_port, "/plugins/t3", None, None)
            .0
            .starts_with("HTTP/1.1 200")
    );
    let negative_port = port();
    let _negative = start(
        {
            let mut cmd = command(home.path());
            cmd.env("BULLSEYE_T3_PLUGIN", "true").args([
                "serve",
                "--addr",
                &format!("127.0.0.1:{negative_port}"),
                "--no-t3-plugin",
            ]);
            cmd
        },
        negative_port,
    );
    assert!(
        http(negative_port, "/plugins/t3", None, None)
            .0
            .starts_with("HTTP/1.1 404")
    );
}

#[test]
fn configuration_errors_are_actionable_and_can_be_bypassed() {
    let home = tempfile::tempdir().unwrap();
    config(home.path(), "t3_plugn: true\n");
    let bad = command(home.path())
        .args(["serve", "--print-addr"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let error = String::from_utf8_lossy(&bad.stderr);
    assert!(
        error.contains("config.yaml") && error.contains("unknown field"),
        "{error}"
    );
    let bypass = command(home.path())
        .args(["serve", "--no-config", "--print-addr"])
        .output()
        .unwrap();
    assert!(bypass.status.success());
    assert_eq!(
        String::from_utf8_lossy(&bypass.stdout).trim(),
        bullseye::settings::DEFAULT_ADDR
    );
    let missing = command(home.path())
        .args(["--config", "missing.yaml", "serve", "--print-addr"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("missing.yaml"));
    assert!(
        command(home.path())
            .arg("--help")
            .output()
            .unwrap()
            .status
            .success()
    );
    for subcommand in ["serve", "query", "commit", "apply", "run-checks"] {
        let help = command(home.path())
            .args([subcommand, "--help"])
            .output()
            .unwrap();
        assert!(help.status.success(), "{subcommand}: {:?}", help.stderr);
        assert!(String::from_utf8_lossy(&help.stdout).contains(subcommand));
    }
}

#[test]
fn supervised_startup_does_not_bake_in_defaults_that_mask_the_file() {
    let home = tempfile::tempdir().unwrap();
    let port = port();
    config(
        home.path(),
        &format!("addr: 127.0.0.1:{port}\nt3_plugin: true\n"),
    );
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let run = |flag: Option<&str>| {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(repo.join("launchd/install.sh"));
        cmd.env_remove("BULLSEYE_ADDR")
            .env_remove("BULLSEYE_PORT")
            .env_remove("BULLSEYE_T3_PLUGIN")
            .env_remove("BULLSEYE_CONFIG")
            .env_remove("XDG_CONFIG_HOME");
        cmd.env("HOME", home.path())
            .env("BULLSEYE_BIN", BIN)
            .env("LAUNCHD_SKIP_LOAD", "1");
        if let Some(flag) = flag {
            cmd.env("BULLSEYE_T3_PLUGIN", flag);
        }
        let result = cmd.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let plist = std::fs::read_to_string(
            home.path()
                .join("Library/LaunchAgents/com.marcelocantos.bullseye.plist"),
        )
        .unwrap();
        // The EnvironmentVariables dict, flattened so key/value pairs read
        // as `<key>K</key><string>V</string>`.
        let env = plist
            .split("<key>EnvironmentVariables</key>")
            .nth(1)
            .unwrap()
            .split("</dict>")
            .next()
            .unwrap();
        env.lines().map(str::trim).collect::<String>()
    };
    let environment = run(None);
    assert!(environment.contains("<key>HOME</key>"));
    assert!(!environment.contains("BULLSEYE_ADDR"));
    assert!(!environment.contains("BULLSEYE_T3_PLUGIN"));
    assert!(run(Some("false")).contains("<key>BULLSEYE_T3_PLUGIN</key><string>0</string>"));
    assert!(run(Some("TrUe")).contains("<key>BULLSEYE_T3_PLUGIN</key><string>1</string>"));
    let out = command(home.path())
        .args(["serve", "--print-addr"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("127.0.0.1:{port}")
    );
}
