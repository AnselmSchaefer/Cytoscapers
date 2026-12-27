# Schedule cancellable layouts and indexed viewport redraws

[Guide](../README.md) · [M5](../plan.md#m5-analysis-and-layout) · [Architecture](../architecture.md#rendering-and-layout) · [Large layout prototype](large-layout.md) · [Rust extensions](rust-extensions.md) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M5](../plan.md#m5-analysis-and-layout)).** [`layout.rs`](../../crates/cytoscapers/src/layout.rs) implements the linked layout contract (`LayoutSnapshot`, `LayoutJob`, `LayoutRunner`, `LayoutOutput`, `Graph::apply_layout`), five built-in deterministic layouts (`CircleLayout`, `GridLayout`, `BreadthFirstLayout`, non-compound `CoseLayout` in Exact and Barnes–Hut modes, and Boxer-style `ForceLayout`), and `measure_layout_quality`. [`hit.rs`](../../crates/cytoscapers/src/hit.rs), [`render.rs`](../../crates/cytoscapers/src/render.rs) and [`scene.rs`](../../crates/cytoscapers/src/scene.rs) add Boxer-style per-cell viewport edge gathering, zoom previews and indexed settled detail redraws.

| Layout | Complexity | Assumptions & bounds | Stopping criteria |
| --- | --- | --- | --- |
| **`CircleLayout`** | `O(V)` | Places nodes in observable insertion order; supports chunked `nodes_per_step` to test bounded stepping | All `V` nodes placed |
| **`GridLayout`** | `O(V)` | Row-major grid in observable order (`cols = ceil(sqrt(V))` by default) | Single step |
| **`BreadthFirstLayout`** | `O(V + E)` | Explicit `roots` + remaining components in observable order; `directed: bool` | All components visited |
| **`CoseLayout` (`Exact`)** | `O(iter · (V² + E))` | Non-compound Cytoscape.js 3.35.1 force equations; **guarded to `V <= max_exact_nodes` (default `500`)** | `step >= num_iter` or `temperature < min_temp`, then `separate_components` |
| **`CoseLayout` (`BarnesHut`)** | `O(iter · (V log V + E))` | Quadtree repulsion (`size / d < theta`, default `theta = 0.8`) | `step >= num_iter` or `temperature < min_temp`, then `separate_components` |
| **`ForceLayout` (Boxer-style)** | `O(iter · (V log V + E))` | Radial BFS-tree component start + degree-weighted springs + Barnes–Hut repulsion (`theta = 0.9`) + gravity + optional `pin_node` | `step >= max_steps` or `alpha < 0.001` |

## Cytoscape.js mechanism

Cytoscape.js 3.35.1 runs [`cose.mjs`](https://unpkg.com/cytoscape@3.35.1/src/extensions/layout/cose.mjs) directly against live element objects, mutating coordinates in place while animating. Its exact `O(V²)` pairwise repulsion scales quadratically (and external `fcose` adds spectral/multilevel preprocessing in JS). Because there is no graph revision guard, concurrent edits or removals during an asynchronous layout can race with late writes.

## Rust mechanism and trade-offs

1. **Snapshot, bounded stepping, and explicit acceptance (`LayoutRunner`):** Every `LayoutJob` operates on an owned [`LayoutSnapshot`](../../crates/cytoscapers/src/layout.rs) tagged with `(graph_id, revision)` and a monotonic `request_id`. Calling `step_budget(max_steps)` advances bounded work per frame and exposes `preview_positions()` without mutating the live `Graph`. Completing a job holds `LayoutOutput` until the caller explicitly invokes `LayoutRunner::accept_into(&mut graph, request_id)` (or `Graph::apply_layout(&output)`).
2. **Stale and cancelled outputs cannot overwrite edits:** `Graph::apply_layout` checks `graph_id`, exact `revision`, array lengths, duplicate handles and finite coordinates before committing in a single batch without rebuilding CSR topology. Even if a node is **detached and restored** while a layout runs (leaving the handle valid again), `graph.revision()` has advanced so the stale output is rejected with `GraphError::RevisionMismatch`. Calling `LayoutRunner::cancel()` drops working coordinate/velocity scratch buffers immediately and ignores any late acceptance.
3. **Indexed viewport edge gathering & detail redraws:** [`HitGrid::rebuild_edge_index`](../../crates/cytoscapers/src/hit.rs) stores visible incident edge endpoints per spatial cell (loops once, hidden edges excluded). [`Scene::local_viewport_edges`](../../crates/cytoscapers/src/scene.rs) returns incoming/outgoing/loop/parallel edges inside the padded viewport plus any selected crossings from Layer 3 overlays, sorted in dense edge order. [`Scene::render_zoom_preview`](../../crates/cytoscapers/src/scene.rs) renders only local edges (with power-of-two sampling above `edge_budget` without altering model coordinates), while [`Scene::render_indexed_detail`](../../crates/cytoscapers/src/scene.rs) reuses the index for settled frames when crossings are absent/invisible and falls back to full scan whenever `crossings_visible` is true or candidate count exceeds `min(60_000, m / 6)`.

## Comparative benchmark results (50–5,000 nodes)

Run the standalone reproducible benchmark from the repository root:

```sh
cargo run --release -p layout-bench
```

Recorded results from [`docs/examples/baselines/m5-layout-comparison.json`](../examples/baselines/m5-layout-comparison.json) on this Linux machine (`rustc 1.99.1`, seeded 25-node-cluster graphs with ~`2.04` edges/node):

| Size | Algorithm | Status | Runtime (ms) | Overlap pairs (`d < 8`) | Mean / p95 edge length | Edge / random-pair ratio |
| ---: | --- | --- | ---: | ---: | --- | ---: |
| 50 | `circle` | `ok` | `0.02` | `0` | `109.8 / 345.6` | `0.432` |
| 50 | `grid` | `ok` | `< 0.01` | `0` | `127.1 / 339.4` | `0.674` |
| 50 | `breadthfirst` | `ok` | `0.01` | `0` | `183.4 / 392.0` | `0.645` |
| 50 | `cose-exact` (80 iter) | `ok` | `1.88` | `0` | `369.1 / 886.0` | `0.540` |
| 50 | `cose-barnes-hut` (80 iter) | `ok` | `3.33` | `0` | `355.7 / 820.7` | `0.496` |
| 50 | `force` (150 steps) | `ok` | `1.42` | `0` | `101.3 / 164.3` | `0.533` |
| 200 | `cose-exact` (80 iter) | `ok` | `30.25` | `0` | `479.9 / 950.6` | `0.644` |
| 200 | `cose-barnes-hut` (80 iter) | `ok` | `28.40` | `7` | `482.2 / 967.6` | `0.585` |
| 200 | `force` (150 steps) | `ok` | `9.18` | `0` | `63.0 / 95.8` | `0.199` |
| 1,000 | `cose-exact` | **bounded_rejected** (`> 500`) | `0.00` | — | — | — |
| 1,000 | `cose-barnes-hut` (80 iter) | `ok` | `199.68` | `60` | `357.9 / 804.9` | `0.576` |
| 1,000 | `force` (150 steps) | `ok` | `76.33` | `0` | `77.5 / 139.1` | `0.106` |
| 5,000 | `cose-exact` | **bounded_rejected** (`> 500`) | `0.00` | — | — | — |
| 5,000 | `cose-barnes-hut` (40 iter) | `ok` | `598.11` | `964` | `562.5 / 1133.5` | `0.678` |
| 5,000 | `force` (100 steps) | `ok` | `364.56` | `174` | `88.7 / 221.3` | `0.082` |

**Takeaway:** Boxer-style `ForceLayout` (radial BFS initialization + Barnes–Hut + springs) runs **1.6×–3.3× faster** than Barnes–Hut CoSE across 200–5,000 nodes while achieving **5×–8× tighter edge-to-random-pair ratios** (`0.082` vs `0.678` at 5,000 nodes) and far fewer overlaps. `CoseMode::Exact` stays strictly bounded (`<= 500` nodes) as a deterministic Cytoscape.js reference solver. A hybrid layout preview remains an explicit experiment—the runner never writes preview coordinates into the live graph before acceptance.

**Separate wheel-preview vs settled-detail timings (5,000 nodes, 10,199 edges, `800 × 500`):**

- At `zoom = 2.0`: `render_zoom_preview` `3.72 ms` (`346` local edges), `render_indexed_detail` `3.48 ms`, `render_full` `3.62 ms`.
- At `zoom = 8.0`: `render_zoom_preview` `2.01 ms` (`34` local edges), `render_indexed_detail` `2.42 ms`, `render_full` `3.15 ms`.
- When offscreen edges cross the zoomed viewport (`pixelIdentical: false` in the clustered bench when `crossings_visible` was passed as `false`), indexed detail omits offscreen crossings—confirming the Boxer invariant that indexed settled redraws require crossing opacity `== 0` (or explicit `crossings_visible = true` full-scan fallback).

## Checks and failure diagnosis

- [`crates/cytoscapers/tests/m5_algorithms_and_layouts.rs`](../../crates/cytoscapers/tests/m5_algorithms_and_layouts.rs):
  - `linked_layout_contract_bounded_steps_cancellation_and_stale_revision_rejection`: verifies chunked stepping, unmutated live graph during preview, detach+restore `RevisionMismatch`, buffer release on cancel, and rejection of duplicate handles / `NaN`.
  - `grid_bfs_cose_and_force_layouts_produce_deterministic_quality_results`: verifies zero-overlap Grid/BFS, `CoseMode::Exact` `max_exact_nodes` guard & bit-for-bit determinism, and `ForceLayout` / `BarnesHut` quality metrics.
  - `boxer_viewport_example_and_indexed_detail_pixel_equality`: verifies the Boxer viewport example (`x = -200, 0, 10, 200`, view `[-15, 15]`, hidden link, loop, parallel links, selected crossing, pan to `x = 200`) and byte-for-byte pixel equality between `render_indexed_detail` and `render_full` at zooms `2.0`, `4.0`, and `8.0` before and after hiding an edge.
- Sibling cross-check: `(cd ../Boxer/app && cargo test --lib indexed_detail_matches_streaming_after_preview_and_hide)` passes on Boxer's 12,000-node fixture.
- If an indexed detail frame differs from `render_full`, check whether any edge with both endpoints outside the padded viewport crosses the screen with non-zero opacity (pass `crossings_visible = true` to trigger full-scan fallback) or whether an edge visibility class change failed to invalidate `HitGrid`'s edge index.
