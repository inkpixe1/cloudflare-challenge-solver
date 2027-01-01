#!/usr/bin/env python3
"""Execute on an external CI runner only: test the built image against a local fixture."""
import argparse
import http.server
import json
from pathlib import Path
import socket
import socketserver
import subprocess
import threading
import time
import urllib.error
import urllib.request
import uuid


class Http1Target(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"solver-container-fixture"
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Set-Cookie", "fixture_cookie=from-target; Path=/; HttpOnly")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


class Target(socketserver.BaseRequestHandler):
    def handle(self):
        # Upstream's TLS client also supports cleartext HTTP/2. Use a mature
        # HTTP/2 fixture, retaining HTTP/1 for engines that negotiate differently.
        self.request.settimeout(15)
        preface = self.request.recv(24, socket.MSG_PEEK)
        if not preface.startswith(b"PRI * HTTP/2.0"):
            Http1Target(self.request, self.client_address, self.server)
            return
        from h2.config import H2Configuration
        from h2.connection import H2Connection
        from h2.events import DataReceived, RequestReceived
        connection = H2Connection(config=H2Configuration(client_side=False))
        connection.initiate_connection()
        self.request.sendall(connection.data_to_send())
        try:
            while data := self.request.recv(65536):
                for event in connection.receive_data(data):
                    if isinstance(event, RequestReceived):
                        body = b"solver-container-fixture"
                        connection.send_headers(event.stream_id, [
                            (b":status", b"200"),
                            (b"content-type", b"text/plain"),
                            (b"content-length", str(len(body)).encode()),
                            (b"set-cookie", b"fixture_cookie=from-target; Path=/; HttpOnly"),
                        ])
                        connection.send_data(event.stream_id, body, end_stream=True)
                    elif isinstance(event, DataReceived):
                        connection.acknowledge_received_data(event.flow_controlled_length, event.stream_id)
                self.request.sendall(connection.data_to_send())
        except (ConnectionError, TimeoutError):
            pass


def available_port():
    with socket.socket() as stream:
        stream.bind(("127.0.0.1", 0))
        return stream.getsockname()[1]


def run(*args, **kwargs):
    return subprocess.run(args, check=True, text=True, **kwargs)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", required=True)
    parser.add_argument("--expected-version", required=True)
    parser.add_argument("--metadata-output", type=Path, required=True)
    args = parser.parse_args()
    name = "solver-smoke-" + uuid.uuid4().hex[:12]
    target = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Target)
    threading.Thread(target=target.serve_forever, daemon=True).start()
    port = available_port()
    base = f"http://127.0.0.1:{port}"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(path, body=None, auth=True):
        headers = {"X-API-Key": "fixture-api-key"} if auth else {}
        if body is not None:
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(base + path, data=None if body is None else json.dumps(body).encode(), headers=headers)
        with opener.open(request, timeout=5) as response:
            return json.load(response)

    try:
        for warp_proxy in (None, "", "   "):
            command = ["docker", "run", "--rm", "--name", name, "--network", "none",
                       "--env", "WARP=1"]
            if warp_proxy is not None:
                command.extend(["--env", f"WARP_PROXY_URL={warp_proxy}"])
            rejected = subprocess.run(command + [args.image], text=True, capture_output=True, timeout=15)
            assert rejected.returncode != 0, "WARP=1 must require a user-provided proxy URL"
            assert "WARP=1 requires WARP_PROXY_URL" in rejected.stdout + rejected.stderr
        linkage = run("docker", "run", "--rm", "--entrypoint", "/usr/bin/ldd", args.image,
                      "/app/bin/solver-api", "/app/bin/cf-solve", capture_output=True)
        assert "not found" not in linkage.stdout + linkage.stderr, "runtime library missing"
        run("docker", "run", "--detach", "--name", name, "--network", "host", "--read-only",
            "--tmpfs", "/tmp:size=128m,mode=1777", "--cap-drop", "ALL",
            "--security-opt", "no-new-privileges:true", "--env", f"PORT={port}",
            "--env", "API_KEY=fixture-api-key", "--env", "SOLVER_WORKERS=1",
            "--env", "WARP=0", "--env", "WARP_PROXY_URL=invalid://ignored",
            "--env", "SOLVER_VERSION=runtime-must-not-override-build-version", args.image)
        for _ in range(100):
            try:
                if request("/ready", auth=False)["status"] == "ok":
                    break
            except (OSError, urllib.error.URLError):
                pass
            time.sleep(0.2)
        else:
            raise AssertionError("image never became ready")
        health = request("/health", auth=False)
        assert health["capacity"] == 1 and health["active"] == 0
        version = request("/version")
        assert version["wrapper_version"] == args.expected_version, version
        assert len(version["wrapper_revision"]) == 40
        assert len(version["engine"]["revision"]) == 40
        assert len(version["engine"]["binary_sha256"]) == 64
        labels = json.loads(run("docker", "image", "inspect", args.image, "--format", "{{json .Config.Labels}}", capture_output=True).stdout)
        assert labels["org.opencontainers.image.version"] == version["wrapper_version"]
        assert labels["org.opencontainers.image.revision"] == version["wrapper_revision"]
        assert labels["io.inkpixe1.solver.engine.revision"] == version["engine"]["revision"]
        args.metadata_output.parent.mkdir(parents=True, exist_ok=True)
        args.metadata_output.write_text(json.dumps(version, indent=2) + "\n")
        submitted = request("/cf_clearance", {"url": f"http://127.0.0.1:{target.server_port}/", "timeout": 10})
        assert submitted["errorId"] == 0, submitted
        for _ in range(150):
            result = request("/result?id=" + submitted["taskId"])
            if result.get("status") != "processing":
                break
            time.sleep(0.1)
        if result.get("status") != "ready":
            # Controlled local fixture only: expose CLI diagnostics to explain image failures.
            subprocess.run(["docker", "exec", name, "/app/bin/cf-solve",
                            f"http://127.0.0.1:{target.server_port}/", "--json", "--wait", "5"], check=False)
            raise AssertionError(result)
        solution = result["solution"]
        assert solution["userAgent"] and solution["userAgent"] == solution["user_agent"]
        assert {"name": "fixture_cookie", "value": "from-target", "domain": "", "path": "/"} in solution["cookies"]
        assert "cf_clearance" not in solution, "fixture must not fabricate a clearance"
        caps = request("/capabilities")
        assert caps["tasks"]["turnstile"]["supported"]
        assert caps["tasks"]["cf_clearance"]["supported"]
        assert set(caps["tasks"]) == {"turnstile", "cf_clearance"}
        for path in ("/recaptcha_v3", "/recaptcha_enterprise_v3"):
            try:
                request(path, {"url": "https://fixture.test/", "sitekey": "fixture"})
            except urllib.error.HTTPError as error:
                assert error.code == 404
                assert "taskId" not in json.load(error)
            else:
                raise AssertionError(f"Removed task route is still registered: {path}")
        run("docker", "exec", name, "/app/bin/solver-api", "healthcheck")
        run("docker", "stop", "--time", "45", name)
        output = run("docker", "logs", name, capture_output=True)
        log_text = output.stdout + output.stderr
        entries = [json.loads(line) for line in log_text.splitlines() if line.strip()]
        events = {entry.get("fields", {}).get("event") for entry in entries}
        assert {"service_starting", "service_listening", "request_received", "task_queued",
                "task_started", "task_completed", "service_stopping", "service_drained"} <= events
        assert "result_polled" not in events and "request_completed" not in events
        for entry in entries:
            if entry.get("fields", {}).get("event") in {"task_queued", "task_started", "task_completed"}:
                assert entry["span"]["task_id"] == submitted["taskId"]
        assert "fixture-api-key" not in log_text and "from-target" not in log_text
        print("image smoke OK: structured task logs, WARP configuration, engine checksum, linkage, non-root read-only runtime, task API and cookie export")
    except BaseException:
        subprocess.run(["docker", "logs", "--tail", "100", name], check=False)
        raise
    finally:
        target.shutdown()
        subprocess.run(["docker", "rm", "--force", name], check=False, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
