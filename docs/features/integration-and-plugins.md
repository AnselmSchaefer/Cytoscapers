# Integrate across browsers, stabilize linked extensions and sandbox layout plugins

[Guide](../README.md) · [Architecture](../architecture.md#ownership-and-dependency-direction) · [M7](../plan.md#m7-integration-and-extensions) · [Rust extensions](rust-extensions.md) · [Browser matrix](../examples/baselines/m7-browser-matrix.json) · [Plugin comparison](../examples/baselines/m7-plugin-comparison.json) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M7](../plan.md#m7-integration-and-extensions)).** Cytoscapers ships four integration surfaces backed by automated tests and recorded baselines:

1. **Tested browser compatibility matrix** ([`examples/portable-browser/matrix.mjs`](../../examples/portable-browser/matrix.mjs), [`m7-browser-matrix.json`](../examples/baselines/m7-browser-matrix.json)) verifying identical input, rendering, batched JS facade, CSV import, missing-GPU operation, `WEBGL_lose_context` → CPU recovery, and 100× disposal on every tested browser.
2. **Stabilized linked Rust extension contract** ([`extension.rs`](../../crates/cytoscapers/src/extension.rs), `LINKED_EXTENSION_ABI_VERSION = 1`, `trait GraphExtension`) proven with the downstream [`examples/degree-extension`](../../examples/degree-extension/src/lib.rs) package and M3 → M7 migration notes.
3. **Zero-import WebAssembly layout plugin prototype** ([`examples/wasm-layout-plugin`](../../examples/wasm-layout-plugin/src/lib.rs), [`host.mjs`](../../examples/wasm-layout-plugin/host.mjs)) enforcing zero Wasm imports, ABI/revision/length/finiteness validation, `PluginLimits`, and hard worker termination of stalled infinite loops, benchmarked against linked native Rust `CircleLayout`.
4. **Tracked prioritized consumer additions** — each tracked independently below:
   - **Addition 1 (Exchange format):** Zero-dependency CSV edge-list import/export ([`csv.rs`](../../crates/cytoscapers/src/csv.rs)), compiling even under `--no-default-features`.
   - **Addition 2 (JavaScript facade):** Batched JS command facade ([`facade.js`](../../examples/portable-browser/web/facade.js) + `apply_command_batch` in [`portable-browser`](../../examples/portable-browser/src/lib.rs)) reducing multi-command JS interactions to a single JS → Wasm boundary crossing.

**Compatibility claim policy:** Cytoscapers claims browser compatibility **only** for targets whose automated matrix run ends with `status === "passed"`. Untested or unavailable browsers are recorded explicitly as `untested_unavailable` and are **not** claimed supported until tested.

## Tested browser compatibility matrix

Recorded by `node examples/portable-browser/matrix.mjs --out docs/examples/baselines/m7-browser-matrix.json` against the identical `594,766 B` `portable_browser.wasm` artifact served with strict MIME types and `X-Content-Type-Options: nosniff`:

| Matrix target | Engine & version | GPU / context mode | Init (ms) | Frame 1 (ms) | Batched facade | CSV import | 100× disposal | Support status |
| --- | --- | --- | ---: | ---: | --- | --- | --- | --- |
| `chromium-missing-gpu` | Chromium 158 (`--disable-gpu --disable-webgl --disable-webgl2`) | `missing_gpu_cpu_only` (`webgl2Available: false`) | `14.2` | `3.1` | `3 cmds / 1 call`, pick `"b"` | `3 nodes / 2 edges` | `0` live views/listeners/bytes | **Tested & supported** |
| `chromium-webgl2-context-loss` | Chromium 158 (SwiftShader WebGL2) | `webgl2_context_loss_cpu_fallback` (`webglcontextlost` fired → CPU pick `"b"`) | `13.5` | `3.8` | `3 cmds / 1 call`, pick `"b"` | `3 nodes / 2 edges` | `0` live views/listeners/bytes | **Tested & supported** |
| `firefox-missing-gpu` | Firefox 164 (`webgl.disabled: true`) | `missing_gpu_cpu_only` (`webgl2Available: false`) | `63.0` | `2.0` | `3 cmds / 1 call`, pick `"b"` | `3 nodes / 2 edges` | `0` live views/listeners/bytes | **Tested & supported** |
| `firefox-webgl2-context-loss` | Firefox 164 (Intel HD Graphics WebGL2) | `webgl2_context_loss_cpu_fallback` (`webglcontextlost` fired → CPU pick `"b"`) | `21.0` | `2.0` | `3 cmds / 1 call`, pick `"b"` | `3 nodes / 2 edges` | `0` live views/listeners/bytes | **Tested & supported** |
| `webkit-probe` | Playwright WebKit 2370 (`MiniBrowser`) | Failed to launch (`libicudata.so.74: cannot open shared object file`) | — | — | — | — | — | **Untested — NOT claimed** |

Every passing target executes the exact same verification script ([`host.js`](../../examples/portable-browser/web/host.js)): mount two independent views (`480×320 @ 1×`, `320×200 @ 2×`), pick `"b"`, pan `(40, 25)`, confirm pixel hash changes and old/new pick coordinates update, dispose `v1` with a queued `requestAnimationFrame` without disturbing `v2`, cycle 100 mount/draw/schedule/dispose views back to zero retained bytes/listeners/frames, flush 3 batched facade commands in 1 Wasm call, verify missing-GPU or `WEBGL_lose_context` → CPU recovery, and round-trip CSV edge-list import.

## Host setup and troubleshooting

### Minimal static-host requirements

1. **Serve `.wasm` as `application/wasm` and `.js` as `text/javascript; charset=utf-8`** with `X-Content-Type-Options: nosniff`. Missing `application/wasm` breaks `WebAssembly.instantiateStreaming` and fails strict MIME checks.
2. **Keep CSS size and backing-buffer size distinct.** Pass CSS dimensions and `window.devicePixelRatio` to `mount_view(cssW, cssH, dpr)`, set `canvas.width = view_buffer_width(id)` and `canvas.height = view_buffer_height(id)`, and set `canvas.style.width` / `canvas.style.height` to CSS pixels. Pass canvas-local **CSS** coordinates to `pick_view` and `zoom_view`.
3. **Reuse one `ImageData` per mounted view.** Copy the RGBA slice once from Wasm linear memory (`view.clamped.set(src)`) and call `ctx.putImageData(view.imageData, 0, 0)`. Never recreate `ImageData` per frame.
4. **Select scalar vs SIMD128 Wasm before instantiation.** Default builds target baseline scalar `wasm32-unknown-unknown` and run everywhere. Serve a `+simd128` build only after feature detection succeeds (see [Rust build policy](../architecture.md#rust-api-and-build-policy)).

### Troubleshooting quick reference

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `WebAssembly.instantiate` fails with MIME error | Server returned `application/octet-stream` for `.wasm` | Configure `application/wasm` with `X-Content-Type-Options: nosniff`. |
| Picks miss nodes on Retina / HiDPI displays | Passing physical buffer pixels instead of CSS pixels to `pick_view` | Subtract `canvas.getBoundingClientRect()` top-left in CSS pixels; do not multiply by `devicePixelRatio`. |
| Blank canvas after GPU reset or tab restore | Experimental WebGL2 context lost without CPU fallback | Listen for `webglcontextlost`, call `event.preventDefault()`, and present the CPU `Scene` (`putImageData`) using the existing `Viewport`. |
| Memory grows across route changes | View disposed without cancelling `rAF` or removing listeners | Call `dispose(viewId)` (idempotent) to cancel pending `requestAnimationFrame`, detach listeners, and call `wasm.dispose_view(id)`. |
| `WebAssembly.Module` fails on older browsers | Serving a `-C target-feature=+simd128` artifact unconditionally | Probe SIMD128 support first or serve the default scalar `wasm32-unknown-unknown` binary. |

## Stabilized linked Rust extension contract & migration notes

Linked Rust extensions compile directly into the host application with zero per-element dynamic dispatch ([`extension.rs`](../../crates/cytoscapers/src/extension.rs)):

```rust
pub const LINKED_EXTENSION_ABI_VERSION: u32 = 1;

pub trait GraphExtension {
    fn name(&self) -> &'static str;
    fn abi_version(&self) -> u32 { LINKED_EXTENSION_ABI_VERSION }
    fn apply(&mut self, graph: &mut Graph) -> Result<Option<ChangeRecord>, GraphError>;
}
```

- **Read through `GraphRead`**, build an owned [`NodePatch`](../../crates/cytoscapers/src/edit.rs) or [`LayoutOutput`](../../crates/cytoscapers/src/layout.rs), and commit once via `Graph::apply_patch`, `Graph::commit`, or `Graph::apply_layout`.
- **Return `Ok(None)` when cached inputs are unchanged** (e.g. comparing `(view.graph_id(), view.topology_rebuild_count())`), keeping camera sweeps at zero recalculation cost.

### Migration example (M3 → M7): `examples/degree-extension`

In M3, [`DegreeExtension`](../../examples/degree-extension/src/lib.rs) exposed an inherent `refresh(&mut self, graph: &mut Graph)` method. Migrating to the stabilized M7 contract keeps `refresh` intact and adds a 9-line `GraphExtension` implementation so hosts can store heterogeneous extensions as `&mut dyn GraphExtension` with one dispatch per refresh:

```rust
impl GraphExtension for DegreeExtension {
    fn name(&self) -> &'static str {
        "degree-extension"
    }

    fn apply(&mut self, graph: &mut Graph) -> Result<Option<ChangeRecord>, GraphError> {
        self.refresh(graph)
    }
}
```

Verified in [`examples/degree-extension/tests/degree_extension.rs`](../../examples/degree-extension/tests/degree_extension.rs) (`degree_extension_works_via_stabilized_graph_extension_trait`).

## Zero-import WebAssembly layout plugin prototype

Before enabling untrusted external plugins, M7 defines a minimal flat-buffer boundary in [`extension.rs`](../../crates/cytoscapers/src/extension.rs) (`PluginLimits`, `PluginLayoutRequest`, `PluginLayoutResponse`, `validate_plugin_layout_response`) and exercises it end to end in [`examples/wasm-layout-plugin`](../../examples/wasm-layout-plugin/src/lib.rs) + [`host.mjs`](../../examples/wasm-layout-plugin/host.mjs).

### Plugin specification

| Concern | Contract |
| --- | --- |
| **Imports** | **Zero** (`WebAssembly.Module.imports(mod).length === 0`). Verified *before* `WebAssembly.Instance` creation; any declared import (e.g. `env.leak`) is rejected immediately. |
| **ABI version** | Exported `abi_version() -> u32` must equal `LINKED_EXTENSION_ABI_VERSION` (`1`). |
| **Input arrays** | Flat linear-memory buffers: `x: f64[N]`, `y: f64[N]`, `sources: u32[M]`, `targets: u32[M]`. Total serialized transfer is `32·N + 8·M` bytes (in + out). |
| **Output validation** | Host checks `abi_version`, `graph_id`, `revision`, `x.len() == N`, `y.len() == N`, `N <= limits.max_nodes`, and `f64::is_finite` on every coordinate via `validate_plugin_layout_response`. |
| **Revision handling** | Any graph edit — including detaching and restoring a node whose handle becomes valid again — advances `Revision`, causing stale plugin outputs to be rejected (`GraphError::RevisionMismatch`). |
| **Resource limits & cancellation** | Enforced via `PluginLimits { max_nodes, max_edges, timeout_ms }` inside an isolated worker thread; exceeding `timeout_ms` calls `worker.terminate()` to kill infinite loops cleanly. |

### Rejected results & containment checks (verified)

Run `node examples/wasm-layout-plugin/host.mjs` and `cargo test -p cytoscapers --test m7_integration_and_extensions`:

| Case | Trigger | Host outcome |
| --- | --- | --- |
| **Forbidden host import** | Minimal Wasm binary declaring `(import "env" "leak" (func))` | Rejected *before* instantiation (`code: "imports_forbidden"`, `imports: ["env.leak"]`). |
| **Non-finite coordinate** | `mode = 1` sets `x[0] = NaN` (or `Infinity` in Rust test) | Rejected (`code: "non_finite_coordinate"` / `GraphError::NonFinitePosition`); graph untouched. |
| **Mismatched output length** | `mode = 2` returns `node_count + 5` (`13` vs expected `8`) | Rejected (`code: "length_mismatch"` / `GraphError::InvalidColumnInput`); graph untouched. |
| **Stale revision (incl. detach+restore)** | Graph mutated or element detached & restored while plugin ran | Rejected (`code: "revision_mismatch"` / `GraphError::RevisionMismatch`); graph untouched. |
| **Stalled infinite loop** | `mode = 3` spins forever (`timeoutMs = 150`) | Worker terminated cleanly (`code: "plugin_timeout_terminated"`, `elapsedMs: 153.35`, `terminateMs: 2.23`). |

### Measured transfer cost vs linked Rust `CircleLayout`

Recorded in [`m7-plugin-comparison.json`](../examples/baselines/m7-plugin-comparison.json) (`29,838 B` zero-import `.wasm`, 5 samples each):

| Graph size | Transfer payload | Isolated worker total (median) | Linear-memory copy in / exec / copy out | Linked native Rust `CircleLayout` (median) | Isolated / Linked ratio |
| --- | ---: | ---: | --- | ---: | ---: |
| `10,000` nodes, `20,000` edges | `480,000 B` | `15.86 ms` | `0.15 ms` / `0.17 ms` / `0.03 ms` | `1.48 ms` | `10.7×` |
| `50,000` nodes, `100,000` edges | `2,400,000 B` | `17.35 ms` | `0.83 ms` / `1.20 ms` / `0.59 ms` | `11.14 ms` | `1.6×` |

**Takeaway:** Linear-memory copying itself is inexpensive (`0.18 ms` at 10k nodes, `1.42 ms` at 50k nodes), while spawning and instantiating an isolated worker costs ~`15 ms` fixed overhead. Keep trusted extensions and interactive layouts **linked in Rust** (`GraphExtension` / `LayoutJob`); use isolated zero-import Wasm workers only for untrusted or long-running layouts where the ~15 ms containment overhead is negligible compared to solve time.

## Prioritized consumer additions (tracked separately)

| Addition | Consumer need | Implementation & cost | Tests |
| --- | --- | --- | --- |
| **1. CSV edge-list exchange** | Tabular network import/export without JSON or `serde` overhead (`source,target[,weight[,id]]`) | [`crates/cytoscapers/src/csv.rs`](../../crates/cytoscapers/src/csv.rs) — zero extra dependencies, works with `--no-default-features` and `wasm32` | [`m7_integration_and_extensions.rs`](../../crates/cytoscapers/tests/m7_integration_and_extensions.rs) (`csv_edge_list_round_trip_and_diagnostics`) and browser matrix `csvImport` |
| **2. Batched JavaScript facade** | Avoid per-call JS → Wasm FFI overhead when JS hosts issue multiple camera/view updates | [`examples/portable-browser/web/facade.js`](../../examples/portable-browser/web/facade.js) + `apply_command_batch` in [`examples/portable-browser/src/lib.rs`](../../examples/portable-browser/src/lib.rs) — queues `pan`/`zoom`/`fit` and flushes in 1 boundary call | Browser matrix `batchedFacade` (`3 cmds / 1 call`, verified pick `"b"` across Chromium & Firefox) |

## Worked example

Run all M7 verification suites from the Cytoscapers root:

```sh
cargo test -p cytoscapers --test m7_integration_and_extensions
cargo test -p degree-extension
node examples/wasm-layout-plugin/host.mjs --out docs/examples/baselines/m7-plugin-comparison.json
node examples/portable-browser/matrix.mjs --out docs/examples/baselines/m7-browser-matrix.json
```

## Checks and failure diagnosis

- **Rust contract & CSV tests:** [`crates/cytoscapers/tests/m7_integration_and_extensions.rs`](../../crates/cytoscapers/tests/m7_integration_and_extensions.rs) and [`examples/degree-extension/tests/degree_extension.rs`](../../examples/degree-extension/tests/degree_extension.rs).
- **Zero-import plugin sandbox & transfer benchmark:** [`examples/wasm-layout-plugin/host.mjs`](../../examples/wasm-layout-plugin/host.mjs) (`--out docs/examples/baselines/m7-plugin-comparison.json`). If a Rust toolchain change introduces an unexpected Wasm import, `verifyZeroImports` fails immediately listing `module.name`.
- **Cross-browser matrix:** [`examples/portable-browser/matrix.mjs`](../../examples/portable-browser/matrix.mjs) (`--out docs/examples/baselines/m7-browser-matrix.json`). Set `CHROMIUM`, `FIREFOX`, or `WEBKIT` environment variables to point at alternate binaries; WebKit support stays unclaimed until `webkit-probe` runs cleanly and records `status: "passed"`.
