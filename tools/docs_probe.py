"""Opt-in public documentation trial. Only the crawler can reach live origins.

The offline browser receives bytes from the ZIP through request interception.
No accounts, scripts, cookies, form submissions or captured pages are retained.
"""

import hashlib
import json
import re
import sqlite3
import subprocess
import time
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from zipfile import ZipFile

from playwright.sync_api import Error, sync_playwright

PAGES = [
    (
        "https://doc.rust-lang.org/book/ch00-00-introduction.html",
        r"/book/ch[\w-]+\.html",
    ),
    (
        "https://docs.python.org/3/tutorial/introduction.html",
        r"/3/tutorial/[\w-]+\.html",
    ),
    ("https://go.dev/doc/tutorial/getting-started", r"/doc/[\w/-]+"),
    ("https://docs.rs/serde/latest/serde/", r"/serde/[^/]+/serde/[\w./-]+"),
    ("https://docs.djangoproject.com/en/stable/topics/", r"/en/[^/]+/topics/[\w/-]+/"),
    ("https://www.sqlite.org/lang.html", r"/lang_\w+\.html"),
    ("https://git-scm.com/docs/git-status", r"/docs/git-[\w-]+"),
    (
        "https://docs.julialang.org/en/v1/manual/getting-started/",
        r"/en/v1/manual/[\w-]+/",
    ),
    (
        "https://numpy.org/doc/stable/user/absolute_beginners.html",
        r"/doc/stable/user/[\w.-]+\.html",
    ),
    (
        "https://docs.pytest.org/en/stable/getting-started.html",
        r"/en/stable/(?:how-to/)?[\w.-]+\.html",
    ),
]
ORIGIN = "https://offline.invalid/"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def checkpoint(command, database):
    """Interrupt after the first commit, while the second entry is in flight."""
    with subprocess.Popen(
        command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ) as proc:
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and proc.poll() is None:
                time.sleep(0.05)
                if not database.is_file():
                    continue
                try:
                    db = sqlite3.connect(
                        database.as_uri() + "?mode=ro", uri=True, timeout=0.1
                    )
                    try:
                        row = db.execute(
                            """SELECT sha,stamp FROM pages WHERE rowid=1 AND state='done'
                               AND EXISTS (SELECT 1 FROM pages WHERE state='fetching')"""
                        ).fetchone()
                    finally:
                        db.close()
                except sqlite3.OperationalError:
                    continue
                if row:
                    return row
            raise ValueError("No live checkpoint observed")
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()


def verify_files(output, counts, saved):
    root = output / "site"
    report = json.loads((output / "report.json").read_text())
    require(counts["pending"] == 0 and counts["failed"] == 0, "Incomplete frontier")
    require(counts["done"] == len(list(root.iterdir())), "File count mismatch")
    files = {}
    db = sqlite3.connect((output / "project.sqlite").as_uri() + "?mode=ro", uri=True)
    try:
        if saved:
            require(
                db.execute("SELECT sha,stamp FROM pages WHERE rowid=1").fetchone()
                == saved,
                "First page changed after interruption",
            )
        with ZipFile(output / "site.zip") as archive:
            for row in report["pages"]:
                if row["state"] != "done":
                    continue
                name = row["file"]
                require(
                    re.fullmatch(r"(?:index|[0-9a-f]{32})\.[a-z0-9]+", name)
                    and name not in files,
                    "Invalid or duplicate path",
                )
                body = db.execute(
                    "SELECT payload FROM pages JOIN contents USING(sha) WHERE url=?",
                    (row["url"],),
                ).fetchone()
                require(
                    body
                    and hashlib.sha256(body[0]).hexdigest() == row["sha256"]
                    and len(body[0]) == row["bytes"],
                    "Original bytes mismatch",
                )
                local = archive.read(name)
                require(local == (root / name).read_bytes(), "ZIP differs from export")
                if name.endswith(".html"):
                    require(
                        b"Content-Security-Policy" in local, "Missing offline policy"
                    )
                elif not name.endswith(".css"):
                    require(local == body[0], "Binary changed during export")
                files[name] = local
            require(sorted(files) == sorted(archive.namelist()), "Extra archive member")
    finally:
        db.close()
    require(
        len(files) == counts["done"] and "index.html" in files, "Missing offline page"
    )
    return files


def navigate(browser, files):
    """Load a real saved link in an isolated context with origin traffic blocked."""
    with browser.new_context(
        java_script_enabled=False, service_workers="block", offline=True
    ) as context:
        missing = set()

        def route_request(route):
            url = route.request.url
            if url.startswith(ORIGIN):
                path = url[len(ORIGIN) :]
                if path in files:
                    kind = {
                        ".html": "text/html; charset=utf-8",
                        ".css": "text/css; charset=utf-8",
                        ".png": "image/png",
                        ".svg": "image/svg+xml",
                        ".woff2": "font/woff2",
                    }.get(Path(path).suffix, "application/octet-stream")
                    return route.fulfill(body=files[path], content_type=kind)
                missing.add(path)
            route.abort()

        context.route("**/*", route_request)
        page = context.new_page()
        page.set_default_timeout(10000)
        page.goto(ORIGIN + "index.html")

        def styles():
            return page.evaluate("""() => [...document.styleSheets].filter(s => {
                try { return s.cssRules.length > 0 } catch {return false}
            }).length""")

        # A zero-delay redirect with an ordinary HTML fallback needs no
        # scripting or refresh. Follow only its already saved local anchor.
        redirect = page.title().startswith("Redirecting")
        sheets = styles()
        if not redirect:
            require(sheets > 0, "No usable offline CSS")
        links = page.locator("a[href]").evaluate_all(
            "(items) => items.map(a => a.href)"
        )
        destination = next(
            (
                url
                for url in links
                if url.startswith(ORIGIN)
                and urlsplit(url).path[1:] in files
                and urlsplit(url).path.endswith(".html")
                and urlsplit(url).path != "/index.html"
            ),
            None,
        )
        require(destination, "No saved adjacent page")
        page.goto(destination)
        if redirect:
            sheets = styles()
            require(sheets > 0, "No usable CSS on saved redirect destination")
        require(
            len(page.locator("body").inner_text().strip()) > 50, "Empty destination"
        )
        require(not missing, "Broken local reference")
        return sheets


def trial(browser, url, pages, interrupt):
    with TemporaryDirectory() as tmp:
        output = Path(tmp) / "offline"
        project = Path(tmp) / "manual.json"
        project.write_text(
            json.dumps(
                dict(
                    start_urls=[url],
                    stylesheet_origin=(
                        "https://static.djangoproject.com"
                        if urlsplit(url).hostname == "docs.djangoproject.com"
                        else ""
                    ),
                    output_dir=str(output),
                    max_pages=20,
                    levels=2,
                    max_bytes=16 * 1024 * 1024,
                    delay_ms=1000,
                    include=[
                        r"(?i)\.css(\?|$)",
                        "^https://" + re.escape(urlsplit(url).netloc) + pages + "$",
                    ],
                    zip=True,
                )
            )
        )
        command = ["target/debug/drift", "grab", project, "--json"]
        saved = None
        if interrupt:
            saved = checkpoint(command, output / "project.sqlite")
            time.sleep(1)
        result = subprocess.run(command, capture_output=True, text=True, timeout=240)
        if result.returncode:
            # Log only counts and coarse failure classes. Avoid printing page
            # addresses, query strings or remote response bodies.
            report = output / "report.json"
            if report.is_file():
                records = json.loads(report.read_text())["pages"]
                failures = [
                    row["reason"] for row in records if row["state"] == "failed"
                ]
                classes = [
                    (
                        reason
                        if re.fullmatch(
                            r"HTTP [0-9]{3}|File exceeds budget|Encoded content is not supported",
                            reason or "",
                        )
                        else "other"
                    )
                    for reason in failures
                ]
                raise ValueError(
                    f"Crawl stopped. {len(failures)} failures {classes[:5]}, {sum(row['state']=='skipped' for row in records)} skipped"
                )
            raise ValueError("Crawl stopped before report")
        counts = json.loads(result.stdout)
        files = verify_files(output, counts, saved)
        sheets = navigate(browser, files)
        again = subprocess.run(command, capture_output=True, text=True, timeout=30)
        require(
            again.returncode == 0
            and verify_files(output, json.loads(again.stdout), saved) == files,
            "Re-export changed",
        )
        return dict(
            saved=len(files),
            skipped=counts["skipped"],
            original_bytes=counts["bytes"],
            html=sum(name.endswith(".html") for name in files),
            stylesheets=sheets,
            interrupted=bool(saved),
        )


if __name__ == "__main__":
    successes = 0
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        for i, (url, scope) in enumerate(PAGES):
            try:
                outcome = trial(browser, url, scope, i == 0)
                print(url, json.dumps(outcome), flush=True)
                successes += 1
            except (
                OSError,
                subprocess.TimeoutExpired,
                sqlite3.Error,
                Error,
                ValueError,
            ) as e:
                print(
                    url,
                    str(e)[:120] if type(e) is ValueError else type(e).__name__,
                    flush=True,
                )
        browser.close()
    print(f"Verified {successes}/{len(PAGES)} scoped documentation samples")
    if successes != len(PAGES):
        raise SystemExit(1)
