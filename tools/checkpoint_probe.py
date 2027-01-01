"""Repeated recovery trials for the explicitly instrumented debug binary only."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256, shake_256
import http.server
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import tempfile
import threading
import time


class Source(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = self.server.contents
        span = self.headers.get("Range")
        if span:
            start, end = map(int, span.removeprefix("bytes=").split("-"))
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{len(body)}")
            body = body[start : end + 1]
        else:
            self.send_response(200)
        self.send_header("ETag", '"trial"')
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except OSError:
            pass


def exercise(binary, server, seed):
    rng = random.Random(seed)
    # Every trial has its own origin and profile, including those running concurrently.
    server.contents = shake_256(seed.to_bytes(8, "little")).digest(
        rng.randrange(300000, 1100000)
    )
    expected = sha256(server.contents).hexdigest()
    point = rng.choice(
        [
            "probe",
            "write",
            "sync",
            "bitmap-before",
            "bitmap-after",
            "checksum",
            "replace-link",
            "publish",
            "publish-sync",
        ]
    )
    nth = rng.randint(1, 2) if point in ("write", "checksum") else 1
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp) / "data/Downloads"
        folder.mkdir(parents=True)
        destination = folder / "payload.bin"
        destination.write_bytes(b"old")
        base = [binary, "--portable"]
        url = f"http://127.0.0.1:{server.server_port}/file"
        result = subprocess.run(
            base
            + [
                "add",
                url,
                "--name",
                destination.name,
                "--collision",
                "replace",
                "--checksum",
                "sha256:" + expected,
            ],
            env=dict(os.environ, DRIFT_FAULT=f"{point}:{nth}:abort"),
            cwd=tmp,
            capture_output=True,
            timeout=20,
        )
        assert result.returncode == 86, (
            seed,
            point,
            result.returncode,
            result.stderr[-200:],
        )
        published = point.startswith("publish")
        assert destination.read_bytes() == (server.contents if published else b"old"), (
            seed,
            point,
        )
        then = time.monotonic()
        result = subprocess.run(
            base + ["list", "--json"],
            cwd=tmp,
            capture_output=True,
            timeout=20,
            check=True,
        )
        jobs = json.loads(result.stdout)["jobs"]
        elapsed = time.monotonic() - then
        assert len(jobs) == 1, (seed, point)
        assert jobs[0]["status"] == ("Completed" if published else "Paused"), (
            seed,
            point,
            jobs[0]["status"],
        )
        if not published:
            subprocess.run(
                base + ["resume", jobs[0]["id"]],
                cwd=tmp,
                capture_output=True,
                timeout=20,
                check=True,
            )
        assert list(folder.iterdir()) == [destination], (seed, point)
        assert sha256(destination.read_bytes()).hexdigest() == expected, (seed, point)
        return elapsed


def worker(binary, first, count, step):
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Source) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            samples = []
            for seed in range(first, count, step):
                samples.append(exercise(binary, server, seed))
                if len(samples) % 100 == 0:
                    print(f"Worker {first} verified {len(samples)} files", flush=True)
            return samples
        finally:
            server.shutdown()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/drift"))
    parser.add_argument("--trials", type=int, default=2000)
    parser.add_argument("--workers", type=int, choices=range(1, 5), default=2)
    args = parser.parse_args()
    if not __debug__ or args.trials < 1:
        parser.error("Enable Python assertions and specify at least one trial")
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(
        args.workers
    ) as executor:
        # Keep the instrumented executable stable if a normal build follows.
        binary = shutil.copy2(args.binary, tmp)
        futures = [
            executor.submit(worker, binary, i, args.trials, args.workers)
            for i in range(args.workers)
        ]
        times = sorted(value for future in futures for value in future.result())
        assert len(times) == args.trials
        print(
            f"{len(times)} interrupted processes recovered with matching SHA-256. CLI list p95 {times[int(.95*len(times))]:.3f}s, maximum {max(times):.3f}s"
        )


if __name__ == "__main__":
    main()
