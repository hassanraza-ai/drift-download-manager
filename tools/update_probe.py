"""Exercise a real two-version Linux portable upgrade using an ephemeral test publisher."""

import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def sha(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def probe(tmp):
    source = tmp / "checkout"
    source.mkdir()
    for directory in ("src", "crates"):
        shutil.copytree(ROOT / directory, source / directory)
    for name in ("Cargo.toml", "Cargo.lock", "LICENSE"):
        shutil.copy2(ROOT / name, source / name)
    key = tmp / "test.pem"
    subprocess.run(
        ["openssl", "genpkey", "-algorithm", "ED25519", "-out", key], check=True
    )
    public = subprocess.check_output(
        ["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"]
    )[-32:].hex()
    target = tmp / "target"
    env = dict(
        os.environ,
        DRIFT_UPDATE_KEY=public,
        CARGO_TARGET_DIR=str(target),
        CARGO_INCREMENTAL="0",
    )
    env.pop("DRIFT_UPDATE_FEED", None)

    def build(output):
        subprocess.run(
            ["cargo", "build", "--bin", "drift", "--locked"],
            env=env,
            cwd=source,
            check=True,
        )
        shutil.copy2(target / "debug/drift", output)

    portable = tmp / "app"
    portable.mkdir()
    (portable / "drift.portable").touch()
    app = portable / "drift"
    replacement = tmp / "next"
    manifest = tmp / "manifest"
    build(app)
    cargo = source / "Cargo.toml"
    old = tomllib.loads(cargo.read_text())["package"]["version"]
    major, minor, patch = map(int, old.split("."))
    new = f"{major}.{minor}.{patch+1}"
    cargo.write_text(
        cargo.read_text().replace(f'version = "{old}"', f'version = "{new}"')
    )
    lock = source / "Cargo.lock"
    lock.write_text(
        re.sub(
            r'(name = "drift(?:-[a-z-]+)?"\nversion = ")' + re.escape(old) + '"',
            r"\g<1>" + new + '"',
            lock.read_text(),
        )
    )
    build(replacement)
    release = {
        "format": "drift-release-v1",
        "target": f"linux-{platform.machine()}-portable",
        "channel": "stable",
        "version": new,
        "previous_version": old,
        "previous_sha256": sha(app),
        "sha256": sha(replacement),
        "size": replacement.stat().st_size,
        "expires": int(time.time()) + 3600,
        "url": "https://example.invalid/drift",
        "notes": "https://example.invalid/news",
        "min_os": "Linux (test fixture)",
    }
    data = tmp / "release.json"
    data.write_text(json.dumps(release))
    sig = subprocess.check_output(
        ["openssl", "pkeyutl", "-sign", "-inkey", key, "-rawin", "-in", data]
    )
    envelope = sig.hex().encode() + b"\n" + data.read_bytes()
    manifest.write_bytes(envelope)

    def run(*args, fail=None):
        result = subprocess.run(
            [app, *args], cwd=tmp, capture_output=True, text=True, timeout=90
        )
        if fail:
            assert result.returncode and fail in result.stderr, result
        else:
            assert result.returncode == 0, result
        return result.stdout.strip()

    job = run("add", "https://example.org/file", "--later")
    config = tmp / "settings.json"
    config.write_text('{"limits":{"global_kib":711}}')
    run("automation", "apply", config)

    def validate(version):
        assert run("--version") == "Drift " + version
        assert job in run("list")
        assert json.loads(run("automation", "list"))["limits"]["global_kib"] == 711

    validate(old)
    apply = ["update", "apply", manifest, replacement]
    with (portable / "data/queue.lock").open("r+") as lock_file:
        fcntl.flock(lock_file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        run(*apply, fail="Close Drift")
    manifest.write_bytes(envelope + b" ")
    run(*apply, fail="Invalid update signature")
    manifest.write_bytes(envelope)
    damaged = tmp / "damaged"
    damaged.write_bytes(b"too short")
    run(*apply[:-1], damaged, fail="Wrong artifact size")
    assert sha(app) == release["previous_sha256"]
    validate(old)
    print(run(*apply))
    validate(new)
    assert sha(app) == release["sha256"]
    run(*apply, fail="Already up to date")
    backup = portable / "data/updates" / release["sha256"] / "previous"
    with backup.open("r+b") as f:
        first = f.read(1)
        f.seek(0)
        f.write(bytes([first[0] ^ 1]))
    run("update", "rollback", fail="SHA-256 mismatch")
    assert sha(app) == release["sha256"]
    with backup.open("r+b") as f:
        f.write(first)
    print(run("update", "rollback"))
    assert sha(app) == release["previous_sha256"]
    validate(old)
    print("Verified queue and settings across upgrade, failure cases and rollback.")


if __name__ == "__main__":
    if platform.system() != "Linux":
        raise SystemExit("Linux only")
    with tempfile.TemporaryDirectory() as temp:
        probe(Path(temp))
