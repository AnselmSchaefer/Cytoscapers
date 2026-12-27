#!/usr/bin/env bash
# Runs all standalone Cytoscapers checks: guide links, pinned Cytoscape.js
# reference (determinism + negative expectation check), native Rust tests,
# rustdoc examples, example consumer, zero-dep core check, and browser Wasm build.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "==> 1. Guide link check"
node docs/check-links.mjs

echo "==> 2. Pinned Cytoscape.js reference checks (standalone, no sibling paths)"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

if [[ -n "${CYTOSCAPE_NODE_MODULES:-}" && -d "${CYTOSCAPE_NODE_MODULES}/cytoscape" ]]; then
  REF_NODE_PATH="$CYTOSCAPE_NODE_MODULES"
else
  cp docs/examples/renderers/package.json docs/examples/renderers/package-lock.json "$TMP_DIR/"
  npm ci --prefix "$TMP_DIR" --ignore-scripts --no-audit --no-fund >/dev/null
  REF_NODE_PATH="$TMP_DIR/node_modules"
fi

NODE_PATH="$REF_NODE_PATH" node docs/examples/reference.mjs --check-expectations
NODE_PATH="$REF_NODE_PATH" node docs/examples/style-boundaries.mjs
NODE_PATH="$REF_NODE_PATH" node docs/examples/algorithms-reference.mjs

# Determinism check: two independent runs produce byte-identical expectations.
NODE_PATH="$REF_NODE_PATH" node docs/examples/reference.mjs --print-expectations > "$TMP_DIR/run1.json"
NODE_PATH="$REF_NODE_PATH" node docs/examples/reference.mjs --print-expectations > "$TMP_DIR/run2.json"
cmp -s "$TMP_DIR/run1.json" "$TMP_DIR/run2.json"
cmp -s "$TMP_DIR/run1.json" docs/examples/reference-expectations.json

# Negative check: deliberately changing node a's degree expectation must fail.
node -e '
const fs = require("node:fs");
const data = JSON.parse(fs.readFileSync("docs/examples/reference-expectations.json", "utf8"));
data.initial.queries.a.degree = 3;
fs.writeFileSync(process.argv[1], JSON.stringify(data, null, 2));
' "$TMP_DIR/tampered.json"

if NODE_PATH="$REF_NODE_PATH" node docs/examples/reference.mjs --check-expectations "$TMP_DIR/tampered.json" >/dev/null 2>&1; then
  echo "ERROR: tampered degree expectation unexpectedly passed" >&2
  exit 1
fi
echo "Pinned reference checks passed (deterministic + tampered degree rejected)."

echo "==> 3. Native Rust tests"
RUSTFLAGS="-D warnings" cargo test --workspace

echo "==> 4. Rustdoc examples"
RUSTFLAGS="-D warnings" cargo test --workspace --doc

echo "==> 5. Headless example consumers"
RUSTFLAGS="-D warnings" cargo run -p headless-consumer
RUSTFLAGS="-D warnings" cargo run -p multigraph-editor

echo "==> 6. Pure core build without optional JSON dependencies"
RUSTFLAGS="-D warnings" cargo check -p cytoscapers --no-default-features

echo "==> 7. Browser Wasm build (wasm32-unknown-unknown scalar + SIMD128)"
RUSTFLAGS="-D warnings" cargo check -p cytoscapers --target wasm32-unknown-unknown
RUSTFLAGS="-D warnings" cargo check -p cytoscapers --no-default-features --target wasm32-unknown-unknown
RUSTFLAGS="-D warnings -C target-feature=+simd128" cargo check -p cytoscapers --target wasm32-unknown-unknown

echo "==> 8. Zero-import Wasm layout plugin containment & transfer check"
node examples/wasm-layout-plugin/host.mjs

echo "==> 9. Portable browser compatibility matrix (Chromium + Firefox + WebKit probe)"
if [[ -x "${CHROMIUM:-/usr/bin/chromium}" ]]; then
  node examples/portable-browser/smoke.mjs
  node examples/portable-browser/matrix.mjs
else
  echo "Skipping browser matrix checks (set CHROMIUM to enable)."
fi

echo "All Cytoscapers checks passed."
