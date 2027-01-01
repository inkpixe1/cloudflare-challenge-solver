#!/usr/bin/env python3
"""Execute on an external CI runner only: test the built image against a local fixture."""
import argparse
import http.server
import json
import socket
import subprocess
import threading
import time
import urllib.error
import urllib.request
import uuid


class Target(http.server.BaseHTTPRequestHandler):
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


def available_port():
    with socket.socket() as stream:
        stream.bind(("127.0.0.1", 0))
        return stream.getsockname()[1]


def run(*args, **kwargs):
    return subprocess.run(args, check=True, text=True, **kwargs)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", required=True)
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
        linkage = run("docker", "run", "--rm", "--entrypoint", "/usr/bin/ldd", args.image,
                      "/app/bin/solver-api", "/app/bin/cf-solve", capture_output=True)
        assert "not found" not in linkage.stdout + linkage.stderr, "runtime library missing"
        run("docker", "run", "--detach", "--name", name, "--network", "host", "--read-only",
            "--tmpfs", "/tmp:size=128m,mode=1777", "--cap-drop", "ALL",
            "--security-opt", "no-new-privileges:true", "--env", f"PORT={port}",
            "--env", "API_KEY=fixture-api-key", "--env", "SOLVER_WORKERS=1", args.image)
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
        assert len(version["engine"]["revision"]) == 40
        assert len(version["engine"]["binary_sha256"]) == 64
        submitted = request("/cf_clearance", {"url": f"http://127.0.0.1:{target.server_port}/", "timeout": 10})
        assert submitted["errorId"] == 0, submitted
        for _ in range(150):
            result = request("/result?id=" + submitted["taskId"])
            if result.get("status") != "processing":
                break
            time.sleep(0.1)
        assert result.get("status") == "ready", result
        solution = result["solution"]
        assert solution["userAgent"] and solution["userAgent"] == solution["user_agent"]
        assert {"name": "fixture_cookie", "value": "from-target", "domain": "", "path": "/"} in solution["cookies"]
        assert "cf_clearance" not in solution, "fixture must not fabricate a clearance"
        caps = request("/capabilities")
        assert caps["tasks"]["turnstile"]["supported"]
        assert not caps["tasks"]["recaptcha_v3"]["supported"]
        run("docker", "exec", name, "/app/bin/solver-api", "healthcheck")
        run("docker", "stop", "--time", "45", name)
        print("image smoke OK: engine checksum, linkage, non-root read-only runtime, task API and cookie export")
    except BaseException:
        subprocess.run(["docker", "logs", "--tail", "100", name], check=False)
        raise
    finally:
        target.shutdown()
        subprocess.run(["docker", "rm", "--force", name], check=False, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
