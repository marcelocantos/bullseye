# Copyright 2026 Marcelo Cantos
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# ///
"""Live T3 journey: external ledger change and clock-only check-in wake a PO.

The receiver must append {event_id, ledger, reasons} JSON lines to the receipt
file after a real agent turn. HTTP acceptance alone cannot pass this oracle.
Run through make test-owner-attention with an isolated bound T3 webhook task.
"""

import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import urllib.request


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", action="store_true", help="coordinate a real local issuepipe issue/comment journey")
    options = parser.parse_args()
    webhook = Path(os.environ["BULLSEYE_ATTENTION_TEST_WEBHOOK_FILE"])
    receipts = Path(os.environ["BULLSEYE_ATTENTION_TEST_RECEIPTS"])
    thread = os.environ["BULLSEYE_ATTENTION_TEST_THREAD"]
    if not webhook.is_absolute() or webhook.stat().st_mode & 0o077:
        raise RuntimeError("isolated webhook credential must be absolute and private")
    binary = Path("target/debug/bullseye").resolve()
    scratch = subprocess.check_output(["scratch-root"], text=True).strip()
    with tempfile.TemporaryDirectory(prefix="bullseye-attention-journey-", dir=scratch) as root:
        root = Path(root)
        ledger = root / "bullseye.yaml"
        ledger.write_text("schema_version: 7\ntargets:\n  T1:\n    name: Original intent\n    status: converging\n    value: 0\n    cost: 0\n    discovered: 2026-12-01\n    acceptance: [A visible result]\n")
        env = dict(os.environ, BULLSEYE_DATA_DIR=str(root / "data"), BULLSEYE_T3_PLUGIN="0", BULLSEYE_COMMIT="0")
        # Never inherit an unrelated legacy mirror consumer into this isolate.
        for key in list(env):
            if key.startswith("BULLSEYE_ISSUEPIPE_"):
                del env[key]
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        assert port != 18743
        config = root / "owner.json"
        owner = {"owner_thread": thread, "webhook_file": str(webhook), "min_interval_secs": 1}
        if options.source:
            owner["mirror"] = json.loads(Path(os.environ["BULLSEYE_ATTENTION_TEST_MIRROR_CONFIG"]).read_text())
        process = None
        log = (root / "daemon.log").open("w")

        def cli(*args):
            result = subprocess.run([str(binary), "--no-config", "attention", "--cwd", str(root), *args], env=env, capture_output=True, text=True)
            if result.returncode:
                raise RuntimeError(f"attention CLI failed: {result.stderr}")
            return json.loads(result.stdout)

        def configure():
            config.write_text(json.dumps(owner))
            cli("--op", "configure", "--config-file", str(config))

        def start():
            nonlocal process
            process = subprocess.Popen([str(binary), "--no-config", "serve", "--addr", f"127.0.0.1:{port}"], env=env, stdout=log, stderr=log)

        def stop(require_graceful=False):
            nonlocal process
            if process is not None:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    process = None
                    if require_graceful:
                        raise AssertionError("held source request prevented graceful daemon shutdown")
                if require_graceful:
                    assert process.returncode == 0, "daemon did not shut down successfully"
                process = None

        def wait_for(predicate, message, seconds=180):
            until = time.monotonic() + seconds
            while time.monotonic() < until:
                if process is not None and process.poll() is not None:
                    raise RuntimeError("isolated daemon exited")
                value = predicate()
                if value:
                    return value
                time.sleep(0.2)
            raise AssertionError(message)

        def received():
            if not receipts.exists():
                return []
            return [r for line in receipts.read_text().splitlines() if line.strip() and (r := json.loads(line)).get("ledger") == str(ledger)]

        def assert_quiet(seconds=6, expected=1):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                assert cli()["delivered"] == expected, "an irrelevant edit or restart delivered again"
                assert len(received()) == expected, "receiver woke again"
                time.sleep(0.3)

        try:
            if options.source:
                mirror = owner["mirror"]
                assert mirror["long_poll"] and len(mirror["repo_ids"]) == 1
                assert mirror["url"].startswith("http://127.0.0.1:")
                repo = mirror["repo_ids"][0]
                token_file = Path(mirror["token_file"])
                assert token_file.is_absolute() and not(token_file.stat().st_mode & 0o077)
                opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

                def source_export():
                    request = urllib.request.Request(f"{mirror['url']}/v1/repos/{repo}/issues", headers={"Authorization": f"Bearer {token_file.read_text().strip()}"})
                    with opener.open(request, timeout=10) as response:
                        return json.load(response)

                # Seed a complete real snapshot before nominating the owner.
                # This also lets the standing journey run on a nonempty repo.
                poll_env = dict(env, BULLSEYE_ISSUEPIPE_TOKEN=token_file.read_text().strip())
                seed = subprocess.run([str(binary), "--no-config", "--no-commit-mode", "issues-poll", "--master", mirror["url"], "--opt-in", str(repo), "--cwd", str(root)], env=poll_env, capture_output=True, text=True)
                assert seed.returncode == 0, seed.stderr
                initial_revision = source_export()["revision"]
                configure()
                start()
                wait_for(lambda: cli()["mirror_revisions"].get(str(repo)) == initial_revision, "source baseline cursor not persisted")
                marker = f"bullseye-po-pilot-{root.name.rsplit('-', 1)[-1]}"
                print(json.dumps({"phase": "WAITING_FOR_ISSUE", "marker": marker, "ledger": str(ledger), "initial_revision": initial_revision}), flush=True)
                wait_for(lambda: cli()["delivered"] == 1, "controlled source issue did not wake the owner", seconds=900)
                old_revision = cli()["mirror_revisions"][str(repo)]
                stop(require_graceful=True)
                first = wait_for(lambda: received(), "real receiver did not acknowledge source issue")[0]
                reason = next(r for r in first["reasons"] if r["kind"] == "ledger_changed" and marker in r["name"])
                target_id = reason["target"]
                issue = next(i for i in source_export()["issues"] if marker in i["title"])
                assert issue["issue_node_id"] in ledger.read_text()
                comment_marker = f"offline-evidence-{root.name.rsplit('-', 1)[-1]}"
                print(json.dumps({"phase": "WAITING_FOR_COMMENT_WHILE_CONSUMER_OFFLINE", "issue_url": issue["html_url"], "comment_marker": comment_marker, "cursor": old_revision}), flush=True)

                def has_comment():
                    export = source_export()
                    row = next(i for i in export["issues"] if i["issue_node_id"] == issue["issue_node_id"])
                    return export["revision"] > old_revision and next((c for c in row["comments"] if comment_marker in c["body"] and not c["deleted"]), None)

                comment = wait_for(has_comment, "controlled comment did not arrive while consumer was offline", seconds=900)
                start()  # Same data and config: resume from the persisted cursor.
                wait_for(lambda: cli()["delivered"] == 2, "offline comment catch-up was not delivered")
                stop(require_graceful=True)
                second = wait_for(lambda: received() if len(received()) == 2 else None, "real receiver did not acknowledge offline comment")[1]
                assert any(r["target"] == target_id and r["kind"] == "ledger_changed" for r in second["reasons"])
                assert comment_marker in ledger.read_text() and comment["comment_node_id"] in ledger.read_text()
                ledger.write_text("# Irrelevant formatting\nlast_evaluated: bookkeeping\n" + ledger.read_text())
                start()
                assert_quiet(expected=2)
                stop(require_graceful=True)
                owner["check_ins"] = {target_id: 4}
                configure()
                start()
                wait_for(lambda: cli()["delivered"] == 1, "clock report was blocked by the source long-poll")
                stop(require_graceful=True)
                third = wait_for(lambda: received() if len(received()) == 3 else None, "real receiver did not acknowledge clock report")[2]
                assert [(r["target"],r["kind"]) for r in third["reasons"]] == [(target_id,"target_check_in")]
                cli("--op", "disable")
                print(json.dumps({"result":"passed","source_event":first["event_id"],"offline_comment_event":second["event_id"],"clock_event":third["event_id"],"target":target_id,"issue_node_id":issue["issue_node_id"],"comment_node_id":comment["comment_node_id"],"receiver_thread":thread,"checks":["real local source","durable offline cursor catch-up","same target comment evidence","restart and irrelevant edit silence","clock while source held","graceful cancellation"]}),flush=True)
                return
            configure()
            start()
            wait_for(lambda: cli() is not None, "route unavailable")
            ledger.write_text(ledger.read_text().replace("Original intent", "Externally changed intent"))
            wait_for(lambda: cli()["delivered"] == 1, "external change was not delivered")
            stop()  # No extra events while the real receiver agent processes it.
            first = wait_for(lambda: received(), "real T3 receiver did not acknowledge external change")[0]
            assert any(r["kind"] == "ledger_changed" and r["target"] == "T1" for r in first["reasons"])
            # Same receiver replay key must not produce another agent wake.
            request = urllib.request.Request(webhook.read_text().strip(), data=json.dumps(first).encode(), headers={"Content-Type": "application/json", "User-Agent": "Bullseye-attention-journey", "delivery-id": first["event_id"]}, method="POST")
            with urllib.request.urlopen(request, timeout=10) as response:
                assert response.status < 300
            ledger.write_text("# Irrelevant formatting\nlast_evaluated: bookkeeping\n" + ledger.read_text())
            start()
            assert_quiet()
            stop()
            disposition = root / "disposition.json"
            disposition.write_text(json.dumps({"target": "T1", "report_id": "external-report-1", "decision": "accepted", "reason": "Verified by the nominated owner", "wake_id": first["event_id"]}))
            assert cli("--op", "disposition", "--config-file", str(disposition))["changed"]
            saved = ledger.read_bytes()
            inode = ledger.stat().st_ino
            assert not cli("--op", "disposition", "--config-file", str(disposition))["changed"]
            assert ledger.read_bytes() == saved and ledger.stat().st_ino == inode
            start()
            assert_quiet()  # A disposition and retry, including restart, do not wake.
            stop()
            ledger.write_text(ledger.read_text().replace("Externally changed intent", "New external evidence after disposition"))
            start()
            wait_for(lambda: cli()["delivered"] == 2, "disposition hid subsequent external evidence")
            stop()
            followup = wait_for(lambda: received() if len(received()) == 2 else None, "receiver did not acknowledge subsequent evidence")[1]
            assert any(r["kind"] == "ledger_changed" and r["target"] == "T1" for r in followup["reasons"])
            # A new configuration epoch baselines the ledger; only the clock
            # can cause the next event. No edit is made after this configure.
            owner["check_ins"] = {"T1": 4}
            configure()
            start()
            wait_for(lambda: cli()["delivered"] == 1, "clock-only check-in was not delivered")
            stop()
            second = wait_for(lambda: received() if len(received()) == 3 else None, "real T3 receiver did not acknowledge clock event")[2]
            assert first["event_id"] != second["event_id"]
            assert [r["kind"] for r in second["reasons"]] == ["target_check_in"]
            cli("--op", "disable")
            print(json.dumps({"result": "passed", "external_event": first["event_id"], "followup_event": followup["event_id"], "clock_event": second["event_id"], "receiver_thread": thread, "checks": ["external change", "clock-only wake", "restart", "irrelevant edit", "receiver replay dedup", "disposition and retry silence", "subsequent external evidence"]}))
        finally:
            stop()
            log.close()


if __name__ == "__main__":
    main()
