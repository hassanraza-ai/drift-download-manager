"""Assemble browser extensions and native messaging registrations."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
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


def write_extensions(output, manifests):
    output.mkdir(parents=True, exist_ok=True)
    for browser, suffix in (("chrome", "zip"), ("firefox", "xpi")):
        path = output / f"drift-{browser}.{suffix}"
        with ZipFile(path, "w", ZIP_DEFLATED) as archive:
            archive.writestr("manifest.json", json.dumps(manifests[browser], indent=2) + "\n")
            for file in sorted((BROWSER / "extension").iterdir()):
                archive.write(file, file.name)
        print(path)


def write_hosts(root, manifests, app=None):
    key = base64.b64decode(manifests["chrome"]["key"], validate=True)
    chrome_id = hashlib.sha256(key).hexdigest()[:32].translate(
        str.maketrans("0123456789abcdef", "abcdefghijklmnop")
    )
    firefox_id = manifests["firefox"]["browser_specific_settings"]["gecko"]["id"]
    chrome = {"allowed_origins": [f"chrome-extension://{chrome_id}/"]}
    firefox = {"allowed_extensions": [firefox_id]}
    if app is None:
        host_path = HOST_PATH
        registrations = {
            "etc/opt/chrome/native-messaging-hosts": chrome,
            "etc/chromium/native-messaging-hosts": chrome,
            "usr/lib/mozilla/native-messaging-hosts": firefox,
        }
    else:
        host_path = str(write_macos_launcher(root, app))
        registrations = {
            "Google/Chrome/NativeMessagingHosts": chrome,
            "Google/ChromeForTesting/NativeMessagingHosts": chrome,
            "Chromium/NativeMessagingHosts": chrome,
            "Microsoft Edge/NativeMessagingHosts": chrome,
            "Mozilla/NativeMessagingHosts": firefox,
        }
    for directory, allowed in registrations.items():
        path = root / directory / f"{HOST}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        manifest = {
            "name": HOST,
            "description": "Drift browser download handoff",
            "path": host_path,
            "type": "stdio",
        } | allowed
        path.write_text(json.dumps(manifest, indent=2) + "\n")



def write_macos_launcher(root, app):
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
    parser.add_argument("mode", choices=("extensions", "hosts", "macos-hosts"))
    parser.add_argument("output", type=Path)
    parser.add_argument("--app", type=Path, help="executable Drift binary for macos-hosts")
    arguments = parser.parse_args()
    if (arguments.mode == "macos-hosts") != (arguments.app is not None):
        parser.error("macos-hosts requires --app")
    manifests = load_manifests()
    if arguments.mode == "extensions":
        write_extensions(arguments.output, manifests)
    else:
        write_hosts(arguments.output, manifests, arguments.app)


if __name__ == "__main__":
    main()
