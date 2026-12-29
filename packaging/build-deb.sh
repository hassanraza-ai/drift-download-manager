#!/usr/bin/env bash
set -euo pipefail
umask 022

cd -- "$(dirname -- "$0")/.."
binary=$(realpath "${1:-target/release/drift}")
out=$(realpath -m "${2:-dist}")
version=$("$binary" --version | cut -d' ' -f2)
arch=$(dpkg --print-architecture)
target=$(rustc -vV | sed -n 's/^host: //p')
icon=io.github.hassanraza_ai.Drift
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
root="$stage/pkg"
doc="$root/usr/share/doc/drift"

install -Dm755 "$binary" "$root/usr/bin/drift"
install -Dm755 "$(dirname "$binary")/drift-browser-host" "$root/usr/bin/drift-browser-host"
install -d "$root/usr/lib/drift"
ln -s ../../bin/drift-browser-host "$root/usr/lib/drift/native-host"
python3 browser/package.py hosts "$root"
install -Dm644 "packaging/$icon.desktop" "$root/usr/share/applications/$icon.desktop"
install -Dm644 "packaging/$icon.Review.desktop" "$root/usr/share/applications/$icon.Review.desktop"
install -Dm644 "packaging/$icon.svg" "$root/usr/share/icons/hicolor/scalable/apps/$icon.svg"
install -Dm644 LICENSE "$doc/copyright"
cargo metadata --locked --format-version 1 --filter-platform "$target" |
    python3 packaging/licenses.py | gzip -n -9 > "$doc/third-party-licenses.gz"

mkdir -p "$stage/debian" "$root/DEBIAN" "$out"
cat > "$stage/debian/control" <<'CONTROL'
Source: drift
Section: net
Priority: optional
Maintainer: hassanraza-ai <206542284+hassanraza-ai@users.noreply.github.com>

Package: drift
Architecture: any
Description: Desktop download manager
CONTROL
shared=$(cd -- "$stage" && dpkg-shlibdeps -O -e "$root/usr/bin/drift" -e "$root/usr/bin/drift-browser-host")
dependencies=${shared#shlibs:Depends=}
installed_size=$(du -sk "$root/usr" | cut -f1)
cat > "$root/DEBIAN/control" <<CONTROL
Package: drift
Version: $version
Architecture: $arch
Section: net
Priority: optional
Maintainer: hassanraza-ai <206542284+hassanraza-ai@users.noreply.github.com>
Installed-Size: $installed_size
Depends: ${dependencies:+$dependencies, }ca-certificates, libegl1, libgl1, libwayland-client0, libx11-6, libxkbcommon0, libxkbcommon-x11-0, xdg-utils
Homepage: https://github.com/hassanraza-ai/drift-download-manager
Recommends: curl
Description: Desktop download manager for web and remote files
 Drift queues direct file links, shows transfer progress and speed, and
 supports parallel connections and resuming when the server permits it.
CONTROL
(cd -- "$root" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb --root-owner-group --build "$root" "$out/drift_${version}_${arch}.deb"
