//! Graph topology queries: degrees, ordered neighbourhoods, and unit-weight BFS.

use core::fmt;

use crate::error::GraphError;
use crate::graph::GraphRead;
use crate::id::{EdgeId, ElementId, GraphId, NodeId, Revision};

/// Distance returned by unit-weight breadth-first search.
///
/// Unreachable nodes are represented explicitly as [`Distance::Unreachable`]
/// rather than floating-point infinity or a sentinel integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Distance {
    /// Reachable in `hops` edges (`0` for the root node).
    Finite(u32),
    /// No path exists from the root under the traversal rules.
    Unreachable,
}

impl Distance {
    /// Returns `Some(hops)` when reachable, or `None` when unreachable.
    #[inline]
    pub const fn hops(self) -> Option<u32> {
        match self {
            Distance::Finite(h) => Some(h),
            Distance::Unreachable => None,
        }
    }

    /// Returns `true` if the node was reached.
    #[inline]
    pub const fn is_reachable(self) -> bool {
        matches!(self, Distance::Finite(_))
    }
}

impl fmt::Display for Distance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Distance::Finite(h) => write!(f, "{h}"),
            Distance::Unreachable => f.write_str("unreachable"),
        }
    }
}

/// Owned result of a unit-weight breadth-first search, tagged with graph identity
/// and revision so callers can detect stale results after edits.
#[derive(Debug, Clone)]
pub struct BfsResult {
    graph_id: GraphId,
    revision: Revision,
    root: NodeId,
    directed: bool,
    /// Ordered `(node, distance)` entries in the graph's observable node order.
    ordered: Vec<(NodeId, Distance)>,
    /// Lookup by `(slot, generation)` for O(1) distance queries by [`NodeId`].
    by_slot: Vec<Option<(u32, Distance)>>,
    reached_count: usize,
    max_hops: u32,
}

impl BfsResult {
    /// Identity of the graph this search ran on.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph_id
    }

    /// Revision of the graph this search ran on.
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// Root node handle for the search.
    #[inline]
    pub const fn root(&self) -> NodeId {
        self.root
    }

    /// Whether edge direction (`source -> target`) was enforced.
    #[inline]
    pub const fn directed(&self) -> bool {
        self.directed
    }

    /// Number of reachable nodes (including the root).
    #[inline]
    pub const fn reached_count(&self) -> usize {
        self.reached_count
    }

    /// Maximum finite hop distance among all reached nodes (`0` if only root is reached).
    #[inline]
    pub const fn max_hops(&self) -> u32 {
        self.max_hops
    }

    /// Returns the distance from [`Self::root`] to `node`.
    ///
    /// Fails with [`GraphError::ForeignHandle`] if `node` belongs to another graph,
    /// or [`GraphError::StaleHandle`] if `node` was not active at [`Self::revision`].
    pub fn distance_to(&self, node: NodeId) -> Result<Distance, GraphError> {
        if node.graph_id != self.graph_id {
            return Err(GraphError::ForeignHandle {
                expected: self.graph_id,
                actual: node.graph_id,
            });
        }
        if let Some(Some((generation, dist))) = self.by_slot.get(node.slot as usize)
            && *generation == node.generation
        {
            return Ok(*dist);
        }
        Err(GraphError::StaleHandle {
            kind: "node",
            slot: node.slot,
            generation: node.generation,
        })
    }

    /// Iterates `(NodeId, Distance)` in the graph's observable node order at [`Self::revision`].
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, Distance)> + '_ {
        self.ordered.iter().copied()
    }
}

impl<'a> GraphRead<'a> {
    /// Returns incident edges of `node` in observable edge insertion order.
    ///
    /// Each self-loop appears once.
    pub fn connected_edges(&self, node: NodeId) -> Result<Vec<EdgeId>, GraphError> {
        let row = self.resolve_node_row(node)?;
        let inc = self.graph.topology.incident_edges(row);
        let mut out = Vec::with_capacity(inc.len());
        for &e_row in inc {
            out.push(self.graph.edge_id_for_row(e_row as usize));
        }
        Ok(out)
    }

    /// Computes total degree of `node`, counting each self-loop twice when
    /// `include_loops` is `true` and zero times when `false` (matching Cytoscape.js).
    pub fn degree(&self, node: NodeId, include_loops: bool) -> Result<usize, GraphError> {
        let row = self.resolve_node_row(node)?;
        let (indeg, outdeg) = self.degree_parts_for_row(row, include_loops);
        Ok(indeg + outdeg)
    }

    /// Computes indegree of `node`, optionally including self-loops.
    pub fn indegree(&self, node: NodeId, include_loops: bool) -> Result<usize, GraphError> {
        let row = self.resolve_node_row(node)?;
        let (indeg, _) = self.degree_parts_for_row(row, include_loops);
        Ok(indeg)
    }

    /// Computes outdegree of `node`, optionally including self-loops.
    pub fn outdegree(&self, node: NodeId, include_loops: bool) -> Result<usize, GraphError> {
        let row = self.resolve_node_row(node)?;
        let (_, outdeg) = self.degree_parts_for_row(row, include_loops);
        Ok(outdeg)
    }

    #[inline]
    fn degree_parts_for_row(&self, row: usize, include_loops: bool) -> (usize, usize) {
        let mut indeg = 0usize;
        let mut outdeg = 0usize;
        let row_u32 = row as u32;
        for &e_row in self.graph.topology.incident_edges(row) {
            let e = e_row as usize;
            let s = self.graph.src[e];
            let t = self.graph.dst[e];
            if s == t {
                if include_loops {
                    indeg += 1;
                    outdeg += 1;
                }
            } else {
                if t == row_u32 {
                    indeg += 1;
                }
                if s == row_u32 {
                    outdeg += 1;
                }
            }
        }
        (indeg, outdeg)
    }

    /// Returns the open neighbourhood of `node` in Cytoscape.js observable order.
    ///
    /// For each incident edge in insertion order, emits the opposite endpoint
    /// (if not yet seen) followed by the edge itself. A self-loop emits `node`
    /// as its own opposite endpoint.
    pub fn neighborhood(&self, node: NodeId) -> Result<Vec<ElementId>, GraphError> {
        self.neighborhood_inner(node, false)
    }

    /// Returns the closed neighbourhood of `node` in Cytoscape.js observable order.
    ///
    /// Identical to [`Self::neighborhood`], appending `node` at the end if a
    /// self-loop did not already include it.
    pub fn closed_neighborhood(&self, node: NodeId) -> Result<Vec<ElementId>, GraphError> {
        self.neighborhood_inner(node, true)
    }

    fn neighborhood_inner(
        &self,
        node: NodeId,
        closed: bool,
    ) -> Result<Vec<ElementId>, GraphError> {
        let row = self.resolve_node_row(node)?;
        let row_u32 = row as u32;
        let inc = self.graph.topology.incident_edges(row);
        let mut out = Vec::with_capacity(inc.len() * 2 + usize::from(closed));
        let mut seen_nodes = vec![false; self.graph.node_count()];

        for &e_row in inc {
            let e = e_row as usize;
            let s = self.graph.src[e];
            let t = self.graph.dst[e];
            let other = if s == row_u32 { t } else { s } as usize;
            if !seen_nodes[other] {
                seen_nodes[other] = true;
                out.push(ElementId::Node(self.graph.node_id_for_row(other)));
            }
            out.push(ElementId::Edge(self.graph.edge_id_for_row(e)));
        }
        if closed && !seen_nodes[row] {
            out.push(ElementId::Node(node));
        }
        Ok(out)
    }

    /// Runs unit-weight breadth-first search from `root`.
    ///
    /// When `directed` is `false`, uses the compact unique-neighbour CSR slice.
    /// When `directed` is `true`, follows edges only from `source` to `target`.
    pub fn bfs_distances(&self, root: NodeId, directed: bool) -> Result<BfsResult, GraphError> {
        let root_row = self.resolve_node_row(root)?;
        let n = self.graph.node_count();
        const UNREACHED: u32 = u32::MAX;
        let mut dist = vec![UNREACHED; n];
        let mut queue = Vec::with_capacity(n);
        dist[root_row] = 0;
        queue.push(root_row as u32);

        let mut head = 0usize;
        while head < queue.len() {
            let v = queue[head] as usize;
            head += 1;
            let next_d = dist[v] + 1;
            if !directed {
                for &other in self.graph.topology.unique_neighbours(v) {
                    let o = other as usize;
                    if dist[o] == UNREACHED {
                        dist[o] = next_d;
                        queue.push(other);
                    }
                }
            } else {
                let v_u32 = v as u32;
                for &e_row in self.graph.topology.incident_edges(v) {
                    let e = e_row as usize;
                    if self.graph.src[e] == v_u32 {
                        let o = self.graph.dst[e] as usize;
                        if dist[o] == UNREACHED {
                            dist[o] = next_d;
                            queue.push(o as u32);
                        }
                    }
                }
            }
        }

        let max_hops = queue.last().map_or(0, |&v| dist[v as usize]);
        let reached_count = queue.len();

        let mut ordered = Vec::with_capacity(n);
        let mut by_slot = vec![None; self.graph.node_slot_capacity()];
        for &slot in &self.graph.node_order {
            if let Some(row) = self.graph.node_slots.row_of_active_slot(slot) {
                let id = self.graph.node_id_for_row(row);
                let d = match dist[row] {
                    UNREACHED => Distance::Unreachable,
                    h => Distance::Finite(h),
                };
                ordered.push((id, d));
                by_slot[slot as usize] = Some((id.generation, d));
            }
        }

        Ok(BfsResult {
            graph_id: self.graph.id,
            revision: self.graph.revision,
            root,
            directed,
            ordered,
            by_slot,
            reached_count,
            max_hops,
        })
    }
}
