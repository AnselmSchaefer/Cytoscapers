# Import, compaction and atomic edits

[Guide](../README.md) · [M1 graph core](../plan.md#m1-graph-core) · [Graph queries](graph-queries.md) · [Run the examples](../examples/README.md) · [Contribution workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M1](../plan.md#m1-graph-core)).** The headless [`cytoscapers`](../../crates/cytoscapers/src/lib.rs) crate loads flat and grouped Cytoscape.js Elements JSON as well as validated columnar arrays, preserves arbitrary application data, classes and positions across round trips, and commits structural and property edits atomically.

- **Supported inputs:** flat element arrays (`[ { "data": { "id": "a" }, ... } ]`), grouped objects (`{ "nodes": [...], "edges": [...] }`), edge-first ordering, `classes` as space-delimited strings or string arrays, and bulk [`ColumnarInput`](../../crates/cytoscapers/src/columns.rs) arrays.
- **Diagnostics without panic:** duplicate IDs across the shared node/edge namespace, missing `id` fields, missing `source`/`target` endpoints, non-finite coordinates, mismatched column lengths and unsupported compound parents (`data.parent`) all return typed [`GraphError`](../../crates/cytoscapers/src/error.rs) values.
- **Exclusions:** compound parent graphs (`data.parent`) remain excluded until M4 defines nested geometry. Reversible removal with bounded history also lands in M4; M1 implements permanent deletion with immediate slot-generation retirement.

## Cytoscape.js mechanism

Cytoscape.js 3.35.1 accepts both flat and grouped Elements JSON in its constructor and `cy.add()`, validating ID uniqueness across nodes and edges. On `eles.remove()`, Cytoscape.js removes an element from its internal dense arrays using swap-remove, which reorders `cy.edges()` (for example removing `e0` from `[e0, e1, e2]` leaves `cy.edges()` as `["e2", "e1"]` while `a.connectedEdges()` keeps `["e1", "e2"]`). Cytoscape.js mutates collections eagerly inside `cy.batch()`, so an error mid-batch can leave earlier mutations applied unless the caller rolls back manually.

## Rust mechanism and trade-offs

[`Graph`](../../crates/cytoscapers/src/graph.rs) separates three identities in [`storage.rs`](../../crates/cytoscapers/src/storage.rs) and [`id.rs`](../../crates/cytoscapers/src/id.rs):

1. **External string IDs** live in one `ext_id_map: HashMap<String, ElementId>` shared by nodes and edges.
2. **Typed generational handles** ([`NodeId`](../../crates/cytoscapers/src/id.rs), [`EdgeId`](../../crates/cytoscapers/src/id.rs)) carry `(graph_id, slot, generation)`. Swapping them fails to compile, as protected by the `compile_fail` doctest in [`lib.rs`](../../crates/cytoscapers/src/lib.rs).
3. **Dense rows** index contiguous columns (`x`, `y`, `has_position`, `src`, `dst`, typed scalar columns in `ColumnStore`, per-element `BTreeMap<String, Value>` maps and interned `ClassSet`s).

**Invariants and compaction.** On permanent deletion ([`remove_edge_slot_unchecked` and `remove_node_slot_unchecked`](../../crates/cytoscapers/src/graph.rs)):

- Removing a node cascades to all of its incident edges first so edge endpoint rows stay valid at every step.
- Dense storage compacts in $O(1)$ per deleted element via `swap_remove`, updating the moved element's slot-to-row entry and repairing surviving edge `src`/`dst` rows when a node moves.
- The retired slot increments its `generation` before entering the free list. A subsequent insertion reuses the slot with a higher generation, so saved handles to the deleted element fail with `GraphError::StaleHandle`.
- Observable iteration order (`node_order`, `edge_order`) is stored separately as active slot lists. Rebuilding CSR adjacency in [`topology.rs`](../../crates/cytoscapers/src/topology.rs) iterates `edge_order`, so `nodes()`, `edges()` and `connected_edges()` stay in insertion order even after dense-row compaction.

**Two-phase atomic commit and granular change tracking.** [`Graph::commit`](../../crates/cytoscapers/src/edit.rs) validates the entire [`EditBatch`](../../crates/cytoscapers/src/edit.rs) against immutable state first (graph identity, expected [`Revision`](../../crates/cytoscapers/src/id.rs), handles, duplicate IDs, edge-first endpoints, finite positions and reserved fields). Only after every check passes does it apply mutations, rebuild CSR adjacency if and only if `topology_changed` is true, increment `Revision` and return a [`ChangeRecord`](../../crates/cytoscapers/src/edit.rs) separating `topology_changed`, `positions_changed`, `data_changed` and `classes_changed`.

**Typed columns vs. arbitrary JSON.** Frequently scanned numeric or boolean fields are mirrored into dense [`TypedColumnRef`](../../crates/cytoscapers/src/value.rs) slices (`f64_column`, `u32_column`, `i64_column`, `bool_column`) while full [`Value`](../../crates/cytoscapers/src/value.rs) maps keep missing keys, explicit `null` and `0` distinct on JSON round trips. [`GraphRead::node_patch`](../../crates/cytoscapers/src/graph.rs) + [`Graph::apply_patch`](../../crates/cytoscapers/src/edit.rs) let downstream extensions write a typed column after releasing a read borrow without touching topology.

**Cost when unused.** Elements JSON parsing and serialization (`serde` + `serde_json`) sit behind the default `json` Cargo feature. Building with `--no-default-features` compiles the pure graph core with zero third-party dependencies.

## Worked example

Run the standalone consumer from the Cytoscapers root:

```sh
cargo run -p headless-consumer
```

Expected output:

```text
Headless consumer passed. Node a has 3 incident edges, degree 4 and 5 closed-neighbourhood elements.
Atomic failure + recovery passed at revision r2.
```

The consumer in [`examples/headless-consumer/src/main.rs`](../../examples/headless-consumer/src/main.rs) loads [`docs/examples/network.json`](../examples/network.json), writes a typed `u32` `"degree"` column through a read-view [`NodePatch`](../../crates/cytoscapers/src/edit.rs), submits a failing batch that adds node `"d"` alongside an edge targeting `"does_not_exist"`, verifies that `GraphError::MissingEndpoint` leaves revision and node count unchanged, and then commits a valid recovery batch.

## Checks and failure diagnosis

| Check | Location | What it protects |
| --- | --- | --- |
| JSON round trip & diagnostics | [`crates/cytoscapers/tests/core_invariants.rs`](../../crates/cytoscapers/tests/core_invariants.rs) | Flat/grouped round trip, missing vs `null` vs `0`, classes, positions, duplicate IDs, missing endpoints, compound parent rejection |
| Slot reuse & foreign handles | [`crates/cytoscapers/tests/core_invariants.rs`](../../crates/cytoscapers/tests/core_invariants.rs) | Swap-remove compaction, endpoint repair, bumped generations rejecting old handles, cross-graph handle rejection |
| Atomic failure & recovery | [`crates/cytoscapers/tests/core_invariants.rs`](../../crates/cytoscapers/tests/core_invariants.rs) | Failed batch leaves revision, positions, classes and CSR rebuild count unchanged |
| Granular change tracking | [`crates/cytoscapers/tests/core_invariants.rs`](../../crates/cytoscapers/tests/core_invariants.rs) | Position, class and `NodePatch` edits leave `topology_rebuild_count()` unchanged and reject stale revisions |
| Public constructor doctests | [`graph.rs`](../../crates/cytoscapers/src/graph.rs), [`io.rs`](../../crates/cytoscapers/src/io.rs), [`lib.rs`](../../crates/cytoscapers/src/lib.rs) | Runnable `Graph::new`, `Graph::from_columns`, `Graph::from_elements_json_str` and `compile_fail` handle-swap check |

**Known intentional difference from Cytoscape.js 3.35.1.** After removing `e0` from `network.json`, Cytoscape.js reports `cy.edges()` as `["e2", "e1"]` due to internal swap-remove, whereas Rust's `view.edges()` preserves insertion order `["e1", "e2"]`. Both agree on `a.connectedEdges()` (`["e1", "e2"]`) and the surviving edge set.

If a round-trip test drops a field or merges `null` with `0`, inspect `Value::from_json` / `Value::to_json` in [`value.rs`](../../crates/cytoscapers/src/value.rs) and `export_node_json` / `export_edge_json` in [`io.rs`](../../crates/cytoscapers/src/io.rs). If a query fails after a deletion, inspect `remove_node_slot_unchecked` endpoint repair and `rebuild_topology` in [`graph.rs`](../../crates/cytoscapers/src/graph.rs).
