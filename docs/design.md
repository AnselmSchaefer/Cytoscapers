# 1 · Recommendation and scope

[Guide](README.md) · Next chapter [Cytoscape.js internals](cytoscape-internals.md)

## The user experience we want

A researcher opens an existing network, filters low scores and points at a node. The inspector shows its degree. Its neighbourhood stays bright. A click colours the network by distance. The user can pan while the graph is dense, zoom to reveal labels, and leave the page without keeping a graph alive in memory.

Build a Rust engine for that workflow. Make the existing Rust explorer its first consumer. Use Cytoscape.js as the reference for data exchange and observable behavior. Keep the engine usable in native Rust for tests, server-side analysis and layout. Let Tender own the application UI and let its browser host present frames.

## What to preserve

| Surface | Intended contract | First boundary |
| --- | --- | --- |
| Data | Read and write [Elements JSON](https://js.cytoscape.org/#notation/elements-json), retaining IDs, positions, classes and application fields. | Flat arrays and grouped nodes and edges with explicit string IDs and no compound parents. Report unsupported input. |
| Queries | Preserve membership, observable order, direction, loop handling and parallel edge identity. | Degree, incident edges, neighbourhoods and unit-weight hop distances. |
| Styling | Support familiar selectors, ordered rules, classes and data mappings. | The [explorer stylesheet](../../graph-explorer-Cytoscapejs/web/app.js), with each supported property listed and tested. |
| Interaction | Keep model coordinates independent of the viewport. Make hit order and gestures predictable. | Preset positions, fit, pan, wheel zoom, node hover and selection. Record wheel-step differences. |
| Algorithms | Compare equivalent options, outputs and error cases to a pinned implementation. | Use breadth-first search for unit distances. Reserve exact ports for cases where output compatibility matters. |
| Extension | Use borrowed reads and validated outputs for [linked Rust extensions](features/rust-extensions.md). Evaluate isolated components later. | JavaScript extensions and the chainable element API remain outside the initial scope. |

The first release can be useful with this subset. Publish supported behavior per feature. Loading a graph does not imply support for all Cytoscape.js options, compound nodes, Desktop exchange formats or arbitrary function-valued styles.

## Why start from the explorer

The [study](cytoscape-rust-port-on-tender.html) compares Cytoscape.js, typed-array JavaScript and Rust on the same generated networks. The JavaScript twin recovered much of the gain by changing storage and algorithms. Retain the column design even where faithfully copying a JavaScript implementation seems simpler.

The [later explorer measurements](../../graph-explorer-rust/README.md) include cached edges and panning. At 50,000 nodes, the reported Rust filter took about 0.14 ms to update state and 15.5 ms to render. At one million nodes the fitted view took about 446 ms to redraw on zoom. These measurements point to two different problems. Avoid drawing unchanged edges during filtering, then reduce the work required for a dense overview.

Treat those figures as prototype observations. They come from synthetic, unlabelled networks and a headless experimental browser. The explorer builds from columns while the reference app creates a Cytoscape instance from prepared elements. Neither timing measures a complete file-to-screen load. The study also compares memory across different runtimes. Remeasure with equivalent inputs and real labelled graphs before making release claims.

**Implemented M6 scale results (distinct from the original study):** [Profile scale, adaptive detail and choose the production backend](features/scale-and-backend-decision.md) publishes release-mode measurements of [`cytoscapers`](../crates/cytoscapers/src/lib.rs) across 10k, 50k, labelled 10k/50k multi-cluster graphs and 1,000,000-node stress scenes ([`m6-scale-profile.json`](examples/baselines/m6-scale-profile.json)), isolating edge-layer caching, spatial culling, viewport label culling and adaptive detail, separating layout-only timings from end-to-end latency, defining quality profiles and limits per interaction, and selecting CPU as the default production renderer with WebGL2 retained as an opt-in experimental path.

## Decisions and reasons to revisit them

- **Link built-in algorithms directly into the application component.** A separate component per subsystem would move large arrays across boundaries. Revisit isolation for third-party code with a measured transfer budget.
- **Reuse prepared data across camera changes.** In the [Sigma.js comparison](features/renderer-comparison.md), zoom and position changes had different winners. Start with the existing CPU path. Test [WebGL2](features/browser-rendering.md) at M3 with reusable geometry, then decide on support at M6 using labelled scenes and measured transfers.
- **Keep the design portable.** The first integration targets Firefox `components-v4`. Try Tender's [fallback example](../../tender/README.md) at M2. Claim support only after exercising the graph-specific bindings and lifecycle there.
- **Extract before expanding.** Move one working interaction at a time into the library and compare the two explorers. Exercise the public API through a linked score extension after ownership and teardown work. Defer third-party loading until limits and cancellation are proven.

The first useful delivery is a [library-backed explorer](plan.md#m2-explorer) that can dispose one graph while another remains interactive.
