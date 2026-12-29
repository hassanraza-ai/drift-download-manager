"""Linux Chromium extension smoke test with an isolated native messaging host."""

from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile
import json
import os
import shlex
from playwright.sync_api import sync_playwright
from package import load_manifests, write_extensions, write_hosts, HOST


def main():
    binary = Path(__file__).resolve().parents[1] / "target/debug/drift"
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
            "#!/bin/sh\nexec " + shlex.quote(str(binary)) + " --native-messaging\n"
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
            page.wait_for_function(
                "!document.getElementById('enabled').disabled", timeout=5000
            )
            page.wait_for_function(
                "!document.getElementById('status').textContent.startsWith('Checking')",
                timeout=5000,
            )
            assert "is available" in page.locator("#status").inner_text(), page.locator(
                "#status"
            ).inner_text()
            result = page.evaluate("sendToDrift({action:'hello'})")
            assert result["proto"] == 2 and "batch" in result["caps"]
            page.locator("summary").click()
            page.locator("#excludedTypes").fill("zip, pdf")
            page.locator("#save").click()
            page.wait_for_function(
                "document.getElementById('status').textContent.includes('saved')"
            )
            page.reload()
            page.wait_for_function(
                "document.getElementById('excludedTypes').value === 'zip, pdf'"
            )
            page.locator("#enabled").uncheck()
            page.wait_for_function(
                "async () => (await chrome.storage.local.get('enabled')).enabled === false"
            )
            print(
                "Verified native ping, v2 negotiation, popup rules and capture toggle"
            )
        finally:
            context.close()


if __name__ == "__main__":
    main()
