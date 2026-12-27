//! Atomic edit batches, typed node column patches, and granular change records.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::error::{EndpointRole, GraphError};
use crate::graph::Graph;
use crate::id::{EdgeId, ElementId, GraphId, NodeId, Revision};
use crate::storage::ScalarColumnType;
use crate::value::Value;

/// References a node endpoint when creating an edge inside an [`EditBatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointRef {
    /// Existing live node handle.
    Handle(NodeId),
    /// External string ID of an existing node or a node added in the same batch.
    ExternalId(String),
}

impl From<NodeId> for EndpointRef {
    #[inline]
    fn from(id: NodeId) -> Self {
        EndpointRef::Handle(id)
    }
}

impl From<String> for EndpointRef {
    #[inline]
    fn from(id: String) -> Self {
        EndpointRef::ExternalId(id)
    }
}

impl From<&str> for EndpointRef {
    #[inline]
    fn from(id: &str) -> Self {
        EndpointRef::ExternalId(id.to_owned())
    }
}

/// Specification for inserting a new node in an [`EditBatch`].
#[derive(Debug, Clone)]
pub struct NodeSpec {
    /// Unique external string identifier.
    pub id: String,
    /// Optional model position `(x, y)`.
    pub position: Option<(f64, f64)>,
    /// Initial class names in order.
    pub classes: Vec<String>,
    /// Arbitrary application data fields (excluding `id`).
    pub data: BTreeMap<String, Value>,
}

impl NodeSpec {
    /// Creates a new node specification with the given external `id`.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            position: None,
            classes: Vec::new(),
            data: BTreeMap::new(),
        }
    }

    /// Sets the node's initial model position `(x, y)`.
    pub fn with_position(mut self, x: f64, y: f64) -> Self {
        self.position = Some((x, y));
        self
    }

    /// Adds an initial class name.
    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        self.classes.push(class.into());
        self
    }

    /// Sets an arbitrary application data field.
    pub fn with_data(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }
}

/// Specification for inserting a new edge in an [`EditBatch`].
#[derive(Debug, Clone)]
pub struct EdgeSpec {
    /// Unique external string identifier.
    pub id: String,
    /// Source node endpoint (may refer to a node added later in the same batch).
    pub source: EndpointRef,
    /// Target node endpoint (may refer to a node added later in the same batch).
    pub target: EndpointRef,
    /// Initial class names in order.
    pub classes: Vec<String>,
    /// Arbitrary application data fields (excluding `id`, `source`, `target`).
    pub data: BTreeMap<String, Value>,
}

impl EdgeSpec {
    /// Creates a new edge specification with external `id`, `source`, and `target`.
    pub fn new(
        id: impl Into<String>,
        source: impl Into<EndpointRef>,
        target: impl Into<EndpointRef>,
    ) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            target: target.into(),
            classes: Vec::new(),
            data: BTreeMap::new(),
        }
    }

    /// Adds an initial class name.
    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        self.classes.push(class.into());
        self
    }

    /// Sets an arbitrary application data field.
    pub fn with_data(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }
}

#[derive(Debug, Clone)]
enum EditOp {
    AddNode(NodeSpec),
    AddEdge(EdgeSpec),
    RemoveNode(NodeId),
    RemoveEdge(EdgeId),
    SetPosition { node: NodeId, x: f64, y: f64 },
    ClearPosition { node: NodeId },
    SetNodeData { node: NodeId, key: String, value: Value },
    RemoveNodeData { node: NodeId, key: String },
    SetEdgeData { edge: EdgeId, key: String, value: Value },
    RemoveEdgeData { edge: EdgeId, key: String },
    AddClass { element: ElementId, class: String },
    RemoveClass { element: ElementId, class: String },
}

/// Atomic batch of graph edits validated completely before publishing a new revision.
///
/// If validation fails for any operation in the batch, the target [`Graph`]
/// stays completely unchanged on its previous revision.
#[derive(Debug, Clone)]
pub struct EditBatch {
    graph_id: GraphId,
    expected_revision: Revision,
    ops: Vec<EditOp>,
}

impl EditBatch {
    pub(crate) fn new(graph_id: GraphId, expected_revision: Revision) -> Self {
        Self {
            graph_id,
            expected_revision,
            ops: Vec::new(),
        }
    }

    /// Graph identity this batch targets.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph_id
    }

    /// Expected revision at commit time.
    #[inline]
    pub const fn expected_revision(&self) -> Revision {
        self.expected_revision
    }

    /// Returns `true` if no operations have been queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Queues a node insertion.
    pub fn add_node(&mut self, spec: NodeSpec) -> &mut Self {
        self.ops.push(EditOp::AddNode(spec));
        self
    }

    /// Queues an edge insertion (endpoints may refer to nodes added anywhere in this batch).
    pub fn add_edge(&mut self, spec: EdgeSpec) -> &mut Self {
        self.ops.push(EditOp::AddEdge(spec));
        self
    }

    /// Queues permanent deletion of `node` and all edges incident to it.
    pub fn remove_node(&mut self, node: NodeId) -> &mut Self {
        self.ops.push(EditOp::RemoveNode(node));
        self
    }

    /// Queues permanent deletion of `edge`.
    pub fn remove_edge(&mut self, edge: EdgeId) -> &mut Self {
        self.ops.push(EditOp::RemoveEdge(edge));
        self
    }

    /// Queues a node model-position update.
    pub fn set_position(&mut self, node: NodeId, x: f64, y: f64) -> &mut Self {
        self.ops.push(EditOp::SetPosition { node, x, y });
        self
    }

    /// Clears a node's model position.
    pub fn clear_position(&mut self, node: NodeId) -> &mut Self {
        self.ops.push(EditOp::ClearPosition { node });
        self
    }

    /// Sets an arbitrary data property on `node`.
    pub fn set_node_data(
        &mut self,
        node: NodeId,
        key: impl Into<String>,
        value: impl Into<Value>,
    ) -> &mut Self {
        self.ops.push(EditOp::SetNodeData {
            node,
            key: key.into(),
            value: value.into(),
        });
        self
    }

    /// Removes a data property from `node`.
    pub fn remove_node_data(&mut self, node: NodeId, key: impl Into<String>) -> &mut Self {
        self.ops.push(EditOp::RemoveNodeData {
            node,
            key: key.into(),
        });
        self
    }

    /// Sets an arbitrary data property on `edge`.
    pub fn set_edge_data(
        &mut self,
        edge: EdgeId,
        key: impl Into<String>,
        value: impl Into<Value>,
    ) -> &mut Self {
        self.ops.push(EditOp::SetEdgeData {
            edge,
            key: key.into(),
            value: value.into(),
        });
        self
    }

    /// Removes a data property from `edge`.
    pub fn remove_edge_data(&mut self, edge: EdgeId, key: impl Into<String>) -> &mut Self {
        self.ops.push(EditOp::RemoveEdgeData {
            edge,
            key: key.into(),
        });
        self
    }

    /// Adds a CSS-like class name to a node or edge.
    pub fn add_class(&mut self, element: impl Into<ElementId>, class: impl Into<String>) -> &mut Self {
        self.ops.push(EditOp::AddClass {
            element: element.into(),
            class: class.into(),
        });
        self
    }

    /// Removes a CSS-like class name from a node or edge.
    pub fn remove_class(
        &mut self,
        element: impl Into<ElementId>,
        class: impl Into<String>,
    ) -> &mut Self {
        self.ops.push(EditOp::RemoveClass {
            element: element.into(),
            class: class.into(),
        });
        self
    }
}

/// Summary of what changed during an atomic commit, separating topology,
/// positions, data, and classes so downstream caches only invalidate what they depend on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRecord {
    /// Revision before commit.
    pub previous_revision: Revision,
    /// Revision after commit.
    pub new_revision: Revision,
    /// True if any node or edge was added or removed (triggers CSR rebuild).
    pub topology_changed: bool,
    /// True if any node position was added, modified, or cleared.
    pub positions_changed: bool,
    /// True if any element data field changed.
    pub data_changed: bool,
    /// True if any element class membership changed.
    pub classes_changed: bool,
    /// Handles minted for nodes added in this commit.
    pub added_nodes: Vec<NodeId>,
    /// Handles minted for edges added in this commit.
    pub added_edges: Vec<EdgeId>,
    /// External IDs of nodes permanently removed in this commit.
    pub removed_nodes: Vec<String>,
    /// External IDs of edges permanently removed in this commit (including cascaded incident edges).
    pub removed_edges: Vec<String>,
    /// Nodes whose positions changed.
    pub position_nodes: Vec<NodeId>,
    /// Data property keys touched by this commit.
    pub changed_data_keys: BTreeSet<String>,
    /// Elements whose class membership actually changed.
    pub class_elements: Vec<ElementId>,
}

/// Builder for a typed node column patch computed while holding a [`crate::GraphRead`] borrow.
///
/// Call [`NodePatchBuilder::finish`] to obtain an owned [`NodePatch`] that can be
/// applied to [`Graph::apply_patch`] after the read borrow ends.
#[derive(Debug, Clone)]
pub struct NodePatchBuilder<T: ScalarColumnType> {
    graph_id: GraphId,
    expected_revision: Revision,
    column: String,
    entries: Vec<(NodeId, T)>,
    seen_slots: HashSet<u32>,
}

impl<T: ScalarColumnType> NodePatchBuilder<T> {
    pub(crate) fn new(
        graph_id: GraphId,
        expected_revision: Revision,
        column: String,
    ) -> Self {
        Self {
            graph_id,
            expected_revision,
            column,
            entries: Vec::new(),
            seen_slots: HashSet::new(),
        }
    }

    /// Sets the column value for `node`. Rejects foreign or duplicate node entries.
    pub fn set(&mut self, node: NodeId, value: T) -> Result<(), GraphError> {
        if node.graph_id != self.graph_id {
            return Err(GraphError::ForeignHandle {
                expected: self.graph_id,
                actual: node.graph_id,
            });
        }
        if !self.seen_slots.insert(node.slot) {
            return Err(GraphError::InvalidEdit {
                message: format!("duplicate node entry {node} in patch for '{}'", self.column),
            });
        }
        self.entries.push((node, value));
        Ok(())
    }

    /// Finalizes the patch into an owned [`NodePatch`] that outlives the read borrow.
    pub fn finish(self) -> Result<NodePatch<T>, GraphError> {
        if self.column.is_empty() || self.column == "id" || self.column == "parent" {
            return Err(GraphError::InvalidEdit {
                message: format!("reserved or empty node column name '{}'", self.column),
            });
        }
        Ok(NodePatch {
            graph_id: self.graph_id,
            expected_revision: self.expected_revision,
            column: self.column,
            entries: self.entries,
        })
    }
}

/// Owned, revision-tagged patch writing a typed scalar column across nodes.
#[derive(Debug, Clone)]
pub struct NodePatch<T: ScalarColumnType> {
    graph_id: GraphId,
    expected_revision: Revision,
    column: String,
    entries: Vec<(NodeId, T)>,
}

impl<T: ScalarColumnType> NodePatch<T> {
    /// Graph identity this patch targets.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph_id
    }

    /// Graph revision from which this patch was computed.
    #[inline]
    pub const fn expected_revision(&self) -> Revision {
        self.expected_revision
    }

    /// Name of the target property column.
    #[inline]
    pub fn column(&self) -> &str {
        &self.column
    }

    /// Number of node entries in the patch.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the patch carries no updates.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Graph {
    /// Starts an atomic [`EditBatch`] bound to this graph's identity and current revision.
    #[inline]
    pub fn batch(&self) -> EditBatch {
        EditBatch::new(self.id, self.revision)
    }

    /// Validates and atomically commits `batch`, returning a [`ChangeRecord`].
    ///
    /// On any error, the graph remains completely unchanged at its prior revision.
    pub fn commit(&mut self, batch: EditBatch) -> Result<ChangeRecord, GraphError> {
        if batch.graph_id != self.id {
            return Err(GraphError::ForeignHandle {
                expected: self.id,
                actual: batch.graph_id,
            });
        }
        if batch.expected_revision != self.revision {
            return Err(GraphError::RevisionMismatch {
                current: self.revision,
                expected: batch.expected_revision,
            });
        }
        // Materialize explicit ID storage if this graph was constructed via fast
        // default columnar IDs, since structural edits may add/remove arbitrary IDs.
        self.ensure_explicit_ids();

        // Phase 1: Pure validation against current immutable state.
        let mut removed_node_slots: HashSet<u32> = HashSet::new();
        let mut explicit_removed_edge_slots: HashSet<u32> = HashSet::new();
        let mut all_removed_edge_slots: HashSet<u32> = HashSet::new();

        for op in &batch.ops {
            match op {
                EditOp::RemoveNode(node) => {
                    let row = self.resolve_node_row(*node)?;
                    if !removed_node_slots.insert(node.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("node {node} removed more than once in batch"),
                        });
                    }
                    for &e_row in self.topology.incident_edges(row) {
                        all_removed_edge_slots.insert(self.edge_row_to_slot[e_row as usize]);
                    }
                }
                EditOp::RemoveEdge(edge) => {
                    let _row = self.resolve_edge_row(*edge)?;
                    if !explicit_removed_edge_slots.insert(edge.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("edge {edge} removed more than once in batch"),
                        });
                    }
                    all_removed_edge_slots.insert(edge.slot);
                }
                _ => {}
            }
        }

        // Compute surviving external IDs after removals.
        let mut freed_ext_ids: HashSet<&str> = HashSet::new();
        for &slot in &removed_node_slots {
            if let Some(row) = self.node_slots.row_of_active_slot(slot) {
                freed_ext_ids.insert(self.node_ext_ids[row].as_str());
            }
        }
        for &slot in &all_removed_edge_slots {
            if let Some(row) = self.edge_slots.row_of_active_slot(slot) {
                freed_ext_ids.insert(self.edge_ext_ids[row].as_str());
            }
        }

        // Validate all added nodes first (supports edge-first input within a batch).
        let mut batch_new_ids: HashSet<&str> = HashSet::new();
        let mut batch_new_node_ids: HashSet<&str> = HashSet::new();

        for op in &batch.ops {
            if let EditOp::AddNode(spec) = op {
                if spec.id.is_empty() {
                    return Err(GraphError::MissingId {
                        context: "add_node".to_owned(),
                    });
                }
                if let Some(parent) = spec.data.get("parent")
                    && !parent.is_null()
                {
                    let parent_str = parent
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{parent:?}"));
                    return Err(GraphError::UnsupportedCompoundParent {
                        node_id: spec.id.clone(),
                        parent: parent_str,
                    });
                }
                if let Some((x, y)) = spec.position
                    && (!x.is_finite() || !y.is_finite())
                {
                    return Err(GraphError::NonFinitePosition {
                        node: spec.id.clone(),
                    });
                }
                let exists_and_survives = (self.ext_id_map.contains_key(&spec.id)
                    && !freed_ext_ids.contains(spec.id.as_str()))
                    || self.reserved_ext_ids.contains(&spec.id);
                if exists_and_survives || !batch_new_ids.insert(spec.id.as_str()) {
                    return Err(GraphError::DuplicateId {
                        id: spec.id.clone(),
                    });
                }
                batch_new_node_ids.insert(spec.id.as_str());
            }
        }

        // Validate added edges (IDs + endpoints) and all property/position/class edits.
        for op in &batch.ops {
            match op {
                EditOp::AddEdge(spec) => {
                    if spec.id.is_empty() {
                        return Err(GraphError::MissingId {
                            context: "add_edge".to_owned(),
                        });
                    }
                    let exists_and_survives = (self.ext_id_map.contains_key(&spec.id)
                        && !freed_ext_ids.contains(spec.id.as_str()))
                        || self.reserved_ext_ids.contains(&spec.id);
                    if exists_and_survives || !batch_new_ids.insert(spec.id.as_str()) {
                        return Err(GraphError::DuplicateId {
                            id: spec.id.clone(),
                        });
                    }
                    self.validate_endpoint(
                        &spec.id,
                        EndpointRole::Source,
                        &spec.source,
                        &removed_node_slots,
                        &batch_new_node_ids,
                    )?;
                    self.validate_endpoint(
                        &spec.id,
                        EndpointRole::Target,
                        &spec.target,
                        &removed_node_slots,
                        &batch_new_node_ids,
                    )?;
                }
                EditOp::SetPosition { node, x, y } => {
                    let row = self.resolve_node_row(*node)?;
                    if removed_node_slots.contains(&node.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot set position on removed node {node}"),
                        });
                    }
                    if !x.is_finite() || !y.is_finite() {
                        return Err(GraphError::NonFinitePosition {
                            node: self.node_ext_ids[row].clone(),
                        });
                    }
                }
                EditOp::ClearPosition { node } => {
                    let _ = self.resolve_node_row(*node)?;
                    if removed_node_slots.contains(&node.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot clear position on removed node {node}"),
                        });
                    }
                }
                EditOp::SetNodeData { node, key, value } => {
                    let row = self.resolve_node_row(*node)?;
                    if removed_node_slots.contains(&node.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot set data on removed node {node}"),
                        });
                    }
                    if key == "id" {
                        return Err(GraphError::InvalidEdit {
                            message: "cannot mutate immutable field 'id'".to_owned(),
                        });
                    }
                    if key == "parent" && !value.is_null() {
                        let parent_str = value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{value:?}"));
                        return Err(GraphError::UnsupportedCompoundParent {
                            node_id: self.node_ext_ids[row].clone(),
                            parent: parent_str,
                        });
                    }
                }
                EditOp::RemoveNodeData { node, key } => {
                    let _ = self.resolve_node_row(*node)?;
                    if removed_node_slots.contains(&node.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot remove data on removed node {node}"),
                        });
                    }
                    if key == "id" {
                        return Err(GraphError::InvalidEdit {
                            message: "cannot remove immutable field 'id'".to_owned(),
                        });
                    }
                }
                EditOp::SetEdgeData { edge, key, .. } => {
                    let _ = self.resolve_edge_row(*edge)?;
                    if all_removed_edge_slots.contains(&edge.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot set data on removed edge {edge}"),
                        });
                    }
                    if key == "id" || key == "source" || key == "target" {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot mutate immutable edge field '{key}'"),
                        });
                    }
                }
                EditOp::RemoveEdgeData { edge, key } => {
                    let _ = self.resolve_edge_row(*edge)?;
                    if all_removed_edge_slots.contains(&edge.slot) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot remove data on removed edge {edge}"),
                        });
                    }
                    if key == "id" || key == "source" || key == "target" {
                        return Err(GraphError::InvalidEdit {
                            message: format!("cannot remove immutable edge field '{key}'"),
                        });
                    }
                }
                EditOp::AddClass { element, class } | EditOp::RemoveClass { element, class } => {
                    if class.is_empty() || class.chars().any(char::is_whitespace) {
                        return Err(GraphError::InvalidEdit {
                            message: format!("invalid class name '{class}'"),
                        });
                    }
                    match *element {
                        ElementId::Node(node) => {
                            let _ = self.resolve_node_row(node)?;
                            if removed_node_slots.contains(&node.slot) {
                                return Err(GraphError::InvalidEdit {
                                    message: format!("cannot edit class on removed node {node}"),
                                });
                            }
                        }
                        ElementId::Edge(edge) => {
                            let _ = self.resolve_edge_row(edge)?;
                            if all_removed_edge_slots.contains(&edge.slot) {
                                return Err(GraphError::InvalidEdit {
                                    message: format!("cannot edit class on removed edge {edge}"),
                                });
                            }
                        }
                    }
                }
                EditOp::AddNode(_) | EditOp::RemoveNode(_) | EditOp::RemoveEdge(_) => {}
            }
        }

        // Phase 2: All operations are valid. Apply mutations atomically!
        let previous_revision = self.revision;
        let mut topology_changed = false;
        let mut positions_changed = false;
        let mut data_changed = false;
        let mut classes_changed = false;
        let mut added_nodes = Vec::new();
        let mut added_edges = Vec::new();
        let mut removed_nodes = Vec::new();
        let mut removed_edges = Vec::new();
        let mut position_nodes = Vec::new();
        let mut changed_data_keys = BTreeSet::new();
        let mut class_elements = Vec::new();

        // 2a. Apply permanent removals first (edges before nodes so endpoints stay coherent).
        if !all_removed_edge_slots.is_empty() {
            topology_changed = true;
            // Remove in deterministic reverse observable order or slot order; keep observable order intact.
            let edges_to_remove: Vec<u32> = self
                .edge_order
                .iter()
                .copied()
                .filter(|slot| all_removed_edge_slots.contains(slot))
                .collect();
            for slot in edges_to_remove {
                let ext_id = self.remove_edge_slot_unchecked(slot);
                removed_edges.push(ext_id);
            }
        }
        if !removed_node_slots.is_empty() {
            topology_changed = true;
            let nodes_to_remove: Vec<u32> = self
                .node_order
                .iter()
                .copied()
                .filter(|slot| removed_node_slots.contains(slot))
                .collect();
            for slot in nodes_to_remove {
                let ext_id = self.remove_node_slot_unchecked(slot);
                removed_nodes.push(ext_id);
            }
        }

        // 2b. Apply node additions before edge additions (supports edge-first input in a batch).
        let mut newly_added_node_handles: HashMap<String, NodeId> = HashMap::new();
        let mut pending_edges: Vec<EdgeSpec> = Vec::new();
        let mut non_structural_ops: Vec<EditOp> = Vec::new();

        for op in batch.ops {
            match op {
                EditOp::AddNode(spec) => {
                    topology_changed = true;
                    if spec.position.is_some() {
                        positions_changed = true;
                    }
                    if !spec.data.is_empty() {
                        data_changed = true;
                        for k in spec.data.keys() {
                            changed_data_keys.insert(k.clone());
                        }
                    }
                    if !spec.classes.is_empty() {
                        classes_changed = true;
                    }
                    let ext_id = spec.id.clone();
                    let handle = self.insert_node_unchecked(spec);
                    if self.has_position[self.node_slots.row_of_active_slot(handle.slot).unwrap()] {
                        position_nodes.push(handle);
                    }
                    if !self.node_classes[self.node_slots.row_of_active_slot(handle.slot).unwrap()].is_empty() {
                        class_elements.push(ElementId::Node(handle));
                    }
                    newly_added_node_handles.insert(ext_id, handle);
                    added_nodes.push(handle);
                }
                EditOp::AddEdge(spec) => {
                    pending_edges.push(spec);
                }
                EditOp::RemoveNode(_) | EditOp::RemoveEdge(_) => {}
                other => non_structural_ops.push(other),
            }
        }

        // 2c. Apply edge additions now that all new nodes exist.
        for spec in pending_edges {
            topology_changed = true;
            if !spec.data.is_empty() {
                data_changed = true;
                for k in spec.data.keys() {
                    changed_data_keys.insert(k.clone());
                }
            }
            if !spec.classes.is_empty() {
                classes_changed = true;
            }
            let src_row = self.resolve_endpoint_row_unchecked(&spec.source, &newly_added_node_handles);
            let dst_row = self.resolve_endpoint_row_unchecked(&spec.target, &newly_added_node_handles);
            let handle = self.insert_edge_unchecked(spec, src_row as u32, dst_row as u32);
            if !self.edge_classes[self.edge_slots.row_of_active_slot(handle.slot).unwrap()].is_empty() {
                class_elements.push(ElementId::Edge(handle));
            }
            added_edges.push(handle);
        }

        // 2d. Apply non-structural property/position/class edits.
        for op in non_structural_ops {
            match op {
                EditOp::SetPosition { node, x, y } => {
                    let row = self.node_slots.row_of_active_slot(node.slot).unwrap();
                    if !self.has_position[row]
                        || self.x[row].to_bits() != x.to_bits()
                        || self.y[row].to_bits() != y.to_bits()
                    {
                        self.x[row] = x;
                        self.y[row] = y;
                        self.has_position[row] = true;
                        positions_changed = true;
                        position_nodes.push(node);
                    }
                }
                EditOp::ClearPosition { node } => {
                    let row = self.node_slots.row_of_active_slot(node.slot).unwrap();
                    if self.has_position[row] {
                        self.x[row] = 0.0;
                        self.y[row] = 0.0;
                        self.has_position[row] = false;
                        positions_changed = true;
                        position_nodes.push(node);
                    }
                }
                EditOp::SetNodeData { node, key, value } => {
                    let row = self.node_slots.row_of_active_slot(node.slot).unwrap();
                    self.node_columns.sync_untyped_value(&key, row, Some(&value));
                    self.node_data[row].insert(key.clone(), value);
                    data_changed = true;
                    changed_data_keys.insert(key);
                }
                EditOp::RemoveNodeData { node, key } => {
                    let row = self.node_slots.row_of_active_slot(node.slot).unwrap();
                    if self.node_data[row].remove(&key).is_some() {
                        self.node_columns.sync_untyped_value(&key, row, None);
                        data_changed = true;
                        changed_data_keys.insert(key);
                    }
                }
                EditOp::SetEdgeData { edge, key, value } => {
                    let row = self.edge_slots.row_of_active_slot(edge.slot).unwrap();
                    self.edge_columns.sync_untyped_value(&key, row, Some(&value));
                    self.edge_data[row].insert(key.clone(), value);
                    data_changed = true;
                    changed_data_keys.insert(key);
                }
                EditOp::RemoveEdgeData { edge, key } => {
                    let row = self.edge_slots.row_of_active_slot(edge.slot).unwrap();
                    if self.edge_data[row].remove(&key).is_some() {
                        self.edge_columns.sync_untyped_value(&key, row, None);
                        data_changed = true;
                        changed_data_keys.insert(key);
                    }
                }
                EditOp::AddClass { element, class } => {
                    let class_id = self.classes.intern(&class);
                    let changed = match element {
                        ElementId::Node(node) => {
                            let row = self.node_slots.row_of_active_slot(node.slot).unwrap();
                            self.node_classes[row].insert(class_id)
                        }
                        ElementId::Edge(edge) => {
                            let row = self.edge_slots.row_of_active_slot(edge.slot).unwrap();
                            self.edge_classes[row].insert(class_id)
                        }
                    };
                    if changed {
                        classes_changed = true;
                        class_elements.push(element);
                    }
                }
                EditOp::RemoveClass { element, class } => {
                    if let Some(class_id) = self.classes.get(&class) {
                        let changed = match element {
                            ElementId::Node(node) => {
                                let row = self.node_slots.row_of_active_slot(node.slot).unwrap();
                                self.node_classes[row].remove(class_id)
                            }
                            ElementId::Edge(edge) => {
                                let row = self.edge_slots.row_of_active_slot(edge.slot).unwrap();
                                self.edge_classes[row].remove(class_id)
                            }
                        };
                        if changed {
                            classes_changed = true;
                            class_elements.push(element);
                        }
                    }
                }
                _ => {}
            }
        }

        if topology_changed {
            self.rebuild_topology();
        }
        self.revision = self.revision.next();

        Ok(ChangeRecord {
            previous_revision,
            new_revision: self.revision,
            topology_changed,
            positions_changed,
            data_changed,
            classes_changed,
            added_nodes,
            added_edges,
            removed_nodes,
            removed_edges,
            position_nodes,
            changed_data_keys,
            class_elements,
        })
    }

    /// Atomically applies a typed [`NodePatch`] computed from a read view.
    ///
    /// Never modifies topology or positions and therefore does not rebuild CSR
    /// adjacency. Rejects foreign handles, stale handles, revision mismatches,
    /// and incompatible column types without mutating the graph.
    pub fn apply_patch<T: ScalarColumnType>(
        &mut self,
        patch: NodePatch<T>,
    ) -> Result<ChangeRecord, GraphError> {
        if patch.graph_id != self.id {
            return Err(GraphError::ForeignHandle {
                expected: self.id,
                actual: patch.graph_id,
            });
        }
        if patch.expected_revision != self.revision {
            return Err(GraphError::RevisionMismatch {
                current: self.revision,
                expected: patch.expected_revision,
            });
        }
        self.node_columns.check_compatible::<T>(&patch.column)?;

        let mut resolved = Vec::with_capacity(patch.entries.len());
        for (node, val) in patch.entries {
            let row = self.resolve_node_row(node)?;
            resolved.push((row, val));
        }

        let previous_revision = self.revision;
        let data_changed = !resolved.is_empty();
        let mut changed_data_keys = BTreeSet::new();
        if data_changed {
            changed_data_keys.insert(patch.column.clone());
        }
        for (row, val) in resolved {
            self.node_columns.set_typed(&patch.column, row, val)?;
            self.node_data[row].insert(patch.column.clone(), val.into());
        }
        self.revision = self.revision.next();

        Ok(ChangeRecord {
            previous_revision,
            new_revision: self.revision,
            topology_changed: false,
            positions_changed: false,
            data_changed,
            classes_changed: false,
            added_nodes: Vec::new(),
            added_edges: Vec::new(),
            removed_nodes: Vec::new(),
            removed_edges: Vec::new(),
            position_nodes: Vec::new(),
            changed_data_keys,
            class_elements: Vec::new(),
        })
    }

    fn validate_endpoint(
        &self,
        edge_id: &str,
        role: EndpointRole,
        endpoint: &EndpointRef,
        removed_node_slots: &HashSet<u32>,
        batch_new_node_ids: &HashSet<&str>,
    ) -> Result<(), GraphError> {
        match endpoint {
            EndpointRef::Handle(node) => {
                let _ = self.resolve_node_row(*node)?;
                if removed_node_slots.contains(&node.slot) {
                    return Err(GraphError::MissingEndpoint {
                        edge_id: edge_id.to_owned(),
                        role,
                        endpoint: node.to_string(),
                    });
                }
                Ok(())
            }
            EndpointRef::ExternalId(ext_id) => {
                if batch_new_node_ids.contains(ext_id.as_str()) {
                    return Ok(());
                }
                if let Some(ElementId::Node(node)) = self.ext_id_map.get(ext_id)
                    && !removed_node_slots.contains(&node.slot)
                {
                    return Ok(());
                }
                Err(GraphError::MissingEndpoint {
                    edge_id: edge_id.to_owned(),
                    role,
                    endpoint: ext_id.clone(),
                })
            }
        }
    }

    fn resolve_endpoint_row_unchecked(
        &self,
        endpoint: &EndpointRef,
        newly_added: &HashMap<String, NodeId>,
    ) -> usize {
        match endpoint {
            EndpointRef::Handle(node) => self.node_slots.row_of_active_slot(node.slot).unwrap(),
            EndpointRef::ExternalId(ext_id) => {
                let node = newly_added
                    .get(ext_id)
                    .copied()
                    .or_else(|| self.ext_id_map.get(ext_id).and_then(|e| e.as_node()))
                    .unwrap();
                self.node_slots.row_of_active_slot(node.slot).unwrap()
            }
        }
    }
}
