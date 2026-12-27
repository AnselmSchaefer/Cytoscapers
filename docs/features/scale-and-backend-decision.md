# Profile scale, adaptive detail and choose the production backend

[Guide](../README.md) · [M6](../plan.md#m6-scale) · [Performance rationale](../design.md#why-start-from-the-explorer) · [Browser rendering](browser-rendering.md) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M6](../plan.md#m6-scale)).** All measurements below are new release-mode benchmarks of the implemented [`cytoscapers`](../../crates/cytoscapers/src/lib.rs) crate (`examples/scale-bench`), kept separate from the historical prototype study (`docs/cytoscape-rust-port-on-tender.html`) and sibling Explorer/Boxer runs.

**Production backend decision:**

- **Default production backend: CPU (`CpuRasterizer` + `HitGrid` + `AdaptiveDetailConfig`).** Meets the 10k (`p95 <= 16.7 ms`), 50k (`p95 <= 33.3 ms`) and 1M-node adaptive targets across both unlabelled and labelled multi-cluster graphs with full shape, arrowhead, Bezier/loop, label and overlay parity and zero GPU context-loss surface.
- **WebGL2 status: Retained as an opt-in experimental fast path only** (`examples/webgl2-experiment`). It provides a repeatable `3 ms` camera-sweep win (`0 B` uploaded) and `4 ms` bulk move at 50k unlabelled discs/straight edges, but lacks M4 shapes, arrowheads, curves and glyph-atlas labels and would require five new Tenon WIT interfaces. Keep CPU default until a consumer requires GPU-accelerated 50k+ continuous full-detail camera sweeps.
- **WebGPU and shared-memory workers: Deferred.** Single bounded `ForceLayout` steps take `0.60 ms` p95 at 1,000 nodes and `3.98 ms` p95 at 5,000 nodes, staying well inside the `16.7 ms` frame budget without workers. Revisit workers only when a measured single-step layout workload exceeds `16.7 ms` (roughly `>= 20,000` nodes), and WebGPU only for a reproducible GPU bottleneck that WebGL2 cannot solve.

## Scene definitions and profiling instructions

Reproduce the full M6 profile from the repository root:

```sh
cargo run --release -p scale-bench > docs/examples/baselines/m6-scale-profile.json
cargo test -p cytoscapers --test m6_scale_and_adaptive
RUSTFLAGS="-D warnings -C target-feature=+simd128" cargo check -p cytoscapers --target wasm32-unknown-unknown
```

**Five benchmark scenes (`814 × 432` CSS px, `device_scale = 1.0`, recorded in [`m6-scale-profile.json`](../examples/baselines/m6-scale-profile.json) on Linux `rustc 1.99.1`):**

| Scene | Nodes | Edges | Avg degree | Long edges (`> 25%` diag) | Labels (`fit` / `16× zoomed`) | Load | Retained scene |
| --- | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| `explorer_10k_unlabelled` | `10,000` | `12,375` | `2.48` | `0.00%` | `0 / 0` | `1.48 ms` | `10.5 MB` |
| `explorer_50k_unlabelled` | `50,000` | `62,220` | `2.49` | `0.00%` | `0 / 0` | `6.14 ms` | `14.6 MB` |
| `multicluster_10k_labelled` | `10,000` | `21,403` | `4.28` | `5.06%` | `5 / 143` | `1.85 ms` | `14.1 MB` |
| `multicluster_50k_labelled` | `50,000` | `107,117` | `4.28` | `4.64%` | `3 / 169` | `7.37 ms` | `32.5 MB` |
| `explorer_1m_stress` | `1,000,000` | `1,248,750` | `2.50` | `0.00%` | `0 / 0` | `125.14 ms` | `113.3 MB` |

## End-to-end frame and interaction measurements (median / p95)

Sample counts: `N = 15` (10k), `N = 11` (50k), `N = 5` (1M), `N = 20` (picking), each preceded by 1 warm-up call.

| Scene | Full fit (med / p95) | Cached filter (med / p95) | Highlight (med / p95) | Hops (med / p95) | Zoomed full (med / p95) | Zoomed indexed (med / p95) | Zoomed preview (med / p95) | Adaptive balanced (med / p95) | Adaptive fast (med / p95) | Pick (p95) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `explorer_10k_unlabelled` | `3.12 / 3.19` | `1.55 / 1.73` | `3.80 / 4.36` | `1.89 / 2.27` | `1.68 / 2.59` | `1.68 / 2.38` | `1.72 / 1.92` | `1.25 / 1.58` | `2.61 / 3.49` | `< 0.01` |
| `explorer_50k_unlabelled` | `7.42 / 8.00` | `5.03 / 5.70` | `11.52 / 12.10` | `7.10 / 7.73` | `3.20 / 3.40` | `2.41 / 2.53` | `2.59 / 3.15` | `6.10 / 6.60` | `4.87 / 5.86` | `< 0.01` |
| `multicluster_10k_labelled` | `6.22 / 7.06` | `2.54 / 3.52` | `7.72 / 8.47` | `3.06 / 3.92` | `8.76 / 9.03` | `5.90 / 6.17` | `6.05 / 6.32` | `1.31 / 2.23` | `5.00 / 6.71` | `< 0.01` |
| `multicluster_50k_labelled` | `25.05 / 25.82` | `6.89 / 7.78` | `32.14 / 33.87` | `11.38 / 12.62` | `31.07 / 31.27` | **`13.06 / 13.21`** | `13.14 / 14.27` | **`9.47 / 9.85`** | **`5.87 / 6.05`** | `< 0.01` |
| `explorer_1m_stress` | `72.08 / 79.81` | `64.01 / 64.28` | `190.85 / 191.13` | `110.18 / 111.03` | `12.62 / 12.66` | **`5.36 / 5.48`** | `5.39 / 5.49` | **`7.29 / 8.37`** | **`6.40 / 7.20`** | `< 0.01` |

**Isolated optimization impact:**

- **Edge-layer caching (`cached_filter_frame` vs `full_fit_frame`):** Cuts 50k labelled filter latency **3.3×** (`25.82 ms -> 7.78 ms` p95).
- **Spatial edge culling (`zoomed_indexed_detail` vs `zoomed_full_frame`):** Cuts 50k labelled zoomed latency **2.4×** (`31.27 ms -> 13.21 ms` p95) and 1M zoomed latency **2.3×** (`12.66 ms -> 5.48 ms` p95).
- **Viewport label culling (`scene.rs`):** Culls off-screen label anchors before `TextMetricCache::measure` and caps unselected candidates (`512`), keeping 50k labelled graphs under `13.21 ms` p95 while preserving selected/focused label priority.
- **Adaptive detail (`render_adaptive`):** Cuts 1M-node overview latency **9.5×** (`79.81 ms -> 8.37 ms` p95 Balanced, `7.20 ms` p95 FastOverview) and 50k labelled overview **4.3×** (`25.82 ms -> 6.05 ms` p95 FastOverview) while preserving 100% exact graph queries and picking.

**Layout-only vs end-to-end timings (separate from frame rendering):**

| Size | Single `ForceLayout` step (med / p95, N=10) | Full 60-step layout only | Apply + fit + render | End-to-end |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 nodes / 1,210 edges | `0.59 / 0.60 ms` | `33.12 ms` | `1.83 ms` | `34.95 ms` |
| 5,000 nodes / 6,161 edges | `3.98 / 3.98 ms` | `250.82 ms` | `4.67 ms` | `255.48 ms` |

## Quality settings and largest usable workload per interaction

| Profile (`AdaptiveDetailConfig`) | `edge_budget` | `node_budget` | `max_label_candidates` | Intended use |
| --- | ---: | ---: | ---: | --- |
| `QualityProfile::Full` | `usize::MAX` | `usize::MAX` | `4096` | Settled export/inspection up to 50k nodes |
| `QualityProfile::Balanced` *(default)* | `32,768` | `131,072` | `512` | Interactive exploration across 10k–1M nodes |
| `QualityProfile::FastOverview` | `12,288` | `65,536` | `128` | Continuous wheel/pan gestures at 50k–1M nodes |

**Largest usable interactive workload per operation (keeping p95 under 16.7 ms / 33.3 ms):**

- **Hover / node pick (`HitGrid`):** `1,000,000+` nodes (`< 0.01 ms` p95).
- **Zoomed pan / local inspection (`render_indexed_detail`):** `1,000,000` nodes (`5.48 ms` p95 unlabelled) / `50,000` labelled nodes (`13.21 ms` p95).
- **Adaptive overview pan/zoom (`render_adaptive`):** `1,000,000` nodes (`8.37 ms` p95 Balanced, `7.20 ms` p95 FastOverview).
- **Score filter & hop colouring (cached edge layer):** `50,000` labelled or unlabelled nodes (`5.70–12.62 ms` p95); at `1,000,000` nodes full-array evaluation + node splatting takes `64.28 ms` p95 (use adaptive overview during rapid slider scrubs, then settle).
- **Neighbourhood highlight (fading all edges):** `50,000` unlabelled (`12.10 ms` p95) or `50,000` labelled (`33.87 ms` p95 full); at `1,000,000` nodes (`191.13 ms` full edge re-rasterization) requires zoomed/adaptive preview.
- **Interactive stepped `ForceLayout` on UI thread:** up to `~15,000` nodes (`3.98 ms`/step at 5k); larger graphs should compute settled layouts off-thread/server-side.

## Rust SIMD128 optimization policy and verification

[`simd.rs`](../../crates/cytoscapers/src/simd.rs) isolates three hot inner kernels (`splat_add_weighted_4`, `bounds_min_max`, `project_xy_slice`) with portable scalar implementations and `#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]` specializations featuring explicit tail handling for empty and odd lengths.

- Unit tests in [`simd.rs`](../../crates/cytoscapers/src/simd.rs) and [`m6_scale_and_adaptive.rs`](../../crates/cytoscapers/tests/m6_scale_and_adaptive.rs) verify exact output across lengths `0, 1, 2, 7, 16, 128, 1001`.
- Both scalar (`--target wasm32-unknown-unknown`) and SIMD128 (`RUSTFLAGS="-D warnings -C target-feature=+simd128"`) Wasm builds compile cleanly with zero warnings, keeping scalar compatibility guaranteed for browsers without SIMD128.
