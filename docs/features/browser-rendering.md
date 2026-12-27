# Keep the graph responsive as the view changes

[Guide](../README.md) · [M2](../plan.md#m2-explorer) · [M3](../plan.md#m3-styles) · [M4](../plan.md#m4-visualization-and-editing) · [M6](../plan.md#m6-scale) · [Run the comparison](../examples/README.md#compare-sigmajs-boxer-and-cytoscapejs) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented CPU path ([M2](../plan.md#m2-explorer)) and time-boxed WebGL2 feasibility experiment ([M3](../plan.md#m3-styles)); production backend decision deferred to [M6](../plan.md#m6-scale).** A user can pan a static graph, drag a node or accept new positions from a layout. Each change should pay for the data it touches. All backends share the same graph, style decisions, draw order, camera, selected IDs and hit rules. A GPU failure must leave the graph usable. The [comparison](renderer-comparison.md), the per-view CPU [`Scene`](../../crates/cytoscapers/src/scene.rs), two CPU browser hosts (Firefox `components-v4` and Chromium 158, see [Tender lifecycle](tender-lifecycle.md)) and the time-boxed WebGL2 prototype ([`examples/webgl2-experiment`](../../examples/webgl2-experiment/run.mjs)) are implemented. CPU remains the default production backend until M4/M5 visual parity and M6 full-workload evidence are measured.

## What to borrow

- **Sigma.js 4.1.4** separates [processing from rendering](https://www.sigmajs.org/concepts/lifecycle/).
  In the [pinned code](https://unpkg.com/sigma@4.1.4/dist/sigma.esm.js), follow
  `bindGraphHandlers` → `moveNodes` → `processData` → `render`. A position hint
  can avoid processing unchanged edges. [Data textures and depth layers](https://www.sigmajs.org/concepts/rendering/)
  allow shaders to look up endpoints and reuse geometry during camera changes.
  Adopt the separation and indexed lookup. Defer shader generation and GPU picking.
- **Cytoscape.js 3.35.1** supplies [ordered style resolution](style-to-frame.md)
  and [hit semantics](../cytoscape-internals.md#5-turn-input-into-a-result).
  A camera cache is useful only if a click on the visible node still selects it.
- **Sibling Rust prototypes** supply the [CPU renderer](../../../graph-explorer-rust/src/render.rs),
  [grid](../../../Boxer/app/src/hit.rs) and [coverage and zoom code](../../../Boxer/app/src/render.rs).
  Preserve the CPU path for headless tests, unsupported devices and comparison.
  Test assumptions about uniform edge colour, opacity and order before reusing a shortcut.

## One Rust scene and two presentation paths

1. **Commit.** A successful batch increments the graph revision once. Record affected
   fields and rows or mark the entire column dirty. Structural edits invalidate dense
   indices. Publish after releasing the mutable borrow. Coalesce input to one pending
   frame per view. A view that missed a change rebuilds from the current revision.
2. **Prepare.** Rust filters, resolves styles into typed columns, updates geometry,
   orders primitives and maintains the spatial index. Keep model positions separate
   from the camera. Store endpoints as node indices. Derive CPU endpoint coordinates
   only where needed. A view owns its selection, camera, caches and resource lifetime.
3. **Present.** Start with a concrete CPU renderer. Once a second implementation
   exists, share a small interface that accepts a borrowed scene, changed ranges
   and viewport. Match once per frame on the chosen backend. Keep inner loops over
   slices. The CPU path reuses pixel and scratch buffers. The WebGL2 experiment
   keeps positions in an indexed GPU texture and endpoint pairs in a static buffer.
   Draw straight edges and instanced discs in batches. Send camera uniforms on pan.
   Coalesce adjacent edits and measure when a whole column upload becomes cheaper.
4. **Recover.** Probe support on a temporary canvas before choosing a context.
   Keep the model and resolved styles in Rust. On context loss stop submission,
   discard stale GPU resources and recreate them from the current scene. If recovery
   fails, replace the drawing canvas, reattach input and present through the CPU
   path. Preserve focus, camera and selection. Repeated disposal cancels callbacks
   and releases resources exactly once.

The [explorer host](../../../graph-explorer-rust/src/host_v4.rs) copies RGBA and
presents it with `putImageData`. The current [Tenon binding](../../../tender/tenon/wit/deps/wasm-js/global.wit)
types canvas context creation for 2D only. At M2 test a second browser host with the
same CPU scene and the [Tender fallback pattern](../../../tender/README.md).
At M3 first prove a Rust-controlled WebGL2 draw through a small browser adapter.
If necessary use a separate core Wasm example with generated bindings. Keep the
adapter to resource operations, bulk buffers and submission. Count bytes and host
calls including any copies. A standalone experiment does not establish Tender
support. Extend Tenon only once the required operations and benefit are known.

## Worked example

Use [network.json](../examples/network.json) and run `node docs/examples/reference.mjs`
from the root. The [reference test](../examples/reference.mjs) establishes element
order, positions and styling inputs. The following frame counters are proposed tests
for a warmed, fixed-size scene without labels or zoom-dependent styles.

| Operation | Expected Rust work | Expected retained GPU work |
| --- | --- | --- |
| Pan 10 pixels right | Project for display and inverse-project for picking. Node b now appears at (70, 0) at unit zoom from zero pan. | Camera update, zero graph bytes uploaded |
| Change only b's fill | Resolve one colour. Keep bounds and edge geometry. | One changed colour, zero position or endpoint updates |
| Move b to (80, 0) | Change one position and its hit entry. Invalidate geometry for e1 and e2. | Update one position. Edge shaders fetch b by index. |
| Remove b | Invalidate affected row mappings, topology and picks. | Rebuild invalidated buffers including edge indices |

A width change can affect edge clipping. A zoom-dependent label policy can change
visibility. Track those dependencies explicitly before extending the zero-upload
expectation to richer scenes.

## Rich views and verification

At M4 add ordered layers for edges, nodes, labels and overlays. Within a layer
preserve explicit order and stable ties. Batch adjacent compatible draws without
reordering transparent marks. Start with circles and rectangles, straight edges,
loops and parallel curves. Use the same geometry for picking, including exact
tests after grid filtering. Cache text measurements by font, text and device scale.
Place selected labels first, then resolve collisions deterministically. Keep full
names available to keyboard users through the inspector even when labels are culled.
Use a glyph atlas only if text profiling justifies it. Route unsupported styles to
the CPU view and report why. A partial renderer must never silently omit a style.

Test at unit and doubled device scale, including resize, overlapping nodes, a
selected crossing, context loss and disposal with a frame pending. Compare the
CPU incremental image to a forced redraw byte for byte. Across backends compare
visible IDs, winning hits and draw order exactly, then inspect documented
antialiasing tolerances on boundary pixels. Check a camera-only run with upload
counters and use the [benchmark driver](../examples/renderers/bench.js) for timing.
A zero-byte upload with slow zoom suggests fill cost, text or host overhead.
A fast frame with a stale hit suggests a missing geometry or camera update.

[Scale decisions](../plan.md#m6-scale) depend on measurements with matched styles,
including startup, transfers and recovery. Keep WebGL2 experimental if it fails
those checks. Start a WebGPU investigation only for a named remaining bottleneck.
Do not maintain three production renderers in anticipation of a gain.

## M3 WebGL2 feasibility experiment and go/no-go decision

**Result: Provisional GO to retain WebGL2 as an experimental path for M6 evaluation; CPU remains the default foundation.**

[`examples/webgl2-experiment`](../../examples/webgl2-experiment/src/lib.rs) compiles the shared `cytoscapers::{Graph, Scene, Viewport}` core to `wasm32-unknown-unknown` and renders straight edges (`gl.LINES`) and antialiased instanced discs (`gl.drawArraysInstanced`, 2 draw calls/frame) in [`webgl2.js`](../../examples/webgl2-experiment/web/webgl2.js) using an indexed `RG32F` GPU position texture (`1024 × ceil(n / 1024)`) and a static edge node-index VBO.

Reproduce from the Cytoscapers root (`node examples/webgl2-experiment/run.mjs`; recorded in [`webgl2-experiment.json`](../examples/baselines/webgl2-experiment.json), 2026-12-27, Firefox `components-v4` 164.0a1 on Mesa Intel UHD Graphics TGL GT1, 814 × 432 viewport, 1-pixel readback synchronized per frame):

| Workload | Camera sweep (30 frames, median) | Graph bytes uploaded during sweep | Bulk all-node move (1 `RG32F` upload) | Edge bytes uploaded during move | Context loss + restore | Unrecoverable loss → CPU fallback |
| --- | ---: | ---: | ---: | ---: | :---: | :---: |
| 10,000 nodes / 12,494 edges | `1 ms` | `0 B` | `6 ms` | `0 B` | Passed (exact pixel hash match) | Passed (camera preserved, 162,104 non-white px) |
| 50,000 nodes / 62,487 edges | `3 ms` | `0 B` | `4 ms` | `0 B` | Passed (exact pixel hash match) | Passed (camera preserved, 189,985 non-white px) |

**Recorded Tenon host gaps (before expanding Tenon WIT):**
1. `HTMLCanvasElement.getContext` in Tenon `global.wit` is typed for `"2d"` only.
2. No `WebGL2RenderingContext` resource (`createShader`/`compileShader`/`createProgram`/`linkProgram`).
3. No GPU buffer, VAO or texture bindings (`createBuffer`/`bufferData`, `createVertexArray`/`vertexAttribPointer`/`vertexAttribDivisor`, `createTexture`/`texImage2D`/`texSubImage2D`).
4. No uniform, blend or instanced draw calls (`uniform*`, `clearColor`/`clear`, `viewport`, `enable`/`blendFunc`, `drawArrays`, `drawArraysInstanced`).
5. No `webglcontextlost` / `webglcontextrestored` event or `getExtension` bindings.

Because the indexed `RG32F` texture architecture achieved `3 ms` camera sweeps (`0 B` uploaded) and `4 ms` bulk moves (`0` edge bytes uploaded) at 50k nodes with verified context recovery and CPU fallback, WebGL2 earned evaluation at M6.

**M6 final backend decision:** Keep **CPU (`CpuRasterizer` + `HitGrid` + `AdaptiveDetailConfig`) as the production default** and retain WebGL2 strictly as an opt-in experimental fast path for large (`>= 50k`) unlabelled straight-edge/disc scenes. See [Scale and backend decision](scale-and-backend-decision.md) for the full 10k, 50k, labelled multi-cluster and 1M-node median/p95 evidence. Tenon WIT stays unchanged and WebGPU remains deferred.
