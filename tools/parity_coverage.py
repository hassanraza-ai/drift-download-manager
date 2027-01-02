#!/usr/bin/env python3
"""Check that every planned feature and release gate has an evidence record."""

from collections import Counter
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]


def document(name):
    return (ROOT / "docs" / name).read_text(encoding="utf-8")


def require_equal(label, expected, actual):
    if expected != actual or not expected or len(set(expected)) != len(expected):
        raise SystemExit(
            f"{label} must occur exactly once in plan order.\n"
            f"Expected {expected}\nFound {actual}"
        )


def main():
    plan = document("idm-parity-plan.md")
    features = re.findall(
        r"^\| ([A-Z]+[0-9]+) \|",
        plan.split("\n## 3.", 1)[1].split("\n## 4.", 1)[0],
        re.M,
    )
    rows = re.findall(
        r"^\| ([A-Z]+[0-9]+) \| (Exercised|Partial|Open|Deferred) \| "
        r"[^|\n]+ \| `([^`\n]+)` \|$",
        document("parity-checklist.md"),
        re.M,
    )
    require_equal("Features", features, [feature for feature, _, _ in rows])
    for feature, _, path in rows:
        evidence = (ROOT / path).resolve()
        if not evidence.is_relative_to(ROOT) or not evidence.is_file():
            raise SystemExit(f"{feature} has no evidence file at {path}")

    section = plan.split("\n## 20.", 1)[1].split("\n## 21.", 1)[0]
    gates = re.findall(r"^(\d+)\. ", section, re.M)
    recorded = re.findall(
        r"^\| (\d+)\. [^|\n]+ \| [^|\n]+ \| [^|\n]+ \|$",
        document("release-gates.md"),
        re.M,
    )
    require_equal("Release gates", gates, recorded)
    work = re.findall(
        r"^\| ([A-Z]+[0-9]+) \| .+ \| (Done|Partial|Open|Claimed|External|Deferred) \|$",
        plan.split("\n## 3.", 1)[1].split("\n## 4.", 1)[0],
        re.M,
    )
    require_equal("Work statuses", features, [key for key, _ in work])
    evidence = {key: state for key, state, _ in rows}
    for key, state in work:
        if state == "Done" and evidence[key] != "Exercised":
            raise SystemExit(
                f"{key} needs a passing feature check before marking it done"
            )
    assignments = plan.split("## Active assignments", 1)[1].split(
        "### Coordinating changes", 1
    )[0]
    owners = {}
    for line in assignments.splitlines():
        if not line.startswith("| ") or line.startswith("| Scope |"):
            continue
        cells = [cell.strip() for cell in line.strip("|").split("|")]
        if len(cells) != 4 or not all(cells):
            raise SystemExit(f"Incomplete assignment: {line}")
        key, owner, _, _ = cells
        if key in owners:
            raise SystemExit(f"{key} already assigned to {owners[key]}")
        if re.fullmatch(r"Section [0-9]+\.[0-9]+", key):
            if f"\n### {key[8:]} " not in plan:
                raise SystemExit(f"Unknown plan section: {key}")
        elif key.startswith("Gate "):
            if key[5:] not in gates:
                raise SystemExit(f"Unknown release gate: {key}")
        elif dict(work).get(key) != "Claimed":
            raise SystemExit(f"{key} must be marked Claimed in section 3")
        owners[key] = owner
    for key, state in work:
        if state == "Claimed" and key not in owners:
            raise SystemExit(f"{key} needs an owner in Active assignments")
    counts = Counter(state for _, state in work)
    print(f"{len(features)} features and {len(gates)} release gates inventoried.")
    print(", ".join(f"{n} {key.lower()}" for key, n in counts.items()))


if __name__ == "__main__":
    main()
