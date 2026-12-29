"""Linux Chromium extension smoke test with an isolated native messaging host."""

from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile
import json
import os
import shlex
from playwright.sync_api import expect, sync_playwright
from package import load_manifests, write_extensions, write_hosts, HOST


def main():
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
        script = root / "drift-host"
        script.write_text(
            "#!/bin/sh\nexec " + shlex.quote(str(binary)) + "\n"
        )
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
            headless=True,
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
            page.locator("summary").click()
            page.locator("#excludedTypes").fill("zip, pdf")
            page.locator("#save").click()
            expect(status).to_contain_text("saved")
            page.reload()
            expect(page.locator("#excludedTypes")).to_have_value("zip, pdf")
            expect(toggle).to_be_checked()
            toggle.uncheck()
            page.reload()
            expect(toggle).to_be_enabled()
            expect(toggle).not_to_be_checked()
            print(
                "Verified native ping, v2 negotiation, popup rules and capture toggle"
            )
        finally:
            context.close()


if __name__ == "__main__":
    main()
