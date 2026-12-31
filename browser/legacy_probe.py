"""Exercise the released Linux 0.4.0 host and import the resulting queue."""

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from capture_probe import File, BODY

DIGEST = "bc26b25ae21cc062be33e372fc505d7ecbacef79abb3c28be7782b13b54933d3"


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
        finally:
            desktop.terminate()
            desktop.wait(timeout=10)
    old = (profile / "queue.json").read_bytes()
    for _ in range(2):
        current = json.loads(
            subprocess.check_output([binary, "list", "--json"], env=env, timeout=15)
        )
        (job,) = current["jobs"]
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
    print("Verified 0.4.0 fallback, handoff, publication, migration and reopen")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("package", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), File
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            trial(args.package, Path(tmp), server)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
