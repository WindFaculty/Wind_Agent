#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo fmt -p windagent-gateway -- --check
cargo clippy -p windagent-gateway --all-targets -- -D warnings
cargo test -p windagent-gateway
cargo run -q -p windagent-gateway --example failover_stress -- --selftest-mock
cargo run -q -p windagent-gateway --example gw_bench -- --models 12 --calls 100
echo "gateway-check: OK"
