# Measure, cache and place multi-script text labels

[Guide](../README.md) · [M4](../plan.md#m4-visualization-and-editing) · [Architecture](../architecture.md#rendering-and-layout) · [Geometry and layers](geometry-and-layers.md) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M4](../plan.md#m4-visualization-and-editing)).** Labels are configured through compiled stylesheet declarations (`label`, `font-size`, `color`), measured deterministically in pure Rust across representative scripts and device scales via a bounded [`TextMetricCache`](../../crates/cytoscapers/src/text.rs), placed in Layer 2 with priority collision culling, and always readable in full via [`InspectorSnapshot`](../../crates/cytoscapers/src/interaction.rs) even when visually culled.

## Cytoscape.js mechanism

Cytoscape.js 3.35.1 measures labels by calling Canvas 2D `context.measureText` on the UI thread ([`calculateLabelDimensions`](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/base/coord-ele-math/labels.mjs)) and caches results on each element's private scratch object. In a Wasm + Tender architecture, issuing one DOM `measureText` host call per visible node per zoom step crosses the Wasm/JS boundary thousands of times and breaks headless native test determinism.

## Rust mechanism and trade-offs

**Font measurement and caching decision.** Cytoscapers keeps text measurement pure Rust inside [`text.rs`](../../crates/cytoscapers/src/text.rs) with zero browser host calls during layout or render:

1. **Multi-script advance heuristic (`measure_uncached`):** Classifies Unicode scalar values across four representative script families and snaps advance width and line height to the device pixel grid (`ceil(v * device_scale) / device_scale`):
   - **Latin / ASCII / Cyrillic / Greek:** proportional monospace-anchored (`0.42 × font_size` narrow punctuation/spaces, `0.62 × font_size` standard letters, `0.78 × font_size` wide `M`/`W`)
   - **CJK / Kana / Hangul / Fullwidth:** full-width `1.00 × font_size`
   - **Arabic / Hebrew / combining diacritics:** base letters `0.58 × font_size`; non-spacing combining marks (`0x0300..=0x036F`, Arabic harakat `0x064B..=0x065F`, variation selectors, ZWJ) contribute `0.0` advance and are not counted as separate spacing clusters
   - **Emoji & pictographs:** wide `1.15 × font_size`
2. **Bounded metric cache (`TextMetricCache`):** Keyed by `(text, font_size_tenths, device_scale_tenths)` with default capacity `4096` entries (evicting half when full). Because camera pan and zoom keep `font_size_css` and `device_scale` constant, panning across a labelled graph achieves 100% cache hits after warm-up; changing `device_scale` (`1.0× -> 2.0×`) or `font-size` separates keys cleanly.
3. **Priority collision placement (`place_labels`):** Runs a stable two-tier sort placing prioritized rows (selected or keyboard-focused nodes) ahead of all other nodes, then culls off-screen boxes and any candidate whose AABB (padded by `2 CSS px`) intersects an already-placed label.
4. **Zero-cost omission:** [`ExplorerStyleState`](../../crates/cytoscapers/src/style.rs) skips allocating `node_label`, `node_font_size`, and `node_text_color` columns entirely when the active [`Stylesheet`](../../crates/cytoscapers/src/stylesheet.rs) contains no `label` declaration.
5. **Revisit trigger:** If browser apps require exact kerning or complex RTL/Indic glyph shaping on canvas, add an optional host-measured glyph-atlas adapter behind a Cargo feature while keeping `TextMetricCache` as the headless and fallback contract.

**Representative script measurements (`12 px` CSS font size, verified by `m4_visualization.rs`):**

| Script | Sample | Visible spacing clusters | Advance at `1.0×` (CSS px) | Advance at `2.0×` (CSS px) |
| --- | --- | ---: | ---: | ---: |
| Latin | `"Alpha-Node"` | `10` | `72.0` | `72.0` |
| CJK | `"ネットワーク"` | `6` | `72.0` | `72.0` |
| Arabic (with harakat) | `"شَبَكَة"` | `4` *(3 zero-width marks)* | `28.0` | `28.0` |
| Emoji + Latin | `"🔗Graph"` | `6` | `51.0` | `51.0` |

## Worked example

Run the text measurement and priority culling tests from the repository root:

```sh
cargo test -p cytoscapers --test m4_visualization text_measurement_cache_multi_script_and_priority_label_culling
```

With two overlapping nodes `n1` (`"First Node"`) at `(100, 100)` and `n2` (`"Second Node"`) at `(104, 100)`:

- With no focus or selection, `n1` is placed and `n2`'s label is culled by AABB collision (`scene.placed_labels().len() == 1`).
- Focusing or selecting `n2` pushes `n2`'s dense row into `Scene::set_overlays`'s priority list, promoting `"Second Node"` ahead of `"First Node"` on the next frame while `"First Node"` remains readable in full via [`EditorController::inspect`](../../crates/cytoscapers/src/interaction.rs).

## Checks and failure diagnosis

- [`crates/cytoscapers/tests/m4_visualization.rs`](../../crates/cytoscapers/tests/m4_visualization.rs) verifies Latin, CJK, Arabic (with combining marks), and Emoji metrics across `10 px`, `12 px`, `18 px` and `1.0×` / `2.0×` device scales, cache hit counters, bounded capacity eviction (`entries <= capacity`), and priority label promotion on collision.
- [`examples/multigraph-editor/src/main.rs`](../../examples/multigraph-editor/src/main.rs) exercises all four scripts in one rendered multigraph (`labels_1x=4`, `text_cache=4/8` across `1×` and `2×` renders).
- If a label disappears unexpectedly, check `scene.placed_labels()` first (collision culling vs. off-screen clip), then verify `style.node_label(row)` and `node_opacity(row) > 0.01`.
