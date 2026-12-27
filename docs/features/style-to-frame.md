# Styles and redraws · from a score to a pixel

[Guide](../README.md) · [M2 explorer](../plan.md#m2-explorer) · [M3 styles](../plan.md#m3-styles) · [Run the examples](../examples/README.md) · [Contribution workflow](../../CONTRIBUTING.md)

**Implemented ([M3](../plan.md#m3-styles)).** Cytoscapers parses Cytoscape.js-compatible stylesheets into compiled rules with declaration-order precedence, automatic paint-vs-geometry dependency analysis, coalesced invalidation and cache counters. The explorer consumes [`Stylesheet::explorer_default`](../../crates/cytoscapers/src/stylesheet.rs) with zero hard-coded class precedence.

## Contract

Filtering dims low-score nodes. Highlighting a neighbourhood fades every other element. Clearing the highlight must reveal the active filter again. Reordering declarations changes the winning value. Geometry changes (`width`, `height`) must invalidate both the picking grid and affected edges; paint-only changes on nodes must reuse the cached edge layer with zero extra edge draws.

## Supported grammar and diagnostics

[`Stylesheet::parse`](../../crates/cytoscapers/src/stylesheet.rs) compiles CSS-like rule blocks in pure Rust (zero external parser dependencies):

| Construct | Supported syntax |
| --- | --- |
| Selectors | Comma-separated lists of `node`, `edge`, `*` (or implicit `*`), `.class` chains, attribute presence `[field]` / missing `[^field]`, comparisons `[field < 0.3]`, `<=`, `>`, `>=`, `=`, `!=` (numbers, strings, booleans) |
| Paint declarations | `background-color`, `line-color`, `opacity` |
| Geometry declarations | `width`, `height` |
| Value expressions | `#rgb`, `#rrggbb`, `rgb(...)`, `rgba(...)`, basic named colours, numeric literals (with optional `px`), `data(field)`, `mapData(field, lo, hi, out_lo, out_hi)` |
| Comments | `/* ... */` block comments |

Unsupported syntax (selector combinators `>`/`+`/`~`, pseudo-classes `:selected`, `#id` selectors, unknown properties, invalid colour literals, wrong `mapData()` arity or unterminated blocks/comments) returns a structured [`StyleError`](../../crates/cytoscapers/src/stylesheet.rs) with 1-based `line`, `column` and message without panicking.

## Cytoscape.js mechanism and boundary comparison

In Cytoscape.js 3.35.1, [style application](https://unpkg.com/cytoscape@3.35.1/src/style/apply.mjs) evaluates overlapping rules in declaration order and interpolates `mapData` RGB channels with JS `Math.round` (halves toward $+\infty$). For `score = 0.25` between `#2b83ba` and `#d7191c`: red is `86`, green rounds `104.5 → 105` and blue rounds `146.5 → 147`, giving `rgba(86, 105, 147, 1)`.

[`docs/examples/style-boundaries.mjs`](../examples/style-boundaries.mjs) exports Cytoscape.js 3.35.1 boundary expectations to [`style-boundaries-expectations.json`](../examples/style-boundaries-expectations.json) and [`stylesheet_conformance.rs`](../../crates/cytoscapers/tests/stylesheet_conformance.rs) verifies Rust against them:

- **Exact agreement:** below-`lo` / above-`hi` clamping, halfway `Math.round`, missing keys (`node[score]`), numeric predicates (`[score < 0.3]`), rule reordering (`.dim` before `.faded` → `0.12`; `.faded` before `.dim` → `0.15`) and `width: mapData(...)`.
- **Documented intentional divergences on `null` and non-numeric values:**
  1. JavaScript coerces `null < 0.3` to `0 < 0.3` (`true`), so Cytoscape.js matches `node[score < 0.3]` on `{ score: null }`. Rust keeps missing, `null` and `0` distinct, so `null` does not match numeric predicates.
  2. When a continuous mapper (`mapData`) receives `null` or a non-numeric string, Cytoscape.js resets `width` to its built-in default (`30px`); Rust leaves the prior matching rule's value (`8`) intact.

## Rust mechanism, dependency trace and cache counters

At parse time, [`Stylesheet::dependencies`](../../crates/cytoscapers/src/stylesheet.rs) computes [`StyleDependencies`](../../crates/cytoscapers/src/stylesheet.rs) partitioning referenced data keys and classes into four buckets: `node_paint`, `node_geometry`, `edge_paint` and `edge_geometry`.

1. **Coalesced invalidation:** [`Scene::notify_change`](../../crates/cytoscapers/src/scene.rs) inspects [`ChangeRecord`](../../crates/cytoscapers/src/edit.rs) against `StyleDependencies` and sets only the affected `pending_node_style_eval` / `pending_edge_style_eval` flags. Multiple edits before the next frame coalesce into one evaluation pass.
2. **Fast slice evaluation:** [`ExplorerStyleState::evaluate_nodes`](../../crates/cytoscapers/src/style.rs) resolves typed `f64`/`u32`/`i64` columns and class IDs once per rule before looping over dense rows — keeping 50k-node stylesheet evaluation under a millisecond with zero per-element string lookups.
3. **Geometry vs. paint separation:** When `evaluate_nodes` detects that any node's resolved radius changed, it increments `StyleStats::geometry_invalidations`, marks `HitGrid` stale (expanding variable-radius picking bounds in [`HitGrid::find_model_variable`](../../crates/cytoscapers/src/hit.rs)) and bumps `edge_version`. When only paint changed, `StyleStats::paint_only_updates` increments, `HitGrid` stays valid and the cached edge layer is reused.
4. **Uniform vs. multi-colour edge drawing:** [`CpuRasterizer`](../../crates/cytoscapers/src/render.rs) keeps the fast transposed Wu fixed-point edge accumulator whenever `uniform_edge_color` is `Some(rgb)`, and switches cleanly to draw-order translucent colour blending when edges have differing colours.

| Operation (worked example on `network.json`) | Classes on `a` | Opacity of `a` | `edge_layer_draws` | `edge_cache_hits` | `hit_grid_builds` |
| --- | --- | ---: | ---: | ---: | ---: |
| Initial render | none | `1.0` | `1` | `0` | `0` (lazy) |
| Filter `score < 0.3` (`node.dim`) | `dim` | `0.15` | `1` *(unchanged)* | `1` | `0` |
| Highlight `c` (`.faded` after `.dim`) | `dim, faded` | `0.12` | `2` | `1` | `0` |
| Reorder `.faded` before `node.dim` | `dim, faded` | `0.15` | `2` | `2` | `0` |
| Add `.big { width: 32; }` to `a` + pick | `big` | `1.0` | `+1` | unchanged | `+1` |

## Worked Rust example

```rust
use cytoscapers::{Graph, Scene, Stylesheet};

let sheet = Stylesheet::parse(r#"
  node { width: 8; background-color: mapData(score, 0, 1, #2b83ba, #d7191c); }
  edge { width: 1; line-color: #b4b4b4; }
  node.dim { opacity: 0.15; }
  .faded { opacity: 0.12; }
"#)?;

let graph = Graph::from_elements_json_str(
    &std::fs::read_to_string("docs/examples/network.json")?,
)?;
let mut scene = Scene::with_stylesheet(320, 200, 1.0, sheet);
scene.fit(&graph);
let _ = scene.render(&graph);
assert_eq!(scene.stats().edge_layer_draws, 1);

assert_eq!(scene.filter(&graph, 0.3), 1);
let inc = scene.render(&graph).to_vec();
assert_eq!(scene.stats().edge_layer_draws, 1);
assert_eq!(scene.stats().edge_cache_hits, 1);
assert_eq!(inc, scene.render_full(&graph).to_vec());
```

## Checks and failure diagnosis

Run from the Cytoscapers root:

```sh
node docs/examples/style-boundaries.mjs
cargo test -p cytoscapers --test stylesheet_conformance
```

- **Wrong opacity when both classes are present:** Check declaration order in the stylesheet; `.faded` and `.dim` have no hard-coded precedence.
- **Extra edge redraw on filter:** Inspect `Stylesheet::dependencies()` and verify the filter selector targets `node.dim` (or only changes node class state).
- **Stale pixels vs. full redraw:** Compare `scene.render(&graph)` against `scene.render_full(&graph)` byte-for-byte; a mismatch points to a missing invalidation in `Scene::notify_change` or `BaseCacheKey`.
- **Stale hit after width change:** Verify `evaluate_nodes` detected the radius delta and set `grid_stale = true` before `pick_css`.
