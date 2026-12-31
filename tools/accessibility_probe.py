"""Exercise Drift's AT-SPI actions under an isolated Linux display and session bus."""

import http.server
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib


class Source(http.server.BaseHTTPRequestHandler):
    started = threading.Event()

    def log_message(self, *args):
        pass

    def do_PROPFIND(self):
        if self.headers.get("Depth") != "1" or self.path not in ("/", "/folder/"):
            return self.send_error(400)
        href, properties = (
            ("/folder/", "<collection/>")
            if self.path == "/"
            else ("/folder/fixture.bin", "")
        )
        body = f"""<multistatus xmlns="DAV:"><response><href>{href}</href>
        <propstat><prop><resourcetype>{properties}</resourcetype></prop>
        <status>HTTP/1.1 200 OK</status></propstat></response></multistatus>""".encode()
        self.send_response(207)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", "application/xml")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path != "/folder/fixture.bin":
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Length", str(16 * 1024 * 1024))
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()
        try:
            for _ in range(1024):
                self.wfile.write(b"z" * 16384)
                self.started.set()
                time.sleep(0.04)
        except OSError:
            return


def nodes(node):
    if not node:
        return
    node.clear_cache()
    yield node
    for i in range(node.get_child_count()):
        yield from nodes(node.get_child_at_index(i))


def matching(root, role, name):
    return [
        node
        for node in nodes(root)
        if node.get_role_name() == role and node.get_name() == name
    ]


def wait(root, role, name):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        try:
            found = matching(root, role, name)
            if found:
                return found[-1]
        except GLib.Error:
            pass
        time.sleep(0.1)
    raise AssertionError(
        (role, name, [(n.get_role_name(), n.get_name()[:100]) for n in nodes(root)])
    )


def press(root, name, role="button"):
    node = wait(root, role, name)
    assert node.get_action_iface() and node.do_action(0), name
    print("Activated", name, flush=True)
    time.sleep(0.3)


def trial(root, url):
    wait(root, "entry", "Optional list file")
    subprocess.run(
        [
            "xdotool",
            "search",
            "--onlyvisible",
            "--name",
            "^Drift .*Download Manager$",
            "windowfocus",
            "--sync",
            "%1",
        ],
        check=True,
        timeout=5,
    )
    press(root, "Later")
    wait(root, "entry", "Search files and sites")
    press(root, "Add download")
    entry = wait(root, "entry", "Download links")
    for name in [
        "Filename for a single download",
        "File checksum",
        "HTTPS login",
        "Referrer",
        "Save to",
    ]:
        wait(root, "entry", name)
    for name in ["Download queue", "File collision policy"]:
        wait(root, "combo box", name)
    entry.clear_cache()
    assert entry.get_state_set().contains(Atspi.StateType.FOCUSED)
    press(root, "Browse FTP or WebDAV", "toggle button")
    field = wait(root, "entry", "Remote folder URL")
    assert field.grab_focus()
    time.sleep(0.3)
    subprocess.run(["xdotool", "type", "--delay", "12", url], check=True, timeout=10)
    time.sleep(0.4)
    press(root, "List files")
    press(root, "Open folder   folder")
    press(root, "fixture.bin", "toggle button")
    press(root, "Add 1 to link list")
    wait(root, "label", "Added 1 new links for review.")
    assert not Source.started.is_set()
    press(root, "Browse FTP or WebDAV", "toggle button")
    press(root, "Start downloads")
    assert Source.started.wait(8), "No local request"
    press(root, "fixture.bin, Downloading", "toggle button")
    press(root, "Pause")
    wait(root, "toggle button", "fixture.bin, Paused")
    press(root, "Remove")
    wait(root, "label", "Remove 1 entries?")
    press(root, "Remove")
    wait(root, "label", "No downloads yet")
    print("AT-SPI add, select, pause and remove verified")


def main():
    if (
        os.environ.get("DRIFT_ISOLATED_BUS") != "1"
        or os.environ.get("GSETTINGS_BACKEND") != "memory"
    ):
        raise SystemExit(
            "Run in a disposable Xvfb and D-Bus session with in-memory settings"
        )
    with tempfile.TemporaryDirectory() as folder, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Source
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        env = dict(
            os.environ,
            HOME=folder,
            XDG_DATA_HOME=folder,
            XDG_CONFIG_HOME=folder,
            XDG_RUNTIME_DIR=folder,
            XDG_CACHE_HOME=folder,
            WINIT_UNIX_BACKEND="x11",
            LIBGL_ALWAYS_SOFTWARE="1",
            LANG="C.UTF-8",
        )
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        bus.call_sync(
            "org.a11y.Bus",
            "/org/a11y/bus",
            "org.freedesktop.DBus.Properties",
            "Set",
            GLib.Variant(
                "(ssv)",
                ("org.a11y.Status", "ScreenReaderEnabled", GLib.Variant("b", True)),
            ),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
        Atspi.init()
        root = Atspi.get_desktop(0)
        app = subprocess.Popen(
            [Path(__file__).resolve().parents[1] / "target/debug/drift"], env=env
        )
        try:
            trial(root, f"http://127.0.0.1:{server.server_port}/")
        finally:
            if app.poll() is None:
                app.terminate()
            app.wait(timeout=10)
            server.shutdown()


if __name__ == "__main__":
    main()
