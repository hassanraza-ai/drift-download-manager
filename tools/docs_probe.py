"""Opt-in smoke test of a single public manual page and assets per origin.

No cookies, account access, scripts or form submissions. Each profile is
temporary and only coarse counts are printed. Use only for public documentation.
"""

from pathlib import Path
from tempfile import TemporaryDirectory
import hashlib
import json
import subprocess

PAGES = [
    "https://doc.rust-lang.org/book/ch00-00-introduction.html",
    "https://docs.python.org/3/tutorial/introduction.html",
    "https://go.dev/doc/tutorial/getting-started",
    "https://docs.rs/serde/latest/serde/",
    "https://docs.djangoproject.com/en/stable/topics/",
    "https://www.sqlite.org/lang.html",
    "https://git-scm.com/docs/git-status",
    "https://docs.julialang.org/en/v1/manual/getting-started/",
    "https://numpy.org/doc/stable/user/absolute_beginners.html",
    "https://docs.pytorch.org/docs/stable/index.html",
]


def trial(url):
    with TemporaryDirectory() as tmp:
        output = Path(tmp) / "offline"
        project = Path(tmp) / "manual.json"
        project.write_text(
            json.dumps(
                dict(
                    start_urls=[url],
                    output_dir=str(output),
                    max_pages=8,
                    levels=1,
                    max_bytes=4194304,
                    delay_ms=1000,
                    include=[r"(?i)\.(css|png|jpg|ico|svg|woff2)(\?|$)"],
                    zip=True,
                )
            )
        )
        command = ["target/debug/drift", "grab", project, "--json"]
        result = subprocess.run(command, capture_output=True, text=True, timeout=120)
        if result.returncode:
            return result.stderr.strip()
        counts = json.loads(result.stdout)
        site = output / "site"
        index = site / "index.html"
        if not index.is_file() or "Content-Security-Policy" not in index.read_text():
            return "Missing offline index"

        def snapshot():
            return {
                path.name: hashlib.sha256(path.read_bytes()).digest()
                for path in site.iterdir()
            }

        before = snapshot()
        if not before or len(before) != counts["done"]:
            return "File count mismatch"
        again = subprocess.run(command, capture_output=True, text=True, timeout=30)
        if again.returncode or snapshot() != before:
            return "Re-export failed"
        print(url, counts["done"], "saved", counts["skipped"], "skipped", flush=True)
        return None


if __name__ == "__main__":
    successes = 0
    for page in PAGES:
        try:
            error = trial(page)
        except (OSError, subprocess.TimeoutExpired, ValueError) as e:
            error = type(e).__name__
        if error is None:
            successes += 1
        else:
            print(page, error[:200], flush=True)
    print(f"Verified {successes}/{len(PAGES)} scoped documentation samples")
    if successes != len(PAGES):
        raise SystemExit(1)
