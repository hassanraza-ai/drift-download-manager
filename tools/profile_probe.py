"""Hold back a queue commit after publication and test automatic repair on Linux."""

import argparse
from contextlib import closing
import http.server
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time
import uuid

BODY = os.urandom(1 << 20)


class File(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path not in ("/one.bin", "/two.bin"):
            return self.send_error(404)
        self.server.requests.append(self.path)
        if self.path == "/one.bin":
            self.server.started.set()
            if not self.server.ready.wait(20):
                return self.send_error(503)
        self.send_response(200)
        self.send_header("Content-Length", str(len(BODY)))
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()
        self.wfile.write(BODY)


def fill(volume):
    # Only a dedicated disposable test mount may be filled. CI mounts it in
    # a private namespace and runs the application and this test unprivileged.
    if not volume.is_mount() or volume.stat().st_uid != os.getuid():
        raise RuntimeError("Expected a fresh user-owned test mount")
    if (
        subprocess.check_output(
            ["findmnt", "-n", "-o", "FSTYPE", "--target", volume], text=True
        ).strip()
        != "tmpfs"
    ):
        raise RuntimeError("Expected a private tmpfs")
    stats = os.statvfs(volume)
    if stats.f_blocks * stats.f_frsize != 32 << 20:
        raise RuntimeError("Expected the disposable 32 MiB test volume")
    with (volume / "reserved-space").open("xb") as filler:
        os.posix_fallocate(filler.fileno(), 0, stats.f_bavail * stats.f_frsize)
    assert os.statvfs(volume).f_bavail == 0


def trial(root, volume, server):
    binary = Path("target/debug/drift").resolve(strict=True)
    if binary.with_name("drift.portable").exists():
        raise RuntimeError("Use a non-portable test build")
    if volume and any(volume.iterdir()):
        raise RuntimeError("Expected an empty test mount")
    data = volume or root
    profile = data / "Drift"
    profile.mkdir()
    db = profile / "drift.db"
    output = root / "files"
    output.mkdir()
    env = dict(
        os.environ,
        HOME=str(root),
        XDG_DATA_HOME=str(data),
        XDG_CONFIG_HOME=str(root),
        XDG_RUNTIME_DIR=str(root),
        XDG_CACHE_HOME=str(root),
        WINIT_UNIX_BACKEND="x11",
    )
    jobs = [
        dict(
            id=uuid.uuid4().hex,
            url=f"http://127.0.0.1:{server.server_port}/{name}",
            folder=str(output),
            name=name,
            status="Queued",
            received=0,
            total=None,
        )
        for name in ("one.bin", "two.bin")
    ]
    stage = output / f".drift-{jobs[0]['id']}.partial"
    settings = dict(folder=str(output), active=1, connections=2, watch_clipboard=False)
    (profile / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=jobs)))

    def statuses():
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
            return [
                row[0]
                for row in conn.execute("SELECT status FROM jobs ORDER BY position")
            ]

    with subprocess.Popen([binary], env=env) as app:
        try:
            assert server.started.wait(20)
            assert statuses() == ["Downloading", "Queued"]
            if volume:
                fill(volume)
            else:
                with closing(sqlite3.connect(db)) as conn:
                    conn.execute(
                        """CREATE TRIGGER block_commit BEFORE UPDATE ON jobs
                        WHEN NEW.status='Completed' BEGIN SELECT RAISE(ABORT,'test commit failure'); END"""
                    )
            server.ready.set()
            deadline = time.monotonic() + 15
            while not (output / "one.bin").exists():
                assert app.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
            time.sleep(0.5)
            assert (output / "one.bin").read_bytes() == BODY and stage.is_dir()
            assert statuses() == ["Downloading", "Queued"]
            assert server.requests == ["/one.bin"]
            if volume:
                (volume / "reserved-space").unlink()
            else:
                with closing(sqlite3.connect(db)) as conn:
                    conn.execute("DROP TRIGGER block_commit")
            deadline = time.monotonic() + 20
            while statuses() != ["Completed", "Completed"]:
                assert app.poll() is None and time.monotonic() < deadline, statuses()
                time.sleep(0.2)
            assert not stage.exists()
            assert server.requests == ["/one.bin", "/two.bin"]
            assert (output / "two.bin").read_bytes() == BODY
            assert len(list(output.glob("*.bin"))) == 2
        finally:
            server.ready.set()
            app.terminate()
            app.wait(timeout=10)
    subprocess.run(
        [binary, "list", "--json"],
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
        timeout=15,
    )
    assert statuses() == ["Completed", "Completed"]
    print(
        "Recovered failed queue commit, unblocked waiting job and reopened without duplicate downloads"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--profile-volume", type=Path, help="Dedicated 32 MiB test tmpfs"
    )
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), File
    ) as server:
        server.started = threading.Event()
        server.ready = threading.Event()
        server.requests = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            trial(Path(tmp), args.profile_volume, server)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
