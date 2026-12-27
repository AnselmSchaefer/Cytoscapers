# 4 · Implementation plan

[Guide](README.md) · [Architecture](architecture.md) · [How to change this plan](../CONTRIBUTING.md)

**Build a Rust library that can replace the graph inside the existing explorer.**
The first useful release opens a network, filters it, answers neighbourhood queries
and keeps two browser views responsive. Rust owns graph data, edits, style resolution,
layout, picking and frame preparation. The browser supplies events, scheduling,
graphics and accessible controls. Keep the same headless core usable on a server.

**Current position.** M0 (baseline), M1 (headless graph core), M2 (per-view CPU scene, Tender explorer and portable Chromium host), M3 (compiled stylesheet parser with dependency tracking, external `degree-extension` package and time-boxed WebGL2 feasibility experiment), M4 (shared shape geometry, arrowheads, parallel/loop routing, multi-script text measurement and priority labels, selection/drag/keyboard/inspector/accessibility, batched events and bounded reversible removal), M5 (linked layout contract with bounded stepping/cancellation/revision checks, Circle/Grid/BFS/CoSE/Force layouts, weighted Dijkstra, sparse PageRank, Brandes betweenness and indexed viewport redraws) and M6 (10k/50k/labelled/1M scale profiling, adaptive detail, viewport label culling, isolated SIMD128 kernels and production CPU-default backend decision) are implemented and tested. Next up is M7 (browser compatibility matrix, stable linked extension contract, zero-import Wasm layout plugin prototype and prioritized exchange formats). The [comparison](features/renderer-comparison.md#results-on-this-machine)
supports two different priorities. Preserve Boxer's efficient bulk position updates.
Borrow Sigma's ability to reuse prepared graphics when the camera changes. A shared
scene and separate benchmarks let us pursue both without committing to a GPU stack.

## Delivery order

1. **First three changes.** Pin the reference and export the fixture expectations.
   Create the headless crate and load the three-node graph. Implement the degree,
   ordered neighbourhood and BFS tests. Record the original explorer baseline before
   replacing any of its code. These are small, separately reviewable changes.
2. **Explorer alpha · M0–M2.** Ship the headless core, CPU renderer and lifecycle
   example. Run the same scene through a second browser host as a portability check.
3. **Extensible beta · M3–M5.** First ship styles and a downstream score extension.
   Then add the editor and a cancellable layout. Run the WebGL2 experiment beside
   this work. It may be dropped without delaying the CPU release. Defer the wider
   algorithm catalogue until the extension example works.
4. **Supported release · M6–M7.** Publish measured limits, tested browsers,
   supported formats and examples. Stabilize only APIs exercised by a consumer.
   External plugins, WebGPU and shared-memory workers each require separate evidence.

| Milestone | Requires | Result |
| --- | --- | --- |
| [M0](#m0-baseline) | Existing prototypes | Reproducible reference and comparison tests |
| [M1](#m1-graph-core) | M0 | Headless graph library with stable identity and borrowed reads |
| [M2](#m2-explorer) | M1 | Two independently mounted Tender views and a portable browser smoke test |
| [M3](#m3-styles) | M2 | Data-driven styles, a linked Rust extension and a WebGL2 feasibility result |
| [M4](#m4-visualization-and-editing) | M3 | Labelled, editable and keyboard-navigable scenes |
| [M5](#m5-analysis-and-layout) | M1 for analysis, M2 for interactive layout | Verified algorithms and cancellable layouts |
| [M6](#m6-scale) | M2 onward, review after M4 and M5 | Performance evidence and backend decision |
| [M7](#m7-integration-and-extensions) | M2 for compatibility testing, M6 for performance targets | Validated additional hosts and extension boundaries |

## Performance policy

Start measuring in M0. These are proposed engineering targets for the pinned
[comparison scenes](features/renderer-comparison.md), not claims about the library.

| Workload | Target and action if missed |
| --- | --- |
| 10k unlabelled nodes | Aim for p95 at or below 16.7 ms per pan, zoom and all-node update. Profile the slowest stage first. |
| 50k unlabelled nodes | Aim for p95 at or below 33.3 ms per operation. Record actual tails and quality. Keep the faster correct path for each supported workload. |
| One million nodes | Stress test independently. Report peak memory, first visible frame, gesture intervals, visible links and time to full detail. Preserve exact queries and selection even during a preview. |
| Real labelled graph | Freeze a shareable fixture, fonts, density and label count before setting a target. Compare the same visible output and interaction policy. |

For a release decision use at least five fresh profiles per configuration on the
same machine. Alternate order, warm each scenario, retain at least 100 measured
updates per operation in total and publish per-run medians plus pooled p95.
Keep update-to-draw, synchronized GPU readback and input-to-visible latency separate.
Record initial load, steady and peak memory, Wasm size, bytes copied, allocations,
host calls and cache invalidations. Keep correctness checks in normal CI and
noisy timings on a controlled benchmark host. Investigate repeatable regressions
beyond run-to-run spread. Record any accepted trade-off and the affected workload.

**Cost rule.** A new feature must say what it costs when unused. Prefer ordinary
safe Rust and library functions first. Add one optimized path at a time with a
reference implementation, an equivalence test and a repeatable profile. Remove a
specialization if its benefit disappears. Do not expose hardware tuning knobs as
part of the public graph API.

## M0 Baseline

- [x] Create a small [Cargo workspace](architecture.md#rust-api-and-build-policy) with a headless library, a native test target and an example consumer. Compile the core for both native and browser Wasm. Keep Tender dependencies out of the default headless build.
- [x] Use the [pinned Cytoscape.js test dependencies](examples/renderers/package-lock.json) for the standalone reference in CI. Extend the [reference script](examples/reference.mjs) to produce machine-readable expectations. Encode unreachable distances explicitly because JSON cannot represent infinity.
- [x] Add a separate [renderer comparison](features/renderer-comparison.md) for Sigma.js, Boxer and both Cytoscape.js backends on the seeded explorer networks. Measure camera changes separately from moving all nodes. Keep the unmodified application baseline below as a separate task.
- [x] Record the unmodified explorer's results at 10k and 50k nodes before extraction. Include versions, machine, browser flags, graph seed, viewport, labels, warm-up and samples. Keep one million nodes as a Rust-only stress case.
- [x] Add checks for the guide, examples, native tests, rustdoc examples and Wasm build to the project's test workflow. Run the browser smoke test once M2 lands.

**Exit check.** Verified by [`scripts/check.sh`](../scripts/check.sh): a standalone checkout runs the pinned reference tests without sibling paths, confirms two runs produce identical semantic results, rejects a deliberately changed degree expectation, and stores [explorer baseline measurements](examples/baselines/explorer-baseline.json) separately from [reference expectations](examples/reference-expectations.json).

**Documentation.** Extended [Running examples](examples/README.md) with the pinned test setup, benchmark reproduction guide, unmodified explorer baselines and the limits of the [comparison harness](../../graph-explorer-rust/scripts/compare.mjs) (aggregate counts + hovered ID vs ordered IDs and per-node distances).

## M1 Graph core

- [x] Implement [typed handles and dense storage](architecture.md#identity-and-storage), ID maps, ordered collections, property columns and validated constructors. Expose read-only slices for bulk algorithms and typed IDs for long-lived references. Start with [the small network](examples/network.json).
- [x] Load flat and grouped Elements JSON. Preserve arbitrary application fields, classes and positions on round trip. Report duplicate IDs, missing endpoints and unsupported compound parents without a panic.
- [x] Extract adjacency construction, degree, neighbourhoods and unit-weight BFS from the [explorer graph](../../graph-explorer-rust/src/graph.rs). Keep colour and filter logic outside topology.
- [x] Add atomic edits, [permanent deletion](features/graph-queries.md#remove-and-restore), slot reuse and revision checks. Track changes to topology, positions, data and classes separately. Rebuild adjacency at structural commit and test changes with loops, parallel edges, isolated nodes and edge-first input.

**Exit check.** Verified by [`reference_expectations.rs`](../crates/cytoscapers/tests/reference_expectations.rs), [`core_invariants.rs`](../crates/cytoscapers/tests/core_invariants.rs) and [`headless-consumer`](../examples/headless-consumer/src/main.rs): native Rust and JavaScript agree on each supported query by external ID (including order), round trips preserve supported fields, failed batches leave the previous graph intact, and old handles cannot resolve to replacement nodes.

**Documentation.** Expanded [Graph queries](features/graph-queries.md) with implemented Rust calls and tests, added [Import, compaction and atomic edits](features/import-and-editing.md) covering diagnostics, compaction, invariants and a failed batch followed by recovery, and added runnable rustdoc examples on public constructors in [`cytoscapers`](../crates/cytoscapers/src/lib.rs).

## M2 Explorer

- [x] Extract viewport math, node picking and the rasterizer into a [per-view scene](features/browser-rendering.md#one-rust-scene-and-two-presentation-paths). Parameterize frame dimensions, isolate per-view caches and retain the fixed explorer style as a temporary test configuration.
- [x] Introduce a host interface for frame presentation, input and disposal. Consolidate wheel handling, listener removal and frame cancellation with Tenon. Keep native browser bindings in the application host.
- [x] Rebuild the explorer as a library consumer. Retain the original seeded generator and scripted interactions. Replace application-owned graph storage, hit testing and drawing with library calls.
- [x] Verify a second browser host early. Load the fixture, pan, pick and dispose the same CPU scene in a browser without native component support. Record missing bindings, copies and initialization cost.
- [x] Exercise two views with different sizes. Dispose one during a pending frame and repeat mount and disposal 100 times. Count live callbacks, effects and retained buffers.

**Exit check.** Verified in [`scene_lifecycle.rs`](../crates/cytoscapers/tests/scene_lifecycle.rs), [`examples/explorer/scripts/test.mjs`](../examples/explorer/scripts/test.mjs) (Firefox `components-v4`), [`examples/portable-browser/smoke.mjs`](../examples/portable-browser/smoke.mjs) (Chromium 158) and 5 alternating runs in [`m2-explorer-comparison.json`](examples/baselines/m2-explorer-comparison.json). All comparison scenarios match on identical inputs; hover, filter, highlight, hop colouring, fit, pan, zoom and animation pass; no callback updates a disposed view; listeners, Polder effects/signals, pending frames and retained buffers return to baseline; the initial `buildMs` regression was investigated and reduced 3.4×–6.5× with the remaining validation/ID trade-off documented.

**Documentation.** Turned [Tender lifecycle](architecture.md#tender-lifecycle) into the runnable two-view chapter [Mount, update and dispose independent graph views](features/tender-lifecycle.md) covering coordinate spaces, callback ownership, the pixel copy, cache invalidation, the second browser host report and 5-run before-and-after measurements.

## M3 Styles

- [x] Replace the fixed rules with a parser for the explorer's selectors and declarations, including class and numeric predicates, `data` and `mapData`. Return diagnostics for unsupported syntax.
- [x] Track property dependencies and rule precedence. Separate geometry changes from paint changes and coalesce updates.
- [x] Compare computed values to Cytoscape.js on boundary cases. Compare incremental and forced full redraws within the Rust backend.
- [x] Build the [degree extension](features/rust-extensions.md#first-extension-through-ordinary-rust) outside the core. Map its output through the stylesheet. Verify zero recalculations on camera changes.
- [x] Time-box a [WebGL2 experiment](features/browser-rendering.md) to discs, straight edges and one camera sweep. Prove a single bulk position update, a camera update with zero graph uploads and recovery when the context fails. Record host gaps before expanding bindings.

**Exit check.** Verified in [`stylesheet_conformance.rs`](../crates/cytoscapers/tests/stylesheet_conformance.rs), [`style-boundaries.mjs`](examples/style-boundaries.mjs), [`examples/degree-extension`](../examples/degree-extension/tests/degree_extension.rs), [`examples/explorer/scripts/test.mjs`](../examples/explorer/scripts/test.mjs) and [`examples/webgl2-experiment/run.mjs`](../examples/webgl2-experiment/run.mjs): the explorer consumes its compiled stylesheet without hard-coded class precedence, reordering declarations flips winners, filtering causes zero extra edge draws after warm-up, geometry changes invalidate picking and affected edges, and WebGL2 proved `0 B` camera-sweep uploads, single bulk position upload, context-loss recovery and CPU fallback.

**Documentation.** Recorded the implemented external extension in [Rust extensions](features/rust-extensions.md), the WebGL2 feasibility results, Tenon host gaps and provisional GO decision in [Browser rendering](features/browser-rendering.md), and the supported grammar, diagnostics, boundary divergences, dependency trace, Rust example and cache counters in [Styles and redraws](features/style-to-frame.md).

## M4 Visualization and editing

- [x] Share [shape geometry and layer ordering](features/geometry-and-layers.md) between drawing and picking. Add arrowheads, loop and parallel-edge routing, labels and explicit draw ordering in individually tested changes.
- [x] Implement selection, drag with pointer capture, keyboard navigation and a textual inspector. Exercise focus, screen-reader output and cancellation.
- [x] Add [reversible removal](features/graph-queries.md#remove-and-restore) with a bounded history and test the saved-handle and restored-order cases. Drive an inspector and selection outline through [batched events](features/rust-extensions.md#add-extension-points-as-consumers-need-them).
- [x] Decide [font measurement and caching](features/text-and-labels.md) using representative scripts and zoom levels. Define the [supported subset of compound graphs](features/geometry-and-layers.md#supported-compound-graph-subset-pre-implementation-specification) before introducing nested geometry.

**Exit check.** Verified in [`m4_visualization.rs`](../crates/cytoscapers/tests/m4_visualization.rs) and [`examples/multigraph-editor/src/main.rs`](../examples/multigraph-editor/src/main.rs): a labelled multigraph with all four node shapes, arrowheads, self-loops, parallel Bezier edges and multi-script labels (`Latin`, `CJK`, `Arabic`, `Emoji`) is inspected and edited with both keyboard and pointer; restoring a detached batch preserves original handles and exact Cytoscape.js 3.35.1 order on [`network.json`](examples/network.json); overlapping shapes, parallel/loop edge hits, `1.0×`/`2.0×` device-scale resizing, drag cancellation on `Escape`, cached-vs-full redraw equivalence and recorded visual fixture hashes all pass.

**Documentation.** Expanded [Rendering and layout](architecture.md#rendering-and-layout) into [Geometry and layers](features/geometry-and-layers.md) (including expected hit order, recorded visual fixture settings and the pre-implementation compound-graph subset spec), [Text and labels](features/text-and-labels.md) and [Interaction and accessibility](features/interaction-and-accessibility.md) (including the runnable [`multigraph-editor`](../examples/multigraph-editor/src/main.rs) walkthrough and accessibility trace), and updated [Graph queries](features/graph-queries.md#remove-and-restore) and [Rust extensions](features/rust-extensions.md).

## M5 Analysis and layout

- [x] Use circle placement and the force solver to prove the [linked layout contract](features/rust-extensions.md#add-extension-points-as-consumers-need-them). Expose bounded iteration, progress, cancellation and revision checks. Keep the browser interactive and discard stale outputs.
- [x] Add grid and breadth-first layouts, then deterministic non-compound CoSE. Port weighted shortest paths, sparse PageRank and Brandes betweenness individually with explicit direction and weight policies. Keep dense reference calculations bounded to small fixtures.
- [x] Evaluate accelerated and multilevel layouts against fCoSE at comparable sizes. Record failures and timeouts alongside results. Use the [Boxer layout prototype](features/large-layout.md) as the full-force baseline. Measure wheel redraws and final detail restoration separately. Compare the [Boxer indexed redraw](features/large-layout.md#rust-mechanism-and-trade-offs) with a full scan for pixel equality, including hidden elements and selected crossings. Verify local relationships remain visible during zoom using the [viewport example](features/large-layout.md#worked-example). A hybrid layout preview remains an experiment for Cytoscapers. Verify that late results cannot replace edits or change the view without acceptance.

**Exit check.** Verified in [`m5_algorithms_and_layouts.rs`](../crates/cytoscapers/tests/m5_algorithms_and_layouts.rs), [`algorithms-reference.mjs`](examples/algorithms-reference.mjs), [`examples/layout-bench`](../examples/layout-bench/src/main.rs) ([`m5-layout-comparison.json`](examples/baselines/m5-layout-comparison.json)) and Boxer's `indexed_detail_matches_streaming_after_preview_and_hide`: Dijkstra matches Cytoscape.js 3.35.1 exactly, sparse `O(V + E)` PageRank matches within `< 1e-12`, Brandes betweenness matches unweighted/simple-weighted scores within `< 1e-12` (with documented min-parallel-weight rationale), Circle/Grid/BFS/CoSE/Force are evaluated across 50–5,000 nodes with bounded `CoseMode::Exact` refusal above 500 nodes, cancelled or stale jobs (including after detach+restore) are rejected before overwriting newer positions, and indexed detail redraws match full scans pixel for pixel when crossings are absent/invisible.

**Documentation.** Extended [Inside Cytoscape.js](cytoscape-internals.md#2-ask-a-question) with [Shortest paths, PageRank and betweenness centrality](features/graph-analysis.md) and [Schedule cancellable layouts and indexed viewport redraws](features/layouts-and-scheduling.md), documenting complexity, assumptions, stopping criteria, the 6-node hand-checkable fixture, test tolerances, divergence rationale and 50–5,000 node layout and zoom-redraw measurements.

## M6 Scale

- [x] Measure load, peak memory, input-to-visible-update latency, full and partial frames on seeded and real labelled graphs. Record graph density, long edges and visible label counts.
- [x] Profile culling, cached gesture previews, aggregation and adaptive detail separately. Verify that visual simplification preserves query semantics.
- [x] Decide whether to retain WebGL2. Require repeatable camera improvements beyond observed variation on verified hardware, acceptable movement and memory costs, matching hit semantics and tested CPU recovery. Keep the CPU default if evidence is mixed.
- [x] Apply the [Rust optimization policy](architecture.md#rust-api-and-build-policy) only to measured bottlenecks. Test SIMD against scalar output. Evaluate worker offload only for a job that blocks input after bounded stepping. Consider WebGPU only for a remaining GPU limitation with a reproducible case.

**Exit check.** Verified in [`m6_scale_and_adaptive.rs`](../crates/cytoscapers/tests/m6_scale_and_adaptive.rs), [`simd.rs`](../crates/cytoscapers/src/simd.rs) (scalar + `wasm32` `+simd128` builds) and [`examples/scale-bench`](../examples/scale-bench/src/main.rs) ([`m6-scale-profile.json`](examples/baselines/m6-scale-profile.json)): published median and p95 latencies with sample counts across 10k (`<= 7.06 ms` p95 labelled), 50k (`<= 13.21 ms` p95 zoomed indexed / `<= 9.85 ms` p95 adaptive labelled) and 1,000,000 nodes (`8.37 ms` p95 adaptive balanced, `5.48 ms` p95 zoomed indexed, `< 0.01 ms` pick), separated layout-only (`33.12 ms` at 1k, `250.82 ms` at 5k; `3.98 ms`/step) from end-to-end latency, verified exact query/pick semantics under adaptive simplification, and selected CPU as the default production backend with WebGL2 retained as an opt-in experimental path.

**Documentation.** Extended [the performance rationale](design.md#why-start-from-the-explorer) and [Browser rendering](features/browser-rendering.md) with [Profile scale, adaptive detail and choose the production backend](features/scale-and-backend-decision.md) covering scene definitions, profiling commands, quality settings, per-interaction limits and the backend decision, kept distinct from the original study.

## M7 Integration and extensions

- [x] Expand the M2 host smoke test into a Firefox, Chromium and WebKit compatibility matrix. Include missing GPU support and context loss. Repeat the same input, rendering and disposal scenarios before listing support.
- [x] Stabilize [linked Rust extensions](features/rust-extensions.md) with a downstream package and migration example. Separately prototype a zero-import layout plugin. Specify input arrays, output validation, revision handling, resource limits and cancellation. Measure transfers against the linked version.
- [x] Prioritize further exchange formats and a batched JavaScript facade from actual consumer needs. Track each accepted addition separately.

**Exit check.** Verified in [`m7_integration_and_extensions.rs`](../crates/cytoscapers/tests/m7_integration_and_extensions.rs), [`examples/degree-extension`](../examples/degree-extension/tests/degree_extension.rs), [`examples/wasm-layout-plugin/host.mjs`](../examples/wasm-layout-plugin/host.mjs) ([`m7-plugin-comparison.json`](examples/baselines/m7-plugin-comparison.json)) and [`examples/portable-browser/matrix.mjs`](../examples/portable-browser/matrix.mjs) ([`m7-browser-matrix.json`](examples/baselines/m7-browser-matrix.json)): Chromium 158 and Firefox 164 pass the identical input, rendering, batched JS facade (`3 cmds / 1 call`), CSV edge-list import, missing-GPU, `WEBGL_lose_context` → CPU fallback and 100× disposal suite (`0` live views/listeners/retained bytes), while WebKit is probed and honestly recorded as `untested_unavailable` (`libicudata.so.74` missing on host — compatibility not claimed); `GraphExtension` (`LINKED_EXTENSION_ABI_VERSION = 1`) is stabilized and migrated in `degree-extension`; and the zero-import `29,838 B` Wasm layout plugin verifies `0` imports, rejects importing modules (`env.leak`), `NaN`, wrong output lengths and stale revisions (including after detach+restore), terminates stalled infinite loops cleanly (`153.35 ms` wall / `2.23 ms` terminate), and measures transfer overhead against linked Rust `CircleLayout` (`10k`: `15.86 ms` vs `1.48 ms`; `50k`: `17.35 ms` vs `11.14 ms`).

**Documentation.** Extended the [integration boundaries](architecture.md#ownership-and-dependency-direction) and [Rust extensions](features/rust-extensions.md) with [Integrate across browsers, stabilize linked extensions and sandbox layout plugins](features/integration-and-plugins.md) covering the tested browser matrix, host setup, troubleshooting, minimal zero-import plugin, concrete rejected results, transfer measurements, M3 → M7 migration notes and separately tracked additions (CSV edge-list exchange and batched JS facade).
