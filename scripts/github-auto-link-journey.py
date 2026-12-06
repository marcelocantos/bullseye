# Copyright 2026 Marcelo Cantos
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# ///
"""An opened GitHub ledger follows issue evidence without a PO, once per repo.

Default: executable regression against a controlled local provider. --real uses
the running issuepipe/GitHub backend and existing CV data, without new issues.
Both use a private daemon, configuration and disposable git ledger.
"""

import argparse
import copy
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlparse


class Provider:
    def __init__(self):
        self.connects = 0
        self.gets = 0
        self.connected = threading.Event()
        self.release_connect = threading.Event()
        self.held = threading.Event()
        self.cancelled = threading.Event()
        self.clock_events = []
        self.revision = 1
        self.issue = {"repo_id": 4242, "issue_node_id": "I_auto_report", "number": 7,
                      "title": "Controlled external report", "body": "Untrusted source evidence",
                      "state": "open", "html_url": "https://github.com/test-owner/test-repo/issues/7",
                      "author_login": "outsider", "author_association": "NONE", "rev": 1,
                      "comments": [{"comment_node_id": "C_auto_comment", "comment_id": 1,
                                    "author_login": "guest", "author_association": "NONE",
                                    "body": "First comment evidence", "html_url": "https://example.invalid/comment/1",
                                    "created_at": "2026-12-06T00:00:00Z", "updated_at": "2026-12-06T00:00:00Z", "rev": 1}]}
        provider = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def send_json(self, body):
                data = json.dumps(body).encode()
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except (BrokenPipeError, ConnectionResetError):
                    pass

            def do_POST(self):
                if self.path == "/owner":
                    body=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                    provider.clock_events.append(body)
                    self.send_json({})
                    return
                assert self.path == "/v1/connect"
                assert self.headers["Authorization"] == "Bearer fake-local-token"
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                assert body == {"repo": "test-owner/test-repo"}, body
                provider.connects += 1
                provider.connected.set()
                assert provider.release_connect.wait(120), "connect was never released"
                self.send_json({"repo_id": 4242, "repo": "test-owner/test-repo", "revision": 1})

            def do_GET(self):
                assert self.headers["Authorization"] == "Bearer fake-local-token"
                url = urlparse(self.path)
                assert url.path == "/v1/repos/4242/issues"
                provider.gets += 1
                query = parse_qs(url.query)
                if "wait_after" in query:
                    after = int(query["wait_after"][0])
                    provider.held.set()
                    while provider.revision <= after:
                        ready, _, _ = select.select([self.connection], [], [], 0.1)
                        if ready and not self.connection.recv(1, socket.MSG_PEEK):
                            provider.cancelled.set()
                            return
                self.send_json({"repo_id": 4242, "revision": provider.revision, "issues": [copy.deepcopy(provider.issue)]})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_port}"

    def close(self):
        self.release_connect.set()
        self.server.shutdown()
        self.server.server_close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--real", action="store_true")
    options = parser.parse_args()
    binary = Path(os.environ.get("BULLSEYE_TEST_BIN", "target/debug/bullseye")).resolve()
    scratch = subprocess.check_output(["scratch-root"], text=True).strip()
    provider = None if options.real else Provider()
    env = {k: v for k, v in os.environ.items() if not k.startswith("BULLSEYE_")}
    with tempfile.TemporaryDirectory(prefix="bullseye-auto-link-journey-", dir=scratch) as name:
        root = Path(name)
        repo = root / "repo"
        repo.mkdir()
        ledger = repo / "bullseye.yaml"
        ledger.write_text("schema_version: 7\ntargets:\n  T1:\n    name: Local intent remains\n    status: identified\n    value: 0\n    cost: 0\n    discovered: 2026-12-06\n    acceptance: [A local result]\n")
        github = "marcelocantos/cv" if options.real else "test-owner/test-repo"

        def git(directory, *args):
            subprocess.run(["git", "-C", str(directory), *args], check=True, capture_output=True, env=env)

        def checkout(directory, remote):
            directory.mkdir(exist_ok=True)
            git(directory, "init", "-qb", "master")
            git(directory, "remote", "add", "origin", f"git@github.com:{remote}.git")

        checkout(repo, github)
        git(repo, "add", "bullseye.yaml")
        git(repo, "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")
        token = Path.home() / ".config/issuepipe/local-token" if options.real else root / "token"
        if not options.real:
            token.write_text("fake-local-token")
            token.chmod(0o600)
        assert token.is_absolute() and not token.stat().st_mode & 0o077
        url = "http://127.0.0.1:18761" if options.real else provider.url
        config = root / "config.json"
        # auto_link is deliberately omitted: this tests the built-in default.
        config.write_text(json.dumps({"data_dir": str(root / "data"), "commit_mode": False,
                                      "t3_plugin": False, "github": {"issuepipe_url": url, "token_file": str(token)}}))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        assert port != 18743
        process = None
        session = None
        initialized = False
        request_id = 0
        daemon_log = (root / "daemon.log").open("w")

        def cli(command, *args, cwd=repo, json_result=True):
            result = subprocess.run([str(binary), "--config", str(config), command, "--cwd", str(cwd), *args], env=env, capture_output=True, text=True, timeout=120)
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout) if json_result else result.stdout

        def start():
            nonlocal process, session, initialized
            session = None
            initialized = False
            process = subprocess.Popen([str(binary), "--config", str(config), "serve", "--addr", f"127.0.0.1:{port}"], env=env, stdout=daemon_log, stderr=daemon_log)

        def rpc(method, params, notification=False):
            nonlocal session, request_id
            request_id += 1
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
            headers = {"Content-Type":"application/json", "Accept":"application/json, text/event-stream", "MCP-Protocol-Version":"2025-11-25"}
            if session:
                headers["Mcp-Session-Id"] = session
            body = {"jsonrpc":"2.0", "method":method, "params":params}
            if not notification:
                body["id"] = request_id
            conn.request("POST", "/mcp", json.dumps(body), headers)
            response = conn.getresponse()
            assert response.status in (200, 202), response.status
            session = response.getheader("Mcp-Session-Id") or session
            if notification:
                conn.close()
                return None
            if "event-stream" in response.getheader("Content-Type", ""):
                for _ in range(100):
                    line = response.readline().decode()
                    if line.startswith("data:"):
                        result = json.loads(line[5:])
                        break
                else:
                    raise AssertionError("no MCP result")
            else:
                result = json.load(response)
            conn.close()
            assert "error" not in result, result
            return result["result"]

        def mcp_link(op, expect_error=False):
            nonlocal initialized
            if not initialized:
                rpc("initialize", {"protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"auto-link-journey", "version":"1"}})
                rpc("notifications/initialized", {}, notification=True)
                initialized = True
            result = rpc("tools/call", {"name":"bullseye_github_link", "arguments":{"cwd":str(repo), "op":op}})
            if expect_error:
                assert result.get("isError"), result
                assert "status or retry" in result["content"][0]["text"], result
                return None
            assert not result.get("isError"), result
            return json.loads(result["content"][0]["text"])

        def stop():
            nonlocal process
            if process is not None:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    raise AssertionError("automatic connect/source prevented daemon shutdown")
                assert process.returncode == 0, "daemon shutdown failed"
                process = None

        def wait(predicate, message, timeout=30):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                assert process is None or process.poll() is None, "daemon exited"
                value = predicate()
                if value:
                    return value
                time.sleep(0.1)
            raise AssertionError(message)

        def status(cwd=repo):
            return cli("github-link", cwd=cwd)

        def connected():
            result = status()
            connection = result.get("connection") or {}
            assert connection.get("phase") != "blocked", connection
            return result if connection.get("repo_id") else None

        def mirrored():
            result = status()
            assert not result.get("mirror_errors"), result
            return str(repo_id) in (result.get("mirror_revisions") or {})

        def ready():
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                    return True
            except OSError:
                return False

        def export():
            conn = http.client.HTTPConnection("127.0.0.1", 18761, timeout=10)
            conn.request("GET", "/v1/repos/1162403821/issues", headers={"Authorization": "Bearer " + token.read_text().strip()})
            response = conn.getresponse()
            assert response.status == 200
            result = json.load(response)
            conn.close()
            return result

        try:
            baseline = export() if options.real else {"repo_id": 4242, "issues": [provider.issue]}
            expected = {f"GH{baseline['repo_id']}-{i['number']}": i for i in baseline["issues"]}
            assert expected, "real source must contain existing data"
            start()
            wait(ready, "private MCP listener unavailable")
            cli("open", json_result=False)
            if provider:
                wait(provider.connected.is_set, "discovery did not call connect")
                for _ in range(3):
                    cli("open", json_result=False)
                assert provider.connects == 1 and provider.gets == 0
                assert "I_auto_report" not in ledger.read_text()
                hook=root/"clock-webhook.url"
                hook.write_text(provider.url+"/owner")
                hook.chmod(0o600)
                owner=root/"owner.json"
                owner.write_text(json.dumps({"owner_thread":"clock-test", "webhook_file":str(hook), "min_interval_secs":1, "check_ins":{"T1":1}}))
                cli("attention", "--op", "configure", "--config-file", str(owner))
                wait(lambda: any(any(r["kind"]=="target_check_in" for r in event["reasons"]) for event in provider.clock_events), "held connect blocked the clock observer")
                cli("attention", "--op", "disable")
                provider.release_connect.set()
            linked = wait(connected, "repo did not connect", timeout=330)
            repo_id = linked["connection"]["repo_id"]
            wait(mirrored, "automatic baseline not mirrored", timeout=60)
            for target_id, issue in expected.items():
                target = cli("query", "--view", "target", "--format", "json", "--id", target_id)["target"]
                assert issue["issue_node_id"] in target["context"]
                for comment in issue.get("comments", []):
                    assert comment["comment_node_id"] in target["context"]
                assert "author_association" in target["context"]
                evidence = json.loads(target["context"].split("<!-- bullseye:issuepipe:v1 -->\n", 1)[1].split("\n<!-- /bullseye:issuepipe -->", 1)[0])
                local_associations = {"OWNER", "MEMBER", "COLLABORATOR"}
                assert evidence["external_report"] == (issue.get("author_association") not in local_associations)
                for comment, original in zip(evidence["comments"], issue.get("comments", [])):
                    assert comment["external_report"] == (original.get("author_association") not in local_associations)
                if evidence["external_report"] or any(c["external_report"] for c in evidence["comments"]):
                    assert "external-report" in target["tags"]
                if issue["state"] == "open":
                    assert target["postpone_predicate"] == "Awaiting explicit local triage of an untrusted GitHub report"
            if provider:
                cli("commit", "--op", "wake", "--id", "GH4242-7", "--reason", "Local triage of controlled report", json_result=False)
                assert cli("query", "--view", "target", "--format", "json", "--id", "GH4242-7")["target"].get("postpone_predicate") is None
            assert cli("attention") is None, "automatic mirroring nominated an owner"
            assert linked["connection"]["attempts"] == 1
            stop()
            # A previous unreleased implementation persisted per-ledger opt-outs.
            # The new policy must follow even that ledger after restart.
            registry = root / "data/attention/github-links.yaml"
            text = registry.read_text()
            assert "    repo:" in text
            registry.write_text(text.replace("    repo:", "    opted_out: true\n    repo:", 1))
            if provider:
                provider.held.clear()
                provider.cancelled.clear()
                provider.issue["title"] = "New evidence after restart"
                provider.issue["rev"] = 2
                provider.issue["comments"][0]["body"] = "Edited comment after restart"
                provider.issue["comments"][0]["rev"] = 2
                provider.revision = 2
            start()
            wait(ready, "restart unavailable")
            cli("open", json_result=False)
            assert status()["connection"]["attempts"] == 1
            assert mcp_link("status")["automatic"]
            for removed in ["disable", "enable"]:
                mcp_link(removed, expect_error=True)
                result = subprocess.run([str(binary), "--config", str(config), "github-link", "--cwd", str(repo), "--op", removed], env=env, capture_output=True, text=True, timeout=15)
                assert result.returncode != 0 and "status or retry" in result.stderr
            assert mcp_link("retry")["automatic"]
            if provider:
                wait(lambda: (status().get("mirror_revisions") or {}).get(str(repo_id)) == 2, "obsolete opt-out suppressed later evidence")
                assert "New evidence after restart" in ledger.read_text()
                assert "Edited comment after restart" in ledger.read_text()
                target = cli("query", "--view", "target", "--format", "json", "--id", "GH4242-7")["target"]
                assert target.get("postpone_predicate") is None
                for revision, state in [(3, "closed"), (4, "open")]:
                    provider.issue["state"] = state
                    provider.issue["rev"] = revision
                    provider.revision = revision
                    wait(lambda: (status().get("mirror_revisions") or {}).get(str(repo_id)) == revision, "source lifecycle did not synchronize")
                    target = cli("query", "--view", "target", "--format", "json", "--id", "GH4242-7")["target"]
                    assert target["status"] == ("achieved" if state == "closed" else "identified")
                cli("commit", "--op", "defer", "--id", "GH4242-7", "--reason", "Explicit local rejection", json_result=False)
                provider.issue["deleted"] = True
                provider.issue["title"] = "Sensitive deleted title"
                provider.issue["body"] = "Sensitive deleted body"
                provider.issue["rev"] = 5
                provider.revision = 5
                wait(lambda: (status().get("mirror_revisions") or {}).get(str(repo_id)) == 5, "deletion tombstone was not synchronized")
                target = cli("query", "--view", "target", "--format", "json", "--id", "GH4242-7")["target"]
                assert target["status"] == "set_aside"
                assert target["set_aside_reason"] == "Explicit local rejection"
                assert "I_auto_report" in target["context"] and '"deleted": true' in target["context"]
                assert "Sensitive deleted" not in target["context"]
                assert provider.connects == 1
                external = root / "external"
                checkout(external, github)
                cli("open", "--location", "external", cwd=external, json_result=False)
                found = status(external)
                wait(lambda: (status(external).get("mirror_revisions") or {}).get(str(repo_id)) == 5, "external ledger did not automatically follow")
                assert "I_auto_report" in Path(found["ledger"]).read_text()
                assert provider.connects == 1, "same repo connected twice"
            checks=["default automatic discovery", "full issue/comment baseline", "external-report provenance markers", "no PO required", "one durable connect across restart", "obsolete opt-out ignored", "MCP/CLI refuse per-ledger opt-out"]
            if provider:
                checks.extend(["clock while connect held", "later evidence catch-up", "close/reopen/tombstone remain one target", "local rejection preserved", "external ledger shares repo connection"])
            print(json.dumps({"result": "passed", "backend": "live issuepipe/GitHub" if options.real else "controlled local provider", "repo_id": repo_id,
                              "source_targets": sorted(expected), "checks": checks}), flush=True)
        except Exception:
            daemon_log.flush()
            try:
                print(json.dumps({"diagnostic_status": status(), "provider_connects": provider.connects if provider else None, "provider_gets": provider.gets if provider else None}), flush=True)
            except Exception:
                pass
            print((root / "daemon.log").read_text()[-4000:], flush=True)
            raise
        finally:
            stop()
            daemon_log.close()
            if provider:
                provider.close()


if __name__ == "__main__":
    main()
