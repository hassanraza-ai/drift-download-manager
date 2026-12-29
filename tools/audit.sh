#!/usr/bin/env bash
# Verify pinned Linux CI utilities before executing them. No global installation.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

fetch_tool() {
    local repository=$1 version=$2 digest=$3
    local tool=${repository##*/}
    local asset="$tool-$version-x86_64-unknown-linux-musl"
    curl --fail --silent --show-error --location --retry 3 \
        "https://github.com/$repository/releases/download/$version/$asset.tar.gz" \
        --output "$tmp/$asset.tar.gz"
    echo "$digest  $tmp/$asset.tar.gz" | sha256sum --check -
    tar --extract --gzip --file "$tmp/$asset.tar.gz" --directory "$tmp" \
        --strip-components=1 "$asset/$tool"
}

fetch_tool EmbarkStudios/cargo-deny 0.22.3 f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
fetch_tool bnjbvr/cargo-machete v0.10.1 785d381985140ffa172246d82089adeb7f2eb9c774d961c48f77a4494023afb5

python3 tools/dependencies.py
"$tmp/cargo-deny" --workspace --locked check
"$tmp/cargo-machete"
