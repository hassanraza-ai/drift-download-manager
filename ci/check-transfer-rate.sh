#!/usr/bin/env bash
set -euo pipefail

tc_bin=$(command -v tc)
sudo "$tc_bin" qdisc add dev lo root tbf rate 100mbit burst 262144 latency 50ms
trap 'sudo "$tc_bin" qdisc del dev lo root' EXIT

DRIFT_BENCH_MIB=64 DRIFT_BENCH_CONNECTION_COUNTS=4 DRIFT_BENCH_MIN_MBPS=90     cargo test --locked --release -p drift-engine --lib -j 1 segmented_http_throughput -- --ignored --test-threads=1 --nocapture
