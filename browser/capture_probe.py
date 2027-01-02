"""Exercise native download handoff from Chromium in a disposable Linux session."""

from contextlib import ExitStack, contextmanager
import http.server
import re
import json
import math
import statistics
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
        self.send_payload(BODY)

    def send_payload(self, data):
        try:
            self.wfile.write(data[:1024])
            # Keep the real browser transfer open while the host checks the
            # URL and starts the desktop. Drift receives an ordinary full body.
            if "Chrome/" in self.headers.get("User-Agent", ""):
                release = getattr(self.server, "release", None)
                if release is not None:
                    # A declined capture leaves the browser connection open.
                    # Release the rest of its file on the decision, not a timeout.
                    if not release.wait(20):
                        return
                else:
                    self.connection.settimeout(10)
                    try:
                        if not self.connection.recv(1):
                            return
                    except TimeoutError:
                        pass
            self.wfile.write(data[1024:])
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


def profile(root):
    return root / ("data" if (root / "drift.portable").is_file() else "Drift")


def jobs(root):
    path = profile(root) / "drift.db"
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
        launched=(root / "desktop.pid").exists()
        or (profile(root) / "drift.db").is_file(),
        listening=(profile(root) / "browser.sock").exists(),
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


class Attachment(File):
    def do_HEAD(self):
        if self.server.variant == 1:
            self.send_error(405)
        else:
            self.attachment()

    def do_GET(self):
        data = self.attachment()
        if data:
            self.send_payload(data)

    def attachment(self):
        if self.path != self.server.path:
            self.send_error(404)
            return
        name = self.server.filename
        data = self.server.payload
        variant = self.server.variant
        total = len(data)
        if variant == 2 and "Range" in self.headers:
            match = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers["Range"])
            if not match:
                self.send_error(416)
                return
            start = int(match[1])
            end = min(int(match[2] or total - 1), total - 1)
            if not start <= end:
                self.send_error(416)
                return
            data = data[start : end + 1]
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{total}")
        else:
            self.send_response(200)
        if variant == 2:
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("ETag", f'"{name}"')
        self.send_header(
            "Content-Type",
            "application/octet-stream" if variant == 3 else "text/plain; charset=utf-8",
        )
        self.send_header("Content-Disposition", self.server.disposition)
        if variant != 4:
            self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        return data


@contextmanager
def fixture(sockets, index, prefix="capture", *, release=None):
    # Keep the bound sockets until the end to prevent ephemeral port reuse.
    # Only the current origin needs a serving thread.
    server = sockets.enter_context(
        http.server.ThreadingHTTPServer(("127.0.0.1", 0), Attachment)
    )
    name = f"{prefix}-{index:03}.txt"
    server.release = release
    server.variant = index % 5
    server.filename = name
    server.payload = name.encode() + b"\n" + BODY
    server.disposition = (
        "attachment"
        + (
            f'; filename="{name}"',
            f"; filename={name}",
            f"; filename*=UTF-8''{name}",
            "",
        )[index // 5 % 4]
    )
    server.path = ("/", "/files/", "/a/b/", "/test%20data/", "/v1/")[index // 20] + name
    if index % 2:
        server.path += "?part=1&format=text"
    thread = threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}{server.path}", name, server.payload
    finally:
        if release is not None:
            release.set()
        server.shutdown()
        thread.join()


def report_latency(label, times):
    if not times:
        return
    print(f"{label}: cold {times[0]:.3f}s")
    warm = sorted(times[1:])
    if warm:
        print(
            f"{label}: {len(warm)} warm, median {statistics.median(warm):.3f}s, "
            f"p95 {warm[math.ceil(len(warm) * 0.95) - 1]:.3f}s, worst {warm[-1]:.3f}s, "
            f"{sum(t < 1.5 for t in warm)}/{len(warm)} under 1.5s"
        )


def finished_download(page, identifier, deadline):
    """Poll the actual download, including when the extension tab is in the background."""
    while True:
        item = page.evaluate(
            "async id => (await chrome.downloads.search({id}))[0]", identifier
        )
        if item and item["state"] in ("interrupted", "complete"):
            return item
        assert time.monotonic() < deadline, (
            "Browser download stalled",
            identifier,
            item and item.get("state"),
        )
        page.wait_for_timeout(50)


def exercise(page, root, count):
    assert not (root / "desktop.pid").exists()
    timings = []
    # Time a real click in the extension page. The queue reservation is
    # already durable by the time Chromium reports USER_CANCELED.
    page.evaluate("""() => {
        const button = document.createElement("button");
        button.id = "test-download";
        button.textContent = "Download fixture";
        button.onclick = () => {
            window.started = performance.now();
            window.pending = chrome.downloads.download({url:button.dataset.url,saveAs:false});
        };
        document.body.prepend(button);
    }""")
    button = page.locator("#test-download")
    with ExitStack() as sockets:
        for index in range(count):
            with fixture(sockets, index) as (url, filename, payload):
                button.evaluate("(el, url) => el.dataset.url = url", url)
                button.click()
                item_id = page.evaluate("window.pending")
                deadline = time.monotonic() + 16
                item = finished_download(page, item_id, deadline)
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
                timings.append(
                    page.evaluate("(performance.now() - window.started) / 1000")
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
                assert path.read_bytes() == payload
        button.evaluate("el => el.remove()")
        report_latency("Chromium click to observed cancellation", timings)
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
            f"Verified {count} Chromium downloads from {count} loopback origins, cold launch, cancellations, saved bytes and zero pending reservations"
        )


def ask(page, root):
    """Check both choices while a real Chromium transfer is still active."""
    before = len(jobs(root))
    with ExitStack() as sockets:
        for index, choice in ((3, "keep-download"), (5, "drift")):
            release = threading.Event() if choice == "keep-download" else None
            with fixture(sockets, index, "confirm", release=release) as (
                url,
                filename,
                payload,
            ):
                with page.context.expect_page(timeout=10000) as opened:
                    identifier = page.evaluate(
                        "url => chrome.downloads.download({url,saveAs:false})", url
                    )
                prompt = opened.value
                prompt.locator("#target").filter(has_text=filename).wait_for(
                    timeout=5000
                )
                assert prompt.locator("#target").inner_text() == url.split("?")[0]
                assert filename not in prompt.url and "part=1" not in prompt.url
                assert len(jobs(root)) == before
                assert (
                    page.evaluate(
                        "async id => (await chrome.downloads.search({id}))[0].state",
                        identifier,
                    )
                    == "in_progress"
                )
                with prompt.expect_event("close", timeout=5000):
                    prompt.locator("#" + choice).click()
                if release is not None:
                    release.set()
                item = finished_download(page, identifier, time.monotonic() + 15)
                if choice == "keep-download":
                    assert item["state"] == "complete" and item["exists"], {
                        k: item.get(k)
                        for k in (
                            "state",
                            "exists",
                            "error",
                            "danger",
                            "bytesReceived",
                            "totalBytes",
                        )
                    }
                    assert item["bytesReceived"] == len(payload)
                    assert Path(item["filename"]).read_bytes() == payload
                    assert len(jobs(root)) == before
                else:
                    assert (
                        item["state"] == "interrupted"
                        and item.get("error") == "USER_CANCELED"
                    ), (
                        item["state"],
                        item.get("error"),
                        item.get("danger"),
                        item.get("bytesReceived"),
                        diagnostics(root),
                    )
                    deadline = time.monotonic() + 10
                    while True:
                        records = jobs(root)
                        if (
                            len(records) == before + 1
                            and records[-1]["status"] == "Completed"
                        ):
                            break
                        assert time.monotonic() < deadline, "Confirmed capture stalled"
                        page.wait_for_timeout(50)
                    assert records[-1]["url"] == url
                    assert Path(records[-1]["path"]).read_bytes() == payload
    print("Verified browser retention and opt-in takeover in Chromium")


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
            browser_item = finished_download(page, identifier, time.monotonic() + 15)
            assert browser_item["state"] == "complete" and browser_item["exists"]
            page.locator("#recent").click()
            item = page.locator("#results label").filter(has_text="/recent.txt")
            item.wait_for(timeout=5000)
            assert page.locator("#send").is_disabled()
            assert len(jobs(root)) == before
            item.locator("input").check()
            assert page.locator("#later").is_checked()
            page.locator("#send").click()
            page.locator("#status").filter(has_text="sent to Drift").wait_for(
                timeout=10000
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
