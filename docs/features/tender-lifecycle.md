# Mount, update and dispose independent graph views

[Guide](../README.md) · [M2 explorer](../plan.md#m2-explorer) · [Browser rendering](browser-rendering.md) · [Rust architecture](../architecture.md#tender-lifecycle) · [Contribution workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M2](../plan.md#m2-explorer)).** Cytoscapers extracts viewport math, spatial hit testing, temporary fixed explorer styling, parameterized CPU rasterization and host lifecycle control into reusable library modules (`viewport`, `hit`, `style`, `render`, `scene`, `view`). Multiple views of different sizes and device scales can share one [`Graph`](../../crates/cytoscapers/src/graph.rs) (or separate graphs) with isolated cameras, filters, highlights, caches and disposal lifetimes.

**Tested browser hosts (claim support only for these hosts):**
- **Firefox `components-v4` 164.0a1** via native zero-JS Wasm Components (`examples/explorer`, Tender: Polder + consolidated Tenon).
- **Chromium 158.0.8127.107** (no native `WebAssembly.Component` support) via a standard core-Wasm `wasm32-unknown-unknown` host (`examples/portable-browser`).

Safari/WebKit and stock Firefox without components-v4 remain untested until M7.

## Coordinate spaces, invalidation and the pixel copy

[`Viewport`](../../crates/cytoscapers/src/viewport.rs) separates three coordinate spaces:

1. **Model space** `(mx, my)`: graph coordinates stored in dense `Graph` slices.
2. **CSS pixels** `(cx, cy)`: `css = model × zoom + pan`, reversed via `css_to_model` for pointer picking (`radius = 4 + 2 / zoom`, topmost dense row wins).
3. **Backing buffer pixels** `(bx, by)`: `buffer = css × device_scale`, sized `round(css_width × device_scale) × round(css_height × device_scale)`.

At `zoom = 2`, `pan = (10, 5)` and `device_scale = 2`, model point `(20, 10)` lands at `(50, 25)` CSS pixels and `(100, 50)` buffer pixels; a pointer event at `(50, 25)` CSS pixels picks that node identically at both `device_scale = 1` and `device_scale = 2`.

[`CpuRasterizer`](../../crates/cytoscapers/src/render.rs) caches the background-plus-edges `base` buffer keyed by `(buffer_width, buffer_height, device_scale, zoom, pan_x, pan_y, edge_version)`:

- **Filter & hop colour changes** touch only per-view node colours/classes; `edge_version` stays unchanged so `base` is copied without re-rasterizing edges (`edge_cache_hits` increments).
- **Highlight, pan, zoom, resize, device-scale change or bulk position updates** invalidate `base` and re-rasterize edges once. Incremental frames match `Scene::render_full` byte-for-byte (verified in [`scene_lifecycle.rs`](../../crates/cytoscapers/tests/scene_lifecycle.rs)).
- **Pixel hand-over:** Both browser hosts copy the `width × height × 4` RGBA slice once into a reusable `Uint8ClampedArray` backing an `ImageData` and call `ctx.putImageData(imageData, 0, 0)` — two host calls per frame regardless of node or edge count.

## Callback ownership and Tenon consolidation

[`ViewHost`](../../crates/cytoscapers/src/view.rs) keeps browser bindings out of `cytoscapers`. [`MountedView<H>`](../../crates/cytoscapers/src/view.rs) owns:

- **Coalesced scheduling:** repeated `request_frame()` calls schedule at most one pending `H::FrameHandle` per `ViewId`.
- **Owned listener handles:** `attach_listeners` returns explicit removal handles detached on `dispose()`.
- **Idempotent disposal + `Drop` backstop:** `dispose()` marks the view inactive, calls `cancel_frame` if a frame is pending, detaches every listener, and frees pixel, scratch, style and hit-grid buffers (`retained_bytes() == 0`). Any late `on_frame` or `on_event` call after disposal returns harmlessly without touching the host.

Wheel events, listener removal (`removeEventListener`) and frame cancellation (`cancelAnimationFrame`) were consolidated into sibling Tenon ([`global.wit`](../../../tender/tenon/wit/deps/wasm-js/global.wit) and [`hoist-callbacks.mjs`](../../../tender/tenon/tools/hoist-callbacks.mjs)), removing the duplicate WIT and hoist tool that the original prototype carried. [`examples/explorer/src/host_v4.rs`](../../examples/explorer/src/host_v4.rs) routes animation frames per `ViewId` and pairs each secondary view with a Polder `ViewScope` + `Signal` that disposes its effects and removes its DOM root.

## Worked examples

### 1. Native Rust two-view and 100× disposal tests (no browser required)

```sh
cargo test -p cytoscapers --test scene_lifecycle
```

### 2. Rebuilt Tender Explorer (Firefox `components-v4`, two views + 100× mount/dispose)

Requires sibling `../tender` and `../graph-explorer-rust` (for its BiDi harness), `wasm-tools 1.262.0`, and Firefox `components-v4`:

```sh
./examples/explorer/scripts/build.sh
node examples/explorer/scripts/test.mjs
```

Expected output (verified 2026-12-27):

```text
web/graph.wasm: 248742 bytes
M2 Tender Explorer QA passed (10k semantics match, fps=84.7, 100x mount/dispose listeners 6->6, effects 7->7, signals 4->4, frames 0->0, cancelled=101, framesAfterDispose=0).
```

### 3. Second browser host without native Wasm Component support (Chromium 158)

Runs the same `cytoscapers::Scene` compiled to core `wasm32-unknown-unknown` in headless Chromium (`typeof WebAssembly.Component === "undefined"`):

```sh
node examples/portable-browser/smoke.mjs
```

Recorded result ([`portable-browser-chromium.json`](../examples/baselines/portable-browser-chromium.json), Chromium 158.0.8127.107, 2026-12-27):

| Metric | Value |
| --- | --- |
| Native `WebAssembly.Component` | `false` |
| Core Wasm binary (`portable_browser.wasm`, release) | `360,580 B` (includes JSON parser for `network.json`) |
| Fetch + `WebAssembly.instantiate` | `5.9 ms` |
| Load `network.json` + first render (`480×320`) | `3.0 ms` load · `1.8 ms` render |
| Pick `b` before / after `(+40, +25)` pan | `"b"` → `null` at old coords, `"b"` at panned coords |
| Host calls & copies per frame | `2` calls (`clamped.set` + `putImageData`), `1` linear-memory copy |
| Two views (`480×320` @ 1× & `320×200` @ 2×) + 100× dispose | `101` frames cancelled, `0` live views, `0` live listeners, `0` live frames, `0 B` retained |
| Host gaps vs. Tender | Requires manual `alloc`/`dealloc` + UTF-8 marshalling and ~180 lines of [`host.js`](../../examples/portable-browser/web/host.js) glue instead of zero-JS WIT imports |

## Before-and-after measurements (M2 vs. pre-extraction Rust explorer)

Collected on 2026-12-27 with `node examples/explorer/scripts/bench-compare.mjs --runs 5` ([`m2-explorer-comparison.json`](../examples/baselines/m2-explorer-comparison.json)): 5 alternating fresh headless Firefox `components-v4` runs per configuration on an 11th Gen Intel Core i5-11400H (Linux 7.3.6-11-omarchy, `layout.frame_rate=0`, seed 7, 958 × 598 CSS px, no labels). Every run matched the pre-extraction explorer on all semantic checks (`dimmed`, `hovered`, `unfaded`, `reached`, `maxHops`).

Each cell gives **median [min..max]** across 5 alternating runs (ms; higher is better only for `animate fps`).

| Operation | 10k Pre-extraction | 10k M2 Extracted | 50k Pre-extraction | 50k M2 Extracted |
| --- | ---: | ---: | ---: | ---: |
| Build graph (ms) | 1 [1..3] | 4 [3..5] | 7 [6..16] | 16 [14..19] |
| First render (ms) | 19 [17..20] | 16 [12..19] | 40 [33..69] | 45 [34..51] |
| Filter action (ms) | 0 [0..0] | 0 [0..0] | 0 [0..0] | 0 [0..0] |
| Filter render (ms) | 5 [5..6] | 4 [4..5] | 8 [8..17] | 9 [8..10] |
| Hover hit (ms) | 0 [0..0] | 0 [0..0] | 0 [0..0] | 0 [0..0] |
| Highlight action (ms) | 0 [0..0] | 0 [0..0] | 0 [0..0] | 0 [0..0] |
| Highlight render (ms) | 9 [9..16] | 10 [9..11] | 21 [20..22] | 22 [20..27] |
| Hops action (ms) | 0 [0..0] | 1 [0..1] | 2 [2..3] | 2 [2..3] |
| Hops render (ms) | 5 [4..7] | 4 [4..5] | 8 [7..11] | 9 [7..10] |
| Wheel zoom render (ms) | 7 [7..11] | 10 [7..14] | 21 [18..24] | 21 [20..23] |
| Animate all nodes (fps) | 89.1 [83.3..100.0] | 91.7 [81.4..99.0] | 40.4 [36.2..43.6] | 39.9 [37.7..42.2] |

**Regression investigation and accepted trade-off.** Initial extraction measured `build graph` at `26 ms` (10k) and `54 ms` (50k) because `Graph::from_columns` eagerly allocated `2(n + m)` heap `String`s into `ext_id_map` and duplicated dense `f64` columns into `n` per-node `BTreeMap`s. Replacing default columnar IDs with a single contiguous `id_arena` (`"n0"…`, `"e0"…`) and keeping dense `f64` columns directly in `ColumnStore` reduced build time to `4 ms` (10k) and `16 ms` (50k) — a 3.4×–6.5× speedup. The remaining `+3 ms` (10k) / `+9 ms` (50k) over the unvalidated prototype is accepted as the cost of generational slot tables, endpoint/finiteness validation, external ID preservation and per-view isolation. All interactive operations (filter, hover, highlight, hops, zoom, animation) match the pre-extraction prototype within run-to-run spread.
