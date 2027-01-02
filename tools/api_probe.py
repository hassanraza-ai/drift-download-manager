"""Exercise the authenticated API against a fresh queue and synthetic loopback content."""

import http.client
import http.server
import json
from jsonschema import Draft202012Validator
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import threading
import time
from urllib.parse import urlsplit

schema = json.loads(
    (Path(__file__).resolve().parents[1] / "docs/local-api.schema.json").read_text()
)
Draft202012Validator.check_schema(schema)
validator = Draft202012Validator(schema)
payload = b"drift" * 20480


class Source(http.server.BaseHTTPRequestHandler):
    limited = threading.Event()

    def do_GET(self):
        if self.path.startswith("/master.m3u8?"):
            body = b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=420000,RESOLUTION=640x360\nprivate.m3u8?secret-query=test\n"
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if not self.limited.is_set():
            self.limited.set()
            self.send_response(429)
            self.send_header("Retry-After", "1")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        try:
            self.wfile.write(payload)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def log_message(self, *args):
        pass


binary = Path(__file__).resolve().parents[1] / "target/debug/drift"
with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
    ("127.0.0.1", 0), Source
) as origin:
    threading.Thread(target=origin.serve_forever, daemon=True).start()
    root = Path(tmp)
    command = [
        binary,
        "--portable",
        "serve",
        "--port",
        "0",
        "--token-file",
        "data/api.token",
    ]
    process = subprocess.Popen(
        command, cwd=tmp, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
    )
    try:
        startup = process.stdout.readline()
        assert startup, process.stderr.read()
        info = json.loads(startup)
        addr = urlsplit(info["endpoint"])
        assert addr.hostname == "127.0.0.1" and addr.port > 0
        token_file = Path(info["token_file"])
        assert token_file == root / "data/api.token"
        if os.name == "posix":
            assert token_file.stat().st_mode & 0o777 == 0o600
        secret = token_file.read_text()
        assert len(secret) == 64 and secret not in startup

        def connect():
            return http.client.HTTPConnection(addr.hostname, addr.port, timeout=8)

        auth = {"Authorization": "Bearer " + secret}

        def request(path, method="GET", status=200, data=None, headers=None):
            connection = connect()
            fields = dict(auth)
            if data is not None:
                fields["Content-Type"] = "application/json"
            fields.update(headers or {})
            connection.request(
                method,
                "/v1/" + path,
                body=json.dumps(data) if data is not None else None,
                headers=fields,
            )
            response = connection.getresponse()
            assert response.status == status, (path, response.status, status)
            assert response.getheader("Access-Control-Allow-Origin") is None
            assert response.getheader("Cache-Control") == "no-store"
            body = response.read().decode()
            assert (
                "secret-query" not in body
                and secret not in body
                and str(root) not in body
            )
            connection.close()
            value = json.loads(body)
            if status < 300:
                validator.validate(value)
                if method in ("PUT", "PATCH"):
                    validator.validate(data)
            return value

        request("health", status=401, headers={"Authorization": ""})
        request("health", status=403, headers={"Origin": "https://example.invalid"})
        request("health", status=403, headers={"Host": "example.invalid"})
        request("health?test=yes", status=403)
        request("jobs", "POST", 413, headers={"Content-Length": str((1 << 20) + 1)})
        request("jobs", "POST", 415, {}, headers={"Content-Type": "text/plain"})
        for name in ["health", "stats", "schedules", "queues", "settings", "jobs"]:
            assert request(name)["schema"] == 1
        group = "queues/Reading%20list"
        request("queues/Main", "DELETE", 409)
        request("queues/%ff", "PUT", 400, {"active": 2})
        request(group, "PUT", 400, {"active": 2, "folder": tmp})
        request(group, "PUT", 400, {"active": 0})
        request(group, "PUT", 400, {"active": 51})
        request(group, "PUT", 201, {"active": 50, "fifo": True})
        assert request("queues")["rules"]["Reading list"]["active"] == 50
        assert request("queues")["rules"]["Reading list"]["fifo"]
        request("queues/missing/start", "POST", 404)
        request(group + "/pause", "POST")
        schedule = {
            "action": "pause_queue",
            "queue": "Reading list",
            "trigger": {"every": 3600},
        }
        request(
            "schedules/Hourly", "PUT", 400, dict(schedule, next="2030-01-01T00:00:00Z")
        )
        request("schedules/Hourly", "PUT", 201, schedule)
        due = request("schedules")["schedules"]["Hourly"]["next"]
        assert due
        request(group, "DELETE", 409)
        request(group, "PUT", 200, {"active": 1, "limit_kib": 0})
        assert request("queues")["rules"]["Reading list"]["active"] == 1
        mime_only = {"mime_prefix": "video/", "queue": "Reading list"}
        request("categories/Video", "PUT", 400, dict(mime_only, mime_prefix="video/*"))
        request("categories/Video", "PUT", 201, mime_only)
        assert request("categories")["categories"] == [
            dict(mime_only, name="Video", extensions=[])
        ]
        request("categories/Video", "DELETE")
        category = {"extensions": ["bin"], "queue": "Reading list"}
        request("categories/Files", "PUT", 400, dict(category, folder=tmp))
        request("categories/Files", "PUT", 400, dict(category, queue="unknown"))
        request("categories/Files", "PUT", 201, category)
        request(
            "categories/Files", "PUT", 200, dict(category, extensions=["bin", "pdf"])
        )
        assert request("categories")["categories"] == [
            dict(category, name="Files", extensions=["bin", "pdf"])
        ]
        limits = request("settings")["limits"]
        request("settings", "PATCH", 400, {"global_connections": 0})
        request("settings", "PATCH", 400, {"folder": tmp})
        request("settings", "PATCH", 200, {"host_connections": 3})
        assert request("settings")["limits"] == dict(limits, host_connections=3)
        assert request("schedules")["schedules"]["Hourly"]["next"] == due
        request("schedules/Hourly", "PUT", 200, dict(schedule, disabled=True))
        request("schedules/Hourly", "DELETE")
        request("schedules/Hourly", "DELETE", 404)
        request(group, "DELETE", 409)
        manifest = {
            "url": f"http://127.0.0.1:{origin.server_port}/master.m3u8?secret-query=test"
        }
        request("media/probe", "POST", 400, dict(manifest, login="private"))
        request("media/probe", "POST", 400, {"url": "file:///tmp/foo"})
        choices = request("media/probe", "POST", 200, manifest)
        assert choices == {
            "schema": 1,
            "format": "HLS",
            "live_playlist": False,
            "heights": [360],
        }
        assert not Source.limited.is_set()
        projects = "grabber/projects"
        assert request(projects)["projects"] == []
        project = {
            "start_urls": ["http://127.0.0.1/index.html?secret-query=a"],
            "levels": 1,
        }
        for bad in [
            dict(output_dir=tmp),
            dict(auth_profile="mine"),
            dict(respect_robots=False),
            dict(same_host=False),
        ]:
            request(projects, "POST", 400, dict(project, **bad))
        pid = request(projects, "POST", 201, project)["id"]
        assert request(projects)["projects"] == [pid]
        assert (root / "data/projects" / pid / "project.sqlite").is_file()
        item = projects + "/" + pid
        assert request(item)["pending"] == 1
        request(item + "/pause", "POST", 409)
        request(projects + "/..", status=404)
        request(item + "/resume", "POST", 202)
        for _ in range(30):
            state = request(item)
            if not state["running"]:
                break
            time.sleep(0.1)
        assert state["run_error"] and state["pending"] == 1 and not state["done"]
        if os.name == "posix":
            link = root / "data/projects" / ("a" * 32)
            link.symlink_to(root / "data/projects" / pid, target_is_directory=True)
            assert request(projects)["projects"] == [pid]
            request(projects + "/" + link.name, status=404)
        print(
            "Verified anonymous media inspection, paused project creation, loopback refusal and path restrictions"
        )
        events = connect()
        events.request("GET", "/v1/events", headers=auth)
        stream = events.getresponse()
        assert (
            stream.status == 200
            and stream.getheader("Content-Type") == "text/event-stream"
        )

        def progress():
            assert stream.readline() == b"event: progress\n"
            result = json.loads(stream.readline().removeprefix(b"data: "))
            assert stream.readline() == b"\n"
            validator.validate(result)
            return result

        assert progress()["jobs"] == 0
        task = {
            "url": f"http://127.0.0.1:{origin.server_port}/probe.bin?secret-query=abc",
            "later": True,
        }
        request("jobs", "POST", 400, dict(task, folder=tmp))
        validator.validate(task)
        identifier = request("jobs", "POST", 201, task)["ids"][0]
        item = "jobs/" + identifier
        assert request(item)["job"]["status"] == "Paused"
        request(item + "/pause", "POST", 409)
        assert progress()["jobs"] == 1
        stream.close()
        events.close()
        assert request(item)["job"]["queue"] == "Reading list"
        request("categories/Files", "DELETE")
        request(group, "DELETE", 409)
        assert request(group + "/start", "POST")["ids"] == [identifier]
        observed = False
        for _ in range(65):
            current = request(item)["job"]
            if current["status"] == "Queued" and current["retry"]:
                assert current["retry"]["rate_limited"] is True
                assert current["retry"]["source"] == 0
                assert current["retry"]["attempt"] == 1
                observed = True
            if current["status"] == "Completed":
                assert current["retry"] is None
                break
            time.sleep(0.1)
        assert (root / "data/Downloads/probe.bin").read_bytes() == payload
        assert observed and current["status"] == "Completed"
        assert request("stats")["completed"] == 1
        request(item, "DELETE")
        request(item, status=404)
        request(group, "DELETE")
        assert request("queues")["queues"] == ["Main"]
        print(
            "Verified category routing, queue start, settings patch, schedule preservation and deletion conflicts"
        )
        assert (root / "data/Downloads/probe.bin").read_bytes() == payload
        print("Verified HTTP controls, SSE, redaction, private token and body limits")
    finally:
        if process.poll() is None:
            process.send_signal(signal.SIGINT)
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise
        origin.shutdown()
    assert process.returncode == 0 and not token_file.exists()
    token_file.write_text("unrelated")
    assert (
        subprocess.run(command, cwd=tmp, capture_output=True, timeout=10).returncode
        != 0
    )
    assert token_file.read_text() == "unrelated"
    print("Verified shutdown cleanup and refusal to overwrite an unrelated file")
