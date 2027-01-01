"""Assemble browser extensions and native messaging registrations."""

import argparse
import tempfile
import os
import stat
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


def registration(home, binary, manifests, platform, remove):
    if platform not in ("linux", "darwin"):
        raise ValueError("Per-user registration requires Linux or macOS")
    binary = binary.resolve(strict=not remove)
    if not remove and (not binary.is_file() or not os.access(binary, os.X_OK)):
        raise ValueError("Specify an executable Drift binary")
    if platform == "linux":
        base = Path(os.environ.get("XDG_CONFIG_HOME", ""))
        if not base.is_absolute():
            base = home / ".config"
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
    script = "#!/bin/sh\nexec " + shlex.quote(str(binary)) + " --native-messaging\n"
    yield launcher, script.encode("utf8"), 0o700
    chrome, gecko = origins(manifests)
    for folder, allowed in [
        (base / name / "NativeMessagingHosts", chrome) for name in names
    ] + [(firefox, gecko)]:
        path = folder / f"{HOST}.json"
        manifest = {
            "name": HOST,
            "type": "stdio",
            "path": str(launcher),
            "description": "Drift browser download handoff",
        } | allowed
        yield path, (json.dumps(manifest, indent=2) + "\n").encode("utf8"), 0o600


def matches_registration(path, data, mode):
    """Return False for a missing file. Refuse to touch conflicting entries."""
    if not path.is_absolute() or ".." in path.parts:
        raise ValueError(f"Unsafe registration path: {path}")
    for parent in reversed(path.parents):
        # macOS provides /var and /tmp as system links under /private.
        if sys.platform == "darwin" and parent in (Path("/var"), Path("/tmp")):
            continue
        if parent.is_symlink():
            raise ValueError(f"Linked registration folder: {parent}")
    try:
        info = path.lstat()
    except FileNotFoundError:
        return False
    if (
        stat.S_ISREG(info.st_mode)
        and info.st_uid == os.getuid()
        and info.st_nlink == 1
        and stat.S_IMODE(info.st_mode) == mode
        and info.st_size == len(data)
        and path.read_bytes() == data
    ):
        return True
    raise ValueError(f"Conflicting registration. Check this file first: {path}")


def install_user(home, binary, manifests, platform, *, remove=False):
    """Check every destination before installing or removing any files."""
    entries = list(registration(home, binary, manifests, platform, remove))
    changes = [entry for entry in entries if matches_registration(*entry) == remove]
    if remove:
        # Remove browser links first and leave all profile directories intact.
        for path, data, mode in reversed(changes):
            if matches_registration(path, data, mode):
                path.unlink()
                print(path)
        return
    for path, data, mode in changes:
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        # Publish the finished file without replacing a concurrent registration.
        with tempfile.NamedTemporaryFile(dir=path.parent) as output:
            output.write(data)
            output.flush()
            os.fchmod(output.fileno(), mode)
            os.link(output.name, path)
        print(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "mode", choices=("extensions", "hosts", "install-user", "uninstall-user")
    )
    parser.add_argument("output", type=Path)
    arguments = parser.parse_args()
    manifests = load_manifests()
    if arguments.mode in ("install-user", "uninstall-user"):
        try:
            install_user(
                Path.home(),
                arguments.output,
                manifests,
                sys.platform,
                remove=arguments.mode == "uninstall-user",
            )
        except (OSError, ValueError) as error:
            parser.error(str(error))
    elif arguments.mode == "extensions":
        write_extensions(arguments.output, manifests)
    else:
        write_hosts(arguments.output, manifests)


if __name__ == "__main__":
    main()
