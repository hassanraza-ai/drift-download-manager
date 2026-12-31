"""Confirm two simultaneous jobs on separate origins share a named queue budget."""

import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

BODY = bytes(range(256)) * 16384
LIMIT = 1024


class File(http.server.BaseHTTPRequestHandler):
    def do_HEAD(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(BODY)))
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()

    def do_GET(self):
        self.do_HEAD()
        # The range probe can itself become the body when the origin
        # ignores Range. Synchronize the first GET from each transfer.
        self.server.started.set()
        if not self.server.other.wait(timeout=4):
            return
        try:
            self.wfile.write(BODY)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def log_message(self, *args):
        pass


def main():
    binary = Path("target/debug/drift").resolve()
    assert not binary.with_name("drift.portable").exists()
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), File
    ) as one, http.server.ThreadingHTTPServer(("127.0.0.1", 0), File) as two:
        root = Path(tmp)
        env = dict(
            os.environ, HOME=tmp, USERPROFILE=tmp, XDG_DATA_HOME=tmp, LOCALAPPDATA=tmp
        )

        def run(*args):
            return subprocess.check_output(
                [binary, *args], env=env, timeout=30, text=True
            )

        config = root / "rules.json"
        config.write_text(
            json.dumps({"queues": {"Media": {"active": 2, "limit_kib": LIMIT}}})
        )
        run("automation", "apply", config)
        one.started = two.other = threading.Event()
        two.started = one.other = threading.Event()
        for index, server in enumerate([one, two]):
            threading.Thread(target=server.serve_forever, daemon=True).start()
            url = f"http://127.0.0.1:{server.server_port}/file-{index}"
            run("add", url, "--queue", "Media", "--later", "--folder", root)
        start = time.monotonic()
        run("resume-all", "--queue", "Media")
        elapsed = time.monotonic() - start
        for index, server in enumerate([one, two]):
            server.shutdown()
            assert server.started.is_set()
            assert (root / f"file-{index}").read_bytes() == BODY
        rate = len(BODY) * 2 / 1024 / elapsed
        print(
            f"Two concurrent jobs, two origins: {rate:.1f} KiB/s combined, target {LIMIT} KiB/s"
        )
        assert 0.90 <= rate / LIMIT <= 1.10


if __name__ == "__main__":
    main()
