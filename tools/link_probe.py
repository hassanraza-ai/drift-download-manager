"""Evaluate release goodput on a link already shaped by an isolated netem namespace."""

import argparse
import json
import subprocess
import sys
from pathlib import Path


def trial(connections, mib, curl=False):
    command = [
        sys.executable,
        Path(__file__).with_name("crash_probe.py"),
        "--binary",
        "target/release/drift",
        "--stable",
        "--keep-alive",
        "--mib",
        str(mib),
        "--kills",
        "0",
        "--host-connections",
        str(connections),
        "--connections",
        str(connections),
    ]
    if curl:
        command.append("--curl")
    output = subprocess.check_output(command, text=True, timeout=300)
    result = json.loads(output.splitlines()[-1])
    print(json.dumps(result), flush=True)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("link", choices=["wan", "lan"])
    args = parser.parse_args()
    wan = args.link == "wan"
    reference = trial(1, 96 if wan else 512, curl=True)
    results = []
    for count in ([1, 2, 4, 6, 7, 8, 16] if wan else [8, 32]):
        results.append(trial(count, 96 if wan else 512))
    if any(r["sha256"] != reference["sha256"] for r in results):
        raise SystemExit("File hashes differ")
    if wan:
        qualifying = [
            r for r in results if r["connections"] < 8 and r["goodput_mbps"] >= 85
        ]
        if not qualifying:
            raise SystemExit("No run with fewer than eight connections reached 85 Mbps")
    elif results[0]["goodput_mbps"] < 900:
        raise SystemExit("Eight connections did not reach 900 Mbps")
