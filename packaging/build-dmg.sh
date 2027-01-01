#!/usr/bin/env bash
set -euo pipefail
umask 022
cd -- "$(dirname -- "$0")/.."
bin=${1:-target/release}
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -1)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
app="$stage/Drift.app/Contents"
mkdir -p dist "$app/MacOS" "$app/Resources"
install -m755 "$bin/drift" "$bin/drift-browser-host" "$app/MacOS/"
install -m644 LICENSE "$app/Resources/"
target=$(rustc -vV | sed -n 's/^host: //p')
cargo metadata --locked --format-version 1 --filter-platform "$target" |
    python3 packaging/licenses.py > "$app/Resources/third-party-licenses.txt"
review="$stage/Review Link in Drift.app/Contents"
mkdir -p "$review/MacOS"
MACOSX_DEPLOYMENT_TARGET=12.0 xcrun swiftc -parse-as-library -swift-version 5 -O packaging/Review.swift -o "$review/MacOS/Review"
python3 - "$version" "$app" "$review" <<'PY'
from pathlib import Path
import plistlib, sys
version, folder, review = sys.argv[1:]
info = dict(CFBundleName="Drift", CFBundleDisplayName="Drift Download Manager",
    CFBundleIdentifier="io.github.hassanraza_ai.Drift", CFBundleVersion=version,
    CFBundleShortVersionString=version, CFBundleExecutable="drift", CFBundlePackageType="APPL",
    NSHighResolutionCapable=True)
(Path(folder)/"Info.plist").write_bytes(plistlib.dumps(info))
info.update(CFBundleName="Review Link in Drift", CFBundleDisplayName="Review Link in Drift",
    CFBundleIdentifier="io.github.hassanraza_ai.Drift.Review", CFBundleExecutable="Review",
    LSMinimumSystemVersion="12.0",
    CFBundleURLTypes=[dict(CFBundleURLName="Drift",CFBundleURLSchemes=["drift"],CFBundleTypeRole="Viewer")],
    CFBundleDocumentTypes=[dict(CFBundleTypeName="Web shortcut", CFBundleTypeRole="Viewer",
        LSHandlerRank="Alternate",CFBundleTypeExtensions=["webloc","url"])])
(Path(review)/"Info.plist").write_bytes(plistlib.dumps(info))
PY
python3 packaging/sparkle_config.py "$app"
[[ "$("$app/MacOS/drift" --version)" == "Drift $version" ]]
plutil -lint "$app/Info.plist" "$review/Info.plist"
ln -s /Applications "$stage/Applications"
out="dist/Drift-$version-$(uname -m).dmg"
hdiutil create -ov -format UDZO -volname "Drift" -srcfolder "$stage" "$out"
hdiutil verify "$out"
