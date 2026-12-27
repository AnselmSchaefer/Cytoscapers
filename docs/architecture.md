# 3 · Rust architecture

[Guide](README.md) · Previous [Cytoscape.js internals](cytoscape-internals.md) · Next [Implementation plan](plan.md)

**Proposed.** The components below are responsibilities. Begin with a small Cargo workspace and use modules until an independently testable crate boundary is useful. The Rust explorer and graphbench are sources of code and evidence. The library should build without either sibling.

## Ownership and dependency direction

```text
Tender application (one native Wasm component)
  ├─ Polder panels and signals
  ├─ graph view adapter ── browser host ── Tenon WIT ── DOM and canvas
  │     ├─ viewport, interactions, frame scheduling and disposal
  │     └─ scene ── hit testing and rendering
  └─ Rust engine
        ├─ import/export ↔ graph and collections
        ├─ stylesheet + graph → resolved visual columns
        └─ algorithms and layout → results and position updates
```

| Proposed module | Owns | Dependency rule |
| --- | --- | --- |
| `cytoscapers-core` | Identity, topology, data, model positions, classes, collections and change records | Pure Rust. No browser objects or reactive runtime. |
| `cytoscapers-io` | Element formats, validation and diagnostics | Converts to and from core values. |
| `cytoscapers-style` | Parsed rules, dependencies, resolved visual properties | Reads core through typed accessors. |
| `cytoscapers-algorithms` and `cytoscapers-layout` | Traversals, scores, simulation state, cancellation | Read a graph revision and return results tagged with it. |
| `cytoscapers-render` | Scene geometry, draw order, spatial index, raster buffers and caches | Consumes resolved data and viewport dimensions. Can render offscreen in native tests. |
| `cytoscapers-tender` | Graph view lifecycle, Polder signals and host interface | The app supplies browser bindings. Keep generated WIT types in the app host. |
| `cytoscapers` | Public entry point and feature exports | Keep headless use possible without Tender. |

### M7 integration boundaries (implemented)

See [Integrate across browsers, stabilize linked extensions and sandbox layout plugins](features/integration-and-plugins.md) for the complete host setup, troubleshooting guide, migration notes and verified browser/plugin baselines:

- **Cross-browser host boundary:** The portable core-Wasm CPU adapter ([`examples/portable-browser`](../examples/portable-browser/src/lib.rs)) exposes a flat C-ABI surface plus the batched JS facade ([`facade.js`](../examples/portable-browser/web/facade.js)) and zero-dependency CSV edge-list loader ([`csv.rs`](../crates/cytoscapers/src/csv.rs)). Compatibility is verified and claimed for Chromium 158 and Firefox 164 (both missing-GPU and `WEBGL_lose_context` → CPU fallback); WebKit remains explicitly unclaimed until runnable on CI/host hardware.
- **Linked Rust extensions:** Stabilized via `LINKED_EXTENSION_ABI_VERSION = 1` and `trait GraphExtension` ([`extension.rs`](../crates/cytoscapers/src/extension.rs)), exercised by downstream [`examples/degree-extension`](../examples/degree-extension/src/lib.rs) with one dispatch per refresh/commit and zero per-element dynamic dispatch.
- **Untrusted external layout plugins:** Contained behind `PluginLimits`, `PluginLayoutRequest`, `PluginLayoutResponse` and `validate_plugin_layout_response` ([`extension.rs`](../crates/cytoscapers/src/extension.rs)) and prototyped in [`examples/wasm-layout-plugin`](../examples/wasm-layout-plugin/src/lib.rs), requiring zero Wasm imports verified pre-instantiation, full coordinate/length/revision validation, and hard worker termination on timeout.

## Rust API and build policy

Start with one `cytoscapers` library and a separate example consumer. The table
above names responsibilities. Keep them as modules initially. Split the Tender
adapter when it brings browser dependencies, and isolate a GPU dependency only
if the [browser experiment](features/browser-rendering.md) earns it. The default
headless build must compile and test without DOM bindings, a GPU or a network service.
Use Cargo features for optional dependencies. Select available browser capabilities
at mount time. Avoid a build configuration for every combination of visual styles.

| Problem | Rust tool | Rule to verify |
| --- | --- | --- |
| Confusing rows, node IDs and edge IDs | Opaque newtypes and checked generation counters | Swapping node and edge IDs fails to compile. A handle from a different graph fails at lookup. |
| Copying a million values to read them | Borrowed slices and iterators tied to a read view | A live borrow prevents structural mutation. Owned output can survive after the read ends. |
| Partial edits and stale work | A batch owning its changes, typed errors via `Result`, revision checks | Reject invalid batches before publishing. Failed edits leave all views on the previous revision. |
| Per-element indirection | Concrete vectors and slice loops, generic helpers for reused kernels | Measure compiled size. Use dynamic dispatch once per job or batch when it keeps the API simpler. |
| Growing feature combinations | Enums for built-in primitives and explicit changes, small traits for external jobs | Adding a primitive requires handling rendering, bounds and hits. A new layout leaves storage and drawing alone. |
| Leaking views and listeners | Owned resource guards, explicit idempotent disposal and `Drop` as a backstop | Mount and dispose 100 times. Verify callbacks, subscriptions and host resources return to baseline. |

Keep ownership simple on the UI thread. A frame reads a coherent graph revision.
Borrow data through the call and release it before publishing events. Long-running
work uses a minimal owned snapshot. Only introduce shared ownership or locking
where two live owners actually need it. The [degree example](features/rust-extensions.md)
demonstrates how to extend the graph with public reads and a validated batch.

**Optimization sequence.** Track time, temporary allocations and bytes moved
for each [benchmark scenario](features/renderer-comparison.md). First avoid redundant
work, reuse capacity in bounded scratch buffers and let the release compiler optimize
straightforward loops. If arithmetic still dominates, compare explicit SIMD128
against the scalar implementation on identical inputs. Keep unsafe intrinsics in a
small private module with documented bounds, tails and alignment checks. Test
empty and odd lengths and a scalar build. For browsers requiring scalar Wasm, select
the compatible artifact before instantiation. Record compressed module size and
startup cost when adding specializations. Try a worker only when a measured job
still blocks input. No blanket parallel runtime or SIMD requirement for consumers.

## Identity and storage

Cytoscape.js makes an element an object that holds data and caches. Rust should give it three distinct identities.

1. An **external string ID** survives JSON round trips. Validate uniqueness across nodes and edges.
2. A **typed handle** identifies a node or edge within its graph. Check graph ownership, slot, generation and active state on lookup. [Detachment](features/graph-queries.md#remove-and-restore) reserves identity. Permanent deletion retires it before reuse.
3. A **dense row** indexes columns such as `x`, `y`, `score`, `source` and `target`. Compaction may move rows. Never expose a row as a durable identity.

For example, deleting the middle node can move the final row into its place. Repair the slot-to-row mapping and endpoint references before exposing the new revision. Preserve observable iteration order separately. Test a saved handle, an old selection and a new element that reuses the deleted slot.

Store frequently scanned fields in typed columns with presence information. Preserve unknown JSON data separately so that missing, null and zero remain distinguishable. Offer a validated column loader for generated graphs and a JSON loader for exchange. The [graphbench prototype](../../native-wasm-dom/components/graphbench/src/graph.rs) assumes valid endpoints and discards IDs after loading. Both assumptions need to change.

### Topology and edits

A compressed sparse row (CSR) index stores the start and end of each node's slice in an offsets array. One flat array holds incident edge rows in insertion order. Each loop appears once. Unique neighbours for breadth-first search are a separate derived view. [Work through the arrays](features/graph-queries.md) before changing this representation.

Validate a structural batch before publishing it. Rebuild affected indexes once at the commit boundary initially. This gives linear rebuild cost in nodes plus edges, so measure single-edit latency before designing incremental structures. A position or class edit leaves topology intact. Use bitsets for fast membership and an ordered sequence where first occurrence is observable.

## From mutation to frame

Each successful batch publishes changed fields and affected rows. A view coalesces changes into one pending animation frame. Resolve style dependencies before deciding that a change only affects paint. Keep caches local to each view and include the graph revision relevant to that cache.

| Change | Work needed | Reuse when safe |
| --- | --- | --- |
| Score affects only node colour | Re-evaluate the mapper and repaint nodes | Edge layer, geometry and hit index |
| Node width changes | Update bounds, incident endpoints, spatial entries and paint | Topology and unrelated styles |
| Node moves | Update its bounds and connected edge geometry | Adjacency and unchanged node styles |
| Edge opacity changes | Repaint affected edge content and composite nodes | Node hit index |
| Pan or zoom | Update camera state, then resolve only view-dependent geometry and labels | Model geometry and positions |
| Graph replaced or canvas resized | Reset incompatible buffers, indexes and pending work | Only resources whose keys still match |

The [prototype renderer](../../graph-explorer-rust/src/render.rs) keys its edge layer by zoom, pan and an edge version. A reusable renderer must also account for dimensions, device scale and styles affecting geometry or compositing. Compare an incremental frame to a forced full redraw of the same state. A mismatch usually points to a missing dependency. See [the filter trace](features/style-to-frame.md).

## Rendering and layout

**Implemented for M4 visualization and editing ([geometry and layers](features/geometry-and-layers.md), [text and labels](features/text-and-labels.md), [interaction and accessibility](features/interaction-and-accessibility.md)) and M5 cancellable layouts & indexed viewport redraws ([layouts and scheduling](features/layouts-and-scheduling.md)).**

Model coordinates project to CSS pixels with `screen = model × zoom + pan`. Reverse this transform for picking. Apply device scale when drawing into the backing buffer. At zoom 2 and pan (10, 5), model point (20, 10) appears at (50, 25) CSS pixels. A device scale of 2 places it at (100, 50) buffer pixels. A pointer at (50, 25) relative to the canvas must still hit that point.

The [explorer grid](../../graph-explorer-rust/src/hit.rs) finds nearby centres and tests radius `4 + 2 / zoom` for the mouse on uniform circular scenes. For rich M4 scenes, [`geometry.rs`](../crates/cytoscapers/src/geometry.rs) and [`Scene::pick_element_css`](../crates/cytoscapers/src/scene.rs) share exact shape geometry (`Ellipse`, `Rectangle`, `RoundRectangle`, `Diamond`), parallel quadratic Bezier curves, cubic self-loops, arrowheads, and `(z_index, insertion_order)` draw ordering between CPU drawing and picking—see [Geometry and layers](features/geometry-and-layers.md) for the exact hit order and compound-graph subset specification. Multi-script label measurement, bounded caching and priority collision culling live in [Text and labels](features/text-and-labels.md); selection, pointer-captured drag cancellation, keyboard navigation, batched events, overlays and the textual inspector live in [Interaction and accessibility](features/interaction-and-accessibility.md).

The [browser rendering design](features/browser-rendering.md) starts with CPU
rasterization and tests a retained WebGL2 scene after the first working explorer.
The CPU edge accumulator assumes a common colour. Preserve this optimization only
for styles meeting its assumptions. Keep coloured translucent edges in draw order.
Use the [Sigma.js comparison](features/renderer-comparison.md) to distinguish
camera-only costs from moving all nodes. Reassess the backend on labelled graphs
with equivalent picking, quality and recovery before recommending a default.

The [CoSE prototype](../../native-wasm-dom/components/graphbench/src/cose.rs) offers a non-compound reference calculation and a quadtree approximation for repulsion. Retain the former for small deterministic fixtures. For larger layouts, compare accelerated initialization and multilevel refinement to fCoSE using time, overlap, edge length distribution and movement of unchanged nodes. Use a seed, process bounded work per frame and discard stale outputs if the graph was edited or the view disposed.

## Tender lifecycle

**Implemented ([M2](plan.md#m2-explorer)).** See the runnable two-view chapter in [Mount, update and dispose independent graph views](features/tender-lifecycle.md) for verified resource counters, before-and-after measurements and the portable Chromium host report.

The [original prototype host](../../graph-explorer-rust/src/host_v4.rs) kept listeners for the page lifetime and a single global frame callback, and its [application](../../graph-explorer-rust/src/lib.rs) used one global graph. The extracted library isolates all per-view state inside [`Scene`](../crates/cytoscapers/src/scene.rs) and [`MountedView`](../crates/cytoscapers/src/view.rs):

1. **Mount.** The app provides a canvas, a [`ViewHost`](../crates/cytoscapers/src/view.rs) and a [`Graph`](../crates/cytoscapers/src/graph.rs). Allocate per-view buffers, a [`Viewport`](../crates/cytoscapers/src/viewport.rs), per-`ViewId` frame routing and a Polder `ViewScope`. Retain listener removal handles. Keep Tenon language-neutral and browser details outside Polder.
2. **Input.** Convert events to canvas-local CSS coordinates, query [`Scene::pick_css`](../crates/cytoscapers/src/scene.rs) and publish hover/selection/viewport updates. Keep per-element state in Rust columns.
3. **Schedule.** Coalesce requests to at most one pending frame per `ViewId`. Release mutable borrows before publishing signals or making calls that can re-enter the host. A callback for a disposed view returns harmlessly.
4. **Present.** Copy RGBA bytes once into a reusable `Uint8ClampedArray` backing an `ImageData`, then call `putImageData` (2 host calls per frame, independent of element count).
5. **Dispose.** Mark the view inactive, cancel queued frames via `cancelAnimationFrame`, detach listeners via `removeEventListener`, dispose the Polder `ViewScope` and drop retained buffers. Repeated disposal is idempotent and backed by `Drop`.

Wheel handling, listener removal and frame cancellation have been consolidated into sibling Tenon ([`global.wit`](../../tender/tenon/wit/deps/wasm-js/global.wit) and [`hoist-callbacks.mjs`](../../tender/tenon/tools/hoist-callbacks.mjs)) and verified across two simultaneous views, pending-frame disposal and 100 consecutive mount/dispose cycles in [`examples/explorer`](../examples/explorer/src/lib.rs).
