#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
binary=$(realpath "${1:-target/release/drift}")
out=$(realpath -m "${2:-dist}")
version=$("$binary" --version | cut -d' ' -f2)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT

packaging/stage-linux.sh "$binary" "$stage/payload"
rpmbuild -bb packaging/drift.spec \
    --define "_topdir $stage/rpmbuild" \
    --define "drift_payload $stage/payload" \
    --define "drift_version $version"
mkdir -p -- "$out"
find "$stage/rpmbuild/RPMS" -name '*.rpm' -type f -exec cp -t "$out" -- {} +
