#!/usr/bin/env bash
# Builds web/graph.wasm for the rebuilt Cytoscapers M2 explorer using consolidated
# Tenon WIT bindings and hoist-callbacks.mjs from sibling ../tender/tenon.
set -euo pipefail
cd "$(dirname "$0")/.."

TENON="../../../tender/tenon"
if [[ ! -f "$TENON/wit/deps/wasm-js/global.wit" ]]; then
  echo "Missing sibling Tenon checkout at $TENON" >&2
  exit 1
fi

mkdir -p wit/deps/wasm-js
cp "$TENON/wit/deps/wasm-js/global.wit" wit/deps/wasm-js/global.wit

export RUSTFLAGS="-C target-feature=+simd128"
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new target/wasm32-unknown-unknown/release/cytoscapers_explorer.wasm -o web/graph.wasm
node "$TENON/tools/hoist-callbacks.mjs" web/graph.wasm
echo "web/graph.wasm: $(stat -c %s web/graph.wasm) bytes"
