"""Sign a Drift update manifest with an offline Ed25519 release key."""

import argparse
import base64
import json
from pathlib import Path
import subprocess
import tempfile


MAX_DOCUMENT = 128 * 1024
ED25519_PUBLIC_KEY_PREFIX = bytes.fromhex("302a300506032b6570032100")


def run_openssl(*arguments):
    return subprocess.run(
        ["openssl", *arguments], check=True, stdout=subprocess.PIPE
    ).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("key", type=Path, help="Ed25519 private key in PEM format")
    parser.add_argument("manifest", type=Path)
    parser.add_argument("output", type=Path, help="new file for the signed update envelope")
    arguments = parser.parse_args()

    public = run_openssl("pkey", "-in", str(arguments.key), "-pubout", "-outform", "DER")
    key = public.removeprefix(ED25519_PUBLIC_KEY_PREFIX)
    if len(key) != 32 or len(key) == len(public):
        parser.error("the signing key must be an Ed25519 key")

    with arguments.manifest.open("rb") as source:
        document = source.read(MAX_DOCUMENT + 1)
    if len(document) > MAX_DOCUMENT:
        parser.error("update manifest exceeds 128 KiB")
    manifest = json.loads(document)
    if not isinstance(manifest, dict) or manifest.get("schema") != 1:
        parser.error("the update manifest must use schema 1")

    with tempfile.TemporaryDirectory(prefix="drift-update-") as directory:
        payload = Path(directory) / "manifest.json"
        payload.write_bytes(document)
        signature = run_openssl(
            "pkeyutl", "-sign", "-rawin", "-inkey", str(arguments.key), "-in", str(payload)
        )
    if len(signature) != 64:
        parser.error("unexpected Ed25519 signature length")
    envelope = json.dumps(
        {
            "manifest": base64.b64encode(document).decode("ascii"),
            "signature": base64.b64encode(signature).decode("ascii"),
        },
        separators=(",", ":"),
    ).encode("ascii") + b"\n"
    if len(envelope) > MAX_DOCUMENT:
        parser.error("the signed document exceeds 128 KiB")
    with arguments.output.open("xb") as output:
        output.write(envelope)
    print(base64.b64encode(key).decode("ascii"))


if __name__ == "__main__":
    main()
