"""Exercise native download handoff from Chromium in a disposable Linux session."""

import http.server
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import sqlite3
import threading
import time

BODY = b"Drift capture test.\n" * 4096


class File(http.server.BaseHTTPRequestHandler):
    def do_HEAD(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header(
            "Content-Disposition", 'attachment; filename="' + self.path[1:] + '"'
        )
        self.send_header("Content-Length", str(len(BODY)))
        self.end_headers()

    def do_GET(self):
        self.do_HEAD()
        try:
            self.wfile.write(BODY[:1024])
            # Keep the real browser transfer open while the host checks the
            # URL and starts the desktop. Drift receives an ordinary full body.
            if "Chrome/" in self.headers.get("User-Agent", ""):
                self.connection.settimeout(10)
                try:
                    if not self.connection.recv(1):
                        return
                except TimeoutError:
                    pass
            self.wfile.write(BODY[1024:])
        except (BrokenPipeError, ConnectionResetError):
            pass

    def log_message(self, *args):
        pass


def install(root, host):
    # Preserve the host's sibling executable lookup. Record only the PID of
    # our own isolated desktop so it can be stopped after the trial.
    copy = root / host.name
    shutil.copy2(host, copy)
    desktop = root / "drift"
    binary = host.with_name("drift")
    assert binary.is_file()
    desktop.write_text(
        "#!/bin/sh\necho $$ > "
        + shlex.quote(str(root / "desktop.pid"))
        + "\nexec "
        + shlex.quote(str(binary))
        + ' "$@" 2>'
        + shlex.quote(str(root / "desktop.log"))
        + "\n"
    )
    desktop.chmod(0o700)
    return copy


def shutdown(root, host):
    marker = root / "desktop.pid"
    if marker.exists():
        pid = int(marker.read_text())
        try:
            if Path(f"/proc/{pid}/exe").samefile(host.with_name("drift")):
                os.kill(pid, signal.SIGTERM)
        except FileNotFoundError:
            pass


def jobs(root):
    path = root / "Drift/drift.db"
    if not path.is_file():
        return []
    db = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
    try:
        return [
            json.loads(body)
            for (body,) in db.execute("SELECT body FROM jobs ORDER BY position")
        ]
    finally:
        db.close()


def diagnostics(root):
    # Only emit fixture state and known startup failure classes, never IPC bodies.
    log = root / "desktop.log"
    stderr = log.read_text(errors="replace") if log.exists() else ""
    return dict(
        launched=(root / "desktop.pid").exists(),
        listening=(root / "Drift/browser.sock").exists(),
        states=[r["status"] for r in jobs(root)],
        startup=[
            k
            for k in [
                "DISPLAY",
                "X11",
                "Wayland",
                "EGL",
                "GLX",
                "xkbcommon",
                "XOpenDisplay",
                "not set",
                "X11Error",
                "Could not load",
                "panicked",
                "Error",
                "authorization",
            ]
            if k.lower() in stderr.lower()
        ],
    )


def exercise(page, root, count):
    assert not (root / "desktop.pid").exists()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), File) as origin:
        threading.Thread(target=origin.serve_forever, daemon=True).start()
        try:
            for index in range(count):
                filename = f"capture-{index:03}.txt"
                url = f"http://127.0.0.1:{origin.server_port}/{filename}"
                item_id = page.evaluate(
                    "url => chrome.downloads.download({url,saveAs:false})", url
                )
                deadline = time.monotonic() + 16
                while True:
                    item = page.evaluate(
                        "async id => (await chrome.downloads.search({id}))[0]", item_id
                    )
                    if item and item["state"] != "in_progress":
                        break
                    assert time.monotonic() < deadline, (
                        "Browser download stalled",
                        index,
                    )
                    page.wait_for_timeout(50)
                assert (
                    item["state"] == "interrupted"
                    and item.get("error") == "USER_CANCELED"
                ), (
                    index,
                    item["state"],
                    item.get("error"),
                    item.get("danger"),
                    diagnostics(root),
                )
                while True:
                    records = jobs(root)
                    if (
                        len(records) == index + 1
                        and records[-1]["status"] == "Completed"
                    ):
                        break
                    assert time.monotonic() < deadline, (
                        "Missing Drift completion",
                        index,
                        len(records),
                        records[-1]["status"] if records else None,
                    )
                    page.wait_for_timeout(50)
                record = records[-1]
                assert record["handoff"] == "Accepted" and record["url"] == url
                path = Path(record["path"])
                assert path.parent == root / "Downloads" and path.name == filename
                assert path.read_bytes() == BODY
            page.wait_for_function(
                """async () => !Object.keys(await chrome.storage.local.get(null))
                .some(key => key.startsWith('driftFinal.'))""",
                timeout=5000,
            )
            records = jobs(root)
            assert len(records) == count and all(
                r.get("handoff") == "Accepted" for r in records
            )
            print(
                f"Verified {count} Chromium downloads from one loopback origin, cold launch, cancellations, saved bytes and zero pending reservations"
            )
        finally:
            origin.shutdown()


class Recent(File):
    def do_GET(self):
        if self.path != "/recent.txt":
            self.send_error(404)
            return
        self.do_HEAD()
        self.wfile.write(BODY)


def history(page, root):
    """With automatic capture off, import one completed browser item paused."""
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Recent) as origin:
        threading.Thread(target=origin.serve_forever, daemon=True).start()
        try:
            before = len(jobs(root))
            url = f"http://127.0.0.1:{origin.server_port}/recent.txt"
            identifier = page.evaluate(
                "url => chrome.downloads.download({url,saveAs:false})", url
            )
            complete = """async id => {
                const [item] = await chrome.downloads.search({id});
                return item?.state === "complete" && item.exists;
            }"""
            page.wait_for_function(complete, arg=identifier, timeout=15000)
            page.locator("#recent").click()
            item = page.locator("#results label").filter(has_text="/recent.txt")
            item.wait_for(timeout=5000)
            assert page.locator("#send").is_disabled()
            assert len(jobs(root)) == before
            item.locator("input").check()
            assert page.locator("#later").is_checked()
            page.locator("#send").click()
            page.wait_for_function(
                "document.querySelector('#status').textContent.includes('sent to Drift')",
                timeout=10000,
            )
            records = jobs(root)
            assert len(records) == before + 1 and records[-1]["url"] == url
            assert records[-1]["status"] == "Paused"
            assert page.evaluate(complete, identifier)
            print(
                "Imported one completed Chromium download paused and kept the browser entry"
            )
        finally:
            origin.shutdown()
