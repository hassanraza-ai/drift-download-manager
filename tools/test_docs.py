"""Check the generated manual in an isolated Chromium test with no external connections."""

from pathlib import Path
import os

from playwright.sync_api import sync_playwright

SITE = Path(__file__).resolve().parents[1] / "dist/manual"
pages = sorted(SITE.glob("*.html"))
assert len(pages) >= 13
with sync_playwright() as playwright:
    browser = playwright.chromium.launch(
        executable_path=os.getenv("DRIFT_TEST_CHROMIUM")
    )
    context = browser.new_context(offline=True)
    page = context.new_page()
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.on(
        "console",
        lambda message: (
            errors.append(message.text) if message.type == "error" else None
        ),
    )
    for width in (360, 1366):
        page.set_viewport_size({"width": width, "height": 820})
        for scheme in ("light", "dark"):
            page.emulate_media(color_scheme=scheme)
            for path in pages:
                page.goto(path.as_uri())
                assert page.locator("article h1").is_visible()
                assert page.locator(".brand img").evaluate("e=>e.naturalWidth>0")
                assert page.evaluate(
                    "document.documentElement.scrollWidth <= window.innerWidth"
                ), path
                if path.name == "quickstart.html":
                    assert page.locator(".guide").count() == 31
                    assert page.locator(".languages a").count() == 31
                    assert page.locator('.guide[dir="rtl"]').count() == 4
                    assert page.locator(".guide").evaluate_all(
                        """els => els.every(s => s.querySelectorAll("li").length === 3 &&
                        s.scrollWidth <= s.clientWidth && getComputedStyle(s).direction === s.dir)"""
                    )
                if width == 360:
                    page.locator("summary").click()
                assert page.locator("nav [aria-current]:visible").count() == 1, path
                assert page.locator("nav a:visible").count() == len(pages)
                if width == 360:
                    page.locator("summary").click()
                page.keyboard.press("Control+Home")
                assert page.locator("main").bounding_box()["width"] >= 300
    assert not errors, errors
    browser.close()
print(f"Checked {len(pages)} offline pages at two widths in both color schemes")
