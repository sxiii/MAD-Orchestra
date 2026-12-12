#!/usr/bin/env bash
# Build the MAD-Orchestra control-center UI (Leptos CSR) into target/site.
# Requires: rustup target add wasm32-unknown-unknown, wasm-bindgen-cli (the
# version must match the wasm-bindgen crate in Cargo.lock).
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release --target wasm32-unknown-unknown

WASM=target/wasm32-unknown-unknown/release/mad_ui.wasm
OUT=target/site
rm -rf "$OUT"
mkdir -p "$OUT/pkg"
wasm-bindgen --target web --out-dir "$OUT/pkg" "$WASM"
cp index.html "$OUT/index.html"
echo "site built at $OUT (serve it with: mad-orchestra serve --site ui/target/site)"
