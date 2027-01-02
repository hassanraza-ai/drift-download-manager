"""Linux Chromium extension smoke test with an isolated native messaging host."""

from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile
import argparse
import capture_probe
import json
import os
import shlex
from playwright.sync_api import expect, sync_playwright
from package import load_manifests, write_extensions, write_hosts, HOST


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--captures", type=int, choices=range(101), default=0, metavar="0-100"
    )
    captures = parser.parse_args().captures
    binary = Path(__file__).resolve().parents[1] / "target/debug/drift-browser-host"
    assert binary.is_file(), "Build Drift first"
    with TemporaryDirectory() as tmp, sync_playwright() as playwright:
        root = Path(tmp)
        manifests = load_manifests()
        write_extensions(root, manifests)
        write_hosts(root, manifests)
        extension = root / "extension"
        with ZipFile(root / "drift-chrome.zip") as zipfile:
            zipfile.extractall(extension)
        host = capture_probe.install(root, binary) if captures else binary
        script = root / "drift-host"
        script.write_text("#!/bin/sh\nexec " + shlex.quote(str(host)) + "\n")
        script.chmod(0o700)
        profile = root / "profile"
        hosts = profile / "NativeMessagingHosts"
        hosts.mkdir(parents=True)
        name = f"{HOST}.json"
        registration = json.loads(
            (root / "etc/chromium/native-messaging-hosts" / name).read_text()
        )
        registration["path"] = str(script)
        (hosts / name).write_text(json.dumps(registration))
        context = playwright.chromium.launch_persistent_context(
            str(profile),
            channel="chromium",
            # Exercise cold launch with a desktop session available to both
            # Chromium and the application it starts through native messaging.
            headless=not captures,
            ignore_default_args=["--disable-extensions"],
            env=dict(os.environ, HOME=tmp, XDG_DATA_HOME=tmp),
            args=[
                f"--disable-extensions-except={extension}",
                f"--load-extension={extension}",
            ],
        )
        try:
            worker = (
                context.service_workers[0]
                if context.service_workers
                else context.wait_for_event("serviceworker", timeout=20_000)
            )
            assert worker.url.startswith(registration["allowed_origins"][0]), worker.url
            page = context.new_page()
            page.goto(registration["allowed_origins"][0] + "popup.html")
            toggle = page.locator("#enabled")
            status = page.locator("#status")
            expect(toggle).to_be_enabled()
            expect(status).to_contain_text("is available")
            result = page.evaluate("sendToDrift({action:'hello'})")
            assert result["proto"] == 2 and "batch" in result["caps"]
            assert {"progress", "open"}.issubset(result["caps"])
            if captures:
                page.locator("#progress").click()
                expect(page.locator("#activity")).to_contain_text("No connection")
                capture_probe.exercise(page, root, captures)
                page.locator("#progress").click()
                expect(page.locator("#activity")).to_contain_text("No transfers")
                page.locator("#open").click()
                expect(status).to_contain_text("Opened Drift")
            # Exercise keyboard selection in the packaged panel with a
            # synthetic video source. No extra host permission is needed.
            page.route(
                "https://media.invalid/**", lambda route: route.fulfill(status=204)
            )
            assert page.evaluate("""() => {
                const video = document.createElement("video");
                video.preload = "none";
                const source = document.createElement("source");
                source.src = "https://media.invalid/pick.webm?secret=test";
                video.poster = "https://media.invalid/art.png#frame";
                const captions = document.createElement("track");
                captions.kind = "subtitles";
                captions.src = "https://media.invalid/en.vtt?fixture=1";
                video.append(source, captions);
                const anchor = document.createElement("button");
                document.body.append(video, anchor);
                anchor.focus();
                return inspectPage("panel").count;
            }""") == 1
            assert page.evaluate('inspectPage("extras").sort()') == [
                "https://media.invalid/art.png",
                "https://media.invalid/en.vtt?fixture=1",
            ]
            page.keyboard.press("Tab")  # Close
            page.keyboard.press("Tab")  # Media link
            page.keyboard.press("Enter")
            assert page.evaluate('inspectPage("reviewMedia").pick') == (
                "https://media.invalid/pick.webm?secret=test"
            )
            assert page.evaluate('inspectPage("reviewMedia").pick') is None
            page.reload()
            expect(toggle).to_be_enabled()
            # Render safe synthetic review data without requesting host permissions.
            page.evaluate("""() => {
                candidates = ["https://docs.example.org/file.PDF?token=secret",
                    "https://example.org/article.zip", "https://notexample.org/file.pdf"];
                document.getElementById("review").hidden = false;
                renderLinks();
            }""")
            page.locator("#site").fill("example.org")
            page.locator("#types").fill("pdf")
            expect(page.locator("#results label")).to_have_count(1)
            expect(page.locator("#results")).not_to_contain_text("secret")
            page.locator("#select").check()
            expect(page.locator("#send")).to_have_text("Send 1 to Drift")
            page.locator("#types").fill("zip")
            expect(page.locator("#selection")).to_contain_text("1 hidden")
            page.locator("#clear").click()
            expect(page.locator("#send")).to_be_disabled()
            page.locator("summary").click()
            page.locator("#askBeforeCapture").check()
            if captures:
                page.locator("#save").click()
                expect(status).to_contain_text("saved")
                capture_probe.ask(page, root)
                page.reload()
                expect(toggle).to_be_enabled()
                page.locator("summary").click()
            page.locator("#includedSites").fill("example.org")
            page.locator("#excludedTypes").fill("zip, pdf")
            page.locator("#save").click()
            expect(status).to_contain_text("saved")
            page.reload()
            expect(page.locator("#askBeforeCapture")).to_be_checked()
            expect(page.locator("#includedSites")).to_have_value("example.org")
            expect(page.locator("#excludedTypes")).to_have_value("zip, pdf")
            expect(toggle).to_be_checked()
            toggle.uncheck()
            page.reload()
            expect(toggle).to_be_enabled()
            expect(toggle).not_to_be_checked()
            if captures:
                capture_probe.history(page, root)
            print(
                "Verified native v2 negotiation, link review, popup rules and capture toggle"
            )
        finally:
            context.close()
            if captures:
                capture_probe.shutdown(root, binary)


if __name__ == "__main__":
    main()
