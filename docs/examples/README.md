# Run the reference examples

[Guide](../README.md) · [Graph queries](../features/graph-queries.md) · [Import and editing](../features/import-and-editing.md) · [Styles and redraws](../features/style-to-frame.md)

The [script](reference.mjs) loads [one graph](network.json) into Cytoscape.js 3.35.1 with preset positions and headless styling enabled, verifies the reference assertions, and exports or compares machine-readable expectations in [reference-expectations.json](reference-expectations.json). Unreachable BFS distances are encoded explicitly as `"unreachable"` because JSON cannot represent `Infinity`.

## Standalone test workflow (no sibling paths required)

From the Cytoscapers root, run the full standalone verification script (Node.js 22+, Rust toolchain with `wasm32-unknown-unknown`):

```sh
./scripts/check.sh
```

This runs:
1. Guide link verification (`node docs/check-links.mjs`).
2. Standalone Cytoscape.js 3.35.1 reference checks using the pinned lockfile in [renderers/package-lock.json](renderers/package-lock.json) inside a temporary directory, including a two-run determinism check and a negative check that fails when a degree expectation is tampered with.
3. Native Rust workspace tests (`cargo test --workspace`), including [reference_expectations.rs](../../crates/cytoscapers/tests/reference_expectations.rs) and [core_invariants.rs](../../crates/cytoscapers/tests/core_invariants.rs).
4. Runnable rustdoc examples (`cargo test --workspace --doc`), including the `compile_fail` test proving `NodeId` and `EdgeId` cannot be swapped.
5. The standalone consumer (`cargo run -p headless-consumer`).
6. Pure core compilation without optional JSON dependencies (`cargo check -p cytoscapers --no-default-features`).
7. Browser Wasm compilation (`cargo check -p cytoscapers --target wasm32-unknown-unknown`).

## Run the Cytoscape.js reference directly

From the Cytoscapers root, use Node.js 22 or later. The script first looks for an installed `cytoscape` package, then falls back to the [sibling explorer's bundle](../../../graph-explorer-Cytoscapejs/web/vendor/cytoscape.min.js). It verifies version `3.35.1` before creating the graph.

```sh
node docs/examples/reference.mjs
```

For a standalone checkout without sibling projects, install the pinned dependency into a temporary directory so the working tree stays clean:

```sh
deps=$(mktemp -d)
cp docs/examples/renderers/package.json docs/examples/renderers/package-lock.json "$deps/"
npm ci --prefix "$deps" --ignore-scripts --no-audit --no-fund
NODE_PATH="$deps/node_modules" node docs/examples/reference.mjs --check-expectations
```

To regenerate [reference-expectations.json](reference-expectations.json) intentionally after changing the fixture or reference version, run `node docs/examples/reference.mjs --write-expectations`.

Expected output

```text
Queries passed. Node a has 3 incident edges, degree 4 and 5 closed-neighbourhood elements.
Styles passed. Node a changes opacity from 0.15 to 0.12 and back to 0.15.
Edits passed. Removing the loop and then node b leaves node a isolated.
Restore passed. The same b returns with incident edges e2, e1 in that order.
```

If a check fails, compare the input order, options and version before changing the expectation. A different installed version takes precedence over the sibling bundle. The [edit trace](../features/graph-queries.md#remove-and-restore) distinguishes identity from order. The [extension example](../features/rust-extensions.md#worked-example) uses the same fixture for proposed M3 Rust checks.

## Unmodified explorer baseline (M0)

Before extracting the explorer into Cytoscapers in M2, we recorded the unmodified sibling explorers ([graph-explorer-Cytoscapejs](../../../graph-explorer-Cytoscapejs/README.md) and [graph-explorer-rust](../../../graph-explorer-rust/README.md)) at 10,000 and 50,000 nodes, plus 1,000,000 nodes as a Rust-only stress case. Baseline measurements are stored separately from semantic expectations in [baselines/explorer-baseline.json](baselines/explorer-baseline.json).

**Reproduce.** From the Cytoscapers root with both sibling checkouts and Firefox `components-v4` installed:

```sh
node docs/examples/baselines/record-explorer.mjs
```

**Recorded environment (2026-12-27):** 11th Gen Intel Core i5-11400H (12 logical CPUs), Linux 7.3.6-11-omarchy, Mozilla Firefox 164.0a1 (`--no-remote --headless`, `layout.frame_rate=0`, `javascript.options.wasm_components=true`, `javascript.options.experimental.wasm_esm_integration=true`), Node v26.13.1, rustc 1.99.1, Cytoscape.js 3.35.1. Workload: clustered spanning tree + `n/4` extra links (seed 7), 958 × 598 CSS px viewport, no labels, 500 ms post-load settle, 6 filter steps (`[20, 40, 60, 80, 30, 0]`), 5 hover probes, 3 highlight probes, 3 hop probes, 4 wheel zoom steps (`[-240, -240, 240, 240]`), and 4 s (10k) / 8 s (50k, 1M) animation window. Each cell reports the run median in ms (except animate fps).

| Workload | Explorer | Build graph | First render | Filter (act / draw) | Hover hit | Highlight (act / draw) | Hops (act / draw) | Wheel zoom | Animate fps |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 nodes | Cytoscape.js 3.35.1 | 1,803.9 | 32.2 | 68.76 / 1,198.1 | 35.240 | 90.34 / 1,038.4 | 431.48 / 1,186.0 | 16.9 | 1.2 |
| 10,000 nodes | Rust explorer (Wasm) | 1.2 | 17.7 | 0.04 / 9.1 | 0.020 | 0.00 / 20.3 | 0.52 / 7.7 | 18.6 | 17.9 |
| 50,000 nodes | Cytoscape.js 3.35.1 | 18,522.2 | 32.6 | 190.12 / 2,883.1 | 150.700 | 379.36 / 4,778.6 | 2,123.58 / 7,445.2 | 448.8 | 0.2 |
| 50,000 nodes | Rust explorer (Wasm) | 35.2 | 136.8 | 0.18 / 34.4 | 0.040 | 0.04 / 65.6 | 6.18 / 22.1 | 71.9 | 14.8 |
| 1,000,000 nodes (stress) | Rust explorer (Wasm) | 974.8 | 1,436.5 | 2.66 / 232.6 | 0.040 | 0.52 / 958.4 | 324.74 / 214.7 | 955.0 | 1.2 |

At 10k and 50k, both explorers produced identical aggregate semantic checks (`dimmed`, `hovered`, `unfaded`, `reached`, `maxHops`), and [core_invariants.rs](../../crates/cytoscapers/tests/core_invariants.rs) verifies the same 10k seed-7 semantic counts directly in the new M1 `cytoscapers` core.

**Comparison harness limits.** The sibling [compare.mjs](../../../graph-explorer-rust/scripts/compare.mjs) harness checks only aggregate counts (`dimmed`, `unfaded`, `reached`, `maxHops`) plus a single hovered node ID. As shown in [Graph queries](../features/graph-queries.md), aggregate counts alone missed the prototype's self-loop degree defect (`3` instead of `4`). Ordered element IDs, loop/non-loop degree variants and per-node BFS distances are therefore verified against [reference-expectations.json](reference-expectations.json) in [reference_expectations.rs](../../crates/cytoscapers/tests/reference_expectations.rs).

## Compare Sigma.js, Boxer and Cytoscape.js

Run the [browser benchmark](renderers/run.mjs) from the Cytoscapers root with sibling
[Boxer](../../../Boxer/README.md) and [graph-explorer-Cytoscapejs](../../../graph-explorer-Cytoscapejs/README.md)
checkouts. The run needs Node 26, npm, rustc with the `wasm32-unknown-unknown` target,
and Firefox with WebGL2. The [launcher](../../../Boxer/scripts/firefox.mjs) uses Firefox
components-v4 if installed. Set `FIREFOX` to choose another Firefox executable. The
[adapter](renderers/boxer.rs) builds a core Wasm module directly, so the browser does
not need component support. Each run uses a temporary npm install, file URLs and
fresh Firefox profiles. No server or database is needed.

```sh
node docs/examples/renderers/run.mjs 10000 50000 > comparison.ndjson
node docs/examples/renderers/report.mjs comparison.ndjson
```

Expect four rows per size and median / p95 milliseconds for each operation. Each row
reports the number of measured frames per operation. To reproduce the additional
profiles from the [recorded comparison](../features/renderer-comparison.md), run

```sh
RENDERERS=boxer,sigma node docs/examples/renderers/run.mjs 50000 10000 > reversed.ndjson
RENDERERS=sigma,boxer SYNC=1 node docs/examples/renderers/run.mjs 50000 > readback.ndjson
RENDERERS=sigma,boxer node docs/examples/renderers/run.mjs 10000 50000 > repeat.ndjson
node docs/examples/renderers/report.mjs comparison.ndjson reversed.ndjson readback.ndjson repeat.ndjson
```

To inspect the saved results without installing dependencies or launching Firefox, run
`node docs/examples/renderers/report.mjs docs/examples/renderers/firefox.ndjson`.
Use `sha256sum -c docs/examples/renderers/sources.sha256` to check whether the sibling
sources have changed since that run. Differences indicate a new benchmark input.
