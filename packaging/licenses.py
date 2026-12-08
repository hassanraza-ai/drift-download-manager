"""Collect third-party notices for the Linux binary from Cargo metadata."""

import json
from pathlib import Path
import sys


metadata = json.load(sys.stdin)
for package in sorted(metadata["packages"], key=lambda item: (item["name"], item["version"])):
    if package["source"] is None:
        continue
    root = Path(package["manifest_path"]).parent
    notices = set()
    if package["license_file"]:
        notices.add(root / package["license_file"])
    for file in root.iterdir():
        if file.name.lower().startswith(("license", "copying", "copyright", "notice", "unlicense")):
            if file.is_dir():
                notices.update(item for item in file.rglob("*") if item.is_file())
            else:
                notices.add(file)
    for subtree in ("fonts", "third_party"):
        for file in (root / subtree).rglob("*"):
            if file.is_file() and file.name.lower().startswith(
                ("license", "copying", "copyright", "notice", "ofl", "ufl")
            ):
                notices.add(file)
    print(f'{package["name"]} {package["version"]}  {package["license"] or ""}')
    if package["repository"]:
        print(package["repository"])
    for path in sorted(notices):
        print(f"\n{path.relative_to(root)}\n{path.read_text(encoding='utf-8', errors='replace').strip()}")
    print("\n" + "=" * 72 + "\n")
