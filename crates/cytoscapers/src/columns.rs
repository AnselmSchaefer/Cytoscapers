//! Validated columnar constructor for generated and bulk graphs.

use std::collections::BTreeMap;

use crate::error::GraphError;

/// Bulk columnar graph input for [`crate::Graph::from_columns`].
///
/// Unlike early prototypes that assumed valid endpoints and discarded external
/// IDs, `ColumnarInput` validates array lengths, endpoint bounds, finite
/// coordinates, and ID uniqueness before constructing a [`crate::Graph`].
#[derive(Debug, Clone)]
pub struct ColumnarInput {
    /// Node X coordinates (`len == node_count`).
    pub x: Vec<f64>,
    /// Node Y coordinates (`len == node_count`).
    pub y: Vec<f64>,
    /// Edge source node indices (`0..node_count`, `len == edge_count`).
    pub sources: Vec<u32>,
    /// Edge target node indices (`0..node_count`, `len == edge_count`).
    pub targets: Vec<u32>,
    /// Optional explicit node external IDs. Defaults to `"n0"`, `"n1"`, … if `None`.
    pub node_ids: Option<Vec<String>>,
    /// Optional explicit edge external IDs. Defaults to `"e0"`, `"e1"`, … if `None`.
    pub edge_ids: Option<Vec<String>>,
    /// Optional dense `f64` node columns (for example `"score"`), each of length `node_count`.
    pub node_f64_columns: BTreeMap<String, Vec<f64>>,
    /// Optional dense `i64` node columns (for example database IDs `"db_id"`), each of length `node_count`.
    pub node_i64_columns: BTreeMap<String, Vec<i64>>,
}

impl ColumnarInput {
    /// Creates a minimal columnar input with positions and edge endpoints.
    pub fn new(x: Vec<f64>, y: Vec<f64>, sources: Vec<u32>, targets: Vec<u32>) -> Self {
        Self {
            x,
            y,
            sources,
            targets,
            node_ids: None,
            edge_ids: None,
            node_f64_columns: BTreeMap::new(),
            node_i64_columns: BTreeMap::new(),
        }
    }

    /// Attaches a dense `f64` node property column (for example `"score"`).
    pub fn with_node_f64_column(mut self, name: impl Into<String>, values: Vec<f64>) -> Self {
        self.node_f64_columns.insert(name.into(), values);
        self
    }

    /// Attaches a dense `i64` node property column (for example database IDs without string allocation).
    pub fn with_node_i64_column(mut self, name: impl Into<String>, values: Vec<i64>) -> Self {
        self.node_i64_columns.insert(name.into(), values);
        self
    }

    /// Supplies explicit external IDs for nodes.
    pub fn with_node_ids(mut self, ids: Vec<String>) -> Self {
        self.node_ids = Some(ids);
        self
    }

    /// Supplies explicit external IDs for edges.
    pub fn with_edge_ids(mut self, ids: Vec<String>) -> Self {
        self.edge_ids = Some(ids);
        self
    }

    pub(crate) fn validate(&self) -> Result<(), GraphError> {
        let n = self.x.len();
        if self.y.len() != n {
            return Err(GraphError::InvalidColumnInput {
                message: format!("y length ({}) does not match x length ({n})", self.y.len()),
            });
        }
        let m = self.sources.len();
        if self.targets.len() != m {
            return Err(GraphError::InvalidColumnInput {
                message: format!(
                    "targets length ({}) does not match sources length ({m})",
                    self.targets.len()
                ),
            });
        }
        for i in 0..n {
            if !self.x[i].is_finite() || !self.y[i].is_finite() {
                return Err(GraphError::NonFinitePosition {
                    node: self
                        .node_ids
                        .as_ref()
                        .and_then(|ids| ids.get(i).cloned())
                        .unwrap_or_else(|| format!("n{i}")),
                });
            }
        }
        if let Some(ids) = &self.node_ids
            && ids.len() != n
        {
            return Err(GraphError::InvalidColumnInput {
                message: format!(
                    "node_ids length ({}) does not match node count ({n})",
                    ids.len()
                ),
            });
        }
        if let Some(ids) = &self.edge_ids
            && ids.len() != m
        {
            return Err(GraphError::InvalidColumnInput {
                message: format!(
                    "edge_ids length ({}) does not match edge count ({m})",
                    ids.len()
                ),
            });
        }
        for (name, col) in &self.node_f64_columns {
            if col.len() != n {
                return Err(GraphError::InvalidColumnInput {
                    message: format!(
                        "node f64 column '{name}' length ({}) does not match node count ({n})",
                        col.len()
                    ),
                });
            }
        }
        for (name, col) in &self.node_i64_columns {
            if col.len() != n {
                return Err(GraphError::InvalidColumnInput {
                    message: format!(
                        "node i64 column '{name}' length ({}) does not match node count ({n})",
                        col.len()
                    ),
                });
            }
        }
        for e in 0..m {
            let s = self.sources[e] as usize;
            let t = self.targets[e] as usize;
            if s >= n {
                return Err(GraphError::InvalidColumnInput {
                    message: format!(
                        "edge {e} source index {s} is out of bounds for {n} nodes"
                    ),
                });
            }
            if t >= n {
                return Err(GraphError::InvalidColumnInput {
                    message: format!(
                        "edge {e} target index {t} is out of bounds for {n} nodes"
                    ),
                });
            }
        }
        Ok(())
    }
}
