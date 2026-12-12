#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
binary=$(realpath "${1:-"$root/target/release/drift"}")
mkdir -p "${2:-"$root/dist"}"
output=$(realpath "${2:-"$root/dist"}")
tool=${DRIFT_APPIMAGETOOL:-appimagetool}
tool_options=(--no-appstream --mksquashfs-opt=-processors --mksquashfs-opt=1)
if [[ -n ${3:-} ]]; then
    tool_options+=(--runtime-file "$3")
fi
case "$(uname -m)" in
    x86_64|aarch64) architecture=$(uname -m) ;;
    *) echo "Build the AppImage on x86_64 or aarch64 Linux." >&2; exit 1 ;;
esac
version=$("$binary" --version | cut -d' ' -f2)
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "The Drift executable did not report a package version." >&2
    exit 1
fi

staging=$(mktemp -d "$output/.drift-appimage.XXXXXXXX")
trap 'rm -rf -- "$staging"' EXIT
appdir="$staging/Drift.AppDir"
icon=io.github.hassanraza_ai.Drift
install -Dm755 "$root/packaging/linux-appimage-run" "$appdir/AppRun"
install -Dm755 "$binary" "$appdir/usr/bin/drift"
install -Dm644 "$root/LICENSE" "$appdir/usr/share/doc/drift/copyright"
install -Dm644 "$root/packaging/$icon.desktop" "$appdir/$icon.desktop"
install -Dm644 "$root/packaging/$icon.svg" "$appdir/$icon.svg"
install -Dm644 "$root/packaging/$icon.metainfo.xml" "$appdir/usr/share/metainfo/$icon.metainfo.xml"
for source in package.py chrome.json firefox.json; do
    install -Dm644 "$root/browser/$source" "$appdir/usr/lib/drift/$source"
done
install -Dm644 "$root/Cargo.toml" "$appdir/usr/lib/Cargo.toml"
ln -s "$icon.svg" "$appdir/.DirIcon"

package="Drift-$version-$architecture.AppImage"
ARCH=$architecture VERSION=$version "$tool" "${tool_options[@]}" "$appdir" "$staging/$package"
mv -- "$staging/$package" "$output/$package"
