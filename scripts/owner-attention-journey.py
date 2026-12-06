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

import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import urllib.request


def main():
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
        env = dict(os.environ, BULLSEYE_DATA_DIR=str(root / "data"))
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

        def stop():
            nonlocal process
            if process is not None:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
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

        def assert_quiet(seconds=6):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                assert cli()["delivered"] == 1, "an irrelevant edit or restart delivered again"
                assert len(received()) == 1, "receiver woke again"
                time.sleep(0.3)

        try:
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
            # A new configuration epoch baselines the ledger; only the clock
            # can cause the next event. No edit is made after this configure.
            owner["check_ins"] = {"T1": 4}
            configure()
            start()
            wait_for(lambda: cli()["delivered"] == 1, "clock-only check-in was not delivered")
            stop()
            second = wait_for(lambda: received() if len(received()) == 2 else None, "real T3 receiver did not acknowledge clock event")[1]
            assert first["event_id"] != second["event_id"]
            assert [r["kind"] for r in second["reasons"]] == ["target_check_in"]
            cli("--op", "disable")
            print(json.dumps({"result": "passed", "external_event": first["event_id"], "clock_event": second["event_id"], "receiver_thread": thread, "checks": ["external change", "clock-only wake", "restart", "irrelevant edit", "receiver replay dedup"]}))
        finally:
            stop()
            log.close()


if __name__ == "__main__":
    main()
