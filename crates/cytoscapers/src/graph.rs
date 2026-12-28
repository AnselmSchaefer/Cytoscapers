//! Core [`Graph`] container and borrowed [`GraphRead`] view.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::columns::ColumnarInput;
use crate::edit::{EdgeSpec, NodePatchBuilder, NodeSpec};
use crate::error::GraphError;
use crate::history::{
    DEFAULT_HISTORY_BUDGET_BYTES, DetachedBatch, DetachedEdgeRecord, DetachedNodeRecord,
};
use crate::id::{EdgeId, ElementId, GraphId, NodeId, Revision};
use crate::storage::{ClassInterner, ClassSet, ColumnStore, ScalarColumnType, SlotTable};
use crate::topology::Topology;
use crate::value::{TypedColumnRef, Value};

/// Headless graph storing typed generational handles, dense columnar arrays,
/// arbitrary JSON-compatible data, classes, and CSR adjacency.
///
/// Use [`Graph::read`] to borrow immutable slices and run queries. Mutate the
/// graph atomically via [`Graph::batch`] + [`Graph::commit`] or [`Graph::apply_patch`].
///
/// # Example
/// ```
/// use cytoscapers::{EdgeSpec, Graph, NodeSpec};
///
/// let mut graph = Graph::new();
/// let mut batch = graph.batch();
/// batch
///     .add_node(NodeSpec::new("a").with_position(0.0, 0.0).with_data("score", 0.25))
///     .add_node(NodeSpec::new("b").with_position(60.0, 0.0).with_data("score", 0.75))
///     .add_edge(EdgeSpec::new("e0", "a", "a"))
///     .add_edge(EdgeSpec::new("e1", "a", "b"));
/// graph.commit(batch)?;
///
/// let view = graph.read();
/// let a = view.node_by_id("a").unwrap();
/// assert_eq!(view.degree(a, true)?, 3);
/// assert_eq!(view.degree(a, false)?, 1);
/// # Ok::<(), cytoscapers::GraphError>(())
/// ```
#[derive(Debug, Clone)]
pub struct Graph {
    pub(crate) id: GraphId,
    pub(crate) revision: Revision,

    pub(crate) node_slots: SlotTable,
    pub(crate) edge_slots: SlotTable,
    pub(crate) node_row_to_slot: Vec<u32>,
    pub(crate) edge_row_to_slot: Vec<u32>,
    pub(crate) node_order: Vec<u32>,
    pub(crate) edge_order: Vec<u32>,

    pub(crate) node_ext_ids: Vec<String>,
    pub(crate) edge_ext_ids: Vec<String>,
    pub(crate) ext_id_map: HashMap<String, ElementId>,
    /// Compact contiguous string arena used by `from_columns` when default `"n{i}"`/`"e{i}"`
    /// IDs are used, avoiding `O(n + m)` individual heap `String` and `HashMap` allocations.
    pub(crate) implicit_default_ids: bool,
    pub(crate) id_arena: String,
    pub(crate) node_id_ranges: Vec<(u32, u32)>,
    pub(crate) edge_id_ranges: Vec<(u32, u32)>,

    pub(crate) x: Vec<f64>,
    pub(crate) y: Vec<f64>,
    pub(crate) has_position: Vec<bool>,

    pub(crate) src: Vec<u32>,
    pub(crate) dst: Vec<u32>,

    pub(crate) classes: ClassInterner,
    pub(crate) node_classes: Vec<ClassSet>,
    pub(crate) edge_classes: Vec<ClassSet>,

    pub(crate) node_data: Vec<BTreeMap<String, Value>>,
    pub(crate) edge_data: Vec<BTreeMap<String, Value>>,
    pub(crate) node_columns: ColumnStore,
    pub(crate) edge_columns: ColumnStore,

    pub(crate) topology: Topology,

    pub(crate) detached_batches: BTreeMap<u64, DetachedBatch>,
    pub(crate) reserved_ext_ids: HashSet<String>,
    pub(crate) history_budget_bytes: usize,
    pub(crate) history_used_bytes: usize,
}

impl Default for Graph {
    fn default() -> Self {
        Self::new()
    }
}

impl Graph {
    /// Creates an empty headless graph with a fresh [`GraphId`] at [`Revision::INITIAL`].
    pub fn new() -> Self {
        Self {
            id: GraphId::next(),
            revision: Revision::INITIAL,
            node_slots: SlotTable::new(),
            edge_slots: SlotTable::new(),
            node_row_to_slot: Vec::new(),
            edge_row_to_slot: Vec::new(),
            node_order: Vec::new(),
            edge_order: Vec::new(),
            node_ext_ids: Vec::new(),
            edge_ext_ids: Vec::new(),
            ext_id_map: HashMap::new(),
            implicit_default_ids: false,
            id_arena: String::new(),
            node_id_ranges: Vec::new(),
            edge_id_ranges: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            has_position: Vec::new(),
            src: Vec::new(),
            dst: Vec::new(),
            classes: ClassInterner::default(),
            node_classes: Vec::new(),
            edge_classes: Vec::new(),
            node_data: Vec::new(),
            edge_data: Vec::new(),
            node_columns: ColumnStore::new(),
            edge_columns: ColumnStore::new(),
            topology: Topology::new(),
            detached_batches: BTreeMap::new(),
            reserved_ext_ids: HashSet::new(),
            history_budget_bytes: DEFAULT_HISTORY_BUDGET_BYTES,
            history_used_bytes: 0,
        }
    }

    /// Constructs a validated graph directly from dense columnar arrays.
    ///
    /// Preserves external IDs (defaulting to `"n0"`, `"n1"`, … and `"e0"`, `"e1"`, …),
    /// checks endpoint bounds and finite coordinates, and builds CSR adjacency once.
    ///
    /// # Example
    /// ```
    /// use cytoscapers::{ColumnarInput, Graph};
    ///
    /// let input = ColumnarInput::new(
    ///     vec![0.0, 60.0],
    ///     vec![0.0, 0.0],
    ///     vec![0, 0],
    ///     vec![0, 1],
    /// )
    /// .with_node_f64_column("score", vec![0.25, 0.75]);
    ///
    /// let graph = Graph::from_columns(input)?;
    /// let view = graph.read();
    /// assert_eq!(view.node_count(), 2);
    /// assert_eq!(view.edge_count(), 2);
    /// assert_eq!(view.f64_column("score").unwrap().values(), &[0.25, 0.75]);
    /// # Ok::<(), cytoscapers::GraphError>(())
    /// ```
    pub fn from_columns(input: ColumnarInput) -> Result<Self, GraphError> {
        input.validate()?;
        let n = input.x.len();
        let m = input.sources.len();
        let id = GraphId::next();

        let (
            node_slots,
            node_row_to_slot,
            node_order,
            edge_slots,
            edge_row_to_slot,
            edge_order,
            node_ext_ids,
            edge_ext_ids,
            ext_id_map,
            implicit_default_ids,
            id_arena,
            node_id_ranges,
            edge_id_ranges,
        ) = if input.node_ids.is_none() && input.edge_ids.is_none() {
            let node_slots = SlotTable::from_dense(n);
            let edge_slots = SlotTable::from_dense(m);
            let node_row_to_slot: Vec<u32> = (0..n as u32).collect();
            let node_order = node_row_to_slot.clone();
            let edge_row_to_slot: Vec<u32> = (0..m as u32).collect();
            let edge_order = edge_row_to_slot.clone();

            let mut arena = String::with_capacity((n + m) * 7);
            let mut node_ranges = Vec::with_capacity(n);
            for i in 0..n as u32 {
                let start = arena.len() as u32;
                push_prefixed_u32(&mut arena, 'n', i);
                node_ranges.push((start, arena.len() as u32));
            }
            let mut edge_ranges = Vec::with_capacity(m);
            for e in 0..m as u32 {
                let start = arena.len() as u32;
                push_prefixed_u32(&mut arena, 'e', e);
                edge_ranges.push((start, arena.len() as u32));
            }
            (
                node_slots,
                node_row_to_slot,
                node_order,
                edge_slots,
                edge_row_to_slot,
                edge_order,
                Vec::new(),
                Vec::new(),
                HashMap::new(),
                true,
                arena,
                node_ranges,
                edge_ranges,
            )
        } else {
            let node_ext_ids: Vec<String> = match input.node_ids {
                Some(ids) => ids,
                None => (0..n).map(|i| format!("n{i}")).collect(),
            };
            let edge_ext_ids: Vec<String> = match input.edge_ids {
                Some(ids) => ids,
                None => (0..m).map(|e| format!("e{e}")).collect(),
            };

            let mut ext_id_map = HashMap::with_capacity(n + m);
            let mut node_slots = SlotTable::new();
            let mut node_row_to_slot = Vec::with_capacity(n);
            let mut node_order = Vec::with_capacity(n);

            for (row, ext_id) in node_ext_ids.iter().enumerate() {
                if ext_id.is_empty() {
                    return Err(GraphError::MissingId {
                        context: format!("columnar node {row}"),
                    });
                }
                let (slot, generation) = node_slots.alloc(row as u32);
                let handle = NodeId::new(id, slot, generation);
                if ext_id_map
                    .insert(ext_id.clone(), ElementId::Node(handle))
                    .is_some()
                {
                    return Err(GraphError::DuplicateId { id: ext_id.clone() });
                }
                node_row_to_slot.push(slot);
                node_order.push(slot);
            }

            let mut edge_slots = SlotTable::new();
            let mut edge_row_to_slot = Vec::with_capacity(m);
            let mut edge_order = Vec::with_capacity(m);

            for (row, ext_id) in edge_ext_ids.iter().enumerate() {
                if ext_id.is_empty() {
                    return Err(GraphError::MissingId {
                        context: format!("columnar edge {row}"),
                    });
                }
                let (slot, generation) = edge_slots.alloc(row as u32);
                let handle = EdgeId::new(id, slot, generation);
                if ext_id_map
                    .insert(ext_id.clone(), ElementId::Edge(handle))
                    .is_some()
                {
                    return Err(GraphError::DuplicateId { id: ext_id.clone() });
                }
                edge_row_to_slot.push(slot);
                edge_order.push(slot);
            }
            (
                node_slots,
                node_row_to_slot,
                node_order,
                edge_slots,
                edge_row_to_slot,
                edge_order,
                node_ext_ids,
                edge_ext_ids,
                ext_id_map,
                false,
                String::new(),
                Vec::new(),
                Vec::new(),
            )
        };

        let mut node_columns = ColumnStore::with_len(n);
        for (col_name, values) in input.node_f64_columns {
            node_columns.insert_dense_f64(col_name, values);
        }
        for (col_name, values) in input.node_i64_columns {
            node_columns.insert_dense_i64(col_name, values);
        }

        let mut graph = Self {
            id,
            revision: Revision::INITIAL,
            node_slots,
            edge_slots,
            node_row_to_slot,
            edge_row_to_slot,
            node_order,
            edge_order,
            node_ext_ids,
            edge_ext_ids,
            ext_id_map,
            implicit_default_ids,
            id_arena,
            node_id_ranges,
            edge_id_ranges,
            x: input.x,
            y: input.y,
            has_position: vec![true; n],
            src: input.sources,
            dst: input.targets,
            classes: ClassInterner::default(),
            node_classes: vec![ClassSet::default(); n],
            edge_classes: vec![ClassSet::default(); m],
            node_data: vec![BTreeMap::new(); n],
            edge_data: vec![BTreeMap::new(); m],
            node_columns,
            edge_columns: ColumnStore::with_len(m),
            topology: Topology::new(),
            detached_batches: BTreeMap::new(),
            reserved_ext_ids: HashSet::new(),
            history_budget_bytes: DEFAULT_HISTORY_BUDGET_BYTES,
            history_used_bytes: 0,
        };
        graph.rebuild_topology();
        Ok(graph)
    }

    /// Unique runtime identity of this graph.
    #[inline]
    pub const fn id(&self) -> GraphId {
        self.id
    }

    /// Current committed revision of this graph.
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// Number of active nodes.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.node_row_to_slot.len()
    }

    /// Number of active edges.
    #[inline]
    pub fn edge_count(&self) -> usize {
        self.edge_row_to_slot.len()
    }

    /// Borrows an immutable read view tied to the graph's current revision.
    ///
    /// While a [`GraphRead`] is alive, Rust's borrow checker prevents concurrent
    /// structural mutation or compaction.
    #[inline]
    pub fn read(&self) -> GraphRead<'_> {
        GraphRead { graph: self }
    }

    /// Atomically replaces all dense node positions `(x, y)` without rebuilding
    /// topology or allocating per-node edit operations.
    ///
    /// Validates array lengths and finiteness of every coordinate before copying,
    /// leaving the graph untouched on error.
    pub fn set_all_positions(
        &mut self,
        x: &[f64],
        y: &[f64],
    ) -> Result<crate::edit::ChangeRecord, GraphError> {
        let n = self.node_count();
        if x.len() != n || y.len() != n {
            return Err(GraphError::InvalidColumnInput {
                message: format!(
                    "position slice lengths ({}, {}) do not match node count ({n})",
                    x.len(),
                    y.len()
                ),
            });
        }
        for i in 0..n {
            if !x[i].is_finite() || !y[i].is_finite() {
                return Err(GraphError::NonFinitePosition {
                    node: self.node_external_id_for_row(i).to_owned(),
                });
            }
        }
        let previous_revision = self.revision;
        self.x.copy_from_slice(x);
        self.y.copy_from_slice(y);
        self.has_position.fill(true);
        self.revision = self.revision.next();
        Ok(crate::edit::ChangeRecord {
            previous_revision,
            new_revision: self.revision,
            topology_changed: false,
            positions_changed: n > 0,
            data_changed: false,
            classes_changed: false,
            added_nodes: Vec::new(),
            added_edges: Vec::new(),
            removed_nodes: Vec::new(),
            removed_edges: Vec::new(),
            position_nodes: Vec::new(),
            changed_data_keys: std::collections::BTreeSet::new(),
            class_elements: Vec::new(),
        })
    }

    #[inline]
    pub(crate) fn node_slot_capacity(&self) -> usize {
        // Upper bound for slot-indexed auxiliary tables.
        self.node_row_to_slot
            .iter()
            .copied()
            .max()
            .map_or(0, |m| m as usize + 1)
    }

    #[inline]
    pub(crate) fn node_external_id_for_row(&self, row: usize) -> &str {
        if self.implicit_default_ids {
            let (s, e) = self.node_id_ranges[row];
            &self.id_arena[s as usize..e as usize]
        } else {
            self.node_ext_ids[row].as_str()
        }
    }

    #[inline]
    pub(crate) fn edge_external_id_for_row(&self, row: usize) -> &str {
        if self.implicit_default_ids {
            let (s, e) = self.edge_id_ranges[row];
            &self.id_arena[s as usize..e as usize]
        } else {
            self.edge_ext_ids[row].as_str()
        }
    }

    /// Converts compact implicit default IDs into explicit owned `Vec<String>` +
    /// `HashMap` storage before arbitrary structural batches run.
    pub(crate) fn ensure_explicit_ids(&mut self) {
        if !self.implicit_default_ids {
            return;
        }
        let n = self.node_row_to_slot.len();
        let m = self.edge_row_to_slot.len();
        self.node_ext_ids = Vec::with_capacity(n);
        self.edge_ext_ids = Vec::with_capacity(m);
        self.ext_id_map = HashMap::with_capacity(n + m);
        for row in 0..n {
            let (s, e) = self.node_id_ranges[row];
            let id = self.id_arena[s as usize..e as usize].to_owned();
            let handle = self.node_id_for_row(row);
            self.ext_id_map.insert(id.clone(), ElementId::Node(handle));
            self.node_ext_ids.push(id);
        }
        for row in 0..m {
            let (s, e) = self.edge_id_ranges[row];
            let id = self.id_arena[s as usize..e as usize].to_owned();
            let handle = self.edge_id_for_row(row);
            self.ext_id_map.insert(id.clone(), ElementId::Edge(handle));
            self.edge_ext_ids.push(id);
        }
        self.id_arena = String::new();
        self.node_id_ranges = Vec::new();
        self.edge_id_ranges = Vec::new();
        self.implicit_default_ids = false;
    }

    #[inline]
    pub(crate) fn node_id_for_row(&self, row: usize) -> NodeId {
        let slot = self.node_row_to_slot[row];
        let generation = self.node_slots.generation(slot);
        NodeId::new(self.id, slot, generation)
    }

    #[inline]
    pub(crate) fn edge_id_for_row(&self, row: usize) -> EdgeId {
        let slot = self.edge_row_to_slot[row];
        let generation = self.edge_slots.generation(slot);
        EdgeId::new(self.id, slot, generation)
    }

    #[inline]
    pub(crate) fn resolve_node_row(&self, node: NodeId) -> Result<usize, GraphError> {
        if node.graph_id != self.id {
            return Err(GraphError::ForeignHandle {
                expected: self.id,
                actual: node.graph_id,
            });
        }
        if let Some(row) = self.node_slots.resolve(node.slot, node.generation) {
            return Ok(row);
        }
        if self.node_slots.is_detached(node.slot, node.generation) {
            return Err(GraphError::DetachedHandle {
                kind: "node",
                slot: node.slot,
                generation: node.generation,
            });
        }
        Err(GraphError::StaleHandle {
            kind: "node",
            slot: node.slot,
            generation: node.generation,
        })
    }

    #[inline]
    pub(crate) fn resolve_edge_row(&self, edge: EdgeId) -> Result<usize, GraphError> {
        if edge.graph_id != self.id {
            return Err(GraphError::ForeignHandle {
                expected: self.id,
                actual: edge.graph_id,
            });
        }
        if let Some(row) = self.edge_slots.resolve(edge.slot, edge.generation) {
            return Ok(row);
        }
        if self.edge_slots.is_detached(edge.slot, edge.generation) {
            return Err(GraphError::DetachedHandle {
                kind: "edge",
                slot: edge.slot,
                generation: edge.generation,
            });
        }
        Err(GraphError::StaleHandle {
            kind: "edge",
            slot: edge.slot,
            generation: edge.generation,
        })
    }

    pub(crate) fn insert_node_unchecked(&mut self, spec: NodeSpec) -> NodeId {
        let row = self.node_row_to_slot.len();
        let (slot, generation) = self.node_slots.alloc(row as u32);
        let handle = NodeId::new(self.id, slot, generation);

        self.node_row_to_slot.push(slot);
        self.node_order.push(slot);
        self.node_ext_ids.push(spec.id.clone());
        self.ext_id_map.insert(spec.id, ElementId::Node(handle));

        match spec.position {
            Some((x, y)) => {
                self.x.push(x);
                self.y.push(y);
                self.has_position.push(true);
            }
            None => {
                self.x.push(0.0);
                self.y.push(0.0);
                self.has_position.push(false);
            }
        }

        let mut class_set = ClassSet::default();
        for cls in spec.classes {
            if !cls.is_empty() {
                let cid = self.classes.intern(&cls);
                class_set.insert(cid);
            }
        }
        self.node_classes.push(class_set);

        self.node_columns.push_row();
        for (k, v) in &spec.data {
            self.node_columns.sync_untyped_value(k, row, Some(v));
        }
        self.node_data.push(spec.data);

        handle
    }

    pub(crate) fn insert_edge_unchecked(
        &mut self,
        spec: EdgeSpec,
        src_row: u32,
        dst_row: u32,
    ) -> EdgeId {
        let row = self.edge_row_to_slot.len();
        let (slot, generation) = self.edge_slots.alloc(row as u32);
        let handle = EdgeId::new(self.id, slot, generation);

        self.edge_row_to_slot.push(slot);
        self.edge_order.push(slot);
        self.edge_ext_ids.push(spec.id.clone());
        self.ext_id_map.insert(spec.id, ElementId::Edge(handle));

        self.src.push(src_row);
        self.dst.push(dst_row);

        let mut class_set = ClassSet::default();
        for cls in spec.classes {
            if !cls.is_empty() {
                let cid = self.classes.intern(&cls);
                class_set.insert(cid);
            }
        }
        self.edge_classes.push(class_set);

        self.edge_columns.push_row();
        for (k, v) in &spec.data {
            self.edge_columns.sync_untyped_value(k, row, Some(v));
        }
        self.edge_data.push(spec.data);

        handle
    }

    /// Permanently deletes an edge slot, compacting the last dense edge row into its place.
    pub(crate) fn remove_edge_slot_unchecked(&mut self, slot: u32) -> String {
        let row = self
            .edge_slots
            .row_of_active_slot(slot)
            .expect("edge slot must be active");
        let last_row = self.edge_row_to_slot.len() - 1;
        if row != last_row {
            let moved_slot = self.edge_row_to_slot[last_row];
            self.edge_slots.set_row(moved_slot, row as u32);
        }

        self.edge_row_to_slot.swap_remove(row);
        let ext_id = self.edge_ext_ids.swap_remove(row);
        self.ext_id_map.remove(&ext_id);
        self.src.swap_remove(row);
        self.dst.swap_remove(row);
        self.edge_classes.swap_remove(row);
        self.edge_data.swap_remove(row);
        self.edge_columns.swap_remove(row);

        if let Some(pos) = self.edge_order.iter().position(|&s| s == slot) {
            self.edge_order.remove(pos);
        }
        self.edge_slots.retire(slot);
        ext_id
    }

    /// Permanently deletes a node slot (after incident edges are removed), compacting
    /// the last dense node row into its place and repairing endpoint references.
    pub(crate) fn remove_node_slot_unchecked(&mut self, slot: u32) -> String {
        let row = self
            .node_slots
            .row_of_active_slot(slot)
            .expect("node slot must be active");
        let last_row = self.node_row_to_slot.len() - 1;
        if row != last_row {
            let moved_slot = self.node_row_to_slot[last_row];
            self.node_slots.set_row(moved_slot, row as u32);
            let old_u32 = last_row as u32;
            let new_u32 = row as u32;
            for s in &mut self.src {
                if *s == old_u32 {
                    *s = new_u32;
                }
            }
            for t in &mut self.dst {
                if *t == old_u32 {
                    *t = new_u32;
                }
            }
        }

        self.node_row_to_slot.swap_remove(row);
        let ext_id = self.node_ext_ids.swap_remove(row);
        self.ext_id_map.remove(&ext_id);
        self.x.swap_remove(row);
        self.y.swap_remove(row);
        self.has_position.swap_remove(row);
        self.node_classes.swap_remove(row);
        self.node_data.swap_remove(row);
        self.node_columns.swap_remove(row);

        if let Some(pos) = self.node_order.iter().position(|&s| s == slot) {
            self.node_order.remove(pos);
        }
        self.node_slots.retire(slot);
        ext_id
    }

    pub(crate) fn detach_edge_slot_unchecked(&mut self, slot: u32) -> DetachedEdgeRecord {
        let row = self
            .edge_slots
            .row_of_active_slot(slot)
            .expect("edge slot must be active");
        let handle = self.edge_id_for_row(row);
        let s_row = self.src[row] as usize;
        let t_row = self.dst[row] as usize;
        let source_handle = self.node_id_for_row(s_row);
        let target_handle = self.node_id_for_row(t_row);
        let source_ext_id = self.node_external_id_for_row(s_row).to_owned();
        let target_ext_id = self.node_external_id_for_row(t_row).to_owned();

        let last_row = self.edge_row_to_slot.len() - 1;
        if row != last_row {
            let moved_slot = self.edge_row_to_slot[last_row];
            self.edge_slots.set_row(moved_slot, row as u32);
        }
        self.edge_row_to_slot.swap_remove(row);
        let ext_id = self.edge_ext_ids.swap_remove(row);
        self.ext_id_map.remove(&ext_id);
        self.src.swap_remove(row);
        self.dst.swap_remove(row);
        let classes = self.edge_classes.swap_remove(row);
        let data = self.edge_data.swap_remove(row);
        self.edge_columns.swap_remove(row);
        if let Some(pos) = self.edge_order.iter().position(|&s| s == slot) {
            self.edge_order.remove(pos);
        }
        self.edge_slots.detach(slot);

        DetachedEdgeRecord {
            handle,
            ext_id,
            source_handle,
            target_handle,
            source_ext_id,
            target_ext_id,
            classes,
            data,
        }
    }

    pub(crate) fn detach_node_slot_unchecked(&mut self, slot: u32) -> DetachedNodeRecord {
        let row = self
            .node_slots
            .row_of_active_slot(slot)
            .expect("node slot must be active");
        let handle = self.node_id_for_row(row);
        let f64_cols = self.node_columns.extract_row_f64_values(row);

        let last_row = self.node_row_to_slot.len() - 1;
        if row != last_row {
            let moved_slot = self.node_row_to_slot[last_row];
            self.node_slots.set_row(moved_slot, row as u32);
            let old_u32 = last_row as u32;
            let new_u32 = row as u32;
            for s in &mut self.src {
                if *s == old_u32 {
                    *s = new_u32;
                }
            }
            for t in &mut self.dst {
                if *t == old_u32 {
                    *t = new_u32;
                }
            }
        }
        self.node_row_to_slot.swap_remove(row);
        let ext_id = self.node_ext_ids.swap_remove(row);
        self.ext_id_map.remove(&ext_id);
        let x = self.x.swap_remove(row);
        let y = self.y.swap_remove(row);
        let has_pos = self.has_position.swap_remove(row);
        let classes = self.node_classes.swap_remove(row);
        let data = self.node_data.swap_remove(row);
        self.node_columns.swap_remove(row);
        if let Some(pos) = self.node_order.iter().position(|&s| s == slot) {
            self.node_order.remove(pos);
        }
        self.node_slots.detach(slot);

        DetachedNodeRecord {
            handle,
            ext_id,
            position: has_pos.then_some((x, y)),
            classes,
            data,
            f64_cols,
        }
    }

    pub(crate) fn restore_node_record_unchecked(&mut self, rec: DetachedNodeRecord) -> NodeId {
        let row = self.node_row_to_slot.len();
        let slot = rec.handle.slot;
        self.node_slots.restore(slot, row as u32);
        self.node_row_to_slot.push(slot);
        self.node_order.push(slot);
        self.node_ext_ids.push(rec.ext_id.clone());
        self.ext_id_map
            .insert(rec.ext_id, ElementId::Node(rec.handle));

        match rec.position {
            Some((x, y)) => {
                self.x.push(x);
                self.y.push(y);
                self.has_position.push(true);
            }
            None => {
                self.x.push(0.0);
                self.y.push(0.0);
                self.has_position.push(false);
            }
        }
        self.node_classes.push(rec.classes);
        self.node_columns.push_row();
        for (k, v) in &rec.data {
            self.node_columns.sync_untyped_value(k, row, Some(v));
        }
        for (k, v) in rec.f64_cols {
            self.node_columns.set_f64_value(&k, row, v);
        }
        self.node_data.push(rec.data);
        rec.handle
    }

    pub(crate) fn restore_edge_record_unchecked(&mut self, rec: DetachedEdgeRecord) -> EdgeId {
        let row = self.edge_row_to_slot.len();
        let slot = rec.handle.slot;
        let src_row = self
            .node_slots
            .resolve(rec.source_handle.slot, rec.source_handle.generation)
            .expect("source endpoint validated before restore") as u32;
        let dst_row = self
            .node_slots
            .resolve(rec.target_handle.slot, rec.target_handle.generation)
            .expect("target endpoint validated before restore") as u32;

        self.edge_slots.restore(slot, row as u32);
        self.edge_row_to_slot.push(slot);
        self.edge_order.push(slot);
        self.edge_ext_ids.push(rec.ext_id.clone());
        self.ext_id_map
            .insert(rec.ext_id, ElementId::Edge(rec.handle));
        self.src.push(src_row);
        self.dst.push(dst_row);
        self.edge_classes.push(rec.classes);
        self.edge_columns.push_row();
        for (k, v) in &rec.data {
            self.edge_columns.sync_untyped_value(k, row, Some(v));
        }
        self.edge_data.push(rec.data);
        rec.handle
    }

    pub(crate) fn rebuild_topology(&mut self) {
        let edge_rows_in_order: Vec<u32> = self
            .edge_order
            .iter()
            .filter_map(|&slot| self.edge_slots.row_of_active_slot(slot).map(|r| r as u32))
            .collect();
        self.topology
            .rebuild(self.node_count(), &self.src, &self.dst, &edge_rows_in_order);
    }
}

/// Immutable borrowed read view of a [`Graph`] at a coherent revision.
///
/// Exposes typed handles, ordered iterators, graph queries, and zero-copy dense
/// column slices for bulk algorithms.
#[derive(Debug, Clone, Copy)]
pub struct GraphRead<'a> {
    pub(crate) graph: &'a Graph,
}

impl<'a> GraphRead<'a> {
    /// Owning graph identity.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph.id
    }

    /// Revision observed by this read view.
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.graph.revision
    }

    /// Number of active nodes.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }

    /// Number of active edges.
    #[inline]
    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }

    /// Number of CSR topology rebuilds performed on this graph so far.
    ///
    /// Useful for verifying that non-structural edits (position, data, class)
    /// leave CSR adjacency untouched.
    #[inline]
    pub fn topology_rebuild_count(&self) -> u64 {
        self.graph.topology.rebuild_count()
    }

    /// Iterates active node handles in observable insertion order.
    #[inline]
    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + 'a {
        let g = self.graph;
        g.node_order.iter().filter_map(move |&slot| {
            g.node_slots
                .row_of_active_slot(slot)
                .map(|row| g.node_id_for_row(row))
        })
    }

    /// Iterates active edge handles in observable insertion order.
    #[inline]
    pub fn edges(&self) -> impl Iterator<Item = EdgeId> + 'a {
        let g = self.graph;
        g.edge_order.iter().filter_map(move |&slot| {
            g.edge_slots
                .row_of_active_slot(slot)
                .map(|row| g.edge_id_for_row(row))
        })
    }

    /// Returns `true` if `element` is currently reversibly detached in this graph's undo history.
    #[inline]
    pub fn is_detached(&self, element: impl Into<ElementId>) -> bool {
        match element.into() {
            ElementId::Node(n) => {
                n.graph_id == self.graph.id
                    && self.graph.node_slots.is_detached(n.slot, n.generation)
            }
            ElementId::Edge(e) => {
                e.graph_id == self.graph.id
                    && self.graph.edge_slots.is_detached(e.slot, e.generation)
            }
        }
    }

    /// Looks up a node handle by its external string ID.
    #[inline]
    pub fn node_by_id(&self, id: &str) -> Option<NodeId> {
        if self.graph.implicit_default_ids {
            let idx = parse_prefixed_u32(id, b'n')? as usize;
            return (idx < self.graph.node_count()).then(|| self.graph.node_id_for_row(idx));
        }
        self.graph.ext_id_map.get(id).and_then(|e| e.as_node())
    }

    /// Looks up an edge handle by its external string ID.
    #[inline]
    pub fn edge_by_id(&self, id: &str) -> Option<EdgeId> {
        if self.graph.implicit_default_ids {
            let idx = parse_prefixed_u32(id, b'e')? as usize;
            return (idx < self.graph.edge_count()).then(|| self.graph.edge_id_for_row(idx));
        }
        self.graph.ext_id_map.get(id).and_then(|e| e.as_edge())
    }

    /// Looks up any element handle by its external string ID.
    #[inline]
    pub fn element_by_id(&self, id: &str) -> Option<ElementId> {
        if self.graph.implicit_default_ids {
            if let Some(n) = self.node_by_id(id) {
                return Some(ElementId::Node(n));
            }
            return self.edge_by_id(id).map(ElementId::Edge);
        }
        self.graph.ext_id_map.get(id).copied()
    }

    /// Returns the external string ID of a live node handle.
    #[inline]
    pub fn node_external_id(&self, node: NodeId) -> Result<&'a str, GraphError> {
        let row = self.resolve_node_row(node)?;
        Ok(self.graph.node_external_id_for_row(row))
    }

    /// Returns the external string ID of a live edge handle.
    #[inline]
    pub fn edge_external_id(&self, edge: EdgeId) -> Result<&'a str, GraphError> {
        let row = self.resolve_edge_row(edge)?;
        Ok(self.graph.edge_external_id_for_row(row))
    }

    /// Returns the external string ID of any live element handle.
    #[inline]
    pub fn element_external_id(&self, element: ElementId) -> Result<&'a str, GraphError> {
        match element {
            ElementId::Node(n) => self.node_external_id(n),
            ElementId::Edge(e) => self.edge_external_id(e),
        }
    }

    /// Returns `(source, target)` node handles for a live edge.
    #[inline]
    pub fn edge_endpoints(&self, edge: EdgeId) -> Result<(NodeId, NodeId), GraphError> {
        let row = self.resolve_edge_row(edge)?;
        let s = self.graph.node_id_for_row(self.graph.src[row] as usize);
        let t = self.graph.node_id_for_row(self.graph.dst[row] as usize);
        Ok((s, t))
    }

    /// Returns `Some((x, y))` if `node` has a model position, or `None` if unset.
    #[inline]
    pub fn node_position(&self, node: NodeId) -> Result<Option<(f64, f64)>, GraphError> {
        let row = self.resolve_node_row(node)?;
        if self.graph.has_position[row] {
            Ok(Some((self.graph.x[row], self.graph.y[row])))
        } else {
            Ok(None)
        }
    }

    /// Returns the arbitrary data map stored on `node`.
    #[inline]
    pub fn node_data(&self, node: NodeId) -> Result<&'a BTreeMap<String, Value>, GraphError> {
        let row = self.resolve_node_row(node)?;
        Ok(&self.graph.node_data[row])
    }

    /// Returns a specific data field on `node`, distinguishing missing (`None`)
    /// from explicit `null` (`Some(&Value::Null)`).
    #[inline]
    pub fn node_data_field(&self, node: NodeId, key: &str) -> Result<Option<&'a Value>, GraphError> {
        Ok(self.node_data(node)?.get(key))
    }

    /// Returns the arbitrary data map stored on `edge`.
    #[inline]
    pub fn edge_data(&self, edge: EdgeId) -> Result<&'a BTreeMap<String, Value>, GraphError> {
        let row = self.resolve_edge_row(edge)?;
        Ok(&self.graph.edge_data[row])
    }

    /// Returns a specific data field on `edge`.
    #[inline]
    pub fn edge_data_field(&self, edge: EdgeId, key: &str) -> Result<Option<&'a Value>, GraphError> {
        Ok(self.edge_data(edge)?.get(key))
    }

    /// Returns class names attached to `node` in insertion order.
    pub fn node_classes(&self, node: NodeId) -> Result<Vec<&'a str>, GraphError> {
        let row = self.resolve_node_row(node)?;
        Ok(self.graph.node_classes[row]
            .iter()
            .map(|&cid| self.graph.classes.name(cid))
            .collect())
    }

    /// Returns class names attached to `edge` in insertion order.
    pub fn edge_classes(&self, edge: EdgeId) -> Result<Vec<&'a str>, GraphError> {
        let row = self.resolve_edge_row(edge)?;
        Ok(self.graph.edge_classes[row]
            .iter()
            .map(|&cid| self.graph.classes.name(cid))
            .collect())
    }

    /// Returns `true` if any element in the graph has ever been assigned `class`.
    #[inline]
    pub fn has_registered_class(&self, class: &str) -> bool {
        self.graph.classes.get(class).is_some()
    }

    #[inline]
    pub(crate) fn class_id(&self, class: &str) -> Option<u32> {
        self.graph.classes.get(class)
    }

    #[inline]
    pub(crate) fn node_has_class_id_row(&self, row: usize, class_id: u32) -> bool {
        self.graph.node_classes[row].contains(class_id)
    }

    #[inline]
    pub(crate) fn edge_has_class_id_row(&self, row: usize, class_id: u32) -> bool {
        self.graph.edge_classes[row].contains(class_id)
    }

    #[inline]
    pub(crate) fn node_data_row(&self, row: usize) -> &BTreeMap<String, Value> {
        &self.graph.node_data[row]
    }

    #[inline]
    pub(crate) fn edge_data_row(&self, row: usize) -> &BTreeMap<String, Value> {
        &self.graph.edge_data[row]
    }

    #[inline]
    pub(crate) fn node_external_id_row(&self, row: usize) -> &'a str {
        self.graph.node_external_id_for_row(row)
    }

    /// Tests whether `element` has the given class name.
    pub fn has_class(&self, element: impl Into<ElementId>, class: &str) -> Result<bool, GraphError> {
        let element = element.into();
        let set = match element {
            ElementId::Node(n) => &self.graph.node_classes[self.resolve_node_row(n)?],
            ElementId::Edge(e) => &self.graph.edge_classes[self.resolve_edge_row(e)?],
        };
        Ok(self
            .graph
            .classes
            .get(class)
            .is_some_and(|cid| set.contains(cid)))
    }

    /// Resolves a live `NodeId` to its temporary dense row index for this read borrow.
    ///
    /// Dense rows can move on future compaction and must never be stored as
    /// durable identities.
    #[inline]
    pub fn node_row(&self, node: NodeId) -> Result<usize, GraphError> {
        self.resolve_node_row(node)
    }

    /// Resolves a live `EdgeId` to its temporary dense row index for this read borrow.
    #[inline]
    pub fn edge_row(&self, edge: EdgeId) -> Result<usize, GraphError> {
        self.resolve_edge_row(edge)
    }

    /// Returns the durable [`NodeId`] currently occupying dense `row`.
    #[inline]
    pub fn node_at_row(&self, row: usize) -> Option<NodeId> {
        (row < self.graph.node_count()).then(|| self.graph.node_id_for_row(row))
    }

    /// Returns the durable [`EdgeId`] currently occupying dense `row`.
    #[inline]
    pub fn edge_at_row(&self, row: usize) -> Option<EdgeId> {
        (row < self.graph.edge_count()).then(|| self.graph.edge_id_for_row(row))
    }

    /// Contiguous dense slice of node X coordinates.
    #[inline]
    pub fn x_slice(&self) -> &'a [f64] {
        &self.graph.x
    }

    /// Contiguous dense slice of node Y coordinates.
    #[inline]
    pub fn y_slice(&self) -> &'a [f64] {
        &self.graph.y
    }

    /// Contiguous dense slice indicating which node rows have an explicit position.
    #[inline]
    pub fn has_position_slice(&self) -> &'a [bool] {
        &self.graph.has_position
    }

    /// Contiguous dense slice of edge source dense node rows.
    #[inline]
    pub fn sources(&self) -> &'a [u32] {
        &self.graph.src
    }

    /// Contiguous dense slice of edge target dense node rows.
    #[inline]
    pub fn targets(&self) -> &'a [u32] {
        &self.graph.dst
    }

    /// Raw CSR incident edge offsets (`len == node_count() + 1`).
    #[inline]
    pub fn incident_offsets(&self) -> &'a [u32] {
        self.graph.topology.inc_offsets()
    }

    /// Raw CSR incident edge dense rows.
    #[inline]
    pub fn incident_edges_slice(&self) -> &'a [u32] {
        self.graph.topology.inc_edges()
    }

    /// Raw CSR unique non-self neighbour offsets (`len == node_count() + 1`).
    #[inline]
    pub fn neighbour_offsets(&self) -> &'a [u32] {
        self.graph.topology.nbr_offsets()
    }

    /// Raw CSR unique non-self neighbour dense node rows.
    #[inline]
    pub fn neighbours_slice(&self) -> &'a [u32] {
        self.graph.topology.nbr_nodes()
    }

    /// Returns a borrowed dense `f64` node property column, if one exists for `name`.
    #[inline]
    pub fn f64_column(&self, name: &str) -> Option<TypedColumnRef<'a, f64>> {
        self.graph.node_columns.f64_column(name)
    }

    /// Returns a borrowed dense `i64` node property column, if one exists for `name`.
    #[inline]
    pub fn i64_column(&self, name: &str) -> Option<TypedColumnRef<'a, i64>> {
        self.graph.node_columns.i64_column(name)
    }

    /// Returns a borrowed dense `u32` node property column, if one exists for `name`.
    #[inline]
    pub fn u32_column(&self, name: &str) -> Option<TypedColumnRef<'a, u32>> {
        self.graph.node_columns.u32_column(name)
    }

    /// Returns a borrowed dense `bool` node property column, if one exists for `name`.
    #[inline]
    pub fn bool_column(&self, name: &str) -> Option<TypedColumnRef<'a, bool>> {
        self.graph.node_columns.bool_column(name)
    }

    /// Returns a borrowed dense `f64` edge property column, if one exists for `name`.
    #[inline]
    pub fn edge_f64_column(&self, name: &str) -> Option<TypedColumnRef<'a, f64>> {
        self.graph.edge_columns.f64_column(name)
    }

    /// Runs single-source non-negative weighted shortest paths (Dijkstra).
    #[inline]
    pub fn dijkstra(
        &self,
        source: NodeId,
        directed: bool,
        weight: &crate::algorithms::WeightPolicy,
    ) -> Result<crate::algorithms::DijkstraResult, GraphError> {
        crate::algorithms::dijkstra(*self, source, directed, weight)
    }

    /// Runs sparse `O(V + E)` PageRank matching Cytoscape.js 3.35.1 semantics.
    #[inline]
    pub fn page_rank(
        &self,
        options: &crate::algorithms::PageRankOptions,
    ) -> Result<crate::algorithms::PageRankResult, GraphError> {
        crate::algorithms::page_rank(*self, options)
    }

    /// Runs Brandes betweenness centrality (unweighted BFS or weighted Dijkstra).
    #[inline]
    pub fn betweenness_centrality(
        &self,
        options: &crate::algorithms::BetweennessOptions,
    ) -> Result<crate::algorithms::BetweennessResult, GraphError> {
        crate::algorithms::betweenness_centrality(*self, options)
    }

    /// Starts building an owned typed [`crate::NodePatch`] bound to this graph
    /// identity and revision.
    #[inline]
    pub fn node_patch<T: ScalarColumnType>(
        &self,
        column: impl Into<String>,
    ) -> NodePatchBuilder<T> {
        NodePatchBuilder::new(self.graph.id, self.graph.revision, column.into())
    }

    #[inline]
    pub(crate) fn resolve_node_row(&self, node: NodeId) -> Result<usize, GraphError> {
        self.graph.resolve_node_row(node)
    }

    #[inline]
    pub(crate) fn resolve_edge_row(&self, edge: EdgeId) -> Result<usize, GraphError> {
        self.graph.resolve_edge_row(edge)
    }
}

#[inline]
fn push_prefixed_u32(buf: &mut String, prefix: char, mut n: u32) {
    buf.push(prefix);
    let mut digits = [0u8; 10];
    let mut len = 0usize;
    loop {
        digits[len] = b'0' + (n % 10) as u8;
        len += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    while len > 0 {
        len -= 1;
        buf.push(digits[len] as char);
    }
}

#[inline]
fn parse_prefixed_u32(s: &str, prefix: u8) -> Option<u32> {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != prefix {
        return None;
    }
    if bytes.len() > 2 && bytes[1] == b'0' {
        return None;
    }
    let mut val = 0u32;
    for &b in &bytes[1..] {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(val)
}
