"""Exercise the real CLI and SQLite recovery against a generated range source."""

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import random
import re
import subprocess
import tempfile
import threading
import time

MIB = 1 << 20


# Distinguish every block, even when two offsets are separated by many GiB.
def block(index):
    return hashlib.shake_256(index.to_bytes(8, "little")).digest(MIB)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/drift"))
    parser.add_argument("--mib", type=int, default=4096)
    parser.add_argument("--kills", type=int, default=3)
    parser.add_argument("--connections", type=int, default=8)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument(
        "--mbps", type=float, default=0, help="aggregate Mbit/s, 0 for unlimited"
    )
    parser.add_argument(
        "--stable",
        action="store_true",
        help="Disable the injected connection reset for link benchmarks",
    )
    args = parser.parse_args()
    size = args.mib * MIB
    rng = random.Random(args.seed)
    data = threading.Event()
    lock = threading.Lock()
    deadline = 0.0
    transferred = 0
    faults = 0

    # Keep the source CPU work out of rate measurements. Distinct 64 KiB
    # blocks contain a sequence number and a deterministic block body.
    def payload(index):
        if args.stable:
            return b"".join(
                (index * 16 + i).to_bytes(8, "little") * 8192 for i in range(16)
            )
        return block(index)

    class Source(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            nonlocal deadline, transferred, faults
            request_generation = generation
            interval = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
            if not interval:
                return self.send_error(400)
            start, end = map(int, interval.groups())
            assert 0 <= start <= end < size
            self.send_response(206)
            self.send_header("ETag", '"test-1"')
            self.send_header("Content-Length", str(end - start + 1))
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
            self.end_headers()
            with lock:
                reset = not args.stable and faults == 0 and end - start > MIB
                if reset:
                    faults += 1
            while start <= end:
                chunk = payload(start // MIB)[start % MIB :][: end - start + 1]
                if args.mbps:
                    with lock:
                        deadline = max(time.monotonic(), deadline) + len(chunk) * 8 / (
                            args.mbps * 1e6
                        )
                        delay = deadline - time.monotonic()
                    time.sleep(max(delay, 0))
                try:
                    self.wfile.write(chunk)
                except (ConnectionResetError, BrokenPipeError):
                    return
                if len(chunk) > 1:
                    if request_generation == generation:
                        data.set()
                    with lock:
                        transferred += len(chunk)
                start += len(chunk)
                if reset:
                    return

    with tempfile.TemporaryDirectory() as root, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Source
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        env = dict(
            os.environ,
            HOME=root,
            USERPROFILE=root,
            XDG_DATA_HOME=root,
            LOCALAPPDATA=root,
        )

        def command(*args):
            return [str(binary), *args]

        binary = args.binary.resolve()
        if binary.with_name("drift.portable").exists():
            raise SystemExit("Use a non-portable build to isolate test data")
        url = f"http://127.0.0.1:{server.server_port}/file"
        job = subprocess.check_output(
            command(
                "add",
                url,
                "--later",
                "--folder",
                root,
                "--connections",
                str(args.connections),
            ),
            env=env,
            text=True,
        ).strip()
        bitmap = Path(root) / f".drift-{job}.partial" / "ranges.bin"
        recovery = []
        start = time.monotonic()
        for attempt in range(args.kills + 1):
            generation = attempt
            data.clear()
            before = time.monotonic()
            proc = subprocess.Popen(
                command("resume", job), env=env, stdout=subprocess.DEVNULL
            )
            try:
                if attempt:
                    if not data.wait(timeout=10):
                        raise RuntimeError("No transfer after resume")
                    recovery.append(time.monotonic() - before)
                if attempt == args.kills:
                    if proc.wait(timeout=3600):
                        raise RuntimeError("Final transfer failed")
                    break
                prior = bitmap.stat().st_mtime_ns if bitmap.exists() else 0
                while not bitmap.exists() or bitmap.stat().st_mtime_ns == prior:
                    if proc.poll() is not None or time.monotonic() - before > 60:
                        raise RuntimeError(
                            "No new checkpoint before finish or timeout. Increase --mib."
                        )
                    time.sleep(0.02)
                time.sleep(rng.uniform(0.01, 0.35))
                if proc.poll() is not None:
                    raise RuntimeError("Finished before planned kill. Increase --mib.")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
        elapsed = time.monotonic() - start
        server.shutdown()
        expected = hashlib.sha256()
        for i in range(args.mib):
            expected.update(payload(i))
        with (Path(root) / "file").open("rb") as f:
            actual = hashlib.file_digest(f, "sha256")
        if actual.digest() != expected.digest():
            raise RuntimeError("SHA-256 mismatch")
        print(
            json.dumps(
                dict(
                    mib=args.mib,
                    kills=args.kills,
                    connections=args.connections,
                    recovery_seconds=recovery,
                    elapsed=elapsed,
                    transferred=transferred,
                    goodput_mbps=size * 8 / 1e6 / elapsed,
                    sha256=actual.hexdigest(),
                )
            )
        )
        if any(t > 2 for t in recovery):
            raise SystemExit("Recovery exceeded two seconds")


if __name__ == "__main__":
    main()
