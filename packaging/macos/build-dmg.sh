#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -s) != Darwin ]] || (( $# < 1 || $# > 2 )); then
    echo "On macOS, run $0 DRIFT_BINARY [SECOND_ARCHITECTURE_BINARY]." >&2
    exit 2
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
version=$(sed -nE 's/^version = "([0-9]+\.[0-9]+\.[0-9]+)"$/\1/p' "$root/Cargo.toml")
if [[ -z $version ]]; then
    echo "Cargo.toml must provide a three-part workspace version." >&2
    exit 1
fi
if [[ -n ${DRIFT_NOTARY_PROFILE:-} && -z ${DRIFT_MACOS_SIGNING_IDENTITY:-} ]]; then
    echo "A Developer ID signing identity is required for notarization." >&2
    exit 1
fi

output=${DRIFT_PACKAGE_OUTPUT:-"$root/dist"}
mkdir -p "$output"
work=$(mktemp -d "$output/.drift-dmg.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
contents="$work/image/Drift.app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
sed "s/VERSION/$version/g" "$root/packaging/macos/Info.plist" > "$contents/Info.plist"
plutil -lint "$contents/Info.plist" >&2
install -m 644 "$root/LICENSE" "$contents/Resources/LICENSE"

executable="$contents/MacOS/drift"
if (( $# == 2 )); then
    lipo -create "$1" "$2" -output "$executable"
    lipo -verify_arch arm64 x86_64 "$executable"
else
    install -m 755 "$1" "$executable"
fi
chmod 755 "$executable"
archs=$(lipo -archs "$executable")
case "$archs" in
    arm64|x86_64) architecture=$archs ;;
    "x86_64 arm64"|"arm64 x86_64") architecture=universal ;;
    *) echo "Unsupported macOS architecture: $archs" >&2; exit 1 ;;
esac

app="$work/image/Drift.app"
identity=${DRIFT_MACOS_SIGNING_IDENTITY:--}
if [[ $identity == - ]]; then
    codesign --force --sign - "$app"
else
    codesign --force --options runtime --timestamp --sign "$identity" "$app"
fi
codesign --verify --deep --strict "$app"
ln -s /Applications "$work/image/Applications"

image="drift-$version-$architecture.dmg"
hdiutil create -quiet -fs HFS+ -format UDZO -volname Drift -srcfolder "$work/image" "$work/$image"
if [[ $identity != - ]]; then
    codesign --timestamp --sign "$identity" "$work/$image"
fi
if [[ -n ${DRIFT_NOTARY_PROFILE:-} ]]; then
    xcrun notarytool submit "$work/$image" --keychain-profile "$DRIFT_NOTARY_PROFILE" --wait >&2
    xcrun stapler staple "$work/$image" >&2
    xcrun stapler validate "$work/$image" >&2
fi
mv -f -- "$work/$image" "$output/$image"
printf '%s\n' "$output/$image"
