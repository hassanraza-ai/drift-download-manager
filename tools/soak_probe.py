"""Measure Linux memory and connection limits during segmented transfers."""

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import threading
import time
import uuid

BLOCK = 32768
MIB = 1 << 20
COUNTS = [7, 7, 6, 6, 6]


def block(file, index):
    return bytes([(file + index) % 251]) * BLOCK


class Server(http.server.ThreadingHTTPServer):
    request_queue_size = 128

    def __init__(self, jobs):
        super().__init__(("127.0.0.1", 0), Source)
        # Ten active downloads each demand four ranges. The global limit
        # leaves room for all 40 so only the per-host cap can bind at 32.
        self.counts = [4] * 10 if jobs == 10 else COUNTS
        self.lock = threading.Lock()
        self.probes = set()
        self.all_probed = threading.Event()
        self.ready = threading.Event()
        self.finish = threading.Event()
        self.active = self.peak = 0
        self.started = set()

    def size(self, file):
        return (128 if file < len(self.counts) else 1) * MIB


class Source(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        match = re.fullmatch(r"/item-(\d+)\.bin", self.path)
        interval = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if not match or not interval:
            return self.send_error(400)
        file = int(match[1])
        size = self.server.size(file)
        start, end = map(int, interval.groups())
        assert start <= end < size
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("ETag", f'"fixture-{file}"')
        self.end_headers()
        if start == 0 and end == 0:
            if len(self.server.counts) == 10:
                with self.server.lock:
                    self.server.probes.add(file)
                    if len(self.server.probes) == 10:
                        self.server.all_probed.set()
                # Ensure every job has actually reached this host before
                # any single job can use multiple connections.
                if not self.server.all_probed.wait(20):
                    return
            self.wfile.write(block(file, 0)[:1])
            return
        with self.server.lock:
            self.server.active += 1
            self.server.peak = max(self.server.peak, self.server.active)
            self.server.started.add(file)
            if self.server.active == 32:
                self.server.ready.set()
        try:
            while start <= end:
                chunk = block(file, start // BLOCK)[start % BLOCK :][: end - start + 1]
                self.wfile.write(chunk)
                start += len(chunk)
                if start <= end:
                    self.server.finish.wait(1.5)
        except (ConnectionResetError, BrokenPipeError):
            pass
        finally:
            with self.server.lock:
                self.server.active -= 1


def sample(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    return {
        key: int(re.search(f"^{key}:\\s+(\\d+)", status, re.MULTILINE)[1])
        for key in ["VmRSS", "VmHWM", "RssAnon", "RssFile", "RssShmem"]
    }


def setup(folder, server, count, desktop):
    port = server.server_port
    counts = server.counts
    profile = folder / "Drift"
    profile.mkdir()
    queue = dict(
        settings=dict(
            active=len(counts),
            connections=8,
            folder=str(folder),
            watch_clipboard=False,
            automation=dict(
                limits=dict(
                    global_connections=64 if count == 10 else 32, host_connections=32
                )
            ),
        ),
        jobs=[],
    )
    for index in range(count):
        name = f"item-{index}.bin"
        queue["jobs"].append(
            dict(
                id=uuid.uuid4().hex,
                url=f"http://127.0.0.1:{port}/{name}",
                folder=str(folder),
                name=name,
                status="Queued" if desktop else "Paused",
                received=0,
                total=None,
                options=dict(connections=counts[index] if index < len(counts) else 1),
            )
        )
    (profile / "queue.json").write_text(json.dumps(queue))
    return profile / "drift.db"


def statuses(database):
    with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as db:
        return [
            json.loads(row[0])["status"] for row in db.execute("SELECT body FROM jobs")
        ]


def run(args, folder, server):
    binary = args.binary.resolve(strict=True)
    assert not binary.with_name("drift.portable").exists()
    db = setup(folder, server, args.jobs, args.desktop)
    env = dict(
        os.environ,
        HOME=str(folder),
        XDG_DATA_HOME=str(folder),
        XDG_CONFIG_HOME=str(folder),
        XDG_CACHE_HOME=str(folder),
        LIBGL_ALWAYS_SOFTWARE="1",
        LANG="C.UTF-8",
    )
    command = [binary] if args.desktop else [binary, "resume-all"]
    child = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL)
    try:
        assert server.ready.wait(25), (
            "Did not reach 32 ranges",
            server.peak,
            child.poll(),
        )
        start = time.monotonic()
        while True:
            elapsed = time.monotonic() - start
            with server.lock:
                assert server.active == 32, (server.active, server.peak)
                if args.jobs != 10:
                    assert server.started == set(range(5))
                else:
                    assert server.probes == set(range(10))
                    assert statuses(db) == ["Downloading"] * 10
            assert child.poll() is None
            measurement = dict(
                seconds=round(elapsed, 2),
                active=len(server.counts),
                jobs=args.jobs,
                ranges=32,
                **sample(child.pid),
            )
            print(json.dumps(measurement), flush=True)
            if elapsed >= args.seconds:
                break
            time.sleep(min(10, args.seconds - elapsed))
        released = time.monotonic()
        server.finish.set()
        if args.desktop:
            deadline = time.monotonic() + 120
            while statuses(db) != ["Completed"] * args.jobs:
                assert child.poll() is None and time.monotonic() < deadline, statuses(
                    db
                )
                time.sleep(0.25)
        else:
            assert child.wait(timeout=120) == 0
        assert statuses(db) == ["Completed"] * args.jobs
        drain = time.monotonic() - released
        assert server.peak == 32, server.peak
        assert server.started == set(range(args.jobs))
        for i in range(args.jobs):
            expected = hashlib.sha256()
            for number in range(server.size(i) // BLOCK):
                expected.update(block(i, number))
            with (folder / f"item-{i}.bin").open("rb") as f:
                assert hashlib.file_digest(f, "sha256").digest() == expected.digest()
        print(
            json.dumps(
                dict(
                    verified=args.jobs,
                    peak_ranges=server.peak,
                    drain_seconds=round(drain, 3),
                    rss_mb=round(measurement["VmRSS"] * 1024 / 1e6, 2),
                )
            )
        )
    finally:
        server.finish.set()
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/release/drift"))
    parser.add_argument(
        "--seconds", type=int, choices=range(1, 601), default=600, metavar="1-600"
    )
    parser.add_argument("--jobs", type=int, choices=[5, 10, 50], default=5)
    parser.add_argument("--desktop", action="store_true")
    args = parser.parse_args()
    with Server(args.jobs) as server, tempfile.TemporaryDirectory() as folder:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(args, Path(folder), server)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
