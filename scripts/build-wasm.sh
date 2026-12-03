#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Build tpt-app-bim-wasm and generate the browser glue into apps/tpt-app-bim-web/src/wasm.
# Needs the wasm32-unknown-unknown target and wasm-bindgen-cli at the same version as the
# wasm-bindgen crate (pinned in Cargo.toml, currently =0.2.126).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p tpt-app-bim-wasm --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir apps/tpt-app-bim-web/src/wasm \
    target/wasm32-unknown-unknown/release/tpt_app_bim_wasm.wasm
echo "wasm glue written to apps/tpt-app-bim-web/src/wasm"
