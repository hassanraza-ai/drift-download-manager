"""Assemble browser extensions and native messaging registrations."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import sys
from zipfile import ZIP_DEFLATED, ZipFile

BROWSER = Path(__file__).resolve().parent
HOST = "io.github.hassanraza_ai.drift"
HOST_PATH = "/usr/lib/drift/native-host"


def load_manifests():
    cargo = (BROWSER.parent / "Cargo.toml").read_text()
    version = re.search(r'^version = "([^"]+)"$', cargo, flags=re.MULTILINE).group(1)
    manifests = {
        browser: json.loads((BROWSER / f"{browser}.json").read_text())
        for browser in ("chrome", "firefox")
    }
    if any(manifest["version"] != version for manifest in manifests.values()):
        raise ValueError("Both extension versions must match Cargo.toml.")
    return manifests


def write_linux_user_hosts(root, app, manifests):
    if not sys.platform.startswith("linux"):
        raise ValueError("Linux browser registration must run on Linux.")
    chrome, firefox = native_permissions(manifests)
    data = xdg_directory("XDG_DATA_HOME", root / ".local/share")
    config = xdg_directory("XDG_CONFIG_HOME", root / ".config")
    host = write_posix_launcher(data, app)
    for browser in ("google-chrome", "google-chrome-for-testing", "chromium", "microsoft-edge"):
        write_host_manifest(config / browser / "NativeMessagingHosts" / f"{HOST}.json", str(host), chrome)
    write_host_manifest(root / ".mozilla/native-messaging-hosts" / f"{HOST}.json", str(host), firefox)


def xdg_directory(variable, default):
    value = Path(os.environ.get(variable, ""))
    return value if value.is_absolute() else default


def write_extensions(output, manifests):
    output.mkdir(parents=True, exist_ok=True)
    for browser, suffix in (("chrome", "zip"), ("firefox", "xpi")):
        path = output / f"drift-{browser}.{suffix}"
        with ZipFile(path, "w", ZIP_DEFLATED) as archive:
            archive.writestr("manifest.json", json.dumps(manifests[browser], indent=2) + "\n")
            for file in sorted((BROWSER / "extension").iterdir()):
                archive.write(file, file.name)
        print(path)


def native_permissions(manifests):
    key = base64.b64decode(manifests["chrome"]["key"], validate=True)
    chrome_id = hashlib.sha256(key).hexdigest()[:32].translate(
        str.maketrans("0123456789abcdef", "abcdefghijklmnop")
    )
    firefox_id = manifests["firefox"]["browser_specific_settings"]["gecko"]["id"]
    chrome = {"allowed_origins": [f"chrome-extension://{chrome_id}/"]}
    firefox = {"allowed_extensions": [firefox_id]}
    return chrome, firefox


def write_host_manifest(path, host_path, permissions):
    path.parent.mkdir(parents=True, exist_ok=True)
    manifest = {
        "name": HOST,
        "description": "Drift browser download handoff",
        "path": host_path,
        "type": "stdio",
    } | permissions
    path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def write_windows_manifests(output, manifests):
    chrome, firefox = native_permissions(manifests)
    for family, allowed in (("chromium", chrome), ("firefox", firefox)):
        write_host_manifest(output / f"{family}-native-host.json", "drift-browser-host.exe", allowed)


def write_hosts(root, manifests, app=None, windows=False):
    chrome, firefox = native_permissions(manifests)
    registry = {}
    if windows:
        if os.name != "nt":
            raise ValueError("Windows browser registration must run on Windows.")
        import winreg

        app = app.resolve()
        host = app.with_name("drift-browser-host.exe")
        if app.name.lower() != "drift.exe" or not app.is_file() or not host.is_file():
            raise ValueError("Keep drift.exe and drift-browser-host.exe in the same directory.")
        host_path = str(host)
        registrations = {"chromium": chrome, "firefox": firefox}
        registry = {
            "chromium": (r"Google\Chrome", "Chromium", r"Microsoft\Edge"),
            "firefox": ("Mozilla",),
        }
    elif app is None:
        host_path = HOST_PATH
        registrations = {
            "etc/opt/chrome/native-messaging-hosts": chrome,
            "etc/chromium/native-messaging-hosts": chrome,
            "usr/lib/mozilla/native-messaging-hosts": firefox,
        }
    else:
        host_path = str(write_posix_launcher(root, app))
        registrations = {
            "Google/Chrome/NativeMessagingHosts": chrome,
            "Google/ChromeForTesting/NativeMessagingHosts": chrome,
            "Chromium/NativeMessagingHosts": chrome,
            "Microsoft Edge/NativeMessagingHosts": chrome,
            "Mozilla/NativeMessagingHosts": firefox,
        }
    for directory, allowed in registrations.items():
        path = root / directory / f"{HOST}.json"
        write_host_manifest(path, host_path, allowed)
        for browser in registry.get(directory, ()):
            key = rf"Software\{browser}\NativeMessagingHosts\{HOST}"
            with winreg.CreateKeyEx(winreg.HKEY_CURRENT_USER, key, access=winreg.KEY_WRITE | winreg.KEY_WOW64_32KEY) as entry:
                winreg.SetValueEx(entry, "", 0, winreg.REG_SZ, str(path.resolve()))



def write_posix_launcher(root, app):
    app = app.resolve()
    if not app.is_file() or not os.access(app, os.X_OK):
        raise ValueError(f"Drift binary is missing or not executable: {app}")
    host = root.resolve() / "Drift" / "native-host"
    host.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    temporary = host.with_suffix(".tmp")
    temporary.write_text(f"#!/bin/sh\nexec {shlex.quote(str(app))} --native-messaging \"$@\"\n")
    temporary.chmod(0o700)
    temporary.replace(host)
    return host


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("extensions", "hosts", "macos-hosts", "linux-user-hosts", "windows-hosts", "windows-manifests"))
    parser.add_argument("output", type=Path)
    parser.add_argument("--app", type=Path, help="executable Drift binary for user registration")
    arguments = parser.parse_args()
    if (arguments.mode in {"macos-hosts", "linux-user-hosts", "windows-hosts"}) != (arguments.app is not None):
        parser.error("macos-hosts, linux-user-hosts and windows-hosts require --app")
    manifests = load_manifests()
    if arguments.mode == "extensions":
        write_extensions(arguments.output, manifests)
    elif arguments.mode == "windows-manifests":
        write_windows_manifests(arguments.output, manifests)
    elif arguments.mode == "linux-user-hosts":
        write_linux_user_hosts(arguments.output, arguments.app, manifests)
    else:
        write_hosts(arguments.output, manifests, arguments.app, arguments.mode == "windows-hosts")


if __name__ == "__main__":
    main()
