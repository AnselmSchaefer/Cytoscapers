//! Compressed sparse row (CSR) adjacency built at structural commit boundaries.
//!
//! Each self-loop appears once in its node's incident edge slice (`inc`).
//! Incident edges are emitted in observable edge insertion order so queries such
//! as `connected_edges`, `neighborhood`, and `closed_neighborhood` match
//! Cytoscape.js even after dense-row compaction.

/// CSR adjacency tables owned by [`crate::Graph`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Topology {
    /// Offsets into `inc` for each dense node row (`len == node_count + 1`).
    inc_off: Vec<u32>,
    /// Incident edge dense rows, in observable edge insertion order. Each loop appears once.
    inc: Vec<u32>,
    /// Offsets into `nbr` for each dense node row (`len == node_count + 1`).
    nbr_off: Vec<u32>,
    /// Unique non-self neighbour dense node rows per node (for undirected unit-weight BFS).
    nbr: Vec<u32>,
    /// Counts how many structural rebuilds have occurred (useful for tests/diagnostics).
    rebuild_count: u64,
}

impl Topology {
    pub(crate) fn new() -> Self {
        Self {
            inc_off: vec![0],
            inc: Vec::new(),
            nbr_off: vec![0],
            nbr: Vec::new(),
            rebuild_count: 0,
        }
    }

    /// Rebuilds CSR incident and unique-neighbour tables from dense endpoint slices
    /// in observable edge insertion order.
    pub(crate) fn rebuild(
        &mut self,
        node_count: usize,
        src: &[u32],
        dst: &[u32],
        edge_rows_in_order: &[u32],
    ) {
        self.inc_off.clear();
        self.inc_off.resize(node_count + 1, 0);

        for &e in edge_rows_in_order {
            let e_idx = e as usize;
            let s = src[e_idx] as usize;
            let t = dst[e_idx] as usize;
            self.inc_off[s + 1] += 1;
            if t != s {
                self.inc_off[t + 1] += 1;
            }
        }
        for i in 0..node_count {
            self.inc_off[i + 1] += self.inc_off[i];
        }

        let mut fill = self.inc_off.clone();
        self.inc.clear();
        self.inc.resize(self.inc_off[node_count] as usize, 0);
        for &e in edge_rows_in_order {
            let e_idx = e as usize;
            let s = src[e_idx] as usize;
            let t = dst[e_idx] as usize;
            self.inc[fill[s] as usize] = e;
            fill[s] += 1;
            if t != s {
                self.inc[fill[t] as usize] = e;
                fill[t] += 1;
            }
        }

        self.nbr_off.clear();
        self.nbr_off.resize(node_count + 1, 0);
        self.nbr.clear();
        self.nbr.reserve(self.inc.len());
        let mut seen = vec![u32::MAX; node_count];
        for i in 0..node_count {
            let start = self.inc_off[i] as usize;
            let end = self.inc_off[i + 1] as usize;
            for &e in &self.inc[start..end] {
                let e_idx = e as usize;
                let s = src[e_idx];
                let t = dst[e_idx];
                let other = if s as usize == i { t } else { s };
                if other as usize != i && seen[other as usize] != i as u32 {
                    seen[other as usize] = i as u32;
                    self.nbr.push(other);
                }
            }
            self.nbr_off[i + 1] = self.nbr.len() as u32;
        }

        self.rebuild_count += 1;
    }

    #[inline]
    pub(crate) fn incident_edges(&self, node_row: usize) -> &[u32] {
        let start = self.inc_off[node_row] as usize;
        let end = self.inc_off[node_row + 1] as usize;
        &self.inc[start..end]
    }

    #[inline]
    pub(crate) fn unique_neighbours(&self, node_row: usize) -> &[u32] {
        let start = self.nbr_off[node_row] as usize;
        let end = self.nbr_off[node_row + 1] as usize;
        &self.nbr[start..end]
    }

    #[inline]
    pub(crate) fn inc_offsets(&self) -> &[u32] {
        &self.inc_off
    }

    #[inline]
    pub(crate) fn inc_edges(&self) -> &[u32] {
        &self.inc
    }

    #[inline]
    pub(crate) fn nbr_offsets(&self) -> &[u32] {
        &self.nbr_off
    }

    #[inline]
    pub(crate) fn nbr_nodes(&self) -> &[u32] {
        &self.nbr
    }

    #[inline]
    pub(crate) fn rebuild_count(&self) -> u64 {
        self.rebuild_count
    }
}
