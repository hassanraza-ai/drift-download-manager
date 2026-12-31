"""Exercise Drift's AT-SPI actions under an isolated Linux display and session bus."""

import argparse
import hashlib
import http.server
import json
import uuid
import os
from pathlib import Path
import subprocess
import sqlite3
import tempfile
import threading
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib


class Source(http.server.BaseHTTPRequestHandler):
    started = threading.Event()
    repaired = threading.Event()
    valid = b"correct file"
    invalid = b"wrong file"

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
        if self.path == "/space.bin":
            self.send_response(200)
            self.send_header("Content-Length", str(6 << 20))
            self.send_header("Content-Type", "application/octet-stream")
            self.end_headers()
            try:
                for _ in range(6):
                    self.wfile.write(b"s" * (1 << 20))
            except OSError:
                pass
            return
        if self.path == "/check.bin":
            body = self.valid if self.repaired.is_set() else self.invalid
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Content-Type", "application/octet-stream")
            self.end_headers()
            self.wfile.write(body)
            return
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
        if node.get_role() == role and node.get_name() == name
    ]


def wait(root, role, name, timeout=12):
    deadline = time.monotonic() + timeout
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


def press(root, name, role=Atspi.Role.PUSH_BUTTON):
    node = wait(root, role, name)
    assert node.get_action_iface() and node.do_action(0), name
    print("Activated", name, flush=True)
    time.sleep(0.3)


def trial(root, folder, url):
    wait(root, Atspi.Role.ENTRY, "Optional list file")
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
    helper = "Enable YouTube downloads with yt-dlp"
    checkbox = wait(root, Atspi.Role.CHECK_BOX, helper)
    assert not checkbox.get_state_set().contains(Atspi.StateType.CHECKED)
    press(root, helper, Atspi.Role.CHECK_BOX)
    checkbox = wait(root, Atspi.Role.CHECK_BOX, helper)
    checkbox.clear_cache()
    assert checkbox.get_state_set().contains(Atspi.StateType.CHECKED)
    # Discard this draft preference without starting any provider.
    press(root, "Later")
    wait(root, Atspi.Role.ENTRY, "Search files and sites")
    press(root, "Site grabber")
    seed = wait(root, Atspi.Role.ENTRY, "start URL 1")
    assert seed.grab_focus()
    time.sleep(0.3)
    subprocess.run(
        ["xdotool", "type", "--delay", "10", "https://example.invalid/docs/"],
        check=True,
        timeout=10,
    )
    press(root, "Next to limits and filters")
    press(
        root, "Warn before opening links outside the offline copy", Atspi.Role.CHECK_BOX
    )
    press(root, "Review project")
    wait(root, Atspi.Role.LABEL, "External link warnings")
    press(root, "Save paused project")
    wait(
        root, Atspi.Role.LABEL, "Saved a paused project. No network requests were made."
    )
    # Populate the paused fixture from SQLite without visiting any site.
    (database,) = Path(folder).rglob("project.sqlite")
    conn = sqlite3.connect(database)
    try:
        with conn:
            assert conn.execute(
                "SELECT count(*) FROM pages WHERE state='pending'"
            ).fetchone() == (1,)
            conn.executemany(
                "INSERT INTO pages(url,depth,state,reason) VALUES(?,1,'failed','HTTP 404')",
                [
                    (
                        f"https://example.invalid/page{i}?token=private-query#private-fragment",
                    )
                    for i in range(21)
                ],
            )
        press(root, "Back to limits and filters")
        press(root, "Back to sources")
        press(root, "Load saved project from folder")
        wait(root, Atspi.Role.LABEL, "Failed pages 1–20 of 21")
        press(root, "Next failures")
        wait(root, Atspi.Role.LABEL, "https://example.invalid/page20")
        assert not any(
            "private-query" in (node.get_name() or "") for node in nodes(root)
        )
        assert conn.execute(
            "SELECT count(*) FROM pages WHERE state='failed'"
        ).fetchone() == (21,)
    finally:
        conn.close()
    press(root, "Close project window")
    print(
        "AT-SPI offline wizard, paused save and paginated failures verified", flush=True
    )
    press(root, "Add download")
    entry = wait(root, Atspi.Role.ENTRY, "Download links")
    for name in [
        "Filename for a single download",
        "File checksum",
        "HTTPS login",
        "Referrer",
        "Save to",
    ]:
        wait(root, Atspi.Role.ENTRY, name)
    for name in ["Download queue", "File collision policy"]:
        wait(root, Atspi.Role.COMBO_BOX, name)
    entry.clear_cache()
    assert entry.get_state_set().contains(Atspi.StateType.FOCUSED)
    press(root, "Browse FTP or WebDAV", Atspi.Role.TOGGLE_BUTTON)
    field = wait(root, Atspi.Role.ENTRY, "Remote folder URL")
    assert field.grab_focus()
    time.sleep(0.3)
    subprocess.run(["xdotool", "type", "--delay", "12", url], check=True, timeout=10)
    time.sleep(0.4)
    press(root, "List files")
    press(root, "Open folder   folder")
    press(root, "fixture.bin", Atspi.Role.TOGGLE_BUTTON)
    press(root, "Add 1 to link list")
    wait(root, Atspi.Role.LABEL, "Added 1 new links for review.")
    assert not Source.started.is_set()
    press(root, "Browse FTP or WebDAV", Atspi.Role.TOGGLE_BUTTON)
    press(root, "Start downloads")
    assert Source.started.wait(8), "No local request"
    press(root, "fixture.bin, Downloading", Atspi.Role.TOGGLE_BUTTON)
    press(root, "Pause")
    wait(root, Atspi.Role.TOGGLE_BUTTON, "fixture.bin, Paused")
    press(root, "Remove")
    wait(root, Atspi.Role.LABEL, "Remove 1 entries?")
    press(root, "Remove")
    wait(root, Atspi.Role.LABEL, "No downloads yet")
    print("AT-SPI add, select, pause and remove verified")


def checksum_trial(root, folder, url):
    expected = hashlib.sha256(Source.valid).hexdigest()
    actual = hashlib.sha256(Source.invalid).hexdigest()
    output = Path(folder) / "Downloads"
    press(root, "Add download")
    for name, value in [
        ("Download links", url + "check.bin"),
        ("File checksum", "sha256:" + expected),
    ]:
        field = wait(root, Atspi.Role.ENTRY, name)
        assert field.grab_focus()
        time.sleep(0.3)
        subprocess.run(
            ["xdotool", "type", "--delay", "10", value], check=True, timeout=10
        )
        time.sleep(0.2)
    press(root, "Start downloads")
    press(root, "check.bin, Needs repair", Atspi.Role.TOGGLE_BUTTON)
    wait(
        root,
        Atspi.Role.LABEL,
        f"sha256 mismatch. Expected {expected}, received {actual}. Staged file retained. Cancel and resume to restart.",
    )
    (staged,) = output.glob(".drift-*.partial/full")
    assert staged.read_bytes() == Source.invalid and not (output / "check.bin").exists()
    press(root, "Cancel")
    press(root, "Keep downloads")
    assert staged.read_bytes() == Source.invalid
    press(root, "Cancel")
    press(root, "Cancel downloads")
    wait(root, Atspi.Role.TOGGLE_BUTTON, "check.bin, Cancelled")
    assert not staged.exists()
    Source.repaired.set()
    press(root, "Resume / Retry")
    wait(root, Atspi.Role.TOGGLE_BUTTON, "check.bin, Completed")
    assert (output / "check.bin").read_bytes() == Source.valid
    print("AT-SPI checksum mismatch, retention, confirmed discard and retry verified")
    press(root, "Properties")
    press(root, "Verify checksum")
    wait(root, Atspi.Role.LABEL, "The saved file matches the expected checksum.")
    (output / "check.bin").write_bytes(Source.invalid)
    press(root, "Verify checksum")
    wait(root, Atspi.Role.LABEL, "Checksum mismatch. Do not open the file.")
    wait(root, Atspi.Role.LABEL, "sha256:" + actual)
    press(root, "Close")
    assert (output / "check.bin").read_bytes() == Source.invalid
    print(
        "AT-SPI verified match and detected post-download changes without modifying the file"
    )


def review_ssh(root, folder, python):
    fixture = Path(__file__).with_name("ssh_review_fixture.py")
    with subprocess.Popen(
        [python, "-I", fixture],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as ssh:
        try:
            port, pin = ssh.stdout.readline().split()
            address = f"sftp://127.0.0.1:{port}/file.bin"
            saved = Path(folder) / "Drift" / "known_hosts"
            press(root, "Add download")
            field = wait(root, Atspi.Role.ENTRY, "Download links")
            assert field.grab_focus()
            time.sleep(0.3)
            subprocess.run(
                ["xdotool", "type", "--delay", "12", address], check=True, timeout=10
            )
            for name in ["SSH user", "SFTP login", "Verified SSH host fingerprint"]:
                wait(root, Atspi.Role.ENTRY, name)
            press(root, "Check SSH host")
            wait(root, Atspi.Role.LABEL, pin)
            press(root, "Dismiss")
            assert not saved.exists()
            press(root, "Check SSH host")
            wait(root, Atspi.Role.LABEL, pin)
            press(root, "Trust and save this host")
            assert saved.read_text().startswith(f"[127.0.0.1]:{port} ssh-ed25519 ")
            press(root, "Check SSH host")
            wait(root, Atspi.Role.LABEL, pin)
            press(root, "Use saved fingerprint")
            press(root, "Cancel")
        finally:
            ssh.communicate("\n", timeout=5)
        assert ssh.returncode == 0
    print("AT-SPI SSH host review, dismissal, save and reuse verified")


WARNING = "Downloads paused. Free disk space or increase your storage quota to resume."
NOTICE = "Drift checks for space every 30 seconds."


def storage_setup(folder, volume, port):
    profile = Path(folder) / "Drift"
    profile.mkdir()
    output = Path(folder) / "Downloads"
    if volume:
        if (
            not volume.is_mount()
            or any(volume.iterdir())
            or volume.stat().st_uid != os.getuid()
        ):
            raise RuntimeError("Expected a fresh user-owned test mount")
        if (
            subprocess.check_output(
                ["findmnt", "-n", "-o", "FSTYPE", "--target", volume], text=True
            ).strip()
            != "tmpfs"
        ):
            raise RuntimeError("Expected a private tmpfs")
        stats = os.statvfs(volume)
        if stats.f_blocks * stats.f_frsize != 32 << 20:
            raise RuntimeError("Expected the disposable 32 MiB test volume")
        output = volume
        with (volume / "reserved-space").open("xb") as f:
            f.write(b"r" * (29 << 20))
    else:
        output.mkdir()
    job = dict(
        id=uuid.uuid4().hex,
        url=f"http://127.0.0.1:{port}/space.bin",
        name="space.bin",
        folder=str(output),
        received=0,
        total=None,
        status="Queued" if volume else "Paused",
        storage_paused=not volume,
        error="" if volume else WARNING,
    )
    settings = dict(folder=str(output), active=1, connections=2, watch_clipboard=False)
    (profile / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=[job])))
    return output / "space.bin"


def storage_trial(root, expected, volume):
    wait(root, Atspi.Role.LABEL, WARNING)
    wait(root, Atspi.Role.LABEL, NOTICE)
    wait(root, Atspi.Role.TOGGLE_BUTTON, "space.bin, Paused")
    assert not expected.exists()
    if volume:
        (volume / "reserved-space").unlink()
    wait(root, Atspi.Role.TOGGLE_BUTTON, "space.bin, Completed", timeout=60)
    assert expected.read_bytes() == b"s" * (6 << 20)
    assert not matching(root, Atspi.Role.LABEL, NOTICE)
    print(
        "AT-SPI disk warning and automatic recovery verified",
        "on constrained tmpfs" if volume else "from saved state",
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--ssh-python", help="Python interpreter with asyncssh for the SSH fixture"
    )
    storage = parser.add_mutually_exclusive_group()
    storage.add_argument(
        "--storage-restart",
        action="store_true",
        help="Recover a disk pause from a saved queue",
    )
    storage.add_argument(
        "--storage-volume", type=Path, help="Exercise a private 32 MiB tmpfs mount"
    )
    args = parser.parse_args()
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
        expected = None
        if args.storage_restart or args.storage_volume:
            expected = storage_setup(folder, args.storage_volume, server.server_port)
        app = subprocess.Popen(
            [Path(__file__).resolve().parents[1] / "target/debug/drift"], env=env
        )
        try:
            if expected is not None:
                storage_trial(root, expected, args.storage_volume)
                return
            trial(root, folder, f"http://127.0.0.1:{server.server_port}/")
            checksum_trial(root, folder, f"http://127.0.0.1:{server.server_port}/")
            if args.ssh_python:
                review_ssh(root, folder, args.ssh_python)
        finally:
            if app.poll() is None:
                app.terminate()
            app.wait(timeout=10)
            server.shutdown()


if __name__ == "__main__":
    main()
