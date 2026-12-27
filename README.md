# Cytoscapers

Cytoscapers aims to make large, interactive networks practical in Rust web applications. A developer should be able to bring a Cytoscape.js graph and stylesheet into a Tender application, explore the network, and understand exactly why a node was drawn, selected or returned by a query.

**Project status — M0–M7 complete (full roadmap implemented and verified).** The Cargo workspace ships [`cytoscapers`](crates/cytoscapers/src/lib.rs) (graph core, zero-dependency CSV edge-list and optional JSON I/O, bounded reversible removal, weighted Dijkstra / sparse PageRank / Brandes betweenness, cancellable `LayoutJob` / `LayoutRunner` with Circle/Grid/BFS/CoSE/Force layouts, compiled stylesheet engine, shared shape/arrow/curve geometry, multi-script text cache with viewport culling, editor controller with keyboard navigation & batched events, stabilized `GraphExtension` contract + validated plugin boundary, per-view CPU scene with indexed viewport redraws & adaptive detail, isolated scalar/SIMD128 kernels, spatial picking and host lifecycle, compiling cleanly to native and `wasm32-unknown-unknown` with zero Tender or DOM dependencies), a standalone [headless consumer](examples/headless-consumer/src/main.rs), a runnable [multigraph editor](examples/multigraph-editor/src/main.rs), reproducible [layout](examples/layout-bench/src/main.rs) and [scale](examples/scale-bench/src/main.rs) benchmarks, the stabilized external [degree extension](examples/degree-extension/src/lib.rs), a zero-import [Wasm layout plugin prototype](examples/wasm-layout-plugin/host.mjs), a [portable core-Wasm host & cross-browser matrix](examples/portable-browser/matrix.mjs) with [batched JS facade](examples/portable-browser/web/facade.js), a [WebGL2 feasibility experiment](examples/webgl2-experiment/run.mjs) and the rebuilt [Tender explorer](examples/explorer/src/lib.rs); see [the implementation plan](docs/plan.md) and [Integration and plugins](docs/features/integration-and-plugins.md).

Run `./scripts/check.sh` from the repository root to verify guide links, standalone pinned Cytoscape.js 3.35.1 reference expectations, native Rust tests, rustdoc examples, headless consumers, the zero-dependency `--no-default-features` build, `wasm32-unknown-unknown` scalar + SIMD128 builds, the zero-import Wasm layout plugin containment suite, and the portable cross-browser compatibility matrix.

The [delivery plan](docs/plan.md#delivery-order) starts with a headless Rust core and a two-view browser explorer. The next steps test [retained GPU rendering](docs/features/browser-rendering.md) and a [linked Rust extension](docs/features/rust-extensions.md) before committing to a stable API.

## Start here

1. [Read the recommendation](docs/design.md) for the goal, scope and evidence behind the approach.
2. [Follow a graph through Cytoscape.js](docs/cytoscape-internals.md) from JSON to an interactive canvas.
3. [See how the Rust design differs](docs/architecture.md) in storage, invalidation, layout, drawing and browser integration.
4. [Run the examples](docs/examples/README.md) and follow the [maintainer guide](docs/README.md) into individual features.
5. [Choose a milestone](docs/plan.md). Every change to the plan or library includes a corresponding update to the guide. See [Contributing](CONTRIBUTING.md).

## Research and prototypes

The original port study is available in [HTML](docs/cytoscape-rust-port-on-tender.html) and [PDF](docs/cytoscape-rust-port-on-tender.pdf). It records measurements and early proposals. Use the living plan for implementation order.

These links assume the projects are checked out side by side. Run each command in its own project.

| Project | What to try |
| --- | --- |
| [graph-explorer-Cytoscapejs](../graph-explorer-Cytoscapejs/README.md) | Run `npm start` on port 8094 for the JavaScript reference app, with 10k–100k nodes. |
| [graph-explorer-rust](../graph-explorer-rust/README.md) | Run `npm start` on port 8095 for the Rust prototype, with 10k–1M nodes. Run `npm run compare` to check selected results against the reference app. |
| [native-wasm-dom](../native-wasm-dom/README.md) | Run `npm run bench:graph` for the [Rust benchmark](../native-wasm-dom/components/graphbench/src/) and its [browser harness](../native-wasm-dom/web/graphbench/). |
| [Tender](../tender/README.md) | See how Tenon describes browser interfaces and Polder builds reactive Rust views. |

The two native graph prototypes require the experimental Firefox `components-v4` build. The headless documentation examples run in Node without that browser.
