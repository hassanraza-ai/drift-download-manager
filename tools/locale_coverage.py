"""Check literal translation lookups and inventory common fixed desktop labels.

This is a source audit for a subset of widgets, not a count of all visible
strings. Dynamic text, status formatting, native menus, errors from the engine
and WebExtensions still require a separate inventory and human review.
"""

import argparse
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
CATALOGS = ROOT / "crates/drift-ui/locales"
LITERAL = r'"((?:[^"\\]|\\.)*)"'
TRANSLATED = re.compile(r"(?:\btr\(\s*|locale::native\([^,]+,\s*)" + LITERAL)
DIRECT = re.compile(
    r"(?:\.(?:label|heading|button|small_button|strong|accessible_name|hint_text|on_hover_text|collapsing|link)"
    r"|(?:Button|RichText|Label)::new|ComboBox::from_label)\(\s*"
    + LITERAL
    + r"|(?:\.checkbox|\bprimary|\bfield)\(\s*[^,\n]+,\s*"
    + LITERAL
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--list", action="store_true", help="Print candidate labels for review"
    )
    args = parser.parse_args()
    english = {
        line.split(" = ", 1)[1]
        for line in (CATALOGS / "en.ftl").read_text(encoding="utf-8").splitlines()
    }
    translated = set()
    candidates = {}
    for file in sorted([ROOT / "src/ui.rs", *(ROOT / "src/ui").rglob("*.rs")]):
        if file.name == "tests.rs":
            continue
        source = file.read_text(encoding="utf-8")
        for match in TRANSLATED.finditer(source):
            translated.add(match[1])
        for match in DIRECT.finditer(source):
            text = match[1] or match[2]
            if not text or not any(c.isalpha() for c in text):
                continue
            line = source.count("\n", 0, match.start()) + 1
            candidates.setdefault(text, []).append(f"{file.relative_to(ROOT)}:{line}")
    untranslated = candidates.keys() & english
    if untranslated:
        raise SystemExit(
            f"Use tr() for existing catalog labels: {sorted(untranslated)}"
        )
    missing = translated - english
    if missing:
        raise SystemExit(f"Literal tr() lookups missing from en.ftl: {sorted(missing)}")
    print(
        f"{len(english)} catalog messages, {len(translated)} unique literal lookups, {len(candidates)} unique direct-label candidates"
    )
    if args.list:
        print(json.dumps(candidates, indent=2, sort_keys=True, ensure_ascii=False))


if __name__ == "__main__":
    main()
