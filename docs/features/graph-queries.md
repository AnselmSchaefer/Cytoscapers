# Graph queries · why three edges give degree four

[Guide](../README.md) · [M1 graph core](../plan.md#m1-graph-core) · [Import and editing](import-and-editing.md) · [Run the example](../examples/README.md)

**Implemented ([M1](../plan.md#m1-graph-core)) for topology queries and permanent deletion; proposed ([M4](../plan.md#m4-visualization-and-editing)) for reversible removal.** Use this chapter when changing adjacency, removing elements or debugging a node inspector.

## Contract

An incident edge is an element. Degree counts endpoint occurrences. Neighbourhoods return a collection of distinct elements in observable order. Distance counts steps under the chosen traversal rules. Using one count for all four operations silently changes the result.

The [fixture](../examples/network.json) contains nodes `a`, `b`, `c` in that order. Edge `e0` runs from `a` back to itself. Both `e1` and `e2` run from `a` to `b`. Node `c` is isolated.

## Cytoscape.js mechanism

[Restoration](https://unpkg.com/cytoscape@3.35.1/src/collection/index.mjs) registers each edge once per distinct endpoint. [Degree](https://unpkg.com/cytoscape@3.35.1/src/collection/degree.mjs) counts the loop twice by default. [Neighbourhood traversal](https://unpkg.com/cytoscape@3.35.1/src/collection/traversing.mjs) emits the opposite node and then the edge. Deduplication keeps the first appearance.

| Visit from a | Candidates in order | Newly retained |
| --- | --- | --- |
| e0 | a, e0 | a, e0 |
| e1 | b, e1 | b, e1 |
| e2 | b, e2 | e2 |

The loop places `a` in its own open neighbourhood. Closing it adds nothing. Starting at `b` instead gives `[a, e1, e2, b]` after closing. A bitset enumerated by row would lose this ordering.

## Rust mechanism and trade-offs

For this graph the [explorer's constructor](../../../graph-explorer-rust/src/graph.rs) builds these arrays. The integers refer to zero-based rows.

```text
source            [0, 0, 0]
target            [0, 1, 1]
incident offsets  [0, 3, 5, 5]
incident edges    [0, 1, 2, 1, 2]
neighbour offsets [0, 1, 2, 2]
unique neighbours [1, 0]
```

The slice for `a` starts at offset 0 and ends before offset 3. The prototype returns its length as degree, giving **3 instead of 4**. Its highlight count still returns 5 because it adds the root, three edges and one distinct non-self neighbour. A check of highlight size alone misses the defect.

In the implemented M1 core ([`topology.rs`](../../crates/cytoscapers/src/topology.rs) and [`query.rs`](../../crates/cytoscapers/src/query.rs)), CSR retains a single incident entry per loop in observable edge insertion order. [`GraphRead::degree`](../../crates/cytoscapers/src/query.rs), `indegree` and `outdegree` scan the node's incident slice once: each eligible loop adds one to indegree and one to outdegree (skipping loops when `include_loops` is `false`), and each non-loop edge contributes to its source's outdegree and target's indegree. Consider cached counts only if profiling warrants maintaining them on each edit.

[`GraphRead::neighborhood`](../../crates/cytoscapers/src/query.rs) and [`GraphRead::closed_neighborhood`](../../crates/cytoscapers/src/query.rs) walk the incident slice in insertion order and deduplicate first appearances so `a.closed_neighborhood()` returns `["a", "e0", "b", "e1", "e2"]` and `b.closed_neighborhood()` returns `["a", "e1", "e2", "b"]`. [`GraphRead::bfs_distances`](../../crates/cytoscapers/src/query.rs) uses the compact unique-neighbour CSR slice for undirected unit-weight searches and scans outgoing incident edges for directed searches, returning a revision-tagged [`BfsResult`](../../crates/cytoscapers/src/query.rs) with explicit [`Distance::Finite(u32)` / `Distance::Unreachable`](../../crates/cytoscapers/src/query.rs) values. Colour and filter logic remain completely outside topology.

## Worked example and checks

Run both the pinned Cytoscape.js reference and the native Rust acceptance suite from the project root:

```sh
node docs/examples/reference.mjs --check-expectations
cargo test -p cytoscapers --test reference_expectations
cargo run -p headless-consumer
```

The [reference assertions](../examples/reference.mjs) use Cytoscape.js 3.35.1 and export machine-readable expectations to [reference-expectations.json](../examples/reference-expectations.json).

| Query | Cytoscape.js 3.35.1 & Rust `cytoscapers` |
| --- | --- |
| `connected_edges(a)` / `a.connectedEdges()` | `e0, e1, e2` |
| `degree(a, true)` and `degree(a, false)` | `4` and `2` |
| `indegree(a, true)` and `outdegree(a, true)` | `1` and `3` |
| `closed_neighborhood(a)` | `a, e0, b, e1, e2` |
| `closed_neighborhood(b)` | `a, e1, e2, b` |
| `closed_neighborhood(c)` | `c` |
| Undirected `bfs_distances(a, false)` to `a, b, c` | `Finite(0), Finite(1), Unreachable` |
| Directed `bfs_distances(b, true)` to `a` | `Unreachable` |

```rust
use cytoscapers::{Distance, Graph};

let json = std::fs::read_to_string("docs/examples/network.json")?;
let graph = Graph::from_elements_json_str(&json)?;
let view = graph.read();
let a = view.node_by_id("a").unwrap();
let b = view.node_by_id("b").unwrap();
let c = view.node_by_id("c").unwrap();

assert_eq!(view.degree(a, true)?, 4);
assert_eq!(view.degree(a, false)?, 2);
let bfs = view.bfs_distances(a, false)?;
assert_eq!(bfs.distance_to(b)?, Distance::Finite(1));
assert_eq!(bfs.distance_to(c)?, Distance::Unreachable);
```

**Edit trace.** Removing `e0` drops `a`'s degree to 2 and changes its closed neighbourhood to `[b, e1, e2, a]`. Without the loop, the root first appears when the collection is closed. Removing `b` then permanently removes both parallel edges, leaving only `[a]` in `a`'s closed neighbourhood.

**Implemented Rust acceptance tests.** [`crates/cytoscapers/tests/reference_expectations.rs`](../../crates/cytoscapers/tests/reference_expectations.rs) loads `network.json` and `reference-expectations.json` and verifies ordered IDs, degrees, neighbourhoods, BFS distances and the edit trace against Cytoscape.js 3.35.1. [`crates/cytoscapers/tests/core_invariants.rs`](../../crates/cytoscapers/tests/core_invariants.rs) verifies slot reuse rejecting stale handles, foreign handles, compaction and atomic batch rejection. See [Import, compaction and atomic edits](import-and-editing.md) for the full edit contract.

If counts agree but the inspector is wrong, first compare the selected external ID, then its incident slice, then endpoint contributions. If BFS agrees and neighbourhoods disagree, inspect the deduplication order and whether the operation includes edges.

## Remove and restore

**Verified reference.** After the edit trace above, Cytoscape.js 3.35.1 returns
`[e2, e1, b]` from removing `b`. Restore that collection with
[`eles.restore()`](https://unpkg.com/cytoscape@3.35.1/src/collection/index.mjs).
The original object for `b` returns. Node order is now `[a, c, b]`, incident order
at `a` is `[e2, e1]` and its closed neighbourhood is `[b, e2, e1, a]`. The loop
was removed separately and stays absent. Run the [assertions](../examples/reference.mjs)
with the [example instructions](../examples/README.md). Treat the order as an
observation of this pinned version and fixture.

**Implemented Rust contract ([M1](../plan.md#m1-graph-core) permanent deletion + [M4](../plan.md#m4-visualization-and-editing) reversible removal).** [M1](../plan.md#m1-graph-core) implements permanent deletion in [`edit.rs`](../../crates/cytoscapers/src/edit.rs) and [`graph.rs`](../../crates/cytoscapers/src/graph.rs): compaction moves the last dense row into the vacated slot, updates its slot-to-row mapping and surviving edge endpoints, rebuilds CSR adjacency once at commit, and increments the slot generation so old handles fail lookup.

[M4](../plan.md#m4-visualization-and-editing) implements reversible removal in [`history.rs`](../../crates/cytoscapers/src/history.rs) via `Graph::detach_elements`, `Graph::restore`, `Graph::discard_detached` and `Graph::set_history_budget_bytes` (default `16 MiB`):

- Detached node and edge records stay in a graph-owned batch keyed by [`DetachedBatchKey`](../../crates/cytoscapers/src/history.rs), reserving their `(slot, generation)` handles and external IDs (`reserved_ext_ids`) while compacting live dense rows.
- Live queries on a detached handle return `GraphError::DetachedHandle` and `view.is_detached(handle)` returns `true`; attempting to insert a duplicate external ID fails with `GraphError::DuplicateId`.
- Oversized detaches are rejected with `GraphError::HistoryBudgetExceeded` **before** detaching anything.
- `Graph::restore` validates the graph, batch key and surviving endpoints before re-attaching nodes then edges in Cytoscape.js 3.35.1 order (`[e2, e1, b]` -> `nodes: [a, c, b]`, `a.connectedEdges: [e2, e1]`, `a.closedNeighborhood: [b, e2, e1, a]`) and publishing one revision. A missing endpoint leaves the batch recoverable and the live graph unchanged; spent, foreign and discarded keys fail cleanly.
- `Graph::discard_detached` releases reserved external IDs and history bytes and bumps slot generations so old handles permanently retire to `GraphError::StaleHandle`.

Verified in [`crates/cytoscapers/tests/m4_visualization.rs`](../../crates/cytoscapers/tests/m4_visualization.rs) (`reversible_removal_matches_cytoscape_reference_order_identity_and_bounds`) and [`examples/multigraph-editor/src/main.rs`](../../examples/multigraph-editor/src/main.rs). Restoring identity need not restore the old iteration order; any editor promising exact undo of draw order records and replays the old order separately.
