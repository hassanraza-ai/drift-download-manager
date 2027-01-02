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
# Keep fixed identifiers and syntax examples visible in the report. They
# must survive translation unchanged, including punctuation in the PAC rule.
FIXED = {
    "Drift",
    "WARC",
    "ZIP",
    "example.org",
    "example.org, example.net",
    "ftps://files.example/reports/",
    "https://static.example.org",
    "pdf, zip, tar.gz",
    r"function FindProxyForURL(url, host) { return \"DIRECT\"; }",
}
# Examples are copied into settings and terminals. Keep their exact syntax.
SYNTAX = re.compile(
    r"drift login set|proxy_basic|SHA256:|sha256:|Europe/Berlin|Asia/Karachi"
    r"|FindProxyForURL|yt-dlp|ffprobe|FFmpeg|PATH|Recent\b"
    r"|robots\.txt|SHA-256|HEAD|128 KiB|Bubblewrap|sandbox-exec|AppContainer"
    r"|2030-06-01T08:00:00\+05:00"
)
DIRECT = re.compile(
    r"(?:\.(?:label|heading|button|small_button|strong|accessible_name|hint_text|on_hover_text|collapsing|link)"
    r"|(?:Button|RichText|Label)::new|ComboBox::from_label)\(\s*"
    + LITERAL
    + r"|(?:\.checkbox|\bprimary|\bfield)\(\s*[^,\n]+,\s*"
    + LITERAL
)


def catalog(path):
    labels = {}
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        key, _, value = line.partition(" = ")
        if (
            not re.fullmatch("[a-z][a-z0-9-]*", key)
            or key in labels
            or not value.strip()
            or value != value.strip()
            or re.search(r"[\u202a-\u202e\u2066-\u2069\ufffd]", value)
        ):
            raise SystemExit(f"{path.name}:{number}: invalid or duplicate message")
        labels[key] = value
    return labels


def check_catalogs():
    source = catalog(CATALOGS / "en.ftl")
    if len(set(source.values())) != len(source):
        raise SystemExit("Duplicate English lookup text")
    language_file = CATALOGS.parents[1] / "drift-core/src/languages.rs"
    expected = set(
        re.findall(r'\("([^"]+)",', language_file.read_text(encoding="utf-8"))
    )
    paths = {p.stem: p for p in CATALOGS.glob("*.ftl")}
    if expected != paths.keys():
        raise SystemExit(
            f"Catalog registration mismatch: {sorted(expected ^ paths.keys())}"
        )
    counts = {p.stem: p for p in (CATALOGS.parent / "counts").glob("*.ftl")}
    if expected != counts.keys():
        raise SystemExit(
            f"Count catalog registration mismatch: {sorted(expected ^ counts.keys())}"
        )
    # Fluent in the Rust test suite validates patterns and resolves selectors.
    # Catch orphan entries, duplicates and explicit bidi overrides here too.
    for path in counts.values():
        text = path.read_text(encoding="utf-8")
        keys = re.findall(r"^([^\s#][^\s]*)\s*=", text, re.MULTILINE)
        if sorted(keys) != ["copied-links", "selected-downloads"] or re.search(
            r"[\u202a-\u202e\u2066-\u2069\ufffd]", text
        ):
            raise SystemExit(f"Invalid count catalog: {path.name}")
    for path in paths.values():
        messages = catalog(path)
        if messages.keys() != source.keys():
            diff = sorted(messages.keys() ^ source.keys())
            raise SystemExit(f"{path.name}: missing or unexpected identifiers: {diff}")
        for key, original in source.items():
            if sorted(SYNTAX.findall(original)) != sorted(SYNTAX.findall(messages[key])):
                raise SystemExit(f"{path.name}:{key}: example syntax changed")
    return set(source.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--list", action="store_true", help="Print candidate labels for review"
    )
    args = parser.parse_args()
    english = check_catalogs()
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
            line = source.count("\n", 0, match.start(1 if match[1] else 2)) + 1
            candidates.setdefault(text, []).append(f"{file.relative_to(ROOT)}:{line}")
    untranslated = candidates.keys() & english
    if untranslated:
        raise SystemExit(
            f"Use tr() for existing catalog labels: {sorted(untranslated)}"
        )
    missing = translated - english
    if missing:
        raise SystemExit(f"Literal tr() lookups missing from en.ftl: {sorted(missing)}")
    fixed = candidates.keys() & FIXED
    print(
        f"{len(english)} catalog messages, {len(translated)} unique literal lookups, {len(candidates)} unique direct-label candidates, including {len(fixed)} fixed names and examples"
    )
    if args.list:
        print(json.dumps(candidates, indent=2, sort_keys=True, ensure_ascii=False))
    missing = candidates.keys() - FIXED
    if missing:
        raise SystemExit(f"Translate new desktop labels: {sorted(missing)}")


if __name__ == "__main__":
    main()
