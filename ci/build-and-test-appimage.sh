#!/usr/bin/env bash
set -euo pipefail

binary=${1:-target/release/drift}
output=${2:-dist}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
tool="$scratch/appimagetool"
runtime="$scratch/runtime"
curl --fail --location --retry 3 --output "$tool" \
    https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
curl --fail --location --retry 3 --output "$runtime" \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
printf '%s  %s\n' \
    ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 "$tool" \
    2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d "$runtime" |
    sha256sum --check
chmod +x "$tool"
export APPIMAGE_EXTRACT_AND_RUN=1
DRIFT_APPIMAGETOOL="$tool" packaging/build-appimage.sh "$binary" "$output" "$runtime"
version=$("$binary" --version)
image="$scratch/Installed Drift/Drift-${version#Drift }-x86_64.AppImage"
mkdir -p "$(dirname -- "$image")"
cp -- "$output/$(basename -- "$image")" "$image"
test "$("$image" --version)" = "$version"
"$image" --portable add https://example.test/file.zip --later
test -f "$scratch/Installed Drift/data/drift.sqlite3"
mkdir "$scratch/home"
HOME="$scratch/home" XDG_CONFIG_HOME="$scratch/home/.config" "$image" --register-browser
test -f "$scratch/home/.mozilla/native-messaging-hosts/io.github.hassanraza_ai.drift.json"
