# Shortest paths, PageRank and betweenness centrality

[Guide](../README.md) · [M5](../plan.md#m5-analysis-and-layout) · [Cytoscape.js comparison](../cytoscape-internals.md#2-ask-a-question) · [Graph queries](graph-queries.md) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M5](../plan.md#m5-analysis-and-layout)).** [`algorithms.rs`](../../crates/cytoscapers/src/algorithms.rs) implements single-source weighted Dijkstra shortest paths (`GraphRead::dijkstra`), sparse `O(V + E)` PageRank (`GraphRead::page_rank`) and Brandes betweenness centrality (`GraphRead::betweenness_centrality`). Every algorithm reads an immutable [`GraphRead`](../../crates/cytoscapers/src/graph.rs) view, requires explicit direction and [`WeightPolicy`](../../crates/cytoscapers/src/algorithms.rs) inputs, validates weights upfront, and returns an owned result tagged with `(GraphId, Revision)` that rejects stale-revision queries cleanly.

| Algorithm | Complexity (time / space) | Assumptions & policies | Stopping criteria | Test tolerance vs Cytoscape.js 3.35.1 |
| --- | --- | --- | --- | --- |
| **Dijkstra** | `O((V + E) log V)` / `O(V)` | Non-negative finite weights; skips self-loops; selects minimum weight among parallel edges; explicit `directed: bool` | Binary min-heap exhausted | Exact (`0.0`) distances and interleaved `[node, edge, ..., node]` paths |
| **Sparse PageRank** | `O(k · (V + E))` / `O(V + E)` | Non-negative finite weights; skips self-loops; sums parallel weights; dangling (zero-out-weight) nodes distribute `1 / N` uniformly; L1-normalized each step | Squared-L2 delta `sum((prev - next)²) < precision` (default `1e-6`) or `max_iterations` (`200`) | `< 1e-12` (mathematically identical to Cytoscape.js's dense `N × N` matrix without `O(V²)` memory) |
| **Brandes Betweenness** | `O(V·E)` unweighted, `O(V·(E + V log V))` weighted / `O(V + E)` | Explicit `directed: bool`; positive finite weights when weighted; raw undirected scores are not halved; normalized score is `raw / max_raw` (`0` if `max_raw == 0`) | All `V` source traversals complete | `< 1e-12` on unweighted & simple weighted graphs; documented divergence on weighted parallel edges (see below) |

## Cytoscape.js mechanism

Pinned to **Cytoscape.js 3.35.1** ([`algorithms-reference.mjs`](../examples/algorithms-reference.mjs) and [`algorithms-expectations.json`](../examples/algorithms-expectations.json)):

- [`dijkstra.mjs`](https://unpkg.com/cytoscape@3.35.1/src/collection/algorithms/dijkstra.mjs) selects the smallest-weight connecting edge among parallel edges and returns `Infinity` for unreachable targets.
- [`page-rank.mjs`](https://unpkg.com/cytoscape@3.35.1/src/collection/algorithms/page-rank.mjs) allocates a dense `N × N` transition matrix, initializes `A = [1, …, 1]`, L1-normalizes each iteration and checks squared-L2 convergence `sum((prev - next)²) < precision`. At `50,000` nodes a dense `f64` matrix would require ~`20 GB` of memory.
- [`betweenness-centrality.mjs`](https://unpkg.com/cytoscape@3.35.1/src/collection/algorithms/betweenness-centrality.mjs) runs Brandes' algorithm without dividing undirected totals by `2` and normalizes via `raw / max_raw`. On weighted graphs it computes edge weight using `b.edgesTo(m)[0]` (first parallel edge in insertion order), ignoring cheaper parallel edges.

## Rust mechanism and trade-offs

1. **Sparse PageRank eliminates `O(V²)` memory.** [`page_rank`](../../crates/cytoscapers/src/algorithms.rs) accumulates outgoing edge weights per node once (`out_weight`), tracks the scalar dangling sum `sum_dangling` each step, computes `base = ((1 - d) / N) * sum_all + (d / N) * sum_dangling`, and scatters `d * (w / out_weight[s]) * cur[s]` along active non-loop edges in `O(V + E)` time and memory. Because the floating-point transitions match Cytoscape.js's dense matrix formula, results agree within `< 1e-12`.
2. **Consistent weighted parallel-edge policy (documented divergence).** On weighted multigraphs with parallel edges between `(u, v)`, [`betweenness_centrality`](../../crates/cytoscapers/src/algorithms.rs) collapses parallel edges to their **minimum positive weight** (consistent with [`dijkstra`](../../crates/cytoscapers/src/algorithms.rs)), rather than Cytoscape.js 3.35.1's insertion-order `edgesTo(m)[0]` lookup. Rationale: shortest-path centrality should not depend on whether a heavier parallel edge was inserted before a cheaper one.
3. **Explicit error handling.** Negative weights (Dijkstra/PageRank), non-positive weights (weighted Brandes), `NaN`/`Infinity`, missing column values without a default, and invalid damping factors (`<= 0` or `>= 1`) fail immediately with `GraphError::InvalidEdit`. Reading a result against an edited graph fails with `GraphError::RevisionMismatch`.

## Worked example

Run both the pinned Cytoscape.js reference and the Rust verification suite from the repository root:

```sh
node docs/examples/algorithms-reference.mjs
cargo test -p cytoscapers --test m5_algorithms_and_layouts
```

**Tiny hand-checkable 6-node fixture (`algorithms-expectations.json`):**

Edges: `e0: a->a (w=1)` (loop), `e1: a->b (w=5)` & `e2: a->b (w=2)` (parallel), `e3: b->c (w=3)`, `e4: a->d (w=4)`, `e5: d->c (w=1)`, `e6: c->e (w=2)` (`e` is a dangling sink; `f` is isolated).

| Node | Directed Dijkstra from `a` | Weighted PageRank | Unweighted Brandes (dir raw) | Weighted Brandes (dir raw: Cytoscape.js vs Rust) |
| --- | --- | ---: | ---: | --- |
| `a` | `0` (`[a]`) | `0.082131553916` | `0` | `0` vs `0` |
| `b` | `2` (`[a, e2, b]`) | `0.126402059170` | `1` | `0` *(used `e1`, w=5)* vs `1` *(used `e2`, w=2)* |
| `c` | `5` (`[a, e2, b, e3, c]`) | `0.280609179349` | `3` | `3` vs `3` |
| `d` | `4` (`[a, e4, d]`) | `0.107428985489` | `1` | `2` vs `1` *(tied with `a->b->c` at cost 5)* |
| `e` | `7` (`[a, e2, b, e3, c, e6, e]`) | `0.321296668160` | `0` | `0` vs `0` |
| `f` | `Unreachable` (`None`) | `0.082131553916` | `0` | `0` vs `0` |

## Checks and failure diagnosis

- [`crates/cytoscapers/tests/m5_algorithms_and_layouts.rs`](../../crates/cytoscapers/tests/m5_algorithms_and_layouts.rs) verifies all three algorithms against [`algorithms-expectations.json`](../examples/algorithms-expectations.json), tests negative-weight and bad-damping rejection, and checks revision mismatch after mutation.
- If a PageRank score drifts beyond `1e-12`, verify self-loop skipping, parallel-weight summation, initial vector `[1, …, 1]`, and L1 normalization before computing `delta_sq`.
