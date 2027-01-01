"""Verify interrupted range merging and persisted split backoff against a throttled loopback HTTP origin."""

import http.server
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import threading
import time

BLOCK = 32768
HALF = 8 * 1024 * 1024
BODY = bytes(range(251)) * ((2 * HALF) // 251 + 1)
BODY = BODY[: 2 * HALF]


# An odd number of complete 64 KiB blocks puts the larger piece first.
# The first body stops inside a block. The second must start at that exact byte.
LARGE = 257 * 1024 * 1024 + 65536 + 71
BOUNDARY = ((LARGE // 65536 + 1) // 2) * 65536
CUT = BOUNDARY - 1771


def chunks(start, end):
    while start < end:
        offset = start % len(BODY)
        n = min(end - start, len(BODY) - offset, 512 * 1024)
        yield BODY[offset : offset + n]
        start += n


class Origin(http.server.ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), File)
        self.lock = threading.Lock()
        self.due = 0
        self.requests = {}

    def pace(self):
        with self.lock:
            due = max(self.due, time.monotonic())
            self.due = due + 0.025
        time.sleep(max(0, due - time.monotonic()))


class File(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if not match:
            return self.send_error(400)
        start, end = map(int, match.groups())
        size = LARGE if self.path == "/merge.bin" else len(BODY)
        assert 0 <= start <= end < size
        self.send_response(206)
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("ETag", '"bounded"')
        self.end_headers()
        if start == end == 0:
            self.wfile.write(BODY[:1])
            return
        with self.server.lock:
            self.server.requests.setdefault(self.path, []).append((start, end))
        if size == LARGE:
            assert self.headers.get("If-Range") == '"bounded"'
            limit = CUT if start == 0 else end + 1
            for chunk in chunks(start, limit):
                self.wfile.write(chunk)
            return
        # One range completes immediately. All connections for the slower
        # half share a fixed budget, so another split cannot improve its rate.
        try:
            for offset in range(start, end + 1, BLOCK):
                if offset >= HALF:
                    self.server.pace()
                self.wfile.write(BODY[offset : min(end + 1, offset + BLOCK)])
        except (BrokenPipeError, ConnectionResetError):
            pass


def main():
    binary = Path("target/debug/drift").resolve(strict=True)
    assert not binary.with_name("drift.portable").exists()
    with tempfile.TemporaryDirectory() as folder, Origin() as server:
        root = Path(folder)
        env = dict(
            os.environ, HOME=folder, XDG_DATA_HOME=folder, XDG_CONFIG_HOME=folder
        )
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}"
        try:
            subprocess.run(
                [
                    binary,
                    "add",
                    origin + "/merge.bin",
                    "--folder",
                    root,
                    "--connections",
                    "1",
                ],
                env=env,
                timeout=35,
                check=True,
            )
            with (root / "merge.bin").open("rb") as result:
                for chunk in chunks(0, LARGE):
                    assert result.read(len(chunk)) == chunk
                assert not result.read(1)
            assert server.requests["/merge.bin"] == [
                (0, BOUNDARY - 1),
                (CUT, LARGE - 1),
            ], server.requests
            print(
                f"Verified {LARGE} bytes after merging a {BOUNDARY-CUT}-byte tail into the next request"
            )
            for index in range(2):
                file = f"trial-{index}.bin"
                path = f"/{file}?synthetic=private"
                subprocess.run(
                    [
                        binary,
                        "add",
                        origin + path,
                        "--folder",
                        root,
                        "--connections",
                        "2",
                    ],
                    env=env,
                    timeout=35,
                    check=True,
                )
                assert (root / file).read_bytes() == BODY
                with sqlite3.connect(
                    (root / "Drift" / "drift.db").as_uri() + "?mode=ro", uri=True
                ) as db:
                    hints = db.execute(
                        "SELECT origin,failed_ms FROM host_hints"
                    ).fetchall()
                assert len(hints) == 1 and hints[0][0] == origin, hints
                if index == 0:
                    first = hints
                    assert len(server.requests[path]) == 3, server.requests
                else:
                    assert (
                        hints == first and len(server.requests[path]) == 2
                    ), server.requests
            print(
                "Verified two 16 MiB files, one extra split, origin-only hint and no extra split after restart"
            )
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
