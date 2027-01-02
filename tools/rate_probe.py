"""Test the CLI's HTTP pacing limits on a stable loopback server."""

import argparse
import json
import subprocess
import sys
from pathlib import Path

probe = Path(__file__).with_name("crash_probe.py")


def run(*args):
    output = subprocess.check_output(
        [sys.executable, probe, "--stable", "--kills", "0", *args], text=True
    )
    result = json.loads(output.splitlines()[-1])
    print(result, flush=True)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, help="Use a specific Drift build")
    options = parser.parse_args()
    binary = ["--binary", str(options.binary)] if options.binary else []
    failures = []
    for flag, rate, mib in [
        ("--limit-kib", 100, 1),
        ("--host-kib", 1024, 10),
        ("--global-kib", 10240, 100),
        ("--profile-kib", 2048, 20),
    ]:
        result = run(*binary, "--mib", str(mib), flag, str(rate))
        if not 0.90 <= result["goodput_kib"] / rate <= 1.10:
            failures.append((flag, rate))
    run(
        *binary,
        "--mib",
        "96",
        "--host-connections",
        "32",
        "--connections",
        "32",
        "--expect-parallel",
        "32",
    )
    if failures:
        raise SystemExit(f"Rate outside tolerance: {failures}")
