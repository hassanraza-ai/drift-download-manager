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


def phases(stderr, launch_us):
    """Convert fixed process markers to seconds from launch. Never store stderr."""
    marks = {}
    for line in stderr.splitlines():
        match = re.fullmatch(rb"drift-start ([a-z]+) ([0-9]+)", line)
        if match:
            name = match[1].decode("ascii")
            marks.setdefault(name, int(match[2]))
    if "entry" not in marks:
        return {}
    start = marks.pop("entry") - launch_us
    return {"entry": start / 1e6, **{k: (start + v) / 1e6 for k, v in marks.items()}}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--binary",
        type=Path,
        default=Path("target/debug", "drift.exe" if os.name == "nt" else "drift"),
    )
    parser.add_argument("--mib", type=int, default=4096)
    parser.add_argument("--kills", type=int, default=3)
    parser.add_argument("--connections", type=int, default=8)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--limit-kib", type=int, default=0)
    parser.add_argument("--global-kib", type=int, default=0)
    parser.add_argument("--profile-kib", type=int, default=0)
    parser.add_argument("--host-kib", type=int, default=0)
    parser.add_argument("--host-connections", type=int, default=8)
    parser.add_argument("--expect-parallel", type=int, default=1)
    parser.add_argument(
        "--mbps", type=float, default=0, help="aggregate Mbit/s, 0 for unlimited"
    )
    parser.add_argument(
        "--stable",
        action="store_true",
        help="Disable the injected connection reset for link benchmarks",
    )
    parser.add_argument(
        "--curl",
        action="store_true",
        help="Run a single curl baseline instead of Drift",
    )
    parser.add_argument(
        "--keep-alive", action="store_true", help="Allow HTTP/1.1 connection reuse"
    )
    parser.add_argument(
        "--trace-startup",
        action="store_true",
        help="Record process entry, queue recovery and worker milestones for each restart or a single uninterrupted trial",
    )
    parser.add_argument(
        "--aria2", action="store_true", help="Run the aria2c 16-connection reference"
    )
    args = parser.parse_args()
    if args.aria2 and (
        not args.stable or args.kills or args.connections != 16 or args.curl
    ):
        parser.error("aria2 requires --stable --kills 0 --connections 16 without curl")
    if args.trace_startup and (args.curl or args.aria2):
        parser.error("Startup tracing requires Drift")
    if args.curl and (not args.stable or args.kills or args.connections != 1):
        parser.error("curl needs --stable --kills 0 --connections 1")
    size = args.mib * MIB
    rng = random.Random(args.seed)
    data = threading.Event()
    lock = threading.Lock()
    deadline = 0.0
    transferred = 0
    faults = 0

    parallel = threading.Event()
    active = peak = 0
    first_request = {}
    first_range = {}

    class Server(http.server.ThreadingHTTPServer):
        request_queue_size = 128

    # Keep the source CPU work out of rate measurements. Distinct 64 KiB
    # blocks contain a sequence number and a deterministic block body.
    def payload(index):
        if args.stable:
            return b"".join(
                (index * 16 + i).to_bytes(8, "little") * 8192 for i in range(16)
            )
        return block(index)

    class Source(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1" if args.keep_alive else "HTTP/1.0"

        def log_message(self, *_):
            pass

        def do_GET(self):
            nonlocal active, peak
            probe = self.headers.get("Range") == "bytes=0-0"
            with lock:
                current = generation
                first_request.setdefault(current, time.monotonic())
                if not probe:
                    first_range.setdefault(current, time.monotonic())
            if probe:
                return self.send_range(current)
            with lock:
                active += 1
                peak = max(peak, active)
                if peak >= args.expect_parallel:
                    parallel.set()
            try:
                if not parallel.wait(12):
                    parallel.set()
                return self.send_range(current)
            finally:
                with lock:
                    active -= 1

        def send_range(self, request_generation):
            nonlocal deadline, transferred, faults
            # aria2 starts with a full GET and may use open-ended ranges.
            # Keep the strict, bounded range contract for the recovery cases.
            header = self.headers.get("Range")
            if args.aria2 and header is None:
                start, end = 0, size - 1
                self.send_response(200)
            else:
                interval = re.fullmatch(r"bytes=(\d+)-(\d*)", header or "")
                if not interval or not (args.aria2 or interval[2]):
                    return self.send_error(400)
                start, end = int(interval[1]), int(interval[2] or size - 1)
                assert 0 <= start <= end < size
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
            if args.stable:
                self.send_header("Accept-Ranges", "bytes")
            self.send_header("ETag", '"test-1"')
            self.send_header("Content-Length", str(end - start + 1))
            self.end_headers()
            with lock:
                reset = not args.stable and faults == 0 and end - start > MIB
                if reset:
                    faults += 1
            while start <= end and request_generation == generation:
                chunk = payload(start // MIB)[start % MIB :][: end - start + 1]
                if args.mbps:
                    with lock:
                        if generation != request_generation:
                            return
                        deadline = max(time.monotonic(), deadline) + len(chunk) * 8 / (
                            args.mbps * 1e6
                        )
                        delay = deadline - time.monotonic()
                    time.sleep(max(delay, 0))
                try:
                    self.wfile.write(chunk)
                except (ConnectionResetError, ConnectionAbortedError, BrokenPipeError):
                    return
                if len(chunk) > 1:
                    with lock:
                        if request_generation == generation:
                            data.set()
                        transferred += len(chunk)
                start += len(chunk)
                if reset:
                    return

    with tempfile.TemporaryDirectory() as root, Server(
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
        if not binary.is_file():
            raise SystemExit(f"Build the test binary first: {binary}")
        if binary.with_name("drift.portable").exists():
            raise SystemExit("Use a non-portable build to isolate test data")
        url = f"http://127.0.0.1:{server.server_port}/file"
        config = Path(root) / "limits.json"
        config.write_text(
            json.dumps(
                {
                    "rate_profiles": (
                        [
                            dict(
                                name="test",
                                days=["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
                                to=end,
                                global_kib=args.profile_kib,
                                **{"from": start},
                            )
                            for start, end in [("00:00", "12:00"), ("12:00", "00:00")]
                        ]
                        if args.profile_kib
                        else []
                    ),
                    "limits": {
                        "global_connections": max(16, args.host_connections),
                        "host_connections": args.host_connections,
                        "host_kib": args.host_kib,
                        "global_kib": args.global_kib,
                    },
                }
            )
        )
        subprocess.run(
            command("automation", "apply", str(config)),
            env=env,
            check=True,
            stdout=subprocess.DEVNULL,
        )
        job = subprocess.check_output(
            command(
                "add",
                url,
                "--later",
                "--folder",
                root,
                "--connections",
                str(args.connections),
                "--limit-kib",
                str(args.limit_kib),
            ),
            env=env,
            text=True,
        ).strip()
        bitmap = Path(root) / f".drift-{job}.partial" / "ranges.bin"
        startup = []
        spawn = []
        recovery = []
        probes = []
        ranges = []
        usage = os.times()
        start = time.monotonic()
        for attempt in range(args.kills + 1):
            with lock:
                generation = attempt
                deadline = 0.0
                data.clear()
            trace = args.trace_startup and (attempt > 0 or args.kills == 0)
            stderr = None
            if trace:
                env["DRIFT_STARTUP_TIMING"] = "1"
            launch_us = time.time_ns() // 1000
            before = time.monotonic()
            run = (
                [
                    "curl",
                    "-q",
                    "--silent",
                    "--show-error",
                    "--fail",
                    "--noproxy",
                    "*",
                    "--range",
                    f"0-{size-1}",
                    "--output",
                    str(Path(root) / "file"),
                    url,
                ]
                if args.curl
                else command("resume", job)
            )
            if args.aria2:
                run = [
                    "aria2c",
                    "--no-conf=true",
                    "--no-proxy=127.0.0.1",
                    "--split=16",
                    "--max-connection-per-server=16",
                    "--min-split-size=1M",
                    "--file-allocation=none",
                    "--dir",
                    root,
                    "--out",
                    "file",
                    url,
                ]
            proc = subprocess.Popen(
                run,
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE if trace else None,
            )
            try:
                if attempt:
                    spawn.append(time.monotonic() - before)
                    if not data.wait(timeout=10):
                        raise RuntimeError("No transfer after resume")
                    recovery.append(time.monotonic() - before)
                    probes.append(first_request[attempt] - before)
                    ranges.append(first_range[attempt] - before)
                    if recovery[-1] > 2:
                        print(
                            f"Slow restart {attempt}: spawn={spawn[-1]:.3f}s probe={probes[-1]:.3f}s range={ranges[-1]:.3f}s data={recovery[-1]:.3f}s",
                            flush=True,
                        )
                if attempt == args.kills:
                    if trace:
                        _, stderr = proc.communicate(timeout=3600)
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
                if trace:
                    if stderr is None:
                        _, stderr = proc.communicate(timeout=10)
                    startup.append(phases(stderr, launch_us))
        elapsed = time.monotonic() - start
        final = os.times()
        cpu = (
            final.children_user
            + final.children_system
            - usage.children_user
            - usage.children_system
        )
        server.shutdown()
        expected = hashlib.sha256()
        for i in range(args.mib):
            expected.update(payload(i))
        actual = hashlib.sha256()
        with (Path(root) / "file").open("rb") as f:
            while chunk := f.read(MIB):
                actual.update(chunk)
        if actual.digest() != expected.digest():
            raise RuntimeError("SHA-256 mismatch")
        print(
            json.dumps(
                dict(
                    client="aria2c" if args.aria2 else "curl" if args.curl else "drift",
                    keep_alive=args.keep_alive,
                    mib=args.mib,
                    kills=args.kills,
                    connections=args.connections,
                    peak_parallel=peak,
                    goodput_kib=size / 1024 / elapsed,
                    startup_seconds=startup,
                    spawn_seconds=spawn,
                    probe_seconds=probes,
                    range_seconds=ranges,
                    recovery_seconds=recovery,
                    elapsed=elapsed,
                    cli_cpu_percent=None if os.name == "nt" else 100 * cpu / elapsed,
                    transferred=transferred,
                    goodput_mbps=size * 8 / 1e6 / elapsed,
                    sha256=actual.hexdigest(),
                )
            )
        )
        if peak < args.expect_parallel:
            raise SystemExit("Insufficient simultaneous requests")
        if any(t > 2 for t in recovery):
            raise SystemExit("Recovery exceeded two seconds")


if __name__ == "__main__":
    main()
