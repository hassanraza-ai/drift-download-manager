#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
binary=$(realpath "$1")
root=$(realpath -m "$2")
target=$(rustc -vV | sed -n 's/^host: //p')
icon=io.github.hassanraza_ai.Drift
doc="$root/usr/share/doc/drift"

install -Dm755 "$binary" "$root/usr/bin/drift"
install -Dm755 packaging/native-host "$root/usr/lib/drift/native-host"
python3 browser/package.py hosts "$root"
install -Dm644 "packaging/$icon.desktop" "$root/usr/share/applications/$icon.desktop"
install -Dm644 "packaging/$icon.svg" "$root/usr/share/icons/hicolor/scalable/apps/$icon.svg"
install -Dm644 LICENSE "$doc/copyright"
cargo metadata --locked --format-version 1 --filter-platform "$target" |
    python3 packaging/licenses.py | gzip -n -9 > "$doc/third-party-licenses.gz"
