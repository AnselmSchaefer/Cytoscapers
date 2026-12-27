# Extend the graph without slowing every frame

[Guide](../README.md) · [M1](../plan.md#m1-graph-core) · [M3](../plan.md#m3-styles) · [M5](../plan.md#m5-analysis-and-layout) · [M7](../plan.md#m7-integration-and-extensions) · [Example inputs](../examples/network.json) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented for M3/M7 stabilized linked Rust extensions ([`extension.rs`](../../crates/cytoscapers/src/extension.rs), [`examples/degree-extension`](../../examples/degree-extension/src/lib.rs)), M4 batched events + Layer 3 overlays ([`events.rs`](../../crates/cytoscapers/src/events.rs), [`interaction.rs`](../../crates/cytoscapers/src/interaction.rs), [`examples/multigraph-editor`](../../examples/multigraph-editor/src/main.rs)), M5 linked layout contract ([`layout.rs`](../../crates/cytoscapers/src/layout.rs), [Layouts and scheduling](layouts-and-scheduling.md)), and M7 zero-import Wasm layout plugin prototype ([`examples/wasm-layout-plugin`](../../examples/wasm-layout-plugin/src/lib.rs), [Integration and plugins](integration-and-plugins.md)).** A downstream Rust crate can implement `GraphExtension` (`LINKED_EXTENSION_ABI_VERSION = 1`), compute a derived score column and map it through a [`Stylesheet`](../../crates/cytoscapers/src/stylesheet.rs), subscribe to post-commit [`EventBatch`](../../crates/cytoscapers/src/events.rs) streams via leak-free [`SubscriptionGuard`](../../crates/cytoscapers/src/events.rs)s, emit non-interactive [`OverlayPrimitive`](../../crates/cytoscapers/src/interaction.rs)s in bulk, or plug a bounded-step [`LayoutJob`](../../crates/cytoscapers/src/layout.rs) into [`LayoutRunner`](../../crates/cytoscapers/src/layout.rs) using only public `cytoscapers` APIs. The application chooses what to link. An unused extension adds no `"degree"` column, no per-node allocation, no per-frame callback and no extra browser import. For untrusted external code, see the zero-import worker containment checks and transfer benchmarks in [Integration and plugins](integration-and-plugins.md#zero-import-webassembly-layout-plugin-prototype).

Cytoscape.js 3.35.1 [registers extensions](https://unpkg.com/cytoscape@3.35.1/src/extension.mjs)
on collections and the core and adapts layouts to its event API. Preserve the useful
operations through Rust functions and explicit inputs. Existing JavaScript plugins
would require adapters or ports. [Boxer's solver](../../../Boxer/layout/src/lib.rs)
and [adjacency slices](../../../Boxer/layout/src/adjacency.rs) illustrate useful
inputs for linked Rust code. They have no stable Cytoscapers API today.

## First extension through ordinary Rust

At M1 expose typed node and edge handles, ordered iterators and immutable borrowed
column views. Resolve property names once before a scan. A read borrow prevents
concurrent compaction. Keep dense indices local to that borrow. A stored result
carries stable IDs, graph identity and a revision. Return typed errors for invalid
inputs. Keep optional plugin data in extension-owned storage keyed by handle or in
declared property columns.

At M3, [`examples/degree-extension`](../../examples/degree-extension/src/lib.rs) builds outside the core using only public `cytoscapers` APIs (`Graph`, `GraphRead`, `NodePatch`, `ChangeRecord`, `Stylesheet`). [`DegreeExtension::refresh`](../../examples/degree-extension/src/lib.rs) checks `view.topology_rebuild_count()` and skips recalculation completely when topology has not changed:

```rust
let patch = {
    let view = graph.read();
    let mut scores = view.node_patch::<u32>(&self.column);
    for node in view.nodes() {
        let deg = u32::try_from(view.degree(node, self.include_loops)?)
            .expect("node degree fits in u32");
        scores.set(node, deg)?;
    }
    scores.finish()?
};
let change = graph.apply_patch(patch)?;
```

The patch owns its output when the read borrow ends. `Graph::apply_patch` validates column type, handle origin, handle liveness and revision before committing all writes in one batch without rebuilding topology. A failed patch changes nothing. Mapping `"degree"` through `background-color: mapData(degree, 0, 4, #2b83ba, #d7191c)` updates node colours while camera pans/zooms trigger zero degree recalculations.

## Add extension points as consumers need them

| When | First consumer | Boundary and cost |
| --- | --- | --- |
| M3 | Derived score and stylesheet | Ordinary Rust function over a read view, one typed patch per change. No dynamic registry required. |
| M4 | Selection outline and inspector | Publish one ordered event batch after commit. A view extension emits existing overlay primitives in bulk. Subscription guards detach on disposal. |
| M5 | Circle and force layouts | A small job trait supports bounded steps, progress and cancellation. Dispatch once per step. Reuse typed output buffers. |
| M7 | External layout or JavaScript client | Version a minimal snapshot and result format only after measuring the linked version. Pass columns or batches through the host. |

Use private enums for the finite built-in drawing primitives. Keep the public
surface open through composition of those primitives. A plugin that needs new
shaders must demonstrate a use case and a CPU fallback before growing the API.
Queue edits requested by event handlers for the next transaction. Release mutable
borrows before callbacks and avoid recursive rendering.

For long jobs, copy only required inputs into an owned snapshot. Include graph ID,
starting revision and request ID. Keep intermediate positions in job or preview
storage. Accept a final result only when the graph and current request still match.
A newer drag or edit cancels the job. A camera-only change leaves the graph revision
alone. Start with cooperative steps on the browser thread. Measure a worker only if
a step cannot meet the interaction budget. The [current component](large-layout.md#rust-mechanism-and-trade-offs)
has no worker interface. Measure dispatch, copies and cancellation before adding one.

## Worked example

Run both the pinned Cytoscape.js reference and the external Rust degree extension test from the project root:

```sh
node docs/examples/reference.mjs
cargo test -p degree-extension
```

[`examples/degree-extension/tests/degree_extension.rs`](../../examples/degree-extension/tests/degree_extension.rs) verifies on [`network.json`](../examples/network.json):

| State | a | b | c | `recalculation_count` |
| --- | ---: | ---: | ---: | ---: |
| Extension omitted | no `"degree"` column | — | — | `0` |
| Initial (`mapData(degree, 0, 4, #2b83ba, #d7191c)`) | `4` (`#d7191c`) | `2` | `0` (`#2b83ba`) | `1` |
| After 100 camera pan/zoom steps | `4` | `2` | `0` | `1` *(zero recalculations)* |
| Remove `e0` | `2` | `2` | `0` | `2` |
| Remove `b` with its links | `0` | absent | `0` | `3` |

*(Reversible restoration of `b` is now implemented and tested in M4 via [`crates/cytoscapers/tests/m4_visualization.rs`](../../crates/cytoscapers/tests/m4_visualization.rs) and [`examples/multigraph-editor/src/main.rs`](../../examples/multigraph-editor/src/main.rs), alongside batched post-commit `EventDispatcher` delivery and non-interactive Layer 3 `OverlayPrimitive` overlays.)*

## Acceptance and failure cases

- Compile the consumer without access to internal modules. Compare these four states,
  then move the camera 100 times. The score calculation count must stay unchanged.
  With the extension omitted, check for no score column and no subscriber.
- A listener that submits an edit observes a complete prior revision. Dropping its
  subscription prevents further deliveries. An overlay must not change hit precedence
  unless explicitly interactive.
- Start a layout, detach and restore b, then deliver the old output. Reject it even
  though b's handle is valid again. Also reject duplicate IDs, wrong lengths and
  non-finite coordinates. Cancellation or disposal must release job buffers.
- Before accepting external components, test a deliberately stalled job in a
  terminable host with memory and time limits. An empty import list alone cannot
  stop an infinite loop. Until containment works, ship only linked trusted code.
