//! Zero-dependency tabular edge-list CSV exchange format (`source,target[,weight[,id]]`).
//!
//! Added in M7 as the first prioritized exchange format beyond Elements JSON,
//! compiling cleanly even with `--no-default-features` (no `serde`/`serde_json`).

use std::collections::HashSet;

use crate::edit::{EdgeSpec, NodeSpec};
use crate::error::GraphError;
use crate::graph::{Graph, GraphRead};

impl Graph {
    /// Imports a graph from a UTF-8 CSV edge list.
    ///
    /// Accepts an optional header row (`source,target` / `source,target,weight` /
    /// `source,target,weight,id`). Blank lines and `#` comment lines are skipped.
    /// Unique node IDs are created on first encounter; optional finite `weight`
    /// values are stored on each edge's `"weight"` data field.
    pub fn from_edge_list_csv(csv: &str) -> Result<Self, GraphError> {
        let mut graph = Graph::new();
        let mut batch = graph.batch();
        let mut seen_nodes: HashSet<String> = HashSet::new();
        let mut edge_seq = 0usize;
        let mut checked_header = false;

        for (idx, raw_line) in csv.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split(',').map(str::trim).collect();
            if cols.len() < 2 || cols.len() > 4 {
                return Err(GraphError::InvalidElement {
                    message: format!(
                        "CSV line {line_no}: expected 2 to 4 comma-separated columns, found {}",
                        cols.len()
                    ),
                });
            }
            if !checked_header {
                checked_header = true;
                if cols[0].eq_ignore_ascii_case("source") && cols[1].eq_ignore_ascii_case("target")
                {
                    continue;
                }
            }
            let src = cols[0];
            let dst = cols[1];
            if src.is_empty() || dst.is_empty() {
                return Err(GraphError::InvalidElement {
                    message: format!("CSV line {line_no}: source and target IDs must be non-empty"),
                });
            }
            if seen_nodes.insert(src.to_owned()) {
                batch.add_node(NodeSpec::new(src));
            }
            if seen_nodes.insert(dst.to_owned()) {
                batch.add_node(NodeSpec::new(dst));
            }
            let edge_id = if cols.len() == 4 && !cols[3].is_empty() {
                cols[3].to_owned()
            } else {
                let id = format!("e{edge_seq}");
                edge_seq += 1;
                id
            };
            let mut spec = EdgeSpec::new(edge_id, src, dst);
            if cols.len() >= 3 && !cols[2].is_empty() {
                let w: f64 = cols[2].parse().map_err(|_| GraphError::InvalidElement {
                    message: format!("CSV line {line_no}: invalid numeric weight '{}'", cols[2]),
                })?;
                if !w.is_finite() {
                    return Err(GraphError::InvalidElement {
                        message: format!("CSV line {line_no}: non-finite weight '{w}'"),
                    });
                }
                spec = spec.with_data("weight", w);
            }
            batch.add_edge(spec);
        }

        graph.commit(batch)?;
        Ok(graph)
    }
}

impl<'a> GraphRead<'a> {
    /// Exports edges in observable insertion order as `source,target,weight,id` CSV.
    pub fn to_edge_list_csv(&self) -> String {
        let mut out = String::from("source,target,weight,id\n");
        for edge in self.edges() {
            let Ok((s, t)) = self.edge_endpoints(edge) else {
                continue;
            };
            let Ok(s_id) = self.node_external_id(s) else {
                continue;
            };
            let Ok(t_id) = self.node_external_id(t) else {
                continue;
            };
            let Ok(e_id) = self.edge_external_id(edge) else {
                continue;
            };
            let weight_str = self
                .edge_data_field(edge, "weight")
                .ok()
                .flatten()
                .and_then(|v| v.as_f64())
                .map(|w| format!("{w}"))
                .unwrap_or_default();
            out.push_str(&format!("{s_id},{t_id},{weight_str},{e_id}\n"));
        }
        out
    }
}
