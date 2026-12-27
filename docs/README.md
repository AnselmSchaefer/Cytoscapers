# Cytoscapers maintainer guide

Start with [the project goal](../README.md), then read the chapters in order or jump to the operation you need to change.

## Read the design

| Chapter | Question |
| --- | --- |
| 1 · [Recommendation and scope](design.md) | What belongs in this library, and what evidence supports it? |
| 2 · [Cytoscape.js internals](cytoscape-internals.md) | Where does the reference implementation make each decision? |
| 3 · [Rust architecture](architecture.md) | Who owns the data, what gets recomputed, and where does the browser enter? |
| 4 · [Implementation plan](plan.md) | What comes next, which checks prove it works, and what will maintainers need to read? |

## Follow a feature

| Task | Deep dive | Evidence | Plan |
| --- | --- | --- | --- |
| Choose the next deliverable and its performance checks | [Delivery order](plan.md#delivery-order) and [Rust build policy](architecture.md#rust-api-and-build-policy) | [Benchmark results](features/renderer-comparison.md#results-on-this-machine) | [Performance policy](plan.md#performance-policy) |
| Keep pan, zoom and drag responsive | [Browser rendering](features/browser-rendering.md) | [Browser comparison](examples/renderers/bench.js) and [host](../../graph-explorer-rust/src/host_v4.rs) | [M2](plan.md#m2-explorer)–[M6](plan.md#m6-scale) |
| Write a score, overlay or layout extension | [Rust extensions](features/rust-extensions.md) | [Degree extension](../examples/degree-extension/src/lib.rs) and [extension tests](../examples/degree-extension/tests/degree_extension.rs) | [M3](plan.md#m3-styles)–[M7](plan.md#m7-integration-and-extensions) |
| Keep a handle valid through reversible removal | [Remove and restore](features/graph-queries.md#remove-and-restore) | [Reference trace](examples/reference.mjs) and [core invariants](../crates/cytoscapers/tests/core_invariants.rs) | [M1](plan.md#m1-graph-core) and [M4](plan.md#m4-visualization-and-editing) |
| Import Elements JSON, compact deletions and commit atomic edits | [Import, compaction and atomic edits](features/import-and-editing.md) | [Core invariants](../crates/cytoscapers/tests/core_invariants.rs) and [headless consumer](../examples/headless-consumer/src/main.rs) | [M1](plan.md#m1-graph-core) |
| Explain a degree, neighbour or hop result | [Graph queries](features/graph-queries.md) | [Small network](examples/network.json), [reference expectations](examples/reference-expectations.json) and [Rust reference test](../crates/cytoscapers/tests/reference_expectations.rs) | [M1](plan.md#m1-graph-core) |
| Track a filter from a selector to canvas pixels | [Styles and redraws](features/style-to-frame.md) | [Style boundaries](examples/style-boundaries.mjs), [stylesheet conformance](../crates/cytoscapers/tests/stylesheet_conformance.rs) and [WebGL2 experiment](../examples/webgl2-experiment/run.mjs) | [M2](plan.md#m2-explorer) and [M3](plan.md#m3-styles) |
| Draw shapes, arrowheads, parallel edges, loops and layers | [Geometry and layers](features/geometry-and-layers.md) | [M4 visualization tests](../crates/cytoscapers/tests/m4_visualization.rs) and [multigraph editor](../examples/multigraph-editor/src/main.rs) | [M4](plan.md#m4-visualization-and-editing) |
| Measure, cache and place multi-script text labels | [Text and labels](features/text-and-labels.md) | [M4 visualization tests](../crates/cytoscapers/tests/m4_visualization.rs) and [`text.rs`](../crates/cytoscapers/src/text.rs) | [M4](plan.md#m4-visualization-and-editing) |
| Select, drag, undo and inspect with pointer or keyboard | [Interaction and accessibility](features/interaction-and-accessibility.md) | [Multigraph editor](../examples/multigraph-editor/src/main.rs), [`interaction.rs`](../crates/cytoscapers/src/interaction.rs) and [`history.rs`](../crates/cytoscapers/src/history.rs) | [M4](plan.md#m4-visualization-and-editing) |
| Run Dijkstra shortest paths, sparse PageRank or Brandes betweenness | [Shortest paths, PageRank and betweenness centrality](features/graph-analysis.md) | [Algorithm reference](examples/algorithms-reference.mjs), [algorithm expectations](examples/algorithms-expectations.json) and [M5 tests](../crates/cytoscapers/tests/m5_algorithms_and_layouts.rs) | [M5](plan.md#m5-analysis-and-layout) |
| Run cancellable layouts and indexed viewport redraws | [Schedule cancellable layouts and indexed viewport redraws](features/layouts-and-scheduling.md) | [Layout benchmark](../examples/layout-bench/src/main.rs), [50–5,000 node results](examples/baselines/m5-layout-comparison.json) and [M5 tests](../crates/cytoscapers/tests/m5_algorithms_and_layouts.rs) | [M5](plan.md#m5-analysis-and-layout) |
| Profile 10k–1M scale, adaptive detail and backend choice | [Profile scale, adaptive detail and choose the production backend](features/scale-and-backend-decision.md) | [Scale profiler](../examples/scale-bench/src/main.rs), [10k–1M profile](examples/baselines/m6-scale-profile.json) and [M6 tests](../crates/cytoscapers/tests/m6_scale_and_adaptive.rs) | [M6](plan.md#m6-scale) |
| Integrate across browsers, stabilize extensions and sandbox plugins | [Integration and plugins](features/integration-and-plugins.md) | [Browser matrix](../examples/portable-browser/matrix.mjs) ([results](examples/baselines/m7-browser-matrix.json)), [zero-import Wasm plugin](../examples/wasm-layout-plugin/host.mjs) ([comparison](examples/baselines/m7-plugin-comparison.json)) and [M7 tests](../crates/cytoscapers/tests/m7_integration_and_extensions.rs) | [M7](plan.md#m7-integration-and-extensions) |
| Mount, update and dispose a graph | [Mount, update and dispose independent graph views](features/tender-lifecycle.md) and [Tender lifecycle](architecture.md#tender-lifecycle) | [Rebuilt explorer](../examples/explorer/src/lib.rs), [Chromium portable host](../examples/portable-browser/smoke.mjs) and [5-run comparison](examples/baselines/m2-explorer-comparison.json) | [M2](plan.md#m2-explorer) |
| Calculate, zoom and redraw a million-node force layout in Boxer | [Large graph layout](features/large-layout.md) | [Force](../../Boxer/scripts/bench-force.mjs) and [zoom](../../Boxer/scripts/bench-zoom.mjs) benchmarks, [layout tests](../../Boxer/layout/src/lib.rs), [viewport tests](../../Boxer/app/src/hit.rs) and [pixel comparisons](../../Boxer/app/src/render.rs) | [M5](plan.md#m5-analysis-and-layout) and [M6](plan.md#m6-scale) |
| Compare panning, zoom and node motion | [Sigma.js, Boxer and Cytoscape.js](features/renderer-comparison.md) | [Browser benchmark](examples/renderers/run.mjs) and [recorded samples](examples/renderers/firefox.ndjson) | [M0](plan.md#m0-baseline) and [M6](plan.md#m6-scale) |
| Investigate slow movement or layout | [Rendering and layout](architecture.md#rendering-and-layout) | [Study, sections 04–06](cytoscape-rust-port-on-tender.html) | [M5](plan.md#m5-analysis-and-layout) and [M6](plan.md#m6-scale) |
| Understand rendering caches, columnar data structures & compiled styles | [Rendering, storage & styling deep dive (PDF)](cytoscapers-rendering-data-and-styles.pdf) ([HTML](cytoscapers-rendering-data-and-styles.html)) | [Explorer renderer](../../graph-explorer-rust/src/render.rs) and [graph core](../../graph-explorer-rust/src/graph.rs) | [M1](plan.md#m1-graph-core)–[M4](plan.md#m4-visualization-and-editing) |

[Run the examples](examples/README.md) before changing an expected result. The [contribution workflow](../CONTRIBUTING.md) and [feature template](feature-template.md) explain how to extend this guide.

## How to read claims

- **Reference** describes behavior in the named Cytoscape.js version. A fixture records the result we expect to preserve.
- **Prototype** describes code in a sibling project. It can demonstrate an approach while supporting a narrower set of inputs.
- **Proposed** describes a design or acceptance test for Cytoscapers. Names and interfaces may change.
- **Implemented** is reserved for behavior backed by code, tests and a reproducible example in this project.

The [plan](plan.md) owns delivery status. Feature chapters own behavioral details. The [original study](cytoscape-rust-port-on-tender.pdf) remains a historical record. When evidence changes a conclusion, revise the living chapter and link the new evidence.
