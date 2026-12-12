#!/usr/bin/env bash
set -euo pipefail

binary=${1:-target/release/drift}
output=${2:-dist}
flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak --user install --noninteractive flathub org.freedesktop.Platform//25.08 org.freedesktop.Sdk//25.08
packaging/build-flatpak.sh "$binary" "$output"
version=$("$binary" --version)
package="$output/Drift-${version#Drift }-$(flatpak --default-arch).flatpak"
flatpak --user install --noninteractive "$package"
app=io.github.hassanraza_ai.Drift
test "$(flatpak run "$app" --version)" = "$version"
mkdir -p "$HOME/Downloads"
flatpak run "$app" add https://example.test/file.zip --later --folder "$HOME/Downloads"
test -f "$HOME/.var/app/$app/data/Drift/drift.sqlite3"
