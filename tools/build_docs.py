"""Render the offline manual from reviewed Markdown pages. No network access required."""

import argparse
import json
from html import escape, unescape
from html.parser import HTMLParser
from pathlib import Path
import re
import shutil
import subprocess
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
REPO = "https://github.com/hassanraza-ai/drift-download-manager"
GROUPS = {
    "Use Drift": {
        "start": "First download",
        "quickstart": "Quick start by language",
        "languages": "Language preview",
        "browser": "Browser capture",
        "automation": "Queues and schedules",
        "logins": "HTTPS logins",
        "remote-files": "Remote files",
        "streams": "Video streams",
        "grabber": "Offline sites",
    },
    "Get help": {
        "troubleshooting": "Troubleshooting",
        "privacy": "Privacy and diagnostics",
        "updates": "Portable updates",
    },
    "Development": {
        "local-api": "Local API",
        "linux-packages": "Linux packages",
        "implementation-status": "Verification records",
        "release-gates": "Release gates",
        "runbook": "Support runbook",
    },
}
PAGES = {k: v for group in GROUPS.values() for k, v in group.items()}


def name(slug):
    return "index.html" if slug == "start" else slug + ".html"


def rewrite(match):
    target = unescape(match[1])
    url = urlsplit(target)
    if url.scheme or not url.path:
        return match[0]
    path = (DOCS / url.path).resolve()
    if not path.is_relative_to(ROOT) or not path.is_file():
        raise ValueError(f"Missing documentation target {target}")
    if path == DOCS / "local-api.schema.json":
        dst = path.name
    elif path.parent == DOCS and path.stem in PAGES:
        dst = name(path.stem)
    else:
        dst = REPO + "/blob/parity/engine/" + path.relative_to(ROOT).as_posix()
    if url.fragment:
        dst += "#" + url.fragment
    return 'href="' + escape(dst) + '"'


def convert(slug):
    html = subprocess.check_output(
        [
            "pandoc",
            "--from=gfm-raw_html",
            "--to=html5",
            "--wrap=none",
            "--no-highlight",
            DOCS / (slug + ".md"),
        ],
        text=True,
    )
    html = re.sub(r'href="([^"]+)"', rewrite, html)
    # Pandoc emits alignment as inline CSS. Keep the manual's strict CSP.
    html = re.sub(
        r' style="text-align: (left|center|right);"',
        r' class="align-\1"',
        html,
    )
    return (
        html.replace("<table>", '<div class="table" tabindex="0"><table>')
        .replace("</table>", "</table></div>")
        .replace("<pre>", '<pre tabindex="0">')
    )


def topic_reference(topics, labels, code):
    """Keep translated help synchronized with the desktop's actual wording."""
    names = {**labels, "Windows": "Windows", "Linux": "Linux", "macOS": "macOS"}
    parts = []
    for topic, entries in topics:
        if not entries:
            raise ValueError(f"Empty help topic: {topic}")
        rows = []
        for term, keys in entries:
            if not keys:
                raise ValueError(f"Missing explanation for {term}")
            paragraphs = "".join(f"<p>{escape(labels[key])}</p>" for key in keys)
            if term == "expand-batch":
                paragraphs += '<code dir="ltr">[001-100]  [a-z]  {1..12}  *</code>'
            rows.append(f"<dt>{escape(names[term])}</dt><dd>{paragraphs}</dd>")
        parts.append(
            f'<details class="topic" id="{code}-{topic}">'
            f"<summary>{escape(labels[topic])}</summary>"
            f'<dl>{"".join(rows)}</dl></details>'
        )
    return "".join(parts)


def quickstart():
    """Pair native-language guidance with the actual localized desktop buttons."""
    guides = json.loads((DOCS / "site/quickstart.json").read_text(encoding="utf-8"))
    topics = json.loads((ROOT / "crates/drift-ui/topics.json").read_text(encoding="utf-8"))
    locales = ROOT / "crates/drift-ui/locales"
    if set(guides) != {p.stem for p in locales.glob("*.ftl")}:
        raise ValueError("Quick start guides and desktop catalogs must match")
    index = []
    sections = []
    for code, guide in guides.items():
        if not re.fullmatch("[a-z]{2}(-[A-Z]{2})?", code):
            raise ValueError("Invalid language code")
        labels = dict(
            re.findall(
                r"^([a-z][a-z0-9-]*) = (.+)$",
                (locales / (code + ".ftl")).read_text(encoding="utf-8"),
                re.M,
            )
        )
        direction = "rtl" if code in {"ar", "fa", "he", "ur"} else "ltr"
        attrs = f'lang="{code}" dir="{direction}"'
        index.append(f'<a {attrs} href="#guide-{code}">{escape(guide["label"])}</a>')
        steps = ""
        for text, keys in zip(
            guide["steps"],
            [
                ["add-download", "paste-from-clipboard"],
                ["save-to", "start-downloads"],
                ["pause", "resume-retry", "cancel"],
            ],
            strict=True,
        ):
            if not text.strip():
                raise ValueError("Empty instruction for " + code)
            buttons = " · ".join(f"<bdi>{escape(labels[k])}</bdi>" for k in keys)
            steps += f"<li><strong>{buttons}</strong><br>{escape(text)}</li>"
        reference = topic_reference(topics, labels, code)
        sections.append(
            f'<section class="guide" {attrs} aria-labelledby="guide-{code}">'
            f'<h2 id="guide-{code}">{escape(guide["title"])}</h2><ol>{steps}</ol>'
            f'{reference}<a href="#guides" lang="en" dir="ltr">↑ Languages</a></section>'
        )
    return (
        '<h1 id="guides">Quick start by language</h1>'
        "<p>Choose your language for a first download and a reference to the desktop controls. Expand a topic below the three steps. Translations are drafts.</p>"
        '<div class="languages">' + "".join(index) + "</div>" + "".join(sections)
    )


def render(slug, title):
    body = quickstart() if slug == "quickstart" else convert(slug)
    nav = ""
    for group, items in GROUPS.items():
        nav += f'<div class="group"><strong>{escape(group)}</strong>'
        for key, label in items.items():
            current = ' aria-current="page"' if key == slug else ""
            nav += f'<a href="{name(key)}"{current}>{escape(label)}</a>'
        nav += "</div>"
    toc = ""
    for anchor, heading in re.findall(r'<h2 id="([^"]+)">(.*?)</h2>', body):
        toc += f'<a href="#{anchor}">{heading}</a>'
    if slug == "quickstart":
        toc = '<a href="#guides">↑ Languages</a>'
    elif toc:
        toc = "<strong>On this page</strong>" + toc
    keys = list(PAGES)
    i = keys.index(slug)
    steps = ""
    for index, caption in [(i - 1, "Previous"), (i + 1, "Next")]:
        if 0 <= index < len(keys):
            key = keys[index]
            steps += (
                f'<a href="{name(key)}"><span>{caption}</span>{escape(PAGES[key])}</a>'
            )
    section = next(group for group, items in GROUPS.items() if slug in items)
    return f"""<!doctype html>
<html lang="en"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self'; style-src 'self'; base-uri 'none'; form-action 'none'">
<title>{escape(title)} · Drift manual</title>
<link rel="icon" href="drift.svg"><link rel="stylesheet" href="manual.css">
</head><body>
<a class="skip" href="#content">Skip to content</a>
<header><div><a class="brand" href="index.html"><img src="drift.svg" width="32" height="32" alt="">Drift</a>
<span>Manual</span><a class="repo" href="{REPO}">GitHub ↗</a></div></header>
<div class="layout">
<nav aria-label="Manual"><details><summary>Browse guides</summary>{nav}</details><div class="wide">{nav}</div></nav>
<main id="content">
<div class="section">{escape(section)} <span>Development build</span></div>
<article>{body}</article>
<footer>{steps}</footer>
</main>
<aside>{toc}</aside>
</div></body></html>"""


class Links(HTMLParser):
    def __init__(self, content):
        super().__init__()
        self.ids = set()
        self.links = []
        self.titles = 0
        self.feed(content)
        self.close()

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if (
            "style" in attrs
            or tag == "script"
            or any(k.startswith("on") for k in attrs)
        ):
            raise ValueError("Unexpected inline style or script on " + tag)
        if tag == "h1":
            self.titles += 1
        if "id" in attrs:
            if attrs["id"] in self.ids:
                raise ValueError("Duplicate ID " + attrs["id"])
            self.ids.add(attrs["id"])
        for attr in ["href", "src"]:
            if attr in attrs:
                self.links.append(attrs[attr])


def build(out):
    out.mkdir(exist_ok=True, parents=True)
    shutil.copyfile(
        ROOT / "packaging/io.github.hassanraza_ai.Drift.svg", out / "drift.svg"
    )
    shutil.copyfile(DOCS / "site/manual.css", out / "manual.css")
    shutil.copyfile(DOCS / "local-api.schema.json", out / "local-api.schema.json")
    pages = {}
    for slug, title in PAGES.items():
        content = render(slug, title)
        pages[name(slug)] = Links(content)
        (out / name(slug)).write_text(content, encoding="utf-8")
    count = 0
    for page, links in pages.items():
        if links.titles != 1:
            raise ValueError("Expected one primary heading in " + page)
        for href in links.links:
            url = urlsplit(href)
            if url.scheme == "https" and url.hostname:
                continue
            dest = url.path or page
            if (
                url.scheme
                or url.netloc
                or (
                    dest not in pages
                    and dest not in {"manual.css", "drift.svg", "local-api.schema.json"}
                )
                or (url.fragment and url.fragment not in pages[dest].ids)
            ):
                raise ValueError(f"Broken link from {page} to {href}")
            count += 1
    print(f"Built {len(pages)} pages and verified {count} internal links")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "dist/manual")
    build(parser.parse_args().out)
