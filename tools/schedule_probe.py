"""Suspend only a disposable Linux desktop process across real schedule deadlines."""

from collections import Counter
from contextlib import closing, contextmanager
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time


class Source(BaseHTTPRequestHandler):
    def log_message(self, *unused):
        pass

    def do_GET(self):
        if self.path not in ("/once.bin", "/interval.bin"):
            self.server.unexpected.set()
            return self.send_error(404)
        body = self.path.encode() * 1024
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if not match:
            return self.send_error(400)
        start, end = map(int, match.groups())
        assert 0 <= start <= end < len(body)
        if end:
            with self.server.lock:
                self.server.transfers[self.path] += 1
        self.send_response(206)
        self.send_header("ETag", '"fixture"')
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(body)}")
        self.send_header("Content-Length", str(end - start + 1))
        self.end_headers()
        self.wfile.write(body[start : end + 1])


def snapshot(folder):
    url = (folder / "drift.db").as_uri() + "?mode=ro"
    with closing(sqlite3.connect(url, uri=True, timeout=2)) as db:
        db.execute("BEGIN")
        settings = json.loads(db.execute("SELECT body FROM settings").fetchone()[0])
        jobs = [json.loads(body) for (body,) in db.execute("SELECT body FROM jobs")]
    return settings["automation"]["schedules"], {j["name"]: j["status"] for j in jobs}


def trial(tmp, server):
    base = [Path("target/debug/drift").resolve(), "--portable"]
    root = Path(tmp)
    folder = root / "data"
    env = dict(
        os.environ, HOME=tmp, XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp
    )
    env.pop("DBUS_SESSION_BUS_ADDRESS", None)

    @contextmanager
    def desktop():
        with subprocess.Popen(base, cwd=tmp, env=env) as child:
            try:
                until = time.monotonic() + 10
                while not (folder / "browser.sock").is_socket():
                    assert child.poll() is None and time.monotonic() < until
                    time.sleep(0.05)
                yield child
            finally:
                child.kill()
                child.wait(timeout=8)

    def cli(*args):
        subprocess.run(
            [*base, *args],
            check=True,
            cwd=tmp,
            env=env,
            stdout=subprocess.DEVNULL,
            timeout=10,
        )

    def paused(name, queue):
        url = f"http://127.0.0.1:{server.server_port}/{name}.bin"
        cli("add", url, "--queue", queue, "--later")

    def rule(name, trigger, **opts):
        return dict(action="start_queue", queue=name, trigger=trigger, **opts)

    deadline = datetime.now(timezone.utc) + timedelta(seconds=5)
    once = dict(once=deadline.isoformat())
    rules = dict(
        once=rule("once", once),
        late=rule("late", once, max_late_seconds=1),
        interval=rule("interval", dict(every=5)),
    )
    config = root / "settings.json"
    config.write_text(
        json.dumps(
            dict(queues={name: dict(active=1) for name in rules}, schedules=rules)
        )
    )
    cli("automation", "apply", config)
    for name in rules:
        paused(name, name)
    before, jobs = snapshot(folder)
    assert jobs == {name + ".bin": "Paused" for name in rules}, jobs
    anchor = datetime.fromisoformat(before["interval"]["next"].replace("Z", "+00:00"))
    with desktop() as child:
        assert datetime.now(timezone.utc) < deadline
        child.send_signal(signal.SIGSTOP)
        pid, status = os.waitpid(child.pid, os.WUNTRACED)
        assert pid == child.pid and os.WIFSTOPPED(status)
        time.sleep(
            (anchor + timedelta(seconds=6) - datetime.now(timezone.utc)).total_seconds()
        )
        assert not server.transfers and not server.unexpected.is_set()
        assert snapshot(folder) == (before, jobs)
        resumed = datetime.now(timezone.utc)
        child.send_signal(signal.SIGCONT)
        expected = {
            "once.bin": "Completed",
            "interval.bin": "Completed",
            "late.bin": "Paused",
        }
        until = time.monotonic() + 12
        while True:
            after, jobs = snapshot(folder)
            if jobs == expected:
                break
            assert child.poll() is None and time.monotonic() < until, (after, jobs)
            time.sleep(0.1)
        for name in ["late", "once"]:
            assert after[name]["disabled"] and after[name]["next"] is None
        following = datetime.fromisoformat(
            after["interval"]["next"].replace("Z", "+00:00")
        )
        assert following > resumed and (following - anchor).total_seconds() % 5 == 0
        for name in ("once.bin", "interval.bin"):
            assert (folder / "Downloads" / name).read_bytes() == (
                "/" + name
            ).encode() * 1024
    paused("sentinel", "once")
    expected["sentinel.bin"] = "Paused"
    with desktop() as child:
        until = time.monotonic() + 12
        while True:
            reopened, jobs = snapshot(folder)
            assert jobs == expected and not server.unexpected.is_set(), jobs
            assert child.poll() is None and time.monotonic() < until
            if reopened["interval"]["next"] != after["interval"]["next"]:
                break
            time.sleep(0.1)
        assert all(reopened[k] == after[k] for k in ["once", "late"])
        assert server.transfers == {
            "/once.bin": 1,
            "/interval.bin": 1,
        }, server.transfers
    print(
        "Two missed intervals coalesced, one late start allowed, one expired start skipped, no repeat on restart."
    )


if __name__ == "__main__":
    if sys.platform != "linux" or os.getenv("DRIFT_DISPOSABLE_DISPLAY") != "1":
        raise SystemExit(
            "Run with DRIFT_DISPOSABLE_DISPLAY=1 xvfb-run -a python3 tools/schedule_probe.py"
        )
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), Source
    ) as server:
        server.lock = threading.Lock()
        server.transfers = Counter()
        server.unexpected = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            trial(tmp, server)
        finally:
            server.shutdown()
