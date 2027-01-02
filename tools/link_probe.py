"""Evaluate release goodput on a link already shaped by an isolated netem namespace."""

import argparse
import json
import subprocess
import sys
from pathlib import Path


def trial(connections, mib, reference=None):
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
    if connections == 32 and mib == 512:
        command += ["--expect-parallel", "32"]
    if reference:
        command.append(reference)
    else:
        command.append("--trace-startup")
    output = subprocess.check_output(command, text=True, timeout=300)
    result = json.loads(output.splitlines()[-1])
    print(json.dumps(result), flush=True)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("link", choices=["wan", "lan", "wan-bbr", "clean"])
    args = parser.parse_args()
    wan = args.link != "lan"
    profiles = {
        "lan": [8, 32],
        "wan": [1, 2, 4, 6, 7, 8, 16, 24, 32],
        "wan-bbr": [1, 4, 7],
        "clean": [1, 4, 7],
    }
    tcp = Path("/proc/sys/net/ipv4/tcp_congestion_control").read_text().strip()
    print(json.dumps(dict(profile=args.link, congestion_control=tcp)), flush=True)
    if args.link == "wan-bbr" and tcp != "bbr":
        raise SystemExit("BBR not active in test namespace")
    if not wan:
        subprocess.run(
            [
                sys.executable,
                Path(__file__).with_name("soak_probe.py"),
                "--jobs",
                "10",
                "--seconds",
                "10",
            ],
            check=True,
            timeout=180,
        )
    reference = trial(1, 96 if wan else 512, "--curl")
    aria2 = trial(16, 96 if wan else 512, "--aria2")
    results = []
    for count in profiles[args.link]:
        results.append(trial(count, 96 if wan else 512))
    if any(r["sha256"] != reference["sha256"] for r in [aria2, *results]):
        raise SystemExit("File hashes differ")
    for result in results:
        relative = result["goodput_mbps"] / aria2["goodput_mbps"]
        print(
            f"{result['connections']} connections reached {relative:.1%} of aria2c -x16",
            flush=True,
        )
    if max(r["goodput_mbps"] for r in results) < 0.90 * aria2["goodput_mbps"]:
        raise SystemExit("No connection count reached 90% of aria2c -x16")
    if wan:
        qualifying = [
            r for r in results if r["connections"] < 8 and r["goodput_mbps"] >= 85
        ]
        if not qualifying:
            raise SystemExit("No run with fewer than eight connections reached 85 Mbps")
    elif results[0]["goodput_mbps"] < 900:
        raise SystemExit("Eight connections did not reach 900 Mbps")
