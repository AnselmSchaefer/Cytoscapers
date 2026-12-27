# Compare camera changes and position updates

[Guide](../README.md) · [M0 baseline](../plan.md#m0-baseline) · [M6 scale](../plan.md#m6-scale) · [Reproduction steps](../examples/README.md#compare-sigmajs-boxer-and-cytoscapejs) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented browser benchmark.** This compares Sigma.js, the sibling Boxer software
renderer and two Cytoscape.js backends. Cytoscapers has no renderer of its own yet.
The [original study](../cytoscape-rust-port-on-tender.html) and the [whole explorer
comparison](../../../graph-explorer-rust/scripts/compare.mjs) cover other workloads.
Use this test to choose which interaction to optimize, or to check a future renderer
against these prototypes.

The [fixture generator](../../../graph-explorer-Cytoscapejs/web/data.js) uses seed 7.
All cases have the same topology, fitted positions, four repeating colours, no labels,
an 814 × 432 viewport at device scale one, and visible relationships. We request
1.4 pixel node radii and 0.35 pixel lines at fit. Each fresh profile runs three scenarios
in order, after building the graph and displaying it.

1. Pan at constant scale, shifting the camera by up to 40 pixels horizontally and 30 vertically.
2. Zoom from fit to 4× around the centre and back. The measured sweep uses cosine easing
   on log scale. Renderers with fewer samples take larger steps.
3. Move every node relative to its original position at fit. A deterministic displacement
   changes both coordinates and the connected lines. No force solver runs.

## What each renderer does

- [Sigma.js 4.1.4](https://www.sigmajs.org/concepts/rendering/) draws with WebGL2.
  The [browser driver](../examples/renderers/bench.js) updates the camera for pan and
  zoom. For node movement it uses Graphology 0.26.0's `updateEachNodeAttributes`
  with explicit `x` and `y` hints. In [Sigma's implementation](https://unpkg.com/sigma@4.1.4/dist/sigma.esm.js),
  `bindGraphHandlers` can then call `moveNodes` and avoid rebuilding unchanged edge data.
  Sigma stores a graph with positive Y upwards, so the adapter flips the input Y axis.
- [Cytoscape.js 3.35.1](https://js.cytoscape.org/#cy.batch) uses preset positions,
  batched edits and centre-to-centre haystack lines. Its
  [position setter](https://unpkg.com/cytoscape@3.35.1/src/collection/dimensions/position.mjs)
  invalidates geometry and emits notifications. We use both Canvas and WebGL, with
  `textureOnViewport` disabled. Internal caches still apply. The adapter observes
  the end of `renderer.render` because the WebGL override in the
  [pinned build](https://unpkg.com/cytoscape@3.35.1/dist/cytoscape.esm.mjs)
  bypasses Canvas's render event. Recheck this hook when upgrading.
- [Boxer's adapter](../examples/renderers/boxer.rs) builds its [columnar graph](../../../Boxer/app/src/graph.rs)
  and [production renderer](../../../Boxer/app/src/render.rs) as a SIMD128 Wasm module.
  A position change refreshes the packed edge endpoints. Every camera change calls
  `Frame::draw` for full detail and presents an RGBA buffer via `putImageData`. The app's
  [sampled wheel preview](large-layout.md) and grid acceleration are excluded. Using
  the complete Boxer app would also include UI events, captions and picking index maintenance.

These implementations have different work to do. Boxer can fade dense crossings,
curve parallel links and add arrows when zooming into the smaller graph. Antialiasing,
line coverage, picking buffers and retained rendering state also differ. This comparison
cannot isolate language performance or establish feature parity.

## Worked example and checks

From the Cytoscapers root, follow the [setup instructions](../examples/README.md#compare-sigmajs-boxer-and-cytoscapejs).
A short run comparing just Sigma and Boxer is

```sh
RENDERERS=sigma,boxer node docs/examples/renderers/run.mjs 10000 | node docs/examples/renderers/report.mjs
```

Expect 10,000 nodes, 12,494 links and 31 measured frames per operation for each renderer.
The [runner](../examples/renderers/run.mjs) opens a fresh Firefox profile per renderer
and graph size, waits for the page, runs the checks and closes it. The [test](../examples/renderers/bench.js)
checks the two JavaScript graphs' element counts and projected node zero within 0.1 pixels.
For all renderers it tests three pixel buffers per scenario for visible content and
distinct hashes. A mismatch can indicate a reversed Y axis, an unchanged camera,
a stale edge buffer or a lost WebGL context. Pixel equality across renderers is not
expected. The [report](../examples/renderers/report.mjs) checks matching link counts,
valid times and changing image hashes before pooling samples.

## How to read the measurements

We time one requested update through the corresponding draw callback, including
scheduling, position updates and graphics submission. Default timings can omit
queued GPU work, later texture refinement and browser composition. A separate
`SYNC=1` run reads one pixel after every draw to force completion, which adds a
readback cost. Neither measurement is physical display latency. Graph generation,
construction, layout and validation reads are outside the measured interval.

[Recorded samples](../examples/renderers/firefox.ndjson) were collected on 2026-12-27
on an i5-11400H with Mesa Intel UHD Graphics (TGL GT1), Firefox components-v4 164.0a1
headless, Node 26.13.1 and rustc 1.99.1. Firefox ran with `layout.frame_rate=0`
and `webgl.sanitize-unmasked-renderer=false` in temporary profiles. The
[package lock](../examples/renderers/package-lock.json) pins npm dependencies.
[Source hashes](../examples/renderers/sources.sha256) identify the exact sibling files
including local Boxer optimizations.

Each case warms up for three updates. Sigma and Boxer each have three profiles with
31 measured updates per operation per size. The middle run reverses the order.
The two Cytoscape.js backends each have one profile per size with 11 measured
updates at 10k and seven at 50k. Their p95 is the slowest sample. Camera caches can
still be warming during the pan test. Zoom follows pan and may reuse those caches.
System load varied during the run, so small gaps are weak evidence.

## Results on this machine

Each cell gives pooled median / p95 in milliseconds. Lower values are faster.

| Nodes | Renderer | Pan | Zoom | Move all nodes |
| ---: | --- | ---: | ---: | ---: |
| 10,000 | Sigma.js WebGL | 5 / 10 | 5 / 10 | 10 / 18 |
| 10,000 | Boxer Wasm | 7 / 11 | 10 / 16 | 6 / 7 |
| 10,000 | Cytoscape.js WebGL | 34 / 48 | 34 / 38 | 308 / 364 |
| 10,000 | Cytoscape.js Canvas | 167 / 171 | 10 / 70 | 507 / 716 |
| 50,000 | Sigma.js WebGL | 26 / 31 | 25 / 34 | 79 / 144 |
| 50,000 | Boxer Wasm | 21 / 47 | 42 / 107 | 22 / 38 |
| 50,000 | Cytoscape.js WebGL | 124 / 126 | 124 / 128 | 1,760 / 2,037 |
| 50,000 | Cytoscape.js Canvas | 871 / 927 | 17 / 417 | 2,669 / 2,926 |

At 50,000 nodes and 62,487 edges the ranking depends on the operation. For all-node
motion, Boxer's three run medians were 22, 24 and 20 ms. Sigma's were 73, 88 and
77 ms. For zoom, Boxer's medians were 25, 72 and 26 ms. Sigma's were 25, 27 and
25 ms. The pooled zoom median reflects one particularly slow Boxer run. For Canvas,
the seven zoom times ranged from 2 to 417 ms. A fast cached frame says little about
the next cache miss.

In a separate 31-frame profile at 50k with a one-pixel readback per update,
Sigma's medians were 26 ms for pan, 26 ms for zoom and 75 ms for motion.
Boxer's were 19, 25 and 20 ms respectively. The all-node difference persisted.
For a future renderer, benchmark both camera reuse and the cost of publishing a batch
of changed coordinates. These results do not predict plugin overhead, label layout
or million-node performance.
