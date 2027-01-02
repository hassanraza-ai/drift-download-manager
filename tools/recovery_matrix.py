"""Run the release recovery gate in an isolated workspace on each native OS."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(binary, mib, kills):
    free = shutil.disk_usage(tempfile.gettempdir()).free // (1 << 20)
    if free < mib + 1024:
        print(
            f"::warning::Skipped {mib} MiB. Only {free} MiB free in temp.", flush=True
        )
        return {"mib": mib, "status": "insufficient space"}

    command = [
        sys.executable,
        str(Path(__file__).with_name("crash_probe.py")),
        "--binary",
        str(binary),
        "--mib",
        str(mib),
        "--kills",
        str(kills),
        "--seed",
        "227",
        "--connections",
        "8",
    ]
    if kills:
        # Pace the source so a fast disk cannot finish before all 200 stops.
        command += ["--mbps", "80", "--trace-startup"]
    print(f"Running {mib} MiB with {kills} interruptions", flush=True)
    result = subprocess.run(command, stdout=subprocess.PIPE, text=True, timeout=1800)
    lines = result.stdout.splitlines()
    if not lines or not lines[-1].startswith("{"):
        print(result.stdout)
        return {"mib": mib, "status": "missing result"}
    for line in lines[:-1]:
        print(line)
    record = json.loads(lines[-1])
    times = sorted(record["recovery_seconds"])
    passed = (
        result.returncode == 0
        and record["mib"] == mib
        and record["kills"] == len(times) == kills
        and max(times, default=0) <= 2
    )
    record["status"] = "passed" if passed else "failed"
    record["digest_verified"] = True  # crash_probe checks this before emitting JSON
    print(
        f"{mib} MiB {record['status']} SHA-256 {record['sha256']} verified", flush=True
    )
    if times:
        slow = record["recovery_seconds"].index(times[-1])
        print(
            f"Slowest restart {slow + 1}: process creation returned at "
            f"{record['spawn_seconds'][slow]:.3f}s, first request at "
            f"{record['probe_seconds'][slow]:.3f}s, first data range at "
            f"{record['range_seconds'][slow]:.3f}s",
            flush=True,
        )
        for i, markers in enumerate(record.get("startup_seconds", [])):
            if i == slow or record["recovery_seconds"][i] > 2:
                details = " ".join(f"{k}={v:.3f}" for k, v in markers.items())
                print(
                    f"Restart {i+1} seconds from launch: {details or 'no markers'}",
                    flush=True,
                )
        print(
            f"{len(times)} restarts, p95 {times[(95 * len(times) - 1) // 100]:.3f}s, "
            f"worst {times[-1]:.3f}s",
            flush=True,
        )
    return record


def main():
    binary = Path("target/release", "drift.exe" if os.name == "nt" else "drift")
    failed = False
    rows = ["| MiB | Result | Restarts | Worst (seconds) |", "|---:|---|---:|---:|"]
    for mib, kills in [(1, 0), (4096, 200), (20480, 0)]:
        record = run(binary, mib, kills)
        Path(f"recovery-{mib}.json").write_text(json.dumps(record, indent=2) + "\n")
        times = record.get("recovery_seconds", [])
        worst = f"{max(times):.3f}" if times else "—"
        rows.append(f"| {mib} | {record['status']} | {len(times)} | {worst} |")
        if record["status"] != "passed":
            failed = True
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as output:
            output.write("\n".join(rows) + "\n")
    if failed:
        raise SystemExit(
            "Release recovery gate failed or missing required measurements"
        )


if __name__ == "__main__":
    main()
