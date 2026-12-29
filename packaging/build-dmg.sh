#!/usr/bin/env bash
set -euo pipefail
umask 022
cd -- "$(dirname -- "$0")/.."
bin=${1:-target/release}
version=$("$bin/drift" --version | cut -d' ' -f2)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
app="$stage/Drift.app/Contents"
mkdir -p dist "$app/MacOS" "$app/Resources"
install -m755 "$bin/drift" "$bin/drift-browser-host" "$app/MacOS/"
install -m644 LICENSE "$app/Resources/"
target=$(rustc -vV | sed -n 's/^host: //p')
cargo metadata --locked --format-version 1 --filter-platform "$target" |
    python3 packaging/licenses.py > "$app/Resources/third-party-licenses.txt"
python3 - "$version" "$app" <<'PY'
from pathlib import Path
import plistlib, sys
version, folder = sys.argv[1:]
info = dict(CFBundleName="Drift", CFBundleDisplayName="Drift Download Manager",
    CFBundleIdentifier="io.github.hassanraza_ai.Drift", CFBundleVersion=version,
    CFBundleShortVersionString=version, CFBundleExecutable="drift", CFBundlePackageType="APPL",
    NSHighResolutionCapable=True)
(Path(folder)/"Info.plist").write_bytes(plistlib.dumps(info))
PY
plutil -lint "$app/Info.plist"
ln -s /Applications "$stage/Applications"
out="dist/Drift-$version-$(uname -m).dmg"
hdiutil create -ov -format UDZO -volname "Drift" -srcfolder "$stage" "$out"
hdiutil verify "$out"
