"""Write SHA-256 checksums in the format accepted by sha256sum --check."""

import argparse
import hashlib
from pathlib import Path


def checksum(path):
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    arguments = parser.parse_args()
    root = arguments.directory
    manifest = root / "SHA256SUMS"
    files = sorted(file for file in root.iterdir() if file.is_file() and file != manifest)
    if not files:
        parser.error("the output directory has no packages or SBOMs")
    if any(any(char in file.name for char in "\\\r\n") for file in files):
        parser.error("a filename contains a line break or backslash")
    with manifest.open("x", encoding="utf-8", newline="\n") as output:
        for file in files:
            output.write(f"{checksum(file)}  {file.name}\n")


if __name__ == "__main__":
    main()
