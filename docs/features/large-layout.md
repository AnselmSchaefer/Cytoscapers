# Calculate and zoom a million-node force layout in Boxer

[Guide](../README.md) · [M5](../plan.md#m5-analysis-and-layout) · [M6](../plan.md#m6-scale) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Sibling prototype implemented in [Boxer](../../../Boxer/README.md#one-million-positions).**
Cytoscapers still has no Rust layout implementation. Boxer uses one force-directed layout
([`Sim`](../../../Boxer/layout/src/lib.rs)) at every graph size—animated live in Wasm up to
20,000 nodes (40,000 links) and computed in parallel across CPU cores on the server above that
threshold, returning settled `f32` coordinates directly in the compact `/api/cypher` response
(and via `/api/layout` on *Rearrange*). The earlier grid preview has been removed.
Wheel previews change drawing detail only. They never move nodes in model space or start a new layout.

Input is a node count and two equally long arrays of valid zero-based endpoint indices. Output
is one finite model position per node in original index order. Boxer's console supports up to
1,000,000 drawn nodes and 4,000,000 links using compact columnar transfer (`compact: true`) with
on-demand property loading.

## Reference and scope

This Rust experiment has no Cytoscape.js coordinate contract. The [3.35.1 reference
fixture](../examples/reference.mjs) supplies positions, as does the [explorer
generator](../../../graph-explorer-rust/src/data.rs). Boxer derives positions from connectivity
using a radial BFS tree start and d3-force-style springs, Barnes–Hut repulsion, and gravity,
which differs from CoSE. The [proposed comparison with
fCoSE](../architecture.md#rendering-and-layout) and cancellable layout work remain open.

## Rust mechanism and trade-offs

1. [Compact collection](../../../Boxer/server/src/cypher.rs) preserves the query's first-seen
   node order. Above 50,000 result nodes, the HTTP path can read missing links in waves of up
   to six chunks of 12,500 source IDs. Each worker uses a private connection. The parent joins
   in source order before deduplication and clipping to the selected nodes. This matters because
   moving a link can change the radial tree or floating-point sums. The [request
   ticket](../../../Boxer/server/src/running.rs) tracks each reader for cancellation. More readers
   increase peak memory. As with the serial supplementary queries, concurrent writes can occur
   between reads.
2. [`Sim::force`](../../../Boxer/layout/src/lib.rs) starts each connected component at a
   high-degree node and distributes radial wedges by breadth-first subtree size. Springs read
   predicted positions stored as `(x + vx, y + vy)`. Each iteration partitions compressed
   adjacency rows by cumulative half-edge count plus one unit per node. The traversal within
   each row stays in its original order.
3. At 100,000 nodes, native workers can compute bounds and Morton codes in parallel. From
   16,384 nodes on multicore machines, 16 subtrees reuse vectors across frames. The existing
   Barnes–Hut walk batches eight nodes and dispatches to AVX2/FMA where available, with a
   portable fallback. The parent builds the inverse Morton order while workers compute
   repulsion. Integration gathers from that order, adds springs then repulsion and writes
   disjoint ranges. This costs about 20 MB per million nodes for predicted coordinates,
   spring forces and inverse indices, plus retained subtree capacity.
4. The server checks for cancellation between steps. [Rearrange](../../../Boxer/app/src/scene.rs)
   posts the current topology to [`/api/layout`](../../../Boxer/server/src/http/handlers.rs).
   The optional `compact` flag returns a JSON string containing base64 little-endian `f32`
   coordinate pairs. Existing clients still get two JSON arrays by default. The wire values
   retain the solver's precision.
5. For large results, [`App::on_frame`](../../../Boxer/app/src/app.rs) coalesces wheel input.
   The [scene](../../../Boxer/app/src/scene.rs) builds a shared [picking and relationship
   grid](../../../Boxer/app/src/hit.rs) with the settled frame. Each cell has a contiguous list
   of visible incident links, encoded as edge index plus an endpoint bit. This takes up to
   eight bytes per relationship plus four bytes per grid cell. Hiding an element, moving a
   node or replacing the layout invalidates the grid. Selection changes reuse it.
6. [`Frame::draw_zoom`](../../../Boxer/app/src/render.rs) maps the frame into model coordinates.
   Two offsets per intersecting cell row give its range of endpoints. On a sparse view, all
   links touching the padded viewport are candidates. A link whose two ends are visible is
   drawn once from its source. Incoming links with an offscreen source use their target.
   Links crossing the screen with neither endpoint visible are skipped during motion, except
   for highlights. A selected node's entire neighbourhood can exceed the normal drawing budget.
7. For crowded views, the renderer samples the local ranges at a power-of-two interval. The
   target is 12,288 endpoint entries for lines thinner than 0.07 pixels and 8,192 otherwise.
   The phase stays fixed in grid space so that finer samples retain earlier links. Sampled
   strokes compensate for missing line coverage. Sparse node queries sort grid candidates
   back into draw order. Wide views stream the coordinate arrays. The final draw restores
   normal edge opacity, antialiasing, arrows and captions after 140 ms of quiet. This last
   draw can block the main thread. Fast zoom retains the CSS transform path.
8. For the settled frame, [`Frame::draw_with_grid`](../../../Boxer/app/src/render.rs)
   reuses the same grid when it is available. If no selection overrides the fade and the
   opacity for crossings with both endpoints outside is zero, every contributing edge has
   an endpoint in the padded view. [`Grid::detail_links`](../../../Boxer/app/src/hit.rs)
   counts endpoint entries by row. Up to 60,000 entries or one sixth of the edge count,
   whichever is smaller, it gathers every eligible edge and sorts by original ID. This
   preserves rounded fixed-point blending and costs O(rows + candidates log candidates).
   Above the limit, during a selection, with visible crossings or without a relationship
   index, the renderer scans the edge array. Node culling has its own limit based on node
   count. The public `Frame::draw` remains available for a direct scan.
9. Rust compiles motion and detail paths separately with a constant boolean. At small radii
   the settled draw accumulates red, green, blue and coverage in one aligned 16-byte pixel.
   Wasm SIMD128 adds all four weighted values together. The scalar build uses the same
   operations in the same node order. The [release build](../../../Boxer/scripts/build.sh)
   enables SIMD. A wheel preview swaps the two pixel buffers after invalidating the cached
   edges, saving a frame copy. Scratch vectors persist across draws. The two ID buffers
   initially reserve up to 480,000 bytes combined. A high-degree selection can grow them.
   Resizing, rebuilding the index and drawing captions can still allocate.
10. The [Boxer component interface](../../../Boxer/wit/world.wit) exposes no worker
    constructor and the built module declares private linear memory. Parallel rendering
    would require changes to the host integration. The current frontend runs on one thread.
    Server-side parallel force calculation is independent of this constraint.

## Worked example

With both projects side by side and Boxer's [build prerequisites](../../../Boxer/README.md),
run from the Cytoscapers root. The last command needs a private copy of the closed
[seeded sample](../../../Boxer/server/src/sample/network.rs) with one million nodes.

```sh
(cd ../Boxer && npm test)
(cd ../Boxer && npm run bench:force)
(cd ../Boxer && npm run bench:zoom -- /path/to/sample-copy)
```

The [viewport test](../../../Boxer/app/src/hit.rs) places nodes along a row at x values
−200, 0, 10 and 200. A view from −15 to 15 must include incoming and outgoing links, a
loop and both parallel links. It must skip a hidden relationship and one passing from −200
to 200. Shift to the last node and the passing link becomes local. The [pixel
test](../../../Boxer/app/src/render.rs) checks that a local line remains visible during zoom
among 10,003 offscreen crossings and verifies the restored frame. Select a crossing
and the settled draw must still show it. Run the indexed comparison separately with

```sh
(cd ../Boxer/app && cargo test --lib indexed_detail_matches_streaming_after_preview_and_hide)
```

It uses a 12,000-node graph with a sparse centre. After a wheel preview the indexed
frame must match the direct scan pixel for pixel at four scales, before and after hiding
elements. The full view must decline indexed edge gathering. A mismatch near a loop or
a parallel edge can indicate a duplicate endpoint or a change in draw order.

[Layout unit tests](../../../Boxer/layout/src/lib.rs) verify linked proximity and non-overlap
on 12 rings, Barnes–Hut accuracy (< 5% relative error against exact O(n²) forces), degenerate
coincident starts, pinned dragging, and large-graph initialization. [Console
tests](../../../Boxer/scripts/test.mjs) verify animated layout on small graphs and server-settled
50,000-node graphs with zoom, drag/pin, and *Rearrange*. [HTTP
tests](../../../Boxer/server/tests/http.rs) compare `/api/layout` against `Sim::force` directly
and reject malformed inputs.

## Checks and failure diagnosis

For a two-node example, send `{"nodes":2,"edges":"AAAAAAEAAAA=","compact":true}` to
`/api/layout`. Decoding the response yields 16 bytes, the first pair for node 0 and the second
for node 1. Reducing the node count to one makes endpoint 1 invalid and returns HTTP 400.
The HTTP test compares these bytes against the original solver output. The compact query
regression test compares ordered links and positions for 50,001 nodes in reverse ID order.

On 2026-12-26, one i5-11400H run with rustc 1.99.1 and 2,635,512 links took **8.03 s**
for the [force request](../../../Boxer/scripts/bench-force.mjs) including local transfer and
Node decoding. A separate [Firefox run](../../../Boxer/scripts/bench-zoom.mjs) took **16.86 s**
from Run to visible, including 7.66 s for positions.

On 2026-12-27 the [viewport benchmark](../../../Boxer/scripts/bench-zoom.mjs) exercised
the same sample in headless Firefox. Each sweep sent 20 wheel events from fit to 64×
and 20 back out. Three consecutive sweeps in one session redrew all 120 frames with
16.58–17.62 ms median intervals per sweep and 20.06–21.40 ms p95. A separate run
measured a 22.04 ms median and 34.96 ms p95. At 64× the grid returned 6,317 local
links without sampling. At fit the sampling interval was 512. Full detail returned
about 0.6 s after the last input, with zero changed canvas bytes. Run with `VERBOSE=1`
to inspect the per-frame link counts, sampling intervals and render costs.

After enabling indexed full-detail redraws, the release component completed another
40-event sweep on the same machine with a 17.28 ms median interval, 22.70 ms p95,
6,317 links at 64× and no changed canvas bytes on return to fit. The final fit frame
still took 576 ms including the quiet period.

In a separate renderer comparison against Boxer `aea2ba3`, headless Firefox components-v4
164.0a1 ran both SIMD-enabled Wasm renderers on the same seeded positions, 814 × 432
pixels and four cycling colours. The test alternated draw order, panned at fixed scale
and excluded DOM, canvas presentation and grid construction. After three warm-up pairs
per case, 17 uncached settled draws at 64× had a median of 52 ms before and 10 ms after
(p95 of 59 and 12 ms). Nine at fit took 502 and 485 ms. Motion at 64× took 10 and 11 ms
over 23 pairs. All 156 frame pairs across seven cases, including warm-ups, matched
pixel for pixel. The allocator recorded zero calls in the revised renderer across the
135 measured draws. These measurements cover an unselected graph. Small differences
are sensitive to timer rounding and system load.

A mismatch suggests a camera
or edge cache error. Check `forceMs`, `extraMs` and `visibleMs` separately. The zoom driver sets
relate's expression budget to 512 MB by default for the million-row query. See
[measurements and limits](../../../Boxer/README.md#one-million-positions) for reproduction.
These are local observations. Slower machines, denser graphs and larger windows can exceed them.

The [native driver](../../../Boxer/scripts/layout.rs) runs five times in generated order and
five times with the same shuffled IDs. The ten observed runs took 6.26–8.52 s, with median
6.85 s. Both orders matched the previous implementation byte for byte when captured as
little-endian `f32` pairs on the same machine. The driver enforces a 10 s budget per run
and a mean link length below 15% of the mean distance between sampled random pairs.
Run it from the Boxer root to isolate calculation time.

```sh
rustc --edition 2024 -O scripts/layout.rs -o /tmp/boxer-layout
/tmp/boxer-layout
```
