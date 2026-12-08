"""Assemble browser extensions and Linux native messaging registrations."""

import argparse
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
            archive.writestr("manifest.json", json.dumps(manifests[browser], indent=2) + "\n")
            for file in sorted((BROWSER / "extension").iterdir()):
                archive.write(file, file.name)
        print(path)


def write_hosts(root, manifests):
    key = base64.b64decode(manifests["chrome"]["key"], validate=True)
    chrome_id = hashlib.sha256(key).hexdigest()[:32].translate(
        str.maketrans("0123456789abcdef", "abcdefghijklmnop")
    )
    firefox_id = manifests["firefox"]["browser_specific_settings"]["gecko"]["id"]
    chrome = {"allowed_origins": [f"chrome-extension://{chrome_id}/"]}
    firefox = {"allowed_extensions": [firefox_id]}
    registrations = {
        "etc/opt/chrome/native-messaging-hosts": chrome,
        "etc/chromium/native-messaging-hosts": chrome,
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("extensions", "hosts"))
    parser.add_argument("output", type=Path)
    arguments = parser.parse_args()
    manifests = load_manifests()
    if arguments.mode == "extensions":
        write_extensions(arguments.output, manifests)
    else:
        write_hosts(arguments.output, manifests)


if __name__ == "__main__":
    main()
