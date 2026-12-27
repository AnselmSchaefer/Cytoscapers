//! Downstream Rust extension crate built outside `cytoscapers` using ONLY the
//! public API (`Graph`, `GraphRead`, `NodePatch`, `ChangeRecord`, `Stylesheet`).
//!
//! Computes node degree into a derived `"degree"` `u32` column whenever topology
//! changes, skipping recalculation on camera-only changes, repaints, or writes
//! to the `"degree"` column itself.

use cytoscapers::{ChangeRecord, Graph, GraphError, GraphExtension, GraphId};

/// External degree-scoring extension that tracks topology rebuilds to avoid
/// redundant recalculations during camera sweeps or paint-only updates.
#[derive(Debug, Clone, Default)]
pub struct DegreeExtension {
    column: String,
    include_loops: bool,
    last_graph_id: Option<GraphId>,
    last_topology_rebuilds: Option<u64>,
    recalculation_count: u64,
}

impl DegreeExtension {
    /// Creates a degree extension writing to column `"degree"` (counting loops twice).
    pub fn new() -> Self {
        Self {
            column: "degree".to_owned(),
            include_loops: true,
            last_graph_id: None,
            last_topology_rebuilds: None,
            recalculation_count: 0,
        }
    }

    /// Creates a degree extension targeting a custom column name and loop policy.
    pub fn with_options(column: impl Into<String>, include_loops: bool) -> Self {
        Self {
            column: column.into(),
            include_loops,
            last_graph_id: None,
            last_topology_rebuilds: None,
            recalculation_count: 0,
        }
    }

    /// Target property column name.
    #[inline]
    pub fn column(&self) -> &str {
        &self.column
    }

    /// Total number of times node degrees have been recomputed.
    #[inline]
    pub const fn recalculation_count(&self) -> u64 {
        self.recalculation_count
    }

    /// Recomputes node degrees only when the graph identity or topology rebuild
    /// counter changed. Returns `Ok(Some(change))` if updated, or `Ok(None)` if
    /// topology was unchanged (zero work, zero graph mutation).
    pub fn refresh(&mut self, graph: &mut Graph) -> Result<Option<ChangeRecord>, GraphError> {
        let (graph_id, topo_rebuilds) = {
            let view = graph.read();
            (view.graph_id(), view.topology_rebuild_count())
        };
        if self.last_graph_id == Some(graph_id)
            && self.last_topology_rebuilds == Some(topo_rebuilds)
        {
            return Ok(None);
        }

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
        self.last_graph_id = Some(graph_id);
        self.last_topology_rebuilds = Some(topo_rebuilds);
        self.recalculation_count += 1;
        Ok(Some(change))
    }
}

impl GraphExtension for DegreeExtension {
    fn name(&self) -> &'static str {
        "degree-extension"
    }

    fn apply(&mut self, graph: &mut Graph) -> Result<Option<ChangeRecord>, GraphError> {
        self.refresh(graph)
    }
}
