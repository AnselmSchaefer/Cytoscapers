//! Interactive editing state: selection, pointer-captured node drag with
//! cancellation, keyboard navigation, undo history, textual inspector, and
//! screen-reader accessibility announcements driven via batched events.

use std::collections::BTreeMap;

use crate::error::GraphError;
use crate::events::{EventBatch, EventDispatcher, GraphEvent};
use crate::graph::Graph;
use crate::history::DetachedBatchKey;
use crate::id::{ElementId, NodeId};
use crate::scene::Scene;
use crate::value::Value;

/// Keyboard navigation and editing commands for [`EditorController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCommand {
    /// Move keyboard focus to the next element in observable order (`Tab`).
    FocusNext,
    /// Move keyboard focus to the previous element in observable order (`Shift+Tab`).
    FocusPrev,
    /// Move focus spatially toward a direction `(dx, dy)` (arrow keys).
    FocusDirection {
        /// Horizontal direction (`-1`, `0`, `1`).
        dx: i8,
        /// Vertical direction (`-1`, `0`, `1`).
        dy: i8,
    },
    /// Toggle selection of the currently focused element (`Enter` / `Space`).
    ToggleSelectFocused,
    /// Nudge selected nodes in model space (`Shift+Arrow`).
    NudgeSelected {
        /// Horizontal model offset.
        dx: i32,
        /// Vertical model offset.
        dy: i32,
    },
    /// Reversibly detach selected (or focused) elements (`Delete` / `Backspace`).
    DetachSelected,
    /// Restore the most recent detached batch (`Ctrl+Z` / `Meta+Z`).
    Undo,
    /// Cancel an active drag or clear selection (`Escape`).
    Escape,
}

/// Active pointer-captured node drag state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerCapture {
    /// Host pointer identifier holding capture.
    pub pointer_id: u32,
    /// Node being dragged.
    pub node: NodeId,
    /// Node's original model position before drag began (restored on cancel).
    pub original_pos: (f64, f64),
    /// Pointer model coordinate when drag began.
    pub start_model: (f64, f64),
    /// Current preview model position.
    pub current_pos: (f64, f64),
    /// True once pointer moved past the 2-unit drag threshold.
    pub moved: bool,
}

/// Non-interactive overlay primitive emitted in bulk in Layer 3 without changing hit order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayPrimitive {
    /// Selection ring around a dense node row.
    SelectionNodeRing { node_row: usize, color_rgb: u32 },
    /// Keyboard focus ring around a dense node row.
    FocusNodeRing { node_row: usize, color_rgb: u32 },
    /// Selection highlight along a dense edge row.
    SelectionEdgeHalo { edge_row: usize, color_rgb: u32 },
}

/// Structured textual inspector summary for assistive technologies and UI panels.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectorSnapshot {
    /// Currently inspected element (focused element, or first selected element).
    pub target: Option<ElementId>,
    /// Element kind (`"node"`, `"edge"`, or `"none"`).
    pub kind: &'static str,
    /// External string ID.
    pub external_id: Option<String>,
    /// Resolved label text if any.
    pub label: Option<String>,
    /// Node model position if inspecting a node.
    pub position: Option<(f64, f64)>,
    /// `(degree, indegree, outdegree)` when inspecting a node.
    pub degrees: Option<(usize, usize, usize)>,
    /// Connected edge external IDs (node) or `[source_id, target_id]` (edge).
    pub related_ids: Vec<String>,
    /// Class names attached to the inspected element.
    pub classes: Vec<String>,
    /// Arbitrary application data fields.
    pub data: BTreeMap<String, Value>,
    /// Total currently selected element count.
    pub selected_count: usize,
    /// Number of undoable detached batches currently retained.
    pub undo_depth: usize,
    /// Concise `aria-live="polite"` text for screen readers.
    pub aria_summary: String,
}

/// Coordinates pointer/keyboard selection, pointer-captured drag + cancellation,
/// undoable reversible removal, overlay emission, and batched event notifications.
pub struct EditorController {
    selected: Vec<ElementId>,
    focused: Option<ElementId>,
    capture: Option<PointerCapture>,
    undo_stack: Vec<DetachedBatchKey>,
    dispatcher: EventDispatcher,
    last_announcement: String,
}

impl Default for EditorController {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorController {
    /// Creates a new editor controller with an empty selection and fresh [`EventDispatcher`].
    pub fn new() -> Self {
        Self {
            selected: Vec::new(),
            focused: None,
            capture: None,
            undo_stack: Vec::new(),
            dispatcher: EventDispatcher::new(),
            last_announcement: String::new(),
        }
    }

    /// Borrows the [`EventDispatcher`] for subscribing inspector or overlay listeners.
    #[inline]
    pub fn events(&self) -> &EventDispatcher {
        &self.dispatcher
    }

    /// Currently selected elements in selection order.
    #[inline]
    pub fn selected(&self) -> &[ElementId] {
        &self.selected
    }

    /// Currently keyboard-focused element, if any.
    #[inline]
    pub const fn focused(&self) -> Option<ElementId> {
        self.focused
    }

    /// Active pointer capture state, if a drag is in progress.
    #[inline]
    pub const fn pointer_capture(&self) -> Option<PointerCapture> {
        self.capture
    }

    /// Depth of the reversible-removal undo stack.
    #[inline]
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Most recent screen-reader announcement emitted by an interaction.
    #[inline]
    pub fn last_announcement(&self) -> &str {
        &self.last_announcement
    }

    /// Starts a pointer interaction at canvas-local CSS `(css_x, css_y)`.
    ///
    /// Clicking a node selects/focuses it and acquires pointer capture for dragging.
    /// Clicking an edge selects/focuses the edge. Clicking empty space clears selection
    /// unless `additive` (`Shift`) is held.
    pub fn pointer_down(
        &mut self,
        graph: &Graph,
        scene: &mut Scene,
        pointer_id: u32,
        css_x: f64,
        css_y: f64,
        additive: bool,
    ) {
        let hit = scene.pick_element_css(graph, css_x, css_y);
        let mut batch = EventBatch::new();
        match hit {
            Some(el) => {
                self.set_focus_inner(Some(el), &mut batch);
                if additive {
                    if let Some(pos) = self.selected.iter().position(|&e| e == el) {
                        self.selected.remove(pos);
                    } else {
                        self.selected.push(el);
                    }
                } else {
                    self.selected.clear();
                    self.selected.push(el);
                }
                batch.push(GraphEvent::SelectionChanged {
                    selected: self.selected.clone(),
                });
                if let ElementId::Node(node) = el {
                    let view = graph.read();
                    if let Ok(Some(orig)) = view.node_position(node) {
                        let start_model = scene.viewport().css_to_model(css_x, css_y);
                        self.capture = Some(PointerCapture {
                            pointer_id,
                            node,
                            original_pos: orig,
                            start_model,
                            current_pos: orig,
                            moved: false,
                        });
                    }
                }
                let snap = self.inspect(graph);
                self.push_announcement(&mut batch, snap.aria_summary);
            }
            None => {
                if !additive && !self.selected.is_empty() {
                    self.selected.clear();
                    batch.push(GraphEvent::SelectionChanged {
                        selected: Vec::new(),
                    });
                    self.push_announcement(&mut batch, "Selection cleared".to_owned());
                }
                self.set_focus_inner(None, &mut batch);
            }
        }
        self.sync_scene_overlays(graph, scene);
        self.dispatcher.publish(&batch);
    }

    /// Updates an active pointer-captured node drag at CSS `(css_x, css_y)`.
    /// Returns `true` if the node preview position moved.
    pub fn pointer_move(
        &mut self,
        graph: &mut Graph,
        scene: &mut Scene,
        pointer_id: u32,
        css_x: f64,
        css_y: f64,
    ) -> Result<bool, GraphError> {
        let Some(mut cap) = self.capture else {
            return Ok(false);
        };
        if cap.pointer_id != pointer_id {
            return Ok(false);
        }
        let cur_model = scene.viewport().css_to_model(css_x, css_y);
        let dx = cur_model.0 - cap.start_model.0;
        let dy = cur_model.1 - cap.start_model.1;
        if dx.abs() + dy.abs() > 2.0 / scene.viewport().zoom().max(0.1) {
            cap.moved = true;
        }
        if !cap.moved {
            self.capture = Some(cap);
            return Ok(false);
        }
        let next_pos = (cap.original_pos.0 + dx, cap.original_pos.1 + dy);
        cap.current_pos = next_pos;
        self.capture = Some(cap);

        let mut edit = graph.batch();
        edit.set_position(cap.node, next_pos.0, next_pos.1);
        let change = graph.commit(edit)?;
        scene.notify_change(graph, &change);
        Ok(true)
    }

    /// Completes a pointer-captured drag, releasing capture and publishing a batched commit event.
    pub fn pointer_up(
        &mut self,
        graph: &Graph,
        scene: &mut Scene,
        pointer_id: u32,
    ) {
        let Some(cap) = self.capture else {
            return;
        };
        if cap.pointer_id != pointer_id {
            return;
        }
        self.capture = None;
        if cap.moved {
            let mut batch = EventBatch::new();
            let id = graph
                .read()
                .node_external_id(cap.node)
                .unwrap_or("node")
                .to_owned();
            self.push_announcement(
                &mut batch,
                format!(
                    "Moved node {id} to ({:.1}, {:.1})",
                    cap.current_pos.0, cap.current_pos.1
                ),
            );
            self.sync_scene_overlays(graph, scene);
            self.dispatcher.publish(&batch);
        }
    }

    /// Cancels an active pointer-captured drag, restoring the node's original position
    /// and releasing pointer capture.
    pub fn cancel_drag(
        &mut self,
        graph: &mut Graph,
        scene: &mut Scene,
    ) -> Result<bool, GraphError> {
        let Some(cap) = self.capture.take() else {
            return Ok(false);
        };
        let mut batch = EventBatch::new();
        if cap.moved {
            let mut edit = graph.batch();
            edit.set_position(cap.node, cap.original_pos.0, cap.original_pos.1);
            let change = graph.commit(edit)?;
            scene.notify_change(graph, &change);
            batch.push(GraphEvent::Committed(change));
        }
        let id = graph
            .read()
            .node_external_id(cap.node)
            .unwrap_or("node")
            .to_owned();
        self.push_announcement(
            &mut batch,
            format!(
                "Drag cancelled; node {id} returned to ({:.1}, {:.1})",
                cap.original_pos.0, cap.original_pos.1
            ),
        );
        self.sync_scene_overlays(graph, scene);
        self.dispatcher.publish(&batch);
        Ok(true)
    }

    /// Handles a keyboard navigation or editing command and publishes one ordered [`EventBatch`].
    pub fn handle_key(
        &mut self,
        graph: &mut Graph,
        scene: &mut Scene,
        cmd: KeyCommand,
    ) -> Result<(), GraphError> {
        let mut batch = EventBatch::new();
        match cmd {
            KeyCommand::FocusNext => {
                let all = all_elements_ordered(graph);
                let next = match (self.focused, all.first()) {
                    (_, None) => None,
                    (None, Some(&first)) => Some(first),
                    (Some(cur), Some(&first)) => {
                        match all.iter().position(|&e| e == cur) {
                            Some(idx) => Some(all[(idx + 1) % all.len()]),
                            None => Some(first),
                        }
                    }
                };
                self.set_focus_inner(next, &mut batch);
                let snap = self.inspect(graph);
                self.push_announcement(&mut batch, snap.aria_summary);
            }
            KeyCommand::FocusPrev => {
                let all = all_elements_ordered(graph);
                let prev = match (self.focused, all.last()) {
                    (_, None) => None,
                    (None, Some(&last)) => Some(last),
                    (Some(cur), Some(&last)) => match all.iter().position(|&e| e == cur) {
                        Some(0) => Some(last),
                        Some(idx) => Some(all[idx - 1]),
                        None => Some(last),
                    },
                };
                self.set_focus_inner(prev, &mut batch);
                let snap = self.inspect(graph);
                self.push_announcement(&mut batch, snap.aria_summary);
            }
            KeyCommand::FocusDirection { dx, dy } => {
                let target = find_directional_node(graph, self.focused, dx, dy);
                if target.is_some() {
                    self.set_focus_inner(target.map(ElementId::Node), &mut batch);
                    let snap = self.inspect(graph);
                    self.push_announcement(&mut batch, snap.aria_summary);
                }
            }
            KeyCommand::ToggleSelectFocused => {
                if let Some(el) = self.focused {
                    if let Some(pos) = self.selected.iter().position(|&e| e == el) {
                        self.selected.remove(pos);
                    } else {
                        self.selected.push(el);
                    }
                    batch.push(GraphEvent::SelectionChanged {
                        selected: self.selected.clone(),
                    });
                    let snap = self.inspect(graph);
                    self.push_announcement(&mut batch, snap.aria_summary);
                }
            }
            KeyCommand::NudgeSelected { dx, dy } => {
                let nodes: Vec<NodeId> = self.selected.iter().filter_map(|e| e.as_node()).collect();
                if !nodes.is_empty() {
                    let mut edit = graph.batch();
                    for node in &nodes {
                        if let Ok(Some((x, y))) = graph.read().node_position(*node) {
                            edit.set_position(*node, x + f64::from(dx), y + f64::from(dy));
                        }
                    }
                    let change = graph.commit(edit)?;
                    scene.notify_change(graph, &change);
                    batch.push(GraphEvent::Committed(change));
                    self.push_announcement(
                        &mut batch,
                        format!("Moved {} selected node(s) by ({dx}, {dy})", nodes.len()),
                    );
                }
            }
            KeyCommand::DetachSelected => {
                let targets: Vec<ElementId> = if !self.selected.is_empty() {
                    self.selected.clone()
                } else if let Some(f) = self.focused {
                    vec![f]
                } else {
                    Vec::new()
                };
                if !targets.is_empty() {
                    let outcome = graph.detach_elements(&targets)?;
                    scene.notify_change(graph, &outcome.change);
                    self.undo_stack.push(outcome.key);
                    self.selected.clear();
                    self.focused = None;
                    batch.push(GraphEvent::Detached {
                        key: outcome.key,
                        revision: outcome.change.new_revision,
                        removed_order: outcome.removed_order.clone(),
                    });
                    batch.push(GraphEvent::SelectionChanged {
                        selected: Vec::new(),
                    });
                    batch.push(GraphEvent::FocusChanged { focused: None });
                    self.push_announcement(
                        &mut batch,
                        format!(
                            "Removed {} element(s): {}",
                            outcome.removed_order.len(),
                            outcome.removed_order.join(", ")
                        ),
                    );
                }
            }
            KeyCommand::Undo => {
                if let Some(key) = self.undo_stack.pop() {
                    match graph.restore(key) {
                        Ok(change) => {
                            scene.notify_change(graph, &change);
                            let restored_nodes = change.added_nodes.clone();
                            batch.push(GraphEvent::Restored {
                                key,
                                revision: change.new_revision,
                            });
                            if let Some(&first) = restored_nodes.first() {
                                self.set_focus_inner(Some(ElementId::Node(first)), &mut batch);
                            }
                            self.push_announcement(
                                &mut batch,
                                format!("Restored {} node(s) and {} edge(s)", change.added_nodes.len(), change.added_edges.len()),
                            );
                        }
                        Err(err) => {
                            // Keep key recoverable on stack when restore fails (e.g. missing endpoint).
                            self.undo_stack.push(key);
                            return Err(err);
                        }
                    }
                }
            }
            KeyCommand::Escape => {
                if self.capture.is_some() {
                    let _ = self.cancel_drag(graph, scene)?;
                    return Ok(());
                }
                if !self.selected.is_empty() {
                    self.selected.clear();
                    batch.push(GraphEvent::SelectionChanged {
                        selected: Vec::new(),
                    });
                    self.push_announcement(&mut batch, "Selection cleared".to_owned());
                }
            }
        }
        self.sync_scene_overlays(graph, scene);
        self.dispatcher.publish(&batch);
        Ok(())
    }

    /// Synchronizes selection & focus overlays into `scene` for Layer 3 rendering
    /// without altering picking hit precedence.
    pub fn sync_scene_overlays(&self, graph: &Graph, scene: &mut Scene) {
        let view = graph.read();
        let mut overlays = Vec::with_capacity(self.selected.len() + 1);
        let mut prioritized_rows = Vec::with_capacity(self.selected.len() + 1);
        for &el in &self.selected {
            match el {
                ElementId::Node(n) => {
                    if let Ok(row) = view.node_row(n) {
                        overlays.push(OverlayPrimitive::SelectionNodeRing {
                            node_row: row,
                            color_rgb: 0x2563eb,
                        });
                        prioritized_rows.push(row);
                    }
                }
                ElementId::Edge(e) => {
                    if let Ok(row) = view.edge_row(e) {
                        overlays.push(OverlayPrimitive::SelectionEdgeHalo {
                            edge_row: row,
                            color_rgb: 0x2563eb,
                        });
                    }
                }
            }
        }
        if let Some(ElementId::Node(n)) = self.focused
            && let Ok(row) = view.node_row(n)
        {
            overlays.push(OverlayPrimitive::FocusNodeRing {
                node_row: row,
                color_rgb: 0xf59e0b,
            });
            prioritized_rows.push(row);
        }
        scene.set_overlays(overlays, prioritized_rows);
    }

    /// Builds a complete textual inspector & screen-reader snapshot for the
    /// currently focused (or first selected) element.
    pub fn inspect(&self, graph: &Graph) -> InspectorSnapshot {
        let target = self.focused.or_else(|| self.selected.first().copied());
        let view = graph.read();
        let Some(el) = target else {
            return InspectorSnapshot {
                target: None,
                kind: "none",
                external_id: None,
                label: None,
                position: None,
                degrees: None,
                related_ids: Vec::new(),
                classes: Vec::new(),
                data: BTreeMap::new(),
                selected_count: self.selected.len(),
                undo_depth: self.undo_stack.len(),
                aria_summary: format!(
                    "Graph with {} nodes and {} edges. No element focused.",
                    view.node_count(),
                    view.edge_count()
                ),
            };
        };

        let is_selected = self.selected.contains(&el);
        match el {
            ElementId::Node(n) => {
                let Ok(ext_id) = view.node_external_id(n) else {
                    return self.empty_snapshot(graph);
                };
                let data = view.node_data(n).cloned().unwrap_or_default();
                let label = data
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let position = view.node_position(n).ok().flatten();
                let deg = view.degree(n, true).unwrap_or(0);
                let indeg = view.indegree(n, true).unwrap_or(0);
                let outdeg = view.outdegree(n, true).unwrap_or(0);
                let related_ids: Vec<String> = view
                    .connected_edges(n)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|e| view.edge_external_id(e).ok().map(str::to_owned))
                    .collect();
                let classes: Vec<String> = view
                    .node_classes(n)
                    .unwrap_or_default()
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                let label_part = label
                    .as_deref()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                let sel_part = if is_selected { ", selected" } else { "" };
                let aria_summary = format!(
                    "Node {ext_id}{label_part}, degree {deg}, {} incident edges{sel_part}",
                    related_ids.len()
                );
                InspectorSnapshot {
                    target: Some(el),
                    kind: "node",
                    external_id: Some(ext_id.to_owned()),
                    label,
                    position,
                    degrees: Some((deg, indeg, outdeg)),
                    related_ids,
                    classes,
                    data,
                    selected_count: self.selected.len(),
                    undo_depth: self.undo_stack.len(),
                    aria_summary,
                }
            }
            ElementId::Edge(e) => {
                let Ok(ext_id) = view.edge_external_id(e) else {
                    return self.empty_snapshot(graph);
                };
                let data = view.edge_data(e).cloned().unwrap_or_default();
                let label = data
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let related_ids = match view.edge_endpoints(e) {
                    Ok((s, t)) => vec![
                        view.node_external_id(s).unwrap_or("?").to_owned(),
                        view.node_external_id(t).unwrap_or("?").to_owned(),
                    ],
                    Err(_) => Vec::new(),
                };
                let classes: Vec<String> = view
                    .edge_classes(e)
                    .unwrap_or_default()
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                let sel_part = if is_selected { ", selected" } else { "" };
                let aria_summary = if related_ids.len() == 2 {
                    format!(
                        "Edge {ext_id} from {} to {}{sel_part}",
                        related_ids[0], related_ids[1]
                    )
                } else {
                    format!("Edge {ext_id}{sel_part}")
                };
                InspectorSnapshot {
                    target: Some(el),
                    kind: "edge",
                    external_id: Some(ext_id.to_owned()),
                    label,
                    position: None,
                    degrees: None,
                    related_ids,
                    classes,
                    data,
                    selected_count: self.selected.len(),
                    undo_depth: self.undo_stack.len(),
                    aria_summary,
                }
            }
        }
    }

    fn empty_snapshot(&self, graph: &Graph) -> InspectorSnapshot {
        let view = graph.read();
        InspectorSnapshot {
            target: None,
            kind: "none",
            external_id: None,
            label: None,
            position: None,
            degrees: None,
            related_ids: Vec::new(),
            classes: Vec::new(),
            data: BTreeMap::new(),
            selected_count: self.selected.len(),
            undo_depth: self.undo_stack.len(),
            aria_summary: format!(
                "Graph with {} nodes and {} edges.",
                view.node_count(),
                view.edge_count()
            ),
        }
    }

    fn set_focus_inner(&mut self, next: Option<ElementId>, batch: &mut EventBatch) {
        if self.focused != next {
            self.focused = next;
            batch.push(GraphEvent::FocusChanged { focused: next });
        }
    }

    fn push_announcement(&mut self, batch: &mut EventBatch, text: String) {
        self.last_announcement = text.clone();
        batch.push(GraphEvent::Announcement { text });
    }
}

fn all_elements_ordered(graph: &Graph) -> Vec<ElementId> {
    let view = graph.read();
    let mut all = Vec::with_capacity(view.node_count() + view.edge_count());
    for n in view.nodes() {
        all.push(ElementId::Node(n));
    }
    for e in view.edges() {
        all.push(ElementId::Edge(e));
    }
    all
}

fn find_directional_node(
    graph: &Graph,
    current: Option<ElementId>,
    dx: i8,
    dy: i8,
) -> Option<NodeId> {
    let view = graph.read();
    let Some(ElementId::Node(cur_node)) = current else {
        return view.nodes().next();
    };
    let Ok(Some((cx, cy))) = view.node_position(cur_node) else {
        return Some(cur_node);
    };
    let dir_x = f64::from(dx);
    let dir_y = f64::from(dy);
    let mut best: Option<(f64, NodeId)> = None;
    for candidate in view.nodes() {
        if candidate == cur_node {
            continue;
        }
        let Ok(Some((nx, ny))) = view.node_position(candidate) else {
            continue;
        };
        let vx = nx - cx;
        let vy = ny - cy;
        let proj = vx * dir_x + vy * dir_y;
        if proj <= 1e-6 {
            continue;
        }
        let perp = (vx * dir_y - vy * dir_x).abs();
        let score = proj + perp * 2.0;
        if best.is_none_or(|(b, _)| score < b) {
            best = Some((score, candidate));
        }
    }
    best.map(|(_, n)| n)
}
