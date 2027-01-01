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
    counts = Counter(state for _, state, _ in rows)
    print(f"{len(features)} features and {len(gates)} release gates inventoried.")
    print(", ".join(f"{n} {key.lower()}" for key, n in counts.items()))


if __name__ == "__main__":
    main()
