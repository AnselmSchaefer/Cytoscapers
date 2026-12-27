# Select, drag, undo and inspect with pointer or keyboard

[Guide](../README.md) · [M4](../plan.md#m4-visualization-and-editing) · [Architecture](../architecture.md#rendering-and-layout) · [Graph queries](graph-queries.md#remove-and-restore) · [Rust extensions](rust-extensions.md) · [Workflow](../../CONTRIBUTING.md)

## Contract and status

**Implemented ([M4](../plan.md#m4-visualization-and-editing)).** [`EditorController`](../../crates/cytoscapers/src/interaction.rs), [`EventDispatcher`](../../crates/cytoscapers/src/events.rs) and [`Graph::detach_elements` / `Graph::restore`](../../crates/cytoscapers/src/history.rs) provide complete pointer and keyboard editing, drag with pointer capture and cancellation, bounded-history reversible removal, Layer 3 selection/focus overlays and a structured textual inspector with `aria-live` announcements.

## Cytoscape.js mechanism

Cytoscape.js 3.35.1 mutates selection flags and node coordinates directly on live element objects during pointer handlers, fires per-element synchronous events (`select`, `drag`, `remove`, `restore`), and leaves keyboard navigation and screen-reader announcements to application wrappers. Removing node `b` after `e0` on [`network.json`](../examples/network.json) returns `[e2, e1, b]`; calling `eles.restore()` re-attaches `b` with its original identity and yields `nodes: [a, c, b]`, `a.connectedEdges: [e2, e1]` and `a.closedNeighborhood: [b, e2, e1, a]`.

## Rust mechanism and trade-offs

1. **Pointer capture and drag cancellation ([`interaction.rs`](../../crates/cytoscapers/src/interaction.rs)):** `pointer_down` queries `Scene::pick_element_css`, updates selection/focus, and stores a `PointerCapture` holding `(pointer_id, node, original_pos, start_model)`. `pointer_move` ignores foreign pointer IDs, applies a `2 / zoom` movement dead-zone, and commits live preview positions through `Graph::commit` + `Scene::notify_change`. `cancel_drag` (or `KeyCommand::Escape` during an active drag) restores `original_pos`, releases capture, and publishes a screen-reader cancellation announcement.
2. **Keyboard navigation table:**

| Command | Typical key | Effect |
| --- | --- | --- |
| `KeyCommand::FocusNext` / `FocusPrev` | `Tab` / `Shift+Tab` | Steps keyboard focus in observable element order (nodes then edges), wrapping cleanly |
| `KeyCommand::FocusDirection { dx, dy }` | Arrow keys | Moves focus to the nearest node along `(dx, dy)` using projection + perpendicular penalty |
| `KeyCommand::ToggleSelectFocused` | `Enter` / `Space` | Toggles selection on the focused element |
| `KeyCommand::NudgeSelected { dx, dy }` | `Shift+Arrow` | Moves all selected nodes atomically in one `EditBatch` |
| `KeyCommand::DetachSelected` | `Delete` / `Backspace` | Reversibly detaches selected (or focused) elements and pushes `DetachedBatchKey` onto undo stack |
| `KeyCommand::Undo` | `Ctrl+Z` / `Meta+Z` | Calls `Graph::restore` on the top `DetachedBatchKey`; preserves key on failure |
| `KeyCommand::Escape` | `Escape` | Cancels an active drag (restoring original position) or clears selection |

3. **Bounded reversible removal ([`history.rs`](../../crates/cytoscapers/src/history.rs)):** `Graph::detach_elements` validates every handle and checks `history_budget_bytes` (default `16 MiB`) **before** mutating the graph. Detached slots keep their generation and external ID reserved in `reserved_ext_ids`, report `GraphError::DetachedHandle` and `view.is_detached(handle) == true`, and compact live dense rows. `Graph::restore` validates the batch key and surviving endpoints before re-attaching nodes then edges in Cytoscape.js 3.35.1 order; `Graph::discard_detached` frees history bytes and bumps slot generations so old handles become `GraphError::StaleHandle`.
4. **Batched post-commit events and RAII subscriptions ([`events.rs`](../../crates/cytoscapers/src/events.rs)):** Every interaction builds one ordered `EventBatch` (`Committed`, `Detached`, `Restored`, `SelectionChanged`, `FocusChanged`, `Announcement`) and calls `EventDispatcher::publish` **after** releasing mutable graph borrows. Subscribers hold a [`SubscriptionGuard`](../../crates/cytoscapers/src/events.rs) that unsubscribes automatically on `Drop` and is safe to drop from inside a callback.
5. **Non-interactive Layer 3 overlays:** `EditorController::sync_scene_overlays` emits `SelectionNodeRing`, `FocusNodeRing`, and `SelectionEdgeHalo` primitives in bulk into `Scene::set_overlays` and marks selected/focused rows as label-priority candidates without changing picking precedence.

## Accessibility walkthrough and worked example

Run the end-to-end multigraph editor walkthrough from the repository root:

```sh
cargo run -p multigraph-editor
```

Expected output:

```text
multigraph-editor OK: nodes=4, edges=6, inspected=router (Node router (ネットワーク), degree 3, 3 incident edges, selected), labels_1x=4, text_cache=4/8, bytes_1x=540800, hash_1x=00bbfe6c84a23bf3, bytes_2x=2163200, hash_2x=c36874a9ba485263, announcements=7
```

**Step-by-step accessibility trace executed by the example:**

1. **Pointer select + drag cancel:** Clicking `gateway` announces `"Node gateway (Gateway), degree 5, 4 incident edges, selected"`. Dragging to `(165, 155)` and pressing `Escape` restores `(110.0, 130.0)` and emits `"Drag cancelled; node gateway returned to (110.0, 130.0)"`.
2. **Keyboard focus + selection:** `Tab` moves focus to `router`, announcing `"Node router (ネットワーク), degree 3, 3 incident edges"`. `Escape` clears `gateway`'s selection, and `Enter` selects `router`. `EditorController::inspect` exposes structured fields (`external_id`, `label`, `position`, `degrees`, `related_ids`, `classes`, `data`, `selected_count`, `undo_depth`, `aria_summary`) even if canvas labels are culled or zoomed out.
3. **Reversible delete + undo:** `Delete` detaches `router` and its three incident edges (`drain`, `failover`, `primary`), announcing `"Removed 4 element(s): drain, failover, primary, router"`. `Ctrl+Z` restores all four elements with identical handles and announces `"Restored 1 node(s) and 3 edge(s)"`.

## Checks and failure diagnosis

- [`crates/cytoscapers/tests/m4_visualization.rs`](../../crates/cytoscapers/tests/m4_visualization.rs):
  - `reversible_removal_matches_cytoscape_reference_order_identity_and_bounds`: verifies Cytoscape.js 3.35.1 restore order on [`network.json`](../examples/network.json), reserved ID rejection, compaction across detachment, spent/foreign/discarded key rejection, failed restore recovery after deleting `a`, and `HistoryBudgetExceeded` pre-mutation rejection.
  - `interaction_pointer_drag_cancel_keyboard_accessibility_and_batched_events`: verifies pointer capture, drag cancel on `Escape`, `Tab`/`Escape`/`Enter`/`Delete`/`Undo`, inspector degree/ARIA fields, overlay hit non-interference, and `SubscriptionGuard` drop silencing further deliveries.
- If a keyboard or pointer edit fails to repaint overlays, verify `EditorController::sync_scene_overlays` ran after the edit and inspect `scene.overlays()`. If an undo fails with `GraphError::MissingEndpoint`, an incident node outside the detached batch was deleted permanently; either restore that node first or call `Graph::discard_detached`.
