"""Validate publisher-supplied Sparkle 2 configuration before packaging."""

import base64
import os
from pathlib import Path
import plistlib
import subprocess
import sys
from urllib.parse import urlsplit

VERSION = "2.11.2"


def settings(feed, key):
    url = urlsplit(feed)
    if (
        url.scheme != "https"
        or not url.hostname
        or url.port == 0
        or url.username is not None
        or url.password is not None
        or url.query
        or url.fragment
        or any(c.isspace() or not c.isprintable() for c in feed)
        or "\\" in feed
    ):
        raise ValueError("Use a public HTTPS appcast URL without credentials or parameters")
    if len(base64.b64decode(key, validate=True)) != 32:
        raise ValueError("Expected a base64-encoded Sparkle public key")
    return dict(
        SUFeedURL=feed,
        SUPublicEDKey=key,
        SURequireSignedFeed=True,
        SURequireFeedBundleIdentifier=True,
        SUEnableAutomaticChecks=True,
        SUAutomaticallyUpdate=False,
        SUSendProfileInfo=False,
        SUScheduledCheckInterval=86400,
    )


def configure(app):
    location = os.environ.get("DRIFT_SPARKLE_DIR")
    linked = "Sparkle.framework/" in subprocess.check_output(
        ["otool", "-L", app / "MacOS/drift"], text=True
    )
    if bool(location) != linked:
        raise ValueError("Build and package Drift with the same DRIFT_SPARKLE_DIR")
    if not linked:
        if os.getenv("DRIFT_SPARKLE_FEED") or os.getenv("DRIFT_SPARKLE_KEY"):
            raise ValueError("An appcast requires the Sparkle framework")
        return
    options = settings(os.environ["DRIFT_SPARKLE_FEED"], os.environ["DRIFT_SPARKLE_KEY"])
    root = Path(location)
    framework = root / "Sparkle.framework"
    info = plistlib.loads((framework / "Resources/Info.plist").read_bytes())
    if (
        info["CFBundleIdentifier"] != "org.sparkle-project.Sparkle"
        or info["CFBundleShortVersionString"] != VERSION
    ):
        raise ValueError("Unexpected Sparkle framework")
    frameworks = app / "Frameworks"
    frameworks.mkdir()
    subprocess.run(["ditto", framework, frameworks / framework.name], check=True)
    (app / "Resources/Sparkle-LICENSE").write_bytes((root / "LICENSE").read_bytes())
    path = app / "Info.plist"
    path.write_bytes(plistlib.dumps(plistlib.loads(path.read_bytes()) | options))


if __name__ == "__main__":
    configure(Path(sys.argv[1]))
