//! Reversible removal with bounded history, reserved handles, and atomic restoration.

use core::fmt;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::edit::ChangeRecord;
use crate::error::{EndpointRole, GraphError};
use crate::graph::Graph;
use crate::id::{EdgeId, ElementId, GraphId, NodeId};
use crate::storage::ClassSet;
use crate::value::Value;

/// Default maximum memory retained by reversible-removal history (`16 MiB`).
pub const DEFAULT_HISTORY_BUDGET_BYTES: usize = 16 * 1024 * 1024;

static NEXT_BATCH_KEY: AtomicU64 = AtomicU64::new(1);

/// Opaque key identifying a reversibly detached batch owned by a specific [`Graph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DetachedBatchKey {
    graph_id: GraphId,
    id: u64,
}

impl DetachedBatchKey {
    pub(crate) fn next(graph_id: GraphId) -> Self {
        Self {
            graph_id,
            id: NEXT_BATCH_KEY.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Owning graph identity.
    #[inline]
    pub const fn graph_id(self) -> GraphId {
        self.graph_id
    }

    /// Numeric batch identifier.
    #[inline]
    pub const fn id(self) -> u64 {
        self.id
    }
}

impl fmt::Display for DetachedBatchKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "detached({}:{})", self.graph_id, self.id)
    }
}

/// Summary returned when detaching elements reversibly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachOutcome {
    /// Key required to restore or discard this batch.
    pub key: DetachedBatchKey,
    /// Ordered external IDs of all detached elements (incident edges first in
    /// Cytoscape.js reference order, followed by detached nodes).
    pub removed_order: Vec<String>,
    /// Approximate heap bytes reserved in the graph's bounded history.
    pub retained_bytes: usize,
    /// Resulting commit change record.
    pub change: ChangeRecord,
}

#[derive(Debug, Clone)]
pub(crate) struct DetachedNodeRecord {
    pub(crate) handle: NodeId,
    pub(crate) ext_id: String,
    pub(crate) position: Option<(f64, f64)>,
    pub(crate) classes: ClassSet,
    pub(crate) data: BTreeMap<String, Value>,
    pub(crate) f64_cols: Vec<(String, f64)>,
}

#[derive(Debug, Clone)]
pub(crate) struct DetachedEdgeRecord {
    pub(crate) handle: EdgeId,
    pub(crate) ext_id: String,
    pub(crate) source_handle: NodeId,
    pub(crate) target_handle: NodeId,
    pub(crate) source_ext_id: String,
    pub(crate) target_ext_id: String,
    pub(crate) classes: ClassSet,
    pub(crate) data: BTreeMap<String, Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct DetachedBatch {
    pub(crate) nodes: Vec<DetachedNodeRecord>,
    pub(crate) edges: Vec<DetachedEdgeRecord>,
    pub(crate) approx_bytes: usize,
}

fn estimate_value_bytes(v: &Value) -> usize {
    core::mem::size_of::<Value>()
        + match v {
            Value::String(s) => s.capacity(),
            Value::Array(items) => items.iter().map(estimate_value_bytes).sum(),
            Value::Object(map) => map
                .iter()
                .map(|(k, val)| k.capacity() + estimate_value_bytes(val) + 32)
                .sum(),
            _ => 0,
        }
}

fn estimate_data_bytes(data: &BTreeMap<String, Value>) -> usize {
    data.iter()
        .map(|(k, v)| k.capacity() + estimate_value_bytes(v) + 40)
        .sum()
}

fn estimate_node_bytes(ext_id: &str, data: &BTreeMap<String, Value>, classes: &ClassSet) -> usize {
    core::mem::size_of::<DetachedNodeRecord>()
        + ext_id.len()
        + estimate_data_bytes(data)
        + classes.iter().len() * 4
}

fn estimate_edge_bytes(
    ext_id: &str,
    src_id: &str,
    dst_id: &str,
    data: &BTreeMap<String, Value>,
    classes: &ClassSet,
) -> usize {
    core::mem::size_of::<DetachedEdgeRecord>()
        + ext_id.len()
        + src_id.len()
        + dst_id.len()
        + estimate_data_bytes(data)
        + classes.iter().len() * 4
}

impl Graph {
    /// Sets the maximum byte budget retained by reversible-removal history.
    pub fn set_history_budget_bytes(&mut self, budget_bytes: usize) {
        self.history_budget_bytes = budget_bytes;
    }

    /// Configured byte budget for reversible-removal history.
    #[inline]
    pub const fn history_budget_bytes(&self) -> usize {
        self.history_budget_bytes
    }

    /// Approximate bytes currently retained by detached undo batches.
    #[inline]
    pub const fn history_used_bytes(&self) -> usize {
        self.history_used_bytes
    }

    /// Number of detached undo batches currently retained.
    #[inline]
    pub fn detached_batch_count(&self) -> usize {
        self.detached_batches.len()
    }

    /// Reversibly detaches `elements` (and any edges incident to detached nodes),
    /// reserving their slot generations and external IDs inside bounded history.
    ///
    /// Checks all handles and the byte budget **before** mutating the graph:
    /// an oversized or invalid detach leaves the live graph completely intact.
    /// Incident edges are recorded in Cytoscape.js 3.35.1 removal order (reverse
    /// incident order before the node) so [`Graph::restore`] replays exact
    /// identity and reference order.
    pub fn detach_elements(&mut self, elements: &[ElementId]) -> Result<DetachOutcome, GraphError> {
        self.ensure_explicit_ids();

        // Phase 1: Validate all handles and collect nodes + cascaded edges in reference order.
        let mut node_slots_set: HashSet<u32> = HashSet::new();
        let mut edge_slots_set: HashSet<u32> = HashSet::new();
        let mut ordered_nodes: Vec<NodeId> = Vec::new();
        let mut ordered_edges: Vec<EdgeId> = Vec::new();
        let mut removed_order: Vec<String> = Vec::new();

        for &el in elements {
            match el {
                ElementId::Node(node) => {
                    let row = self.resolve_node_row(node)?;
                    if !node_slots_set.insert(node.slot) {
                        continue;
                    }
                    // Cytoscape.js 3.35.1 removes incident edges in reverse incident order
                    // before the node itself (e.g. removing `b` produces `[e2, e1, b]`).
                    let inc = self.topology.incident_edges(row).to_vec();
                    for &e_row in inc.iter().rev() {
                        let edge = self.edge_id_for_row(e_row as usize);
                        if edge_slots_set.insert(edge.slot) {
                            ordered_edges.push(edge);
                            removed_order.push(self.edge_external_id_for_row(e_row as usize).to_owned());
                        }
                    }
                    ordered_nodes.push(node);
                    removed_order.push(self.node_external_id_for_row(row).to_owned());
                }
                ElementId::Edge(edge) => {
                    let row = self.resolve_edge_row(edge)?;
                    if edge_slots_set.insert(edge.slot) {
                        ordered_edges.push(edge);
                        removed_order.push(self.edge_external_id_for_row(row).to_owned());
                    }
                }
            }
        }

        if ordered_nodes.is_empty() && ordered_edges.is_empty() {
            return Err(GraphError::InvalidEdit {
                message: "detach_elements requires at least one live element".to_owned(),
            });
        }

        // Phase 2: Check bounded history budget BEFORE detaching anything.
        let mut required_bytes = core::mem::size_of::<DetachedBatch>();
        for &node in &ordered_nodes {
            let row = self.resolve_node_row(node)?;
            required_bytes += estimate_node_bytes(
                self.node_external_id_for_row(row),
                &self.node_data[row],
                &self.node_classes[row],
            );
        }
        for &edge in &ordered_edges {
            let row = self.resolve_edge_row(edge)?;
            let s_row = self.src[row] as usize;
            let t_row = self.dst[row] as usize;
            required_bytes += estimate_edge_bytes(
                self.edge_external_id_for_row(row),
                self.node_external_id_for_row(s_row),
                self.node_external_id_for_row(t_row),
                &self.edge_data[row],
                &self.edge_classes[row],
            );
        }

        let available_bytes = self.history_budget_bytes.saturating_sub(self.history_used_bytes);
        if required_bytes > available_bytes {
            return Err(GraphError::HistoryBudgetExceeded {
                required_bytes,
                available_bytes,
            });
        }

        // Phase 3: Detach edges first (preserving endpoints), then nodes, compacting dense rows.
        let previous_revision = self.revision;
        let mut detached_edges = Vec::with_capacity(ordered_edges.len());
        let mut removed_edge_ids = Vec::with_capacity(ordered_edges.len());
        for edge in ordered_edges {
            let rec = self.detach_edge_slot_unchecked(edge.slot);
            removed_edge_ids.push(rec.ext_id.clone());
            self.reserved_ext_ids.insert(rec.ext_id.clone());
            detached_edges.push(rec);
        }

        let mut detached_nodes = Vec::with_capacity(ordered_nodes.len());
        let mut removed_node_ids = Vec::with_capacity(ordered_nodes.len());
        for node in ordered_nodes {
            let rec = self.detach_node_slot_unchecked(node.slot);
            removed_node_ids.push(rec.ext_id.clone());
            self.reserved_ext_ids.insert(rec.ext_id.clone());
            detached_nodes.push(rec);
        }

        self.rebuild_topology();
        self.revision = self.revision.next();

        let key = DetachedBatchKey::next(self.id);
        self.history_used_bytes += required_bytes;
        self.detached_batches.insert(
            key.id,
            DetachedBatch {
                nodes: detached_nodes,
                edges: detached_edges,
                approx_bytes: required_bytes,
            },
        );

        let change = ChangeRecord {
            previous_revision,
            new_revision: self.revision,
            topology_changed: true,
            positions_changed: !removed_node_ids.is_empty(),
            data_changed: false,
            classes_changed: false,
            added_nodes: Vec::new(),
            added_edges: Vec::new(),
            removed_nodes: removed_node_ids,
            removed_edges: removed_edge_ids,
            position_nodes: Vec::new(),
            changed_data_keys: Default::default(),
            class_elements: Vec::new(),
        };

        Ok(DetachOutcome {
            key,
            removed_order,
            retained_bytes: required_bytes,
            change,
        })
    }

    /// Restores a previously detached batch atomically, preserving original
    /// `(slot, generation)` handles and Cytoscape.js restoration order.
    ///
    /// Rejects foreign keys, already-restored/discarded keys, or any edge whose
    /// external endpoint is no longer live (leaving the batch recoverable in history
    /// and the live graph unchanged).
    pub fn restore(&mut self, key: DetachedBatchKey) -> Result<ChangeRecord, GraphError> {
        if key.graph_id != self.id {
            return Err(GraphError::ForeignHandle {
                expected: self.id,
                actual: key.graph_id,
            });
        }
        let Some(batch) = self.detached_batches.get(&key.id) else {
            return Err(GraphError::InvalidBatchKey {
                message: format!("{key} was already restored, discarded, or never existed"),
            });
        };

        // Validate every edge's endpoints exist either in this batch or live in self.
        let batch_nodes: HashSet<NodeId> = batch.nodes.iter().map(|n| n.handle).collect();
        for edge in &batch.edges {
            if !batch_nodes.contains(&edge.source_handle)
                && self.resolve_node_row(edge.source_handle).is_err()
            {
                return Err(GraphError::MissingEndpoint {
                    edge_id: edge.ext_id.clone(),
                    role: EndpointRole::Source,
                    endpoint: edge.source_ext_id.clone(),
                });
            }
            if !batch_nodes.contains(&edge.target_handle)
                && self.resolve_node_row(edge.target_handle).is_err()
            {
                return Err(GraphError::MissingEndpoint {
                    edge_id: edge.ext_id.clone(),
                    role: EndpointRole::Target,
                    endpoint: edge.target_ext_id.clone(),
                });
            }
        }

        // Validation succeeded; remove from history and re-attach nodes then edges.
        let batch = self.detached_batches.remove(&key.id).unwrap();
        self.history_used_bytes = self.history_used_bytes.saturating_sub(batch.approx_bytes);

        let previous_revision = self.revision;
        let mut added_nodes = Vec::with_capacity(batch.nodes.len());
        let mut added_edges = Vec::with_capacity(batch.edges.len());

        for rec in batch.nodes {
            self.reserved_ext_ids.remove(&rec.ext_id);
            let handle = self.restore_node_record_unchecked(rec);
            added_nodes.push(handle);
        }
        for rec in batch.edges {
            self.reserved_ext_ids.remove(&rec.ext_id);
            let handle = self.restore_edge_record_unchecked(rec);
            added_edges.push(handle);
        }

        self.rebuild_topology();
        self.revision = self.revision.next();

        Ok(ChangeRecord {
            previous_revision,
            new_revision: self.revision,
            topology_changed: true,
            positions_changed: !added_nodes.is_empty(),
            data_changed: false,
            classes_changed: false,
            added_nodes,
            added_edges,
            removed_nodes: Vec::new(),
            removed_edges: Vec::new(),
            position_nodes: Vec::new(),
            changed_data_keys: Default::default(),
            class_elements: Vec::new(),
        })
    }

    /// Permanently discards a detached batch, releasing its reserved slots
    /// (bumping their generations), external IDs, and undo history budget.
    pub fn discard_detached(&mut self, key: DetachedBatchKey) -> Result<(), GraphError> {
        if key.graph_id != self.id {
            return Err(GraphError::ForeignHandle {
                expected: self.id,
                actual: key.graph_id,
            });
        }
        let Some(batch) = self.detached_batches.remove(&key.id) else {
            return Err(GraphError::InvalidBatchKey {
                message: format!("{key} was already restored, discarded, or never existed"),
            });
        };
        self.history_used_bytes = self.history_used_bytes.saturating_sub(batch.approx_bytes);
        for rec in batch.nodes {
            self.reserved_ext_ids.remove(&rec.ext_id);
            self.node_slots.discard_detached(rec.handle.slot);
        }
        for rec in batch.edges {
            self.reserved_ext_ids.remove(&rec.ext_id);
            self.edge_slots.discard_detached(rec.handle.slot);
        }
        Ok(())
    }
}
