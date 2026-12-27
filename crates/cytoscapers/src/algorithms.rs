//! Graph analysis algorithms: weighted Dijkstra shortest paths, sparse
//! PageRank, and Brandes betweenness centrality with explicit direction and
//! weight policies.
//!
//! Every algorithm reads an immutable [`GraphRead`] borrow, validates weights
//! upfront, and returns an owned result tagged with `(GraphId, Revision)`.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::error::GraphError;
use crate::graph::GraphRead;
use crate::id::{ElementId, GraphId, NodeId, Revision};

/// Explicit edge-weight policy for graph analysis algorithms.
#[derive(Debug, Clone, PartialEq)]
pub enum WeightPolicy {
    /// Every edge has unit weight `1.0`.
    Unit,
    /// Reads a numeric weight from an edge property (`f64` column or data map).
    /// Missing/non-numeric entries use `default` if `Some`, or fail with
    /// [`GraphError::InvalidEdit`] if `None`. Negative or non-finite weights
    /// are always rejected.
    Column {
        /// Edge data field name (e.g. `"weight"`).
        field: String,
        /// Optional fallback when an edge omits `field`.
        default: Option<f64>,
    },
}

impl WeightPolicy {
    /// Unit weight (`1.0`) for every edge.
    pub const fn unit() -> Self {
        Self::Unit
    }

    /// Reads numeric weights from edge attribute `field`, failing if missing.
    pub fn column(field: impl Into<String>) -> Self {
        Self::Column {
            field: field.into(),
            default: None,
        }
    }

    /// Reads numeric weights from edge attribute `field`, falling back to `default` when absent.
    pub fn column_or(field: impl Into<String>, default: f64) -> Self {
        Self::Column {
            field: field.into(),
            default: Some(default),
        }
    }
}

fn resolve_edge_weights(
    view: GraphRead<'_>,
    policy: &WeightPolicy,
    require_positive: bool,
) -> Result<Vec<f64>, GraphError> {
    let m = view.edge_count();
    match policy {
        WeightPolicy::Unit => Ok(vec![1.0; m]),
        WeightPolicy::Column { field, default } => {
            if let Some(d) = *default {
                validate_weight(d, require_positive, "default")?;
            }
            let col = view.edge_f64_column(field);
            let mut weights = Vec::with_capacity(m);
            for row in 0..m {
                let raw = if let Some(ref c) = col
                    && let Some(v) = c.get(row).copied()
                {
                    Some(v)
                } else {
                    view.edge_data_row(row).get(field).and_then(|v| v.as_f64())
                };
                let w = match raw.or(*default) {
                    Some(w) => w,
                    None => {
                        return Err(GraphError::InvalidEdit {
                            message: format!(
                                "edge at row {row} is missing numeric weight field '{field}'"
                            ),
                        });
                    }
                };
                validate_weight(w, require_positive, field)?;
                weights.push(w);
            }
            Ok(weights)
        }
    }
}

fn validate_weight(w: f64, require_positive: bool, field: &str) -> Result<(), GraphError> {
    if !w.is_finite() {
        return Err(GraphError::InvalidEdit {
            message: format!("non-finite edge weight in '{field}': {w}"),
        });
    }
    if require_positive {
        if w <= 0.0 {
            return Err(GraphError::InvalidEdit {
                message: format!("edge weight in '{field}' must be > 0, got {w}"),
            });
        }
    } else if w < 0.0 {
        return Err(GraphError::InvalidEdit {
            message: format!("negative edge weight in '{field}': {w}"),
        });
    }
    Ok(())
}

// =========================================================================
// Weighted Dijkstra shortest paths
// =========================================================================

/// Distance returned by [`DijkstraResult::distance_to`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WeightedDistance {
    /// Finite shortest-path weight sum from source.
    Finite(f64),
    /// Target is unreachable from source.
    Unreachable,
}

impl WeightedDistance {
    /// Returns `Some(d)` if finite, `None` if unreachable.
    #[inline]
    pub const fn finite(self) -> Option<f64> {
        match self {
            WeightedDistance::Finite(d) => Some(d),
            WeightedDistance::Unreachable => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HeapEntry {
    dist: f64,
    node: u32,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.dist.to_bits() == other.dist.to_bits() && self.node == other.node
    }
}
impl Eq for HeapEntry {}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by distance, breaking ties by lower dense row index.
        other
            .dist
            .total_cmp(&self.dist)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Owned single-source weighted shortest-path result tagged with `(GraphId, Revision)`.
#[derive(Debug, Clone)]
pub struct DijkstraResult {
    graph_id: GraphId,
    revision: Revision,
    source: NodeId,
    source_row: usize,
    directed: bool,
    dist: Vec<f64>,
    pred_node: Vec<u32>,
    pred_edge: Vec<u32>,
}

impl DijkstraResult {
    /// Graph identity this result was computed on.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph_id
    }

    /// Graph revision this result was computed on.
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// Source node handle.
    #[inline]
    pub const fn source(&self) -> NodeId {
        self.source
    }

    /// Whether edge direction was respected.
    #[inline]
    pub const fn directed(&self) -> bool {
        self.directed
    }

    fn check_view(&self, view: GraphRead<'_>) -> Result<(), GraphError> {
        if view.graph_id() != self.graph_id {
            return Err(GraphError::ForeignHandle {
                expected: self.graph_id,
                actual: view.graph_id(),
            });
        }
        if view.revision() != self.revision {
            return Err(GraphError::RevisionMismatch {
                current: view.revision(),
                expected: self.revision,
            });
        }
        Ok(())
    }

    /// Returns the shortest-path weight sum to `target`, or [`WeightedDistance::Unreachable`].
    pub fn distance_to(
        &self,
        view: GraphRead<'_>,
        target: NodeId,
    ) -> Result<WeightedDistance, GraphError> {
        self.check_view(view)?;
        let row = view.node_row(target)?;
        let d = self.dist[row];
        Ok(if d.is_finite() {
            WeightedDistance::Finite(d)
        } else {
            WeightedDistance::Unreachable
        })
    }

    /// Reconstructs the shortest path from `source` to `target` as interleaved
    /// `[source_node, edge_1, node_1, ..., target_node]`, matching Cytoscape.js `pathTo`.
    /// Returns `Ok(None)` if `target` is unreachable.
    pub fn path_to(
        &self,
        view: GraphRead<'_>,
        target: NodeId,
    ) -> Result<Option<Vec<ElementId>>, GraphError> {
        self.check_view(view)?;
        let target_row = view.node_row(target)?;
        if !self.dist[target_row].is_finite() {
            return Ok(None);
        }
        let mut rev: Vec<ElementId> = Vec::new();
        let mut cur = target_row;
        rev.push(ElementId::Node(view.node_at_row(cur).unwrap()));
        while cur != self.source_row {
            let e_row = self.pred_edge[cur] as usize;
            let p_row = self.pred_node[cur] as usize;
            rev.push(ElementId::Edge(view.edge_at_row(e_row).unwrap()));
            rev.push(ElementId::Node(view.node_at_row(p_row).unwrap()));
            cur = p_row;
        }
        rev.reverse();
        Ok(Some(rev))
    }
}

/// Computes single-source non-negative weighted shortest paths using a binary heap.
///
/// Matches Cytoscape.js 3.35.1 `eles.dijkstra`: skips self-loops, selects the
/// minimum-weight edge among parallel edges, supports `directed: bool`, and
/// rejects negative or non-finite weights cleanly.
pub fn dijkstra(
    view: GraphRead<'_>,
    source: NodeId,
    directed: bool,
    weight: &WeightPolicy,
) -> Result<DijkstraResult, GraphError> {
    let source_row = view.node_row(source)?;
    let weights = resolve_edge_weights(view, weight, false)?;
    let n = view.node_count();
    let src = view.sources();
    let dst = view.targets();
    let inc_off = view.incident_offsets();
    let inc = view.incident_edges_slice();

    let mut dist = vec![f64::INFINITY; n];
    let mut pred_node = vec![u32::MAX; n];
    let mut pred_edge = vec![u32::MAX; n];
    let mut heap = BinaryHeap::new();

    dist[source_row] = 0.0;
    heap.push(HeapEntry {
        dist: 0.0,
        node: source_row as u32,
    });

    while let Some(HeapEntry { dist: d, node: u_u32 }) = heap.pop() {
        let u = u_u32 as usize;
        if d > dist[u] {
            continue;
        }
        let edges = &inc[inc_off[u] as usize..inc_off[u + 1] as usize];
        for &e_u32 in edges {
            let e = e_u32 as usize;
            let s = src[e] as usize;
            let t = dst[e] as usize;
            if s == t {
                continue;
            }
            let v = if directed {
                if s != u {
                    continue;
                }
                t
            } else if s == u {
                t
            } else {
                s
            };
            let alt = d + weights[e];
            if alt < dist[v] {
                dist[v] = alt;
                pred_node[v] = u as u32;
                pred_edge[v] = e_u32;
                heap.push(HeapEntry {
                    dist: alt,
                    node: v as u32,
                });
            }
        }
    }

    Ok(DijkstraResult {
        graph_id: view.graph_id(),
        revision: view.revision(),
        source,
        source_row,
        directed,
        dist,
        pred_node,
        pred_edge,
    })
}

// =========================================================================
// Sparse PageRank
// =========================================================================

/// Configuration for sparse [`page_rank`]. Defaults match Cytoscape.js 3.35.1.
#[derive(Debug, Clone, PartialEq)]
pub struct PageRankOptions {
    /// Damping probability `d` in `(0.0, 1.0)` (default `0.85`).
    pub damping_factor: f64,
    /// Squared-L2 convergence threshold `sum((prev - next)^2) < precision` (default `1e-6`).
    pub precision: f64,
    /// Maximum number of power iterations (default `200`).
    pub max_iterations: u32,
    /// Edge weight policy (default [`WeightPolicy::Unit`]).
    pub weight: WeightPolicy,
}

impl Default for PageRankOptions {
    fn default() -> Self {
        Self {
            damping_factor: 0.85,
            precision: 1e-6,
            max_iterations: 200,
            weight: WeightPolicy::Unit,
        }
    }
}

/// Owned PageRank result tagged with `(GraphId, Revision)`.
#[derive(Debug, Clone)]
pub struct PageRankResult {
    graph_id: GraphId,
    revision: Revision,
    iterations: u32,
    converged: bool,
    delta_sq: f64,
    scores: Vec<f64>,
}

impl PageRankResult {
    /// Graph identity.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph_id
    }

    /// Graph revision.
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// Number of power iterations executed.
    #[inline]
    pub const fn iterations(&self) -> u32 {
        self.iterations
    }

    /// True if squared-L2 delta fell below `precision` before `max_iterations`.
    #[inline]
    pub const fn converged(&self) -> bool {
        self.converged
    }

    /// Final squared-L2 delta between consecutive normalized rank vectors.
    #[inline]
    pub const fn delta_sq(&self) -> f64 {
        self.delta_sq
    }

    /// Dense slice of PageRank scores indexed by dense node row for the captured revision.
    #[inline]
    pub fn scores_slice(&self) -> &[f64] {
        &self.scores
    }

    /// Looks up the PageRank score of `node`, verifying graph ID and revision.
    pub fn rank(&self, view: GraphRead<'_>, node: NodeId) -> Result<f64, GraphError> {
        if view.graph_id() != self.graph_id {
            return Err(GraphError::ForeignHandle {
                expected: self.graph_id,
                actual: view.graph_id(),
            });
        }
        if view.revision() != self.revision {
            return Err(GraphError::RevisionMismatch {
                current: view.revision(),
                expected: self.revision,
            });
        }
        let row = view.node_row(node)?;
        Ok(self.scores[row])
    }
}

/// Computes sparse `O(V + E)` PageRank matching Cytoscape.js 3.35.1 semantics:
/// skips self-loops, sums parallel edge weights, distributes dangling
/// (zero-outgoing-weight) mass uniformly (`1 / N`), L1-normalizes each step,
/// and stops when squared-L2 difference `< precision` or `max_iterations` is reached.
pub fn page_rank(
    view: GraphRead<'_>,
    options: &PageRankOptions,
) -> Result<PageRankResult, GraphError> {
    if !options.damping_factor.is_finite() || options.damping_factor <= 0.0 || options.damping_factor >= 1.0 {
        return Err(GraphError::InvalidEdit {
            message: format!(
                "page_rank damping_factor must be in (0, 1), got {}",
                options.damping_factor
            ),
        });
    }
    if !options.precision.is_finite() || options.precision < 0.0 {
        return Err(GraphError::InvalidEdit {
            message: format!(
                "page_rank precision must be finite and >= 0, got {}",
                options.precision
            ),
        });
    }

    let n = view.node_count();
    if n == 0 {
        return Ok(PageRankResult {
            graph_id: view.graph_id(),
            revision: view.revision(),
            iterations: 0,
            converged: true,
            delta_sq: 0.0,
            scores: Vec::new(),
        });
    }

    let weights = resolve_edge_weights(view, &options.weight, false)?;
    let src = view.sources();
    let dst = view.targets();

    // Accumulate outgoing weight per node (skipping self-loops).
    let mut out_weight = vec![0.0f64; n];
    let mut active_edges: Vec<(u32, u32, f64)> = Vec::with_capacity(src.len());
    for (e, (&s, &t)) in src.iter().zip(dst).enumerate() {
        if s == t {
            continue;
        }
        let w = weights[e];
        if w > 0.0 {
            out_weight[s as usize] += w;
            active_edges.push((s, t, w));
        }
    }

    let d = options.damping_factor;
    let nf = n as f64;
    let teleport = (1.0 - d) / nf;

    // Match Cytoscape.js 3.35.1 initial vector `A = [1, 1, ..., 1]` and per-step L1 normalization.
    let mut cur = vec![1.0f64; n];
    let mut next = vec![0.0f64; n];
    let mut iterations = 0u32;
    let mut converged = false;
    let mut delta_sq = f64::INFINITY;

    for _ in 0..options.max_iterations {
        let mut sum_all = 0.0f64;
        let mut sum_dangling = 0.0f64;
        for i in 0..n {
            sum_all += cur[i];
            if out_weight[i] == 0.0 {
                sum_dangling += cur[i];
            }
        }
        let base = teleport * sum_all + (d / nf) * sum_dangling;
        next.fill(base);

        for &(s, t, w) in &active_edges {
            let s_idx = s as usize;
            let t_idx = t as usize;
            next[t_idx] += d * (w / out_weight[s_idx]) * cur[s_idx];
        }

        let norm: f64 = next.iter().sum();
        if norm > 0.0 {
            for v in &mut next {
                *v /= norm;
            }
        }

        delta_sq = cur
            .iter()
            .zip(&next)
            .map(|(a, b)| {
                let diff = a - b;
                diff * diff
            })
            .sum();

        core::mem::swap(&mut cur, &mut next);
        iterations += 1;
        if delta_sq < options.precision {
            converged = true;
            break;
        }
    }

    Ok(PageRankResult {
        graph_id: view.graph_id(),
        revision: view.revision(),
        iterations,
        converged,
        delta_sq,
        scores: cur,
    })
}

// =========================================================================
// Brandes Betweenness Centrality
// =========================================================================

/// Configuration for [`betweenness_centrality`].
#[derive(Debug, Clone, PartialEq)]
pub struct BetweennessOptions {
    /// Whether edges are traversed strictly from source to target (default `false`).
    pub directed: bool,
    /// Edge weight policy (default [`WeightPolicy::Unit`], using BFS-Brandes;
    /// weighted uses Dijkstra-Brandes with minimum-weight parallel edges).
    pub weight: WeightPolicy,
}

impl Default for BetweennessOptions {
    fn default() -> Self {
        Self {
            directed: false,
            weight: WeightPolicy::Unit,
        }
    }
}

/// Owned Brandes betweenness centrality result tagged with `(GraphId, Revision)`.
#[derive(Debug, Clone)]
pub struct BetweennessResult {
    graph_id: GraphId,
    revision: Revision,
    directed: bool,
    raw: Vec<f64>,
    max_raw: f64,
}

impl BetweennessResult {
    /// Graph identity.
    #[inline]
    pub const fn graph_id(&self) -> GraphId {
        self.graph_id
    }

    /// Graph revision.
    #[inline]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// Whether direction was respected.
    #[inline]
    pub const fn directed(&self) -> bool {
        self.directed
    }

    /// Dense slice of raw betweenness scores indexed by dense node row.
    #[inline]
    pub fn raw_slice(&self) -> &[f64] {
        &self.raw
    }

    fn check_view(&self, view: GraphRead<'_>) -> Result<(), GraphError> {
        if view.graph_id() != self.graph_id {
            return Err(GraphError::ForeignHandle {
                expected: self.graph_id,
                actual: view.graph_id(),
            });
        }
        if view.revision() != self.revision {
            return Err(GraphError::RevisionMismatch {
                current: view.revision(),
                expected: self.revision,
            });
        }
        Ok(())
    }

    /// Raw Brandes betweenness centrality for `node` (matching Cytoscape.js `betweenness(node)`).
    pub fn raw(&self, view: GraphRead<'_>, node: NodeId) -> Result<f64, GraphError> {
        self.check_view(view)?;
        let row = view.node_row(node)?;
        Ok(self.raw[row])
    }

    /// Max-normalized betweenness centrality (`raw / max_raw`, or `0.0` when `max_raw == 0.0`),
    /// matching Cytoscape.js 3.35.1 `betweennessNormalized(node)`.
    pub fn normalized(&self, view: GraphRead<'_>, node: NodeId) -> Result<f64, GraphError> {
        self.check_view(view)?;
        let row = view.node_row(node)?;
        if self.max_raw == 0.0 {
            Ok(0.0)
        } else {
            Ok(self.raw[row] / self.max_raw)
        }
    }
}

/// Computes Brandes betweenness centrality (`O(V·E)` unweighted BFS-Brandes,
/// `O(V·(E + V log V))` weighted Dijkstra-Brandes).
///
/// Matches Cytoscape.js 3.35.1 raw and max-normalized scores on unweighted and
/// simple weighted graphs. On weighted multigraphs with parallel edges,
/// Cytoscapers consistently selects the **minimum-weight** parallel edge
/// between each neighbour pair (consistent with [`dijkstra`]), rather than
/// Cytoscape.js's insertion-order `edgesTo(m)[0]` lookup.
pub fn betweenness_centrality(
    view: GraphRead<'_>,
    options: &BetweennessOptions,
) -> Result<BetweennessResult, GraphError> {
    let n = view.node_count();
    let src = view.sources();
    let dst = view.targets();
    let is_weighted = !matches!(options.weight, WeightPolicy::Unit);

    // Build deduplicated simple adjacency list keeping minimum weight among parallel edges.
    let weights = resolve_edge_weights(view, &options.weight, is_weighted)?;
    let mut adj: Vec<Vec<(u32, f64)>> = vec![Vec::new(); n];
    let mut insert_edge = |u: usize, v: u32, w: f64| {
        if let Some(entry) = adj[u].iter_mut().find(|(nbr, _)| *nbr == v) {
            if w < entry.1 {
                entry.1 = w;
            }
        } else {
            adj[u].push((v, w));
        }
    };
    for (e, (&s, &t)) in src.iter().zip(dst).enumerate() {
        if s == t {
            continue;
        }
        let w = weights[e];
        insert_edge(s as usize, t, w);
        if !options.directed {
            insert_edge(t as usize, s, w);
        }
    }

    let mut bc = vec![0.0f64; n];
    let mut stack: Vec<usize> = Vec::with_capacity(n);
    let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut sigma = vec![0.0f64; n];
    let mut delta = vec![0.0f64; n];

    if !is_weighted {
        let mut dist = vec![-1i64; n];
        let mut queue: Vec<usize> = Vec::with_capacity(n);
        for s in 0..n {
            stack.clear();
            for p in &mut pred {
                p.clear();
            }
            sigma.fill(0.0);
            dist.fill(-1);
            queue.clear();

            sigma[s] = 1.0;
            dist[s] = 0;
            queue.push(s);
            let mut head = 0usize;
            while head < queue.len() {
                let v = queue[head];
                head += 1;
                stack.push(v);
                let dv = dist[v];
                for &(w_u32, _) in &adj[v] {
                    let w = w_u32 as usize;
                    if dist[w] < 0 {
                        queue.push(w);
                        dist[w] = dv + 1;
                    }
                    if dist[w] == dv + 1 {
                        sigma[w] += sigma[v];
                        pred[w].push(v);
                    }
                }
            }

            delta.fill(0.0);
            while let Some(w) = stack.pop() {
                let coeff = (1.0 + delta[w]) / sigma[w];
                for &v in &pred[w] {
                    delta[v] += sigma[v] * coeff;
                }
                if w != s {
                    bc[w] += delta[w];
                }
            }
        }
    } else {
        let mut dist = vec![f64::INFINITY; n];
        let mut heap: BinaryHeap<HeapEntry> = BinaryHeap::new();
        const EPS: f64 = 1e-12;
        for s in 0..n {
            stack.clear();
            for p in &mut pred {
                p.clear();
            }
            sigma.fill(0.0);
            dist.fill(f64::INFINITY);
            heap.clear();

            sigma[s] = 1.0;
            dist[s] = 0.0;
            heap.push(HeapEntry {
                dist: 0.0,
                node: s as u32,
            });
            while let Some(HeapEntry { dist: dv, node: v_u32 }) = heap.pop() {
                let v = v_u32 as usize;
                if dv > dist[v] + EPS {
                    continue;
                }
                stack.push(v);
                for &(w_u32, ew) in &adj[v] {
                    let w = w_u32 as usize;
                    let alt = dv + ew;
                    if alt + EPS < dist[w] {
                        dist[w] = alt;
                        sigma[w] = sigma[v];
                        pred[w].clear();
                        pred[w].push(v);
                        heap.push(HeapEntry {
                            dist: alt,
                            node: w_u32,
                        });
                    } else if (alt - dist[w]).abs() <= EPS {
                        sigma[w] += sigma[v];
                        pred[w].push(v);
                    }
                }
            }

            delta.fill(0.0);
            while let Some(w) = stack.pop() {
                if sigma[w] == 0.0 {
                    continue;
                }
                let coeff = (1.0 + delta[w]) / sigma[w];
                for &v in &pred[w] {
                    delta[v] += sigma[v] * coeff;
                }
                if w != s {
                    bc[w] += delta[w];
                }
            }
        }
    }

    let max_raw = bc.iter().copied().fold(0.0f64, f64::max);
    Ok(BetweennessResult {
        graph_id: view.graph_id(),
        revision: view.revision(),
        directed: options.directed,
        raw: bc,
        max_raw,
    })
}
