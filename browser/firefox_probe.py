"""Firefox handoff fixture for disposable CI runners."""

import http.server
import json
from zipfile import ZipFile
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
from unittest.mock import patch

from selenium import webdriver
from selenium.webdriver.common.by import By
from selenium.webdriver.common.keys import Keys
from selenium.webdriver.firefox.service import Service

import capture_probe as cap
from firefox_runner import native_runner
from package import install_user, load_manifests, write_extensions


class Origin(cap.Recent):
    def do_GET(self):
        if self.path.split("?")[0] in ("/cover.png", "/subtitle.vtt", "/chapters.txt"):
            self.send_response(204)
            self.end_headers()
            return
        if self.path in ("/", "/media", "/common.js"):
            mime = "text/html"
            if self.path == "/common.js":
                mime = "text/javascript"
                body = self.server.common
            elif self.path == "/media":
                body = b"""<!DOCTYPE html><meta charset="utf-8">
                    <script src="/common.js"></script>
                    <video preload="none" poster="/cover.png#frame">
                    <source src="/sample.webm?fixture=1">
                    <track kind="captions" src="/subtitle.vtt?lang=en">
                    <track kind="chapters" src="/chapters.txt"></video>
                    <button id="extras" onclick="this.textContent =
                        inspectPage('extras').sort().join(' ')">Review extras</button>
                    <button id="panel" onclick="inspectPage('panel')">Show panel</button>
                    <button id="check" onclick="const choice=inspectPage('reviewMedia').pick;
                        this.textContent = choice === location.origin + '/sample.webm?fixture=1'
                        ? 'selected' : choice === null ? 'empty' : 'wrong'">Check</button>
                    <button id="before">Focus before picker</button>"""
            else:
                body = b'<a id="save" href="/fixture.txt">Download test file</a>'
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/recent.txt":
            return super().do_GET()
        if self.path == "/imported":
            self.server.imported.set()
            self.send_response(204)
            self.end_headers()
            return
        if self.path == "/stopping":
            self.server.stopping.set()
            self.send_response(204)
            self.end_headers()
            return
        if self.path in (
            "/interrupted",
            "/complete",
            "/other",
            "/missing",
            "/network",
            "/file",
            "/paused",
            "/unsettled",
        ):
            self.server.outcome = self.path[1:]
            self.server.observed.set()
            self.send_response(204)
            self.end_headers()
            return
        if self.path != "/fixture.txt":
            self.send_error(404)
            return
        if "Firefox/" not in self.headers.get("User-Agent", ""):
            return cap.File.do_GET(self)
        self.do_HEAD()
        self.server.started.set()
        try:
            self.wfile.write(cap.BODY[:1024])
            # A cancelled browser can keep reading from its HTTP connection.
            # Complete the HTTP response after the browser reports its decision.
            if self.server.stopping.wait(25):
                self.wfile.write(cap.BODY[1024:])
        except (ConnectionResetError, BrokenPipeError):
            pass


def observe(driver, root, origin):
    """Exercise packaged history filtering and observe synthetic capture.

    The packaged Drift extension stays unchanged. Only fixed state strings
    are sent to this test's loopback server.
    """
    manifest = {
        "manifest_version": 3,
        "name": "Drift test observer",
        "version": "1.0",
        "permissions": ["downloads"],
        "background": {"scripts": ["common.js", "observe.js"]},
        "browser_specific_settings": {
            "gecko": {
                "id": "fixture@drift.example",
                "data_collection_permissions": {"required": ["none"]},
            }
        },
    }
    script = """
    const origin=ORIGIN;
    let checking=false;
    browser.downloads.onChanged.addListener(async delta => {
        if (!["complete","interrupted"].includes(delta.state?.current)) return;
        let [item] = await browser.downloads.search({id:delta.id});
        if (item?.url === origin+"/recent.txt" && item.state === "complete") {
            const links = await recentDownloads();
            if (links.length === 1 && links[0] === item.url) {
                await browser.tabs.create({url:origin+"/imported",active:false});
            }
            return;
        }
        if (checking || item?.url !== origin+"/fixture.txt" || item.incognito) return;
        checking=true;
        // Firefox can notify interrupted before the download has stopped.
        // Release the local response, then wait for a terminal error code.
        await browser.tabs.create({url:origin+"/stopping",active:false});
        let result="unsettled";
        for (let retry=0; retry<80; retry++) {
            [item] = await browser.downloads.search({id:delta.id});
            if (!item) { result="missing"; break; }
            if (item.state==="complete") { result="complete"; break; }
            if (item.state==="interrupted" && item.error) {
                if (item.error==="USER_CANCELED" && !item.paused) { result="interrupted"; break; }
                result=item.paused ? "paused" : item.error==="NETWORK_FAILED" ? "network"
                    : item.error==="FILE_FAILED" ? "file" : "other";
            }
            await new Promise(resolve=>setTimeout(resolve,100));
        }
        await browser.tabs.create({url:origin+"/"+result,active:false});
    });
    browser.downloads.download({url:origin+"/recent.txt",saveAs:false});
    """.replace("ORIGIN", json.dumps(origin))
    observer = root / "observer.xpi"
    with ZipFile(observer, "w") as archive:
        archive.writestr("manifest.json", json.dumps(manifest))
        with ZipFile(root / "drift-firefox.xpi") as packaged:
            archive.writestr("common.js", packaged.read("common.js"))
        archive.writestr("observe.js", script)
    driver.install_addon(str(observer), temporary=True)


def capture(root, server, host):
    firefox_folder = root / "browser-downloads"
    firefox_folder.mkdir()
    manifests = load_manifests()
    write_extensions(root, manifests)
    options = webdriver.FirefoxOptions()
    env = os.environ.copy()
    if sys.platform == "linux":
        env.update(
            HOME=str(root),
            XDG_CONFIG_HOME=str(root / ".config"),
            XDG_DATA_HOME=str(root),
        )
        with patch.dict(os.environ, env):
            install_user(root, host, manifests, "linux")
    else:
        options.add_argument("-headless")
        options.browser_version = "stable"
    options.set_preference("browser.download.folderList", 2)
    options.set_preference("browser.download.dir", str(firefox_folder))
    options.set_preference("browser.download.useDownloadDir", True)
    options.set_preference("browser.helperApps.neverAsk.saveToDisk", "text/plain")
    with webdriver.Firefox(options=options, service=Service(env=env)) as driver:
        print("Firefox", driver.capabilities["browserVersion"], flush=True)
        origin = f"http://127.0.0.1:{server.server_port}"
        # Exercise the exact serialized picker code in a synthetic Firefox
        # document. No browser or host permissions are needed for this check.
        with ZipFile(root / "drift-firefox.xpi") as archive:
            server.common = archive.read("common.js")
        driver.get(origin + "/media")
        extras = driver.find_element(By.ID, "extras")
        extras.click()
        assert (
            extras.text == f"{origin}/cover.png {origin}/subtitle.vtt?lang=en"
        ), extras.text
        print("Firefox discovered the poster and caption separately from video")
        driver.find_element(By.ID, "panel").click()
        driver.find_element(By.ID, "before").click()
        webdriver.ActionChains(driver).send_keys(
            Keys.TAB, Keys.TAB, Keys.ENTER
        ).perform()
        check = driver.find_element(By.ID, "check")
        check.click()
        assert check.text == "selected", "Firefox media keyboard selection failed"
        check.click()
        assert check.text == "empty", "Firefox retained a consumed media choice"
        print("Firefox accepted a keyboard media selection once")
        observe(driver, root, origin)
        assert server.imported.wait(15), "Firefox history review failed"
        recent = firefox_folder / "recent.txt"
        assert recent.read_bytes() == cap.BODY
        print(
            "Reviewed one completed Firefox download through the packaged history filter"
        )
        addon = driver.install_addon(str(root / "drift-firefox.xpi"), temporary=True)
        assert addon == manifests["firefox"]["browser_specific_settings"]["gecko"]["id"]
        driver.get(origin + "/")
        assert not (root / "desktop.pid").exists()
        assert not (cap.profile(root) / "drift.db").exists()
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
                and list(firefox_folder.iterdir()) == [recent]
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
        folder = root if sys.platform == "linux" else cap.profile(root)
        assert path.samefile(folder / "Downloads/fixture.txt")
        assert path.read_bytes() == cap.BODY
        print(
            "Firefox cancelled its own transfer and Drift saved one byte-identical file"
        )


def main():
    binaries = Path(__file__).resolve().parents[1] / "target/debug"
    with tempfile.TemporaryDirectory() as folder, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Origin
    ) as server:
        root = Path(folder).resolve()
        server.imported = threading.Event()
        server.started = threading.Event()
        server.stopping = threading.Event()
        server.observed = threading.Event()
        server.outcome = "unknown"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            if sys.platform == "linux":
                host = cap.install(root, binaries / "drift-browser-host")
                try:
                    capture(root, server, host)
                finally:
                    cap.shutdown(root, host)
            else:
                with native_runner(root, binaries) as host:
                    capture(root, server, host)
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()
