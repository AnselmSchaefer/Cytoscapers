# 2 · Inside Cytoscape.js

[Guide](README.md) · Previous [Recommendation](design.md) · Next [Rust architecture](architecture.md)

**Reference — Cytoscape.js 3.35.1.** The source links use the published package at this version. The two local explorer and graphbench browser bundles matched its minified distribution byte for byte when this chapter was written. Internal names help locate decisions. Compatibility tests should use the [public API](https://js.cytoscape.org/) wherever possible.

Follow [the example network](examples/network.json) from loading through inspecting node `a`. Run the [headless assertions](examples/README.md) for the queries and style results. The canvas steps describe the browser path.

## 1. Construct the graph

The [core](https://unpkg.com/cytoscape@3.35.1/src/core/index.mjs) owns the element pool, style, viewport and renderer. [Adding elements](https://unpkg.com/cytoscape@3.35.1/src/core/add-remove.mjs) accepts a flat list or groups of nodes and edges. An [element](https://unpkg.com/cytoscape@3.35.1/src/collection/element.mjs) also behaves as a one-item collection. That is why a query that returns one node can immediately call traversal or style methods.

Each element has private state for data, position, classes, listeners, style, animation and geometry caches. Nodes also hold incident edge references. During [collection restoration](https://unpkg.com/cytoscape@3.35.1/src/collection/index.mjs), nodes are processed before edges. The edge resolves its source and target by ID. A loop is registered once on its node. Parallel edges remain distinct.

This model lets an extension start with an element and navigate directly to related objects. A scan over score values must visit those objects even when it needs only one field. That access pattern motivates Rust's [column store](architecture.md#identity-and-storage).

## 2. Ask a question

[Degree](https://unpkg.com/cytoscape@3.35.1/src/collection/degree.mjs) counts endpoint contributions. [Traversal](https://unpkg.com/cytoscape@3.35.1/src/collection/traversing.mjs) walks incident edges, collects opposite nodes and edges, then removes duplicate identities while preserving first occurrence. Three incident edges at `a` yield four endpoint contributions and five elements in its closed neighbourhood. See the [worked trace](features/graph-queries.md).

Algorithm input is also a collection. [Dijkstra](https://unpkg.com/cytoscape@3.35.1/src/collection/algorithms/dijkstra.mjs) tracks distances by ID, maintains a heap and considers eligible connecting edges in the supplied collection. On parallel edges it looks for the smallest weight. A call restricted to a subgraph can therefore differ from a search over all adjacency entries.

[PageRank](https://unpkg.com/cytoscape@3.35.1/src/collection/algorithms/page-rank.mjs) materializes a square matrix, skips loops, accumulates parallel weights and handles zero-outgoing-weight columns before power iteration. A sparse port must preserve those choices as well as damping, normalization and the stopping criterion.

**Implemented Rust algorithm chapters ([M5](plan.md#m5-analysis-and-layout)):** See [Shortest paths, PageRank and betweenness centrality](features/graph-analysis.md) for complexity, assumptions, stopping criteria, tolerances (`0` / `1e-12`), the 6-node hand-checkable fixture ([`algorithms-expectations.json`](examples/algorithms-expectations.json)) and the documented weighted parallel-edge Brandes divergence; see [Schedule cancellable layouts and indexed viewport redraws](features/layouts-and-scheduling.md) for Circle, Grid, BFS, exact/Barnes–Hut CoSE, Boxer-style Force and indexed redraw comparisons.

## 3. Resolve a style

The [selector parser](https://unpkg.com/cytoscape@3.35.1/src/selector/parse.mjs) prepares queries. [Matching](https://unpkg.com/cytoscape@3.35.1/src/selector/matching.mjs) tests elements against them. Asking for `node[score < 0.3]` returns node `a`. Adding the class `dim` to that result changes what stylesheet rules apply.

In [style application](https://unpkg.com/cytoscape@3.35.1/src/style/apply.mjs), `getContextMeta` computes a key describing matching rules. The engine caches combined styles and differences between keys. Mapped properties still depend on the element's data. For ordinary matching stylesheet declarations the last declaration of a property wins. Explicit bypasses and transitions have additional behavior.

[Batching](https://unpkg.com/cytoscape@3.35.1/src/core/notification.mjs) collects affected elements and renderer notifications until the outer batch ends. Read final styles after the batch. See [Styles and redraws](features/style-to-frame.md) for the implications of changing one class.

## 4. Position and draw

[Preset](https://unpkg.com/cytoscape@3.35.1/src/extensions/layout/preset.mjs) uses supplied positions or retains existing ones. [CoSE](https://unpkg.com/cytoscape@3.35.1/src/extensions/layout/cose.mjs) builds simulation state, applies forces, cools the system and publishes positions. An animation can expose intermediate positions. Layout changes model coordinates. A [viewport](https://unpkg.com/cytoscape@3.35.1/src/core/viewport.mjs) change alters their projection.

The [canvas renderer](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/canvas/drawing-redraw.mjs) distinguishes dragged content, other elements and overlays. It can reuse [layer textures](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/canvas/layered-texture-cache.mjs). The optional `textureOnViewport` path reuses a snapshot during gestures. A first visible frame and the end of cache refinement are different measurement points.

## 5. Turn input into a result

[Browser listeners](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/base/load-listeners.mjs) interpret pointer activity. In [coordinate and hit testing](https://unpkg.com/cytoscape@3.35.1/src/extensions/renderer/base/coord-ele-math/coords.mjs), `findNearestElements` walks cached drawing order in reverse, optionally restricted to interactive elements. It considers node bodies, edges, arrows and eligible labels. Mouse and touch thresholds differ and scale inversely with zoom.

The [JavaScript explorer](../../graph-explorer-Cytoscapejs/web/app.js) listens for node hover and tap at the graph level. It uses the target's ID and degree to populate the inspector. A Rust implementation can accelerate candidate discovery and still present the wrong node if it changes precedence. Compare the winning ID, including on overlap and after a viewport change.
