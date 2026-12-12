#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
binary=$(realpath "${1:-"$root/target/release/drift"}")
mkdir -p "${2:-"$root/dist"}"
output=$(realpath "${2:-"$root/dist"}")
version=$("$binary" --version)
version=${version#Drift }
if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "The Drift executable did not report a package version." >&2
    exit 1
fi

app_id=io.github.hassanraza_ai.Drift
architecture=$(flatpak --default-arch)
staging=$(mktemp -d "$output/.drift-flatpak.XXXXXXXX")
trap 'rm -rf -- "$staging"' EXIT
app="$staging/app"
repo="$staging/repo"
flatpak build-init --arch="$architecture" "$app" "$app_id" org.freedesktop.Sdk org.freedesktop.Platform 25.08
install -Dm755 "$binary" "$app/files/bin/drift"
install -Dm644 "$root/LICENSE" "$app/files/share/licenses/drift/LICENSE"
install -Dm644 "$root/packaging/$app_id.desktop" "$app/files/share/applications/$app_id.desktop"
install -Dm644 "$root/packaging/$app_id.metainfo.xml" "$app/files/share/metainfo/$app_id.metainfo.xml"
install -Dm644 "$root/packaging/$app_id.svg" "$app/files/share/icons/hicolor/scalable/apps/$app_id.svg"
flatpak build-finish \
    --command=drift --share=network --share=ipc \
    --socket=wayland --socket=fallback-x11 --device=dri \
    --filesystem=xdg-download --talk-name=org.freedesktop.Notifications \
    "$app"
flatpak build-export --arch="$architecture" "$repo" "$app" stable
bundle="Drift-$version-$architecture.flatpak"
flatpak build-bundle --arch="$architecture" \
    --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$repo" "$staging/$bundle" "$app_id" stable
mv -- "$staging/$bundle" "$output/$bundle"
