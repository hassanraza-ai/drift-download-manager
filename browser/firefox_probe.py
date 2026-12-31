"""Firefox handoff fixture for a disposable Linux CI runner with Xvfb."""

import http.server
import json
from zipfile import ZipFile
import os
from pathlib import Path
import tempfile
import threading
import time
from unittest.mock import patch

from selenium import webdriver
from selenium.webdriver.common.by import By
from selenium.webdriver.firefox.service import Service

import capture_probe as cap
from package import install_user, load_manifests, write_extensions


class Origin(cap.File):
    def do_GET(self):
        if self.path == "/":
            body = b'<a id="save" href="/fixture.txt">Download test file</a>'
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path in ("/interrupted", "/complete", "/other"):
            self.server.outcome = self.path[1:]
            self.server.observed.set()
            self.send_response(204)
            self.end_headers()
            return
        if self.path != "/fixture.txt":
            self.send_error(404)
            return
        if "Firefox/" not in self.headers.get("User-Agent", ""):
            return super().do_GET()
        self.do_HEAD()
        self.server.started.set()
        try:
            self.wfile.write(cap.BODY[:1024])
            # A cancelled browser can keep reading from its HTTP connection.
            # Complete the HTTP response after the browser reports its decision.
            if self.server.observed.wait(25):
                self.wfile.write(cap.BODY[1024:])
        except (ConnectionResetError, BrokenPipeError):
            pass


def observe(driver, root, origin):
    """A second disposable extension reports one synthetic download's state.

    The packaged Drift extension stays unchanged. Only fixed state strings
    are sent to this test's loopback server.
    """
    manifest = {
        "manifest_version": 3,
        "name": "Drift test observer",
        "version": "1.0",
        "permissions": ["downloads"],
        "background": {"scripts": ["observe.js"]},
        "browser_specific_settings": {
            "gecko": {
                "id": "fixture@drift.example",
                "data_collection_permissions": {"required": ["none"]},
            }
        },
    }
    script = """
    const origin=ORIGIN;
    browser.downloads.onChanged.addListener(async delta => {
        if (!["complete","interrupted"].includes(delta.state?.current)) return;
        const [item] = await browser.downloads.search({id:delta.id});
        if (item?.url !== origin+"/fixture.txt" || item.incognito) return;
        const cancelled = item.state === "interrupted" && item.error === "USER_CANCELED";
        const result = cancelled ? "interrupted" : item.state==="complete" ? "complete" : "other";
        await browser.tabs.create({url:origin+"/"+result,active:false});
    });
    """.replace("ORIGIN", json.dumps(origin))
    observer = root / "observer.xpi"
    with ZipFile(observer, "w") as archive:
        archive.writestr("manifest.json", json.dumps(manifest))
        archive.writestr("observe.js", script)
    driver.install_addon(str(observer), temporary=True)


def capture(root, server, host):
    firefox_folder = root / "browser-downloads"
    firefox_folder.mkdir()
    manifests = load_manifests()
    write_extensions(root, manifests)
    env = dict(
        os.environ,
        HOME=str(root),
        XDG_CONFIG_HOME=str(root / ".config"),
        XDG_DATA_HOME=str(root),
    )
    with patch.dict(os.environ, env):
        install_user(root, host, manifests, "linux")
    options = webdriver.FirefoxOptions()
    options.set_preference("browser.download.folderList", 2)
    options.set_preference("browser.download.dir", str(firefox_folder))
    options.set_preference("browser.download.useDownloadDir", True)
    options.set_preference("browser.helperApps.neverAsk.saveToDisk", "text/plain")
    with webdriver.Firefox(options=options, service=Service(env=env)) as driver:
        print("Firefox", driver.capabilities["browserVersion"], flush=True)
        addon = driver.install_addon(str(root / "drift-firefox.xpi"), temporary=True)
        assert addon == manifests["firefox"]["browser_specific_settings"]["gecko"]["id"]
        origin = f"http://127.0.0.1:{server.server_port}"
        observe(driver, root, origin)
        driver.get(origin + "/")
        assert not (root / "desktop.pid").exists()
        driver.find_element(By.ID, "save").click()
        assert server.started.wait(10), "Firefox did not start the attachment"
        assert server.observed.wait(20) and server.outcome == "interrupted", (
            "Firefox did not report user cancellation",
            server.outcome,
            cap.diagnostics(root),
        )
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            records = cap.jobs(root)
            if (
                len(records) == 1
                and records[0]["status"] == "Completed"
                and not any(firefox_folder.iterdir())
            ):
                break
            time.sleep(0.1)
        else:
            raise AssertionError(
                (
                    "Unexpected completion",
                    [(r["status"], r.get("handoff")) for r in records],
                    cap.diagnostics(root),
                )
            )
        job = records[0]
        assert job["url"] == origin + "/fixture.txt" and job["handoff"] == "Accepted"
        path = Path(job["path"])
        assert path == root / "Downloads/fixture.txt" and path.read_bytes() == cap.BODY
        print(
            "Firefox cancelled its own transfer and Drift saved one byte-identical file"
        )


def main():
    binary = Path(__file__).resolve().parents[1] / "target/debug/drift-browser-host"
    with tempfile.TemporaryDirectory() as folder, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Origin
    ) as server:
        root = Path(folder)
        host = cap.install(root, binary)
        server.started = threading.Event()
        server.observed = threading.Event()
        server.outcome = "unknown"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            capture(root, server, host)
        finally:
            server.shutdown()
            cap.shutdown(root, host)


if __name__ == "__main__":
    main()
