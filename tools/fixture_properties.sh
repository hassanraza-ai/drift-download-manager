#!/usr/bin/env bash
# Offline generated fixture properties. No browser, network or media subprocesses.
set -eu
cd "$(dirname "$0")/.."
export CARGO_PROFILE_DEV_DEBUG=0
cargo +nightly fetch --locked --manifest-path fuzz/Cargo.toml --target "$(rustc +nightly -vV | sed -n 's/^host: //p')"
export CARGO_NET_OFFLINE=true
for target in filenames frames manifests; do
  mkdir -p "fuzz/corpus/$target"
  cargo +nightly fuzz run --dev -s none "$target" "fuzz/corpus/$target" "fuzz/seeds/$target" -- -runs="${RUNS:-2048}" -max_len=4096 -seed=20261231
done
