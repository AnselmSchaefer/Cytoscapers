# Share shape geometry, edge routing and draw layers

[Guide](../README.md) · [M4](../plan.md#m4-visualization-and-editing) · [Architecture](../architecture.md#rendering-and-layout) · [Browser rendering](browser-rendering.md) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M4](../plan.md#m4-visualization-and-editing)) for built-in node shapes, arrowheads, parallel Bezier edges, self-loops and explicit draw layers; specified (proposed) for the supported compound-graph subset.**

Drawing and pointer picking consume the exact same model-space geometry ([`NodeGeometry`](../../crates/cytoscapers/src/geometry.rs) and [`EdgeGeometry`](../../crates/cytoscapers/src/geometry.rs)) and draw-order tables. Applications that use only default circular nodes and straight uniform edges stay on the M2/M3 fast path with zero additional per-frame work.

**Supported stylesheet additions in M4:**

- `shape`: `ellipse`, `rectangle`, `round-rectangle`, `diamond`
- `target-arrow-shape` and `source-arrow-shape`: `none`, `triangle`, `vee`
- `curve-style`: `straight`, `bezier`
- `z-index`: signed 32-bit integer (default `0`)

## Cytoscape.js mechanism

Cytoscape.js 3.35.1 separates shape drawing ([`drawNodeShape`](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/canvas/drawing-shapes.mjs)) from hit testing ([`checkPoint`](https://unpkg.com/cytoscape@3.35.1/src/math.mjs)), bundles parallel edges as quadratic Beziers and self-loops as cubic curves ([`findEndpoints`](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/base/coord-ele-math/edge-control-points.mjs)), and clips directed edge endpoints to each node's shape boundary so arrowheads meet the border cleanly.

## Rust mechanism and trade-offs

[`geometry.rs`](../../crates/cytoscapers/src/geometry.rs) models every built-in primitive as an exhaustive Rust enum (`NodeShape`, `ArrowShape`, `CurveStyle`, `EdgeCurve`, `DrawLayer`), so adding a new shape forces the compiler to check hit testing, boundary intersection and CPU rasterization together.

| Layer | Enum variant | Contents | Draw order | Interactive hit order |
| --- | --- | --- | --- | --- |
| 0 | `DrawLayer::Edges` | Straight segments, parallel quadratic Beziers, cubic self-loops, arrowheads | Bottom (`z-index` asc, then insertion order) | Checked second, in reverse draw order |
| 1 | `DrawLayer::Nodes` | `Ellipse`, `Rectangle`, `RoundRectangle`, `Diamond` | Above edges (`z-index` asc, then insertion order) | Checked first, in reverse draw order |
| 2 | `DrawLayer::Labels` | Collision-culled text labels (selected/focused first) | Above nodes | Non-interactive |
| 3 | `DrawLayer::Overlays` | Selection rings, keyboard focus rings, edge halos | Top | Non-interactive (never changes hit precedence) |

**Expected hit order.** [`Scene::pick_element_css`](../../crates/cytoscapers/src/scene.rs) converts canvas-local CSS pixels into model space via `Viewport::css_to_model` and scans:

1. Layer 1 nodes in **reverse** `node_draw_order` (`(z_index, insertion_order)` descending) using `NodeGeometry::contains_model_point(mx, my, 2.0 / zoom)`.
2. Layer 0 edges in **reverse** `edge_draw_order` using `EdgeGeometry::contains_model_point(mx, my, 4.0 / zoom)`.
3. Layer 2 labels and Layer 3 overlays never intercept hits.

**Parallel edges and self-loops.** When `curve-style: bezier` is active, [`build_scene_geometry`](../../crates/cytoscapers/src/geometry.rs) groups parallel edges by unordered endpoint pair `(min(s, t), max(s, t))` and offsets each control point symmetrically along a canonical perpendicular normal so opposite-direction edges (`a -> b` and `b -> a`) separate cleanly and can be picked individually. Self-loops emit cubic Bezier curves outside the node boundary at deterministic stepped angles. Whenever an endpoint has a non-`None` arrowhead, `NodeGeometry::boundary_point_from` clips the endpoint to the shape outline and aligns the arrowhead along `EdgeCurve::target_tangent` or `EdgeCurve::source_tangent`.

**Zero-cost fast path and caching.** [`ExplorerStyleState`](../../crates/cytoscapers/src/style.rs) sets `uses_rich_geometry()` only when a stylesheet actually resolves non-ellipse shapes, non-square `width != height`, `curve-style: bezier`, arrowheads, or non-zero `z-index`. Plain explorer scenes continue through the fast `HitGrid` and uniform-colour Wu edge accumulator untouched. Rich scenes still reuse `CpuRasterizer`'s cached Layer 0 edge buffer keyed by `(width, height, device_scale, zoom, pan, edge_version)`.

## Supported compound-graph subset (pre-implementation specification)

Before introducing nested compound geometry, Cytoscapers specifies the following bounded subset:

1. **Identity and hierarchy:** Optional `parent: Option<NodeId>` stored as a typed parent-pointer column validated to be acyclic at `Graph::commit` time (rejecting self-parenting and cycles with a typed error).
2. **Derived compound bounds:** A parent node's model bounding box is computed deterministically from its live children's bounds plus configured padding, never stored as a separate drifting truth. Empty compound nodes fall back to their resolved `width × height`.
3. **Hit and draw precedence:** Parent compound boxes draw beneath their descendants (`depth` ascending within the same `z-index`) and are hit-tested after descendants so child nodes remain selectable inside a parent.
4. **Detachment and restoration:** Detaching a parent cascades to all descendant nodes and incident edges in one bounded batch; restoring validates that any surviving ancestor is still live.
5. **Explicit exclusions (deferred):** Compound-aware force layouts (fCoSE/CoSE-Bilkent) and cross-hierarchy port routing remain out of scope until M5+ layout work is measured.

## Worked example

Run the standalone multigraph editor from the repository root:

```sh
cargo run -p multigraph-editor
```

[`examples/multigraph-editor/src/main.rs`](../../examples/multigraph-editor/src/main.rs) builds a 4-node, 6-edge multigraph with all four `NodeShape` variants, `z-index` ordering, a self-loop, parallel `bezier` edges, `triangle` and `vee` arrowheads, multi-script labels and overlays, and verifies byte-for-byte cached vs. full redraw equivalence at both `1.0×` and `2.0×` device scale.

**Recorded visual fixture settings and checksums (`examples/multigraph-editor`):**

| Fixture | Viewport (CSS px) | `device_scale` | Buffer (px) | Font policy | Placed labels | FNV-1a 64-bit pixel hash |
| --- | --- | ---: | --- | --- | ---: | --- |
| Multigraph `1×` | `520 × 260` | `1.0` | `520 × 260` (`540,800 B`) | `12 px` built-in 5×7 bitmap + `TextMetricCache` | `4` | `00bbfe6c84a23bf3` |
| Multigraph `2×` | `520 × 260` | `2.0` | `1040 × 520` (`2,163,200 B`) | `12 px` built-in 5×7 bitmap + `TextMetricCache` | `4` | `c36874a9ba485263` |

## Checks and failure diagnosis

- [`crates/cytoscapers/tests/m4_visualization.rs`](../../crates/cytoscapers/tests/m4_visualization.rs) (`shared_geometry_overlapping_shapes_parallel_edges_loops_arrows_and_device_scale`) tests overlapping `rectangle` (`z-index: 5`) over `diamond` (`z-index: 1`) for both pixel colour and hit result, separate picking on parallel edges `p1` and `p2`, self-loop picking outside the node boundary, cached-vs-full redraw pixel identity and `2.0×` device-scale resizing.
- If a click hits a different element than the one painted at that pixel, inspect `Scene::node_geometries` and `Scene::edge_geometries`, verify `geom_stale` was marked after the edit, and compare `shape_sdf_px` in [`render.rs`](../../crates/cytoscapers/src/render.rs) against `NodeGeometry::contains_model_point` in [`geometry.rs`](../../crates/cytoscapers/src/geometry.rs).
