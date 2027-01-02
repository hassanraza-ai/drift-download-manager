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
    requested = threading.Event()
    repaired = threading.Event()
    valid = b"correct file"
    invalid = b"wrong file"

    def parse_request(self):
        self.requested.set()
        return super().parse_request()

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


def speech(node, *expected):
    # Orca 48's real presentation generator, without starting a synthesizer.
    # Ignore surrounding context so a nearby label cannot satisfy this test.
    from orca import script_manager

    script = script_manager.get_manager().get_script(node.get_application())
    utterance = script.speech_generator.generate_speech(node, includeContext=False)

    def words(items):
        for item in items:
            if isinstance(item, str):
                yield item
            elif isinstance(item, (tuple, list)):
                yield from words(item)

    text = list(words(utterance))
    name = node.get_name()
    assert name and name in text, (name, text)
    assert all(word in text for word in expected), (expected, text)
    print("Orca", name, *expected, flush=True)


def tab_to(root, key, name, role):
    subprocess.run(["xdotool", "key", key], check=True, timeout=5)
    node = wait(root, role, name)
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        node.clear_cache()
        if node.get_state_set().contains(Atspi.StateType.FOCUSED):
            speech(node, "entry" if role == Atspi.Role.ENTRY else "button")
            return
        time.sleep(0.1)
    raise AssertionError(f"{key} did not focus {name}")


def focus_desktop():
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


def settings_trial(root, env):
    binary = Path(__file__).resolve().parents[1] / "target/debug/drift"

    def cli(*args):
        return subprocess.check_output(
            [binary, *args], env=env, timeout=5, text=True
        ).strip()

    def show(name):
        press(root, name, Atspi.Role.TOGGLE_BUTTON)

    def checked(name):
        node = wait(root, Atspi.Role.CHECK_BOX, name)
        node.clear_cache()
        return node.get_state_set().contains(Atspi.StateType.CHECKED)

    wait(root, Atspi.Role.ENTRY, "Optional list file")
    press(root, "Later")
    press(root, "Settings")
    show("Browser capture")
    assert checked("Browser capture")
    press(root, "Browser capture", Atspi.Role.CHECK_BOX)
    assert cli("browser-capture", "status") == "disabled"
    show("All downloads")
    assert checked("Detect links on the clipboard")
    press(root, "Detect links on the clipboard", Atspi.Role.CHECK_BOX)
    for label in [
        "Connections",
        "Proxy",
        "Site logins",
        "Category",
        "Save to",
        "Schedules",
        "Site grabber",
        "Notifications and sounds",
        "Shared limits",
        "Advanced",
        "About and updates",
        "Privacy and diagnostics",
        "Desktop integration",
        "All downloads",
    ]:
        show(label)
    assert not checked("Detect links on the clipboard")
    assert json.loads(cli("settings", "show"))["watch_clipboard"] is True
    press(root, "Save settings")
    wait(root, Atspi.Role.ENTRY, "Search files and sites")
    assert json.loads(cli("settings", "show"))["watch_clipboard"] is False
    press(root, "Settings")
    show("Browser capture")
    assert not checked("Browser capture")
    press(root, "Browser capture", Atspi.Role.CHECK_BOX)
    show("All downloads")
    press(root, "Detect links on the clipboard", Atspi.Role.CHECK_BOX)
    press(root, "Cancel")
    assert cli("browser-capture", "status") == "enabled"
    assert json.loads(cli("settings", "show"))["watch_clipboard"] is False
    press(root, "Settings")
    patch = Path(env["HOME"]) / "change.json"
    patch.write_text('{"active": 3}')
    cli("settings", "apply", str(patch))
    press(root, "Save settings")
    wait(
        root,
        Atspi.Role.LABEL,
        "Settings changed elsewhere. Reopen Settings before saving.",
    )
    assert json.loads(cli("settings", "show"))["active"] == 3
    press(root, "Cancel")
    patch.write_text(
        json.dumps(
            {
                "language": "fr",
                "shortcuts": {"New download": "Ctrl+Shift+D"},
                "history_views": {"all": {"site": True}},
            }
        )
    )
    cli("settings", "apply", str(patch))
    wait(root, Atspi.Role.PUSH_BUTTON, "Paramètres")
    wait(root, Atspi.Role.PUSH_BUTTON, "Site")
    wait(root, Atspi.Role.LABEL, "Ctrl+Shift+D  Ajouter un fichier")
    focus_desktop()
    subprocess.run(["xdotool", "key", "ctrl+shift+d"], check=True, timeout=5)
    wait(root, Atspi.Role.ENTRY, "Liens de téléchargement")
    print("Verified French controls, saved site column and the remapped Add shortcut")
    print(
        "Verified settings pages, immediate global capture, draft retention, save, cancellation and conflict handling"
    )


def trial(root, folder, url, orca=False):
    wait(root, Atspi.Role.ENTRY, "Optional list file")
    focus_desktop()
    if orca:
        speech(wait(root, Atspi.Role.ENTRY, "Optional list file"), "entry")
    helper = "Enable YouTube downloads with yt-dlp"
    checkbox = wait(root, Atspi.Role.CHECK_BOX, helper)
    if orca:
        speech(checkbox, "check box", "not checked")
    assert not checkbox.get_state_set().contains(Atspi.StateType.CHECKED)
    press(root, helper, Atspi.Role.CHECK_BOX)
    checkbox = wait(root, Atspi.Role.CHECK_BOX, helper)
    checkbox.clear_cache()
    if orca:
        speech(checkbox, "check box", "checked")
    assert checkbox.get_state_set().contains(Atspi.StateType.CHECKED)
    # Discard this draft preference without starting any provider.
    press(root, "Later")
    wait(root, Atspi.Role.ENTRY, "Search files and sites")
    if orca:
        speech(wait(root, Atspi.Role.PUSH_BUTTON, "Add download"), "button")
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
    if orca:
        speech(entry, "entry")
        button = Atspi.Role.PUSH_BUTTON
        tab_to(root, "Tab", "Paste from clipboard", button)
        tab_to(root, "Tab", "Expand batch", button)
        tab_to(root, "shift+Tab", "Paste from clipboard", button)
        tab_to(root, "shift+Tab", "Download links", Atspi.Role.ENTRY)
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
    if orca:
        speech(wait(root, Atspi.Role.PUSH_BUTTON, "Pause"), "button")
    press(root, "Pause")
    wait(root, Atspi.Role.TOGGLE_BUTTON, "fixture.bin, Paused")
    if orca:
        speech(
            wait(root, Atspi.Role.TOGGLE_BUTTON, "fixture.bin, Paused"), "toggle button"
        )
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


def launch_trial(root, folder, env, port):
    """Run installed desktop entries under a private XDG configuration."""
    import shutil
    import signal
    import urllib.parse

    base = Path(folder)
    repo = Path(__file__).resolve().parents[1]
    prefix = base / "Drift test & 100%"
    prefix.mkdir()
    binary = prefix / "drift"
    shutil.copy2(repo / "target/debug/drift", binary)
    env["PATH"] = str(prefix) + os.pathsep + env["PATH"]
    os.environ.update(env)
    app_id = "io.github.hassanraza_ai.Drift"
    entry = base / "autostart" / (app_id + ".desktop")

    def startup(verb):
        return subprocess.check_output(
            [binary, "startup", verb], env=env, text=True, timeout=10
        ).strip()

    def launch(path, urls):
        info = Gio.DesktopAppInfo.new_from_filename(str(path))
        assert info, path
        pids = []
        assert info.launch_uris_as_manager(
            urls,
            None,
            GLib.SpawnFlags.SEARCH_PATH | GLib.SpawnFlags.DO_NOT_REAP_CHILD,
            None,
            None,
            lambda app, pid, *_: pids.append(pid),
            None,
        )
        (pid,) = pids
        return pid

    def reap(pid, terminate=False):
        if terminate:
            os.kill(pid, signal.SIGTERM)
        deadline = time.monotonic() + 9
        while time.monotonic() < deadline:
            child, status = os.waitpid(pid, os.WNOHANG)
            if child:
                if not terminate:
                    assert os.waitstatus_to_exitcode(status) == 0, status
                return
            time.sleep(0.05)
        os.kill(pid, signal.SIGKILL)
        os.waitpid(pid, 0)
        raise AssertionError("Desktop launcher did not exit")

    assert startup("status") == "not registered" and not entry.exists()
    assert startup("enable") == "registered"
    assert startup("status") == "registered"
    assert entry.stat().st_mode & 0o777 == 0o600
    current = entry.read_text(encoding="utf-8")
    legacy = current.replace("Exec=/usr/bin/env -- ", "Exec=")
    assert legacy != current
    entry.write_text(legacy, encoding="utf-8")
    assert startup("status") == "registered"
    assert startup("disable") == "not registered" and not entry.exists()
    assert startup("enable") == "registered"
    assert entry.read_text(encoding="utf-8") == current
    # Use GLib's actual argument parser, including spaces and percent signs.
    desktop = launch(entry, [])
    try:
        wait(root, Atspi.Role.ENTRY, "Optional list file")
        press(root, "Later")
        wait(root, Atspi.Role.ENTRY, "Search files and sites")
        assert startup("disable") == "not registered" and not entry.exists()
        assert startup("status") == "not registered"
        print("GIO login launch, persisted preference and removal verified", flush=True)
        page = f"http://127.0.0.1:{port}/manual.pdf?part=one&format=pdf"
        shortcut = prefix / "Sample link.url"
        shortcut.write_text("[InternetShortcut]\nURL=" + page + "\n", encoding="utf-8")
        for suffix, arg in [
            (".Review", shortcut.as_uri()),
            ("", "drift://add?" + urllib.parse.urlencode({"url": page})),
        ]:
            launcher = repo / "packaging" / (app_id + suffix + ".desktop")
            reap(launch(launcher, [arg]))
            field = wait(root, Atspi.Role.ENTRY, "Download links")
            assert Atspi.Text.get_text(field, 0, -1) == page
            press(root, "Cancel")
            wait(root, Atspi.Role.ENTRY, "Search files and sites")
            assert not Source.requested.is_set(), "Review unexpectedly fetched a URL"
        print(
            "Both packaged launchers opened exact URLs for review without a request",
            flush=True,
        )
    finally:
        reap(desktop, terminate=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--ssh-python", help="Python interpreter with asyncssh for the SSH fixture"
    )
    storage = parser.add_mutually_exclusive_group()
    storage.add_argument(
        "--settings",
        action="store_true",
        help="Check settings pages and local CLI interaction",
    )
    storage.add_argument(
        "--orca", action="store_true", help="Check English speech strings with Orca 48"
    )
    storage.add_argument(
        "--launchers",
        action="store_true",
        help="Exercise XDG startup and both packaged desktop files",
    )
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
        if args.orca:
            # Orca 48 initializes the script registry before preferences.
            from orca import script_manager, settings_manager  # noqa: F401

            settings_manager.get_manager().activate(os.path.join(folder, "orca"))
        root = Atspi.get_desktop(0)
        if args.launchers:
            launch_trial(root, folder, env, server.server_port)
            return
        expected = None
        if args.storage_restart or args.storage_volume:
            expected = storage_setup(folder, args.storage_volume, server.server_port)
        app = subprocess.Popen(
            [Path(__file__).resolve().parents[1] / "target/debug/drift"], env=env
        )
        try:
            if args.settings:
                settings_trial(root, env)
                return
            if expected is not None:
                storage_trial(root, expected, args.storage_volume)
                return
            trial(root, folder, f"http://127.0.0.1:{server.server_port}/", args.orca)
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
