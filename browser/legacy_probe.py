"""Exercise the released Linux 0.4.0 host and import the resulting queue."""

import argparse
import hashlib
import http.server
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from capture_probe import File, BODY

DIGEST = "bc26b25ae21cc062be33e372fc505d7ecbacef79abb3c28be7782b13b54933d3"


BLOCK = 65536
# Deliberately make the old four-way boundaries unaligned.
PAYLOAD = os.urandom(16 * 1024 * 1024 + 13)


class Source(File):
    def do_GET(self):
        if self.path != "/partial.bin":
            return super().do_GET()
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if not match:
            return self.send_error(400)
        start, end = map(int, match.groups())
        self.send_response(206)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(PAYLOAD)}")
        self.send_header("ETag", '"legacy-partial"')
        self.end_headers()
        if start == end == 0:
            self.wfile.write(PAYLOAD[:1])
        elif self.server.upgrade.is_set():
            self.server.resumed.append((start, end + 1))
            self.wfile.write(PAYLOAD[start : end + 1])
        else:
            self.wfile.write(PAYLOAD[start : start + 6 * BLOCK + 23])
            self.server.upgrade.wait(25)


def interrupt(root, legacy, env, server):
    url = f"http://127.0.0.1:{server.server_port}/partial.bin"
    subprocess.run(
        ["node", Path(__file__).with_suffix(".cjs"), legacy, url],
        env=env,
        check=True,
        timeout=30,
    )
    profile = root / "Drift"
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        jobs = json.loads((profile / "queue.json").read_bytes())["jobs"]
        job = next(j for j in jobs if j["url"] == url)
        stage = root / "Downloads" / f".drift-{job['id']}.partial"
        parts = [stage / f"part-{i}" for i in range(4)]
        if all(p.exists() and p.stat().st_size >= 5 * BLOCK for p in parts):
            return job["id"], parts
        time.sleep(0.1)
    raise AssertionError("The 0.4.0 partials did not reach their checkpoints")


def verify_resume(binary, root, env, server, job_id, parts):
    # The old format stores per-part prefixes. Only complete, aligned
    # blocks inside one part may be trusted by the bitmap importer.
    saved = []
    for index, part in enumerate(parts):
        start = len(PAYLOAD) * index // len(parts)
        end = start + part.stat().st_size
        saved.append(((start + BLOCK - 1) // BLOCK * BLOCK, end // BLOCK * BLOCK))
    subprocess.run([binary, "resume", job_id], env=env, check=True, timeout=45)
    assert (root / "Downloads" / "partial.bin").read_bytes() == PAYLOAD
    assert server.resumed
    offset = 0
    for start, end in sorted(saved + server.resumed):
        assert offset == start < end, (saved, server.resumed)
        offset = end
    assert offset == len(PAYLOAD)
    print(
        "Verified four interrupted legacy parts and reused",
        sum(end - start for start, end in saved),
        "bytes",
    )


def trial(package, root, server):
    binary = Path("target/debug/drift").resolve(strict=True)
    if binary.with_name("drift.portable").exists():
        raise RuntimeError("Use a non-portable development build")
    if hashlib.sha256(package.read_bytes()).hexdigest() != DIGEST:
        raise ValueError("Expected the pinned Drift 0.4.0 amd64 DEB")
    subprocess.run(["dpkg-deb", "-x", package, root / "legacy"], check=True)
    legacy = root / "legacy/usr/bin/drift"
    env = dict(
        os.environ,
        HOME=str(root),
        XDG_DATA_HOME=str(root),
        XDG_CONFIG_HOME=str(root),
        XDG_CACHE_HOME=str(root),
        XDG_RUNTIME_DIR=str(root),
        WINIT_UNIX_BACKEND="x11",
    )
    profile = root / "Drift"
    download = root / "Downloads" / "fixture.txt"
    download.parent.mkdir()
    url = f"http://127.0.0.1:{server.server_port}/fixture.txt"
    with subprocess.Popen([legacy], env=env) as desktop:
        try:
            deadline = time.monotonic() + 15
            while not (profile / "browser.sock").is_socket():
                assert desktop.poll() is None and time.monotonic() < deadline
                time.sleep(0.1)
            subprocess.run(
                ["node", Path(__file__).with_suffix(".cjs"), legacy, url],
                check=True,
                env=env,
                timeout=30,
            )
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                jobs = json.loads((profile / "queue.json").read_bytes())["jobs"]
                if len(jobs) == 1 and jobs[0]["status"] == "Completed":
                    break
                time.sleep(0.1)
            else:
                raise AssertionError(jobs)
            assert download.read_bytes() == BODY
            partial_id, parts = interrupt(root, legacy, env, server)
        finally:
            desktop.kill()
            desktop.wait(timeout=10)
            server.upgrade.set()
    old = (profile / "queue.json").read_bytes()
    for _ in range(2):
        current = json.loads(
            subprocess.check_output([binary, "list", "--json"], env=env, timeout=15)
        )
        assert len(current["jobs"]) == 2
        imported = {job["id"]: job for job in current["jobs"]}
        assert imported[partial_id]["status"] == "Paused"
        job = imported[jobs[0]["id"]]
        for field in (
            "id",
            "name",
            "url",
            "status",
            "total",
            "received",
            "path",
            "folder",
        ):
            assert job[field] == jobs[0][field], field
        assert (profile / "queue.json.bak").read_bytes() == old
        assert download.read_bytes() == BODY
    verify_resume(binary, root, env, server, partial_id, parts)
    print("Verified 0.4.0 fallback, handoff, publication, migration and reopen")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("package", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Source
    ) as server:
        server.upgrade = threading.Event()
        server.resumed = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            trial(args.package, Path(tmp), server)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
