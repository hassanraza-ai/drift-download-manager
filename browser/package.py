"""Assemble browser extensions and native messaging registrations."""

import argparse
import tempfile
import os
import sys
import shlex
import base64
import hashlib
import json
from pathlib import Path
import re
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
            archive.writestr(
                "manifest.json", json.dumps(manifests[browser], indent=2) + "\n"
            )
            for file in sorted((BROWSER / "extension").iterdir()):
                archive.write(file, file.name)
        print(path)


def origins(manifests):
    key = base64.b64decode(manifests["chrome"]["key"], validate=True)
    chrome_id = (
        hashlib.sha256(key)
        .hexdigest()[:32]
        .translate(str.maketrans("0123456789abcdef", "abcdefghijklmnop"))
    )
    firefox_id = manifests["firefox"]["browser_specific_settings"]["gecko"]["id"]
    chrome = {"allowed_origins": [f"chrome-extension://{chrome_id}/"]}
    firefox = {"allowed_extensions": [firefox_id]}
    return chrome, firefox


def write_hosts(root, manifests):
    chrome, firefox = origins(manifests)
    registrations = {
        "etc/opt/chrome/native-messaging-hosts": chrome,
        "etc/chromium/native-messaging-hosts": chrome,
        "etc/opt/edge/native-messaging-hosts": chrome,
        "etc/brave/native-messaging-hosts": chrome,
        "usr/lib/mozilla/native-messaging-hosts": firefox,
    }
    for directory, allowed in registrations.items():
        path = root / directory / f"{HOST}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        manifest = {
            "name": HOST,
            "description": "Drift browser download handoff",
            "path": HOST_PATH,
            "type": "stdio",
        } | allowed
        path.write_text(json.dumps(manifest, indent=2) + "\n")


def install_user(home, binary, manifests, platform):
    """Write a per-user launcher and native host manifests on Unix."""
    if platform not in ("linux", "darwin"):
        raise ValueError("Per-user registration requires Linux or macOS")
    binary = binary.resolve(strict=True)
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise ValueError("Specify an executable Drift binary")
    if platform == "linux":
        base = Path(os.environ.get("XDG_CONFIG_HOME", home / ".config"))
        names = [
            "google-chrome",
            "chromium",
            "microsoft-edge",
            "BraveSoftware/Brave-Browser",
            "opera",
        ]
        firefox = home / ".mozilla/native-messaging-hosts"
    else:
        base = home / "Library/Application Support"
        names = [
            "Google/Chrome",
            "Chromium",
            "Microsoft Edge",
            "BraveSoftware/Brave-Browser",
            "com.operasoftware.Opera",
        ]
        firefox = base / "Mozilla/NativeMessagingHosts"
    launcher = base / "Drift/native-host"
    launcher.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    script = "#!/bin/sh\nexec " + shlex.quote(str(binary)) + " --native-messaging\n"
    atomic_write(launcher, script, 0o700)
    chrome, gecko = origins(manifests)
    for folder, allowed in [
        (base / name / "NativeMessagingHosts", chrome) for name in names
    ] + [(firefox, gecko)]:
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        path = folder / f"{HOST}.json"
        manifest = {
            "name": HOST,
            "type": "stdio",
            "path": str(launcher),
            "description": "Drift browser download handoff",
        } | allowed
        atomic_write(path, json.dumps(manifest, indent=2) + "\n", 0o600)
        print(path)


def atomic_write(path, data, mode):
    with tempfile.NamedTemporaryFile(
        dir=path.parent, mode="w", encoding="utf8", delete=False
    ) as output:
        output.write(data)
        os.fchmod(output.fileno(), mode)
    Path(output.name).replace(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("extensions", "hosts", "install-user"))
    parser.add_argument("output", type=Path)
    arguments = parser.parse_args()
    manifests = load_manifests()
    if arguments.mode == "install-user":
        install_user(Path.home(), arguments.output, manifests, sys.platform)
    elif arguments.mode == "extensions":
        write_extensions(arguments.output, manifests)
    else:
        write_hosts(arguments.output, manifests)


if __name__ == "__main__":
    main()
