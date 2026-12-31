"""Measure elapsed time from launch until Drift paints content on a private Xvfb."""

import argparse
import csv
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

from PIL import ImageGrab


def painted():
    # xvfb-run starts an empty display without decorations. A mapped window
    # or clear color alone cannot qualify as a rendered application frame.
    pixels = ImageGrab.grab(xdisplay=os.environ["DISPLAY"], bbox=(0, 0, 800, 450))
    return pixels.getcolors(maxcolors=32) is None


def trial(binary, env):
    if painted():
        raise RuntimeError("expected an empty virtual display")
    start = time.monotonic_ns()
    with subprocess.Popen([binary], env=env, stdout=sys.stderr) as child:
        try:
            while not painted():
                if child.poll() is not None:
                    raise RuntimeError("desktop exited before painting")
                if time.monotonic_ns() - start > 10_000_000_000:
                    raise TimeoutError("no rendered frame within ten seconds")
                time.sleep(0.002)
            return round((time.monotonic_ns() - start) / 1e6, 2)
        finally:
            child.terminate()
            try:
                child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                child.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/drift"))
    parser.add_argument("--count", type=int, default=20)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.count < 1 or binary.with_name("drift.portable").exists():
        parser.error("use a positive count and a non-portable build")
    if os.environ.get("DRIFT_STARTUP_XVFB") != "1":
        env = dict(os.environ, DRIFT_STARTUP_XVFB="1")
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("DBUS_SESSION_BUS_ADDRESS", None)
        os.execvpe(
            "xvfb-run",
            [
                "xvfb-run",
                "-a",
                "-s",
                "-screen 0 1152x768x24 -noreset",
                sys.executable,
                *sys.argv,
            ],
            env,
        )
    with tempfile.TemporaryDirectory() as folder:
        env = dict(
            os.environ,
            HOME=folder,
            XDG_DATA_HOME=folder,
            XDG_CONFIG_HOME=folder,
            XDG_CACHE_HOME=folder,
            XDG_RUNTIME_DIR=folder,
            GSETTINGS_BACKEND="memory",
            WINIT_UNIX_BACKEND="x11",
        )
        writer = csv.writer(sys.stdout, lineterminator="\n")
        writer.writerow(["trial", "elapsed_ms"])
        writer.writerow(["warmup", trial(binary, env)])
        times = []
        for i in range(args.count):
            elapsed = trial(binary, env)
            times.append(elapsed)
            writer.writerow([i + 1, elapsed])
        print(
            f"Warm launches: median {statistics.median(times):.2f} ms, p95 {sorted(times)[math.ceil(0.95 * len(times))-1]:.2f} ms",
            file=sys.stderr,
        )


if __name__ == "__main__":
    main()
