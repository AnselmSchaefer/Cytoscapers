//! Uniform spatial grid for O(1)-average node hit testing in model coordinates.
//!
//! Uses the Cytoscape.js explorer hit circle radius `4 + 2 / zoom` (an 8-unit
//! node disc plus a 2 CSS-px picking margin), returning the topmost (latest
//! dense row) node when circles overlap.

/// Uniform spatial index over dense node rows and optional incident edge endpoints.
#[derive(Debug, Clone, Default)]
pub struct HitGrid {
    x0: f64,
    y0: f64,
    cell: f64,
    cols: usize,
    rows: usize,
    off: Vec<u32>,
    ids: Vec<u32>,
    /// Optional per-cell CSR offsets for visible incident edge endpoints (Boxer-style).
    edge_off: Vec<u32>,
    /// Packed `(edge_row << 1) | endpoint_bit` (`0 = source`, `1 = target`, loops stored once).
    edge_entries: Vec<u32>,
    build_count: u64,
}

impl HitGrid {
    /// Creates an empty spatial grid.
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuilds the spatial grid from dense node coordinate slices, reusing
    /// internal capacity where possible.
    pub fn rebuild(&mut self, x: &[f64], y: &[f64], has_pos: &[bool]) {
        let n = x.len().min(y.len()).min(has_pos.len());
        self.build_count += 1;
        self.edge_off.clear();
        self.edge_entries.clear();
        let Some((x0, x1, y0, y1)) = crate::simd::bounds_min_max(&x[..n], &y[..n], &has_pos[..n])
        else {
            self.cols = 0;
            self.rows = 0;
            self.off.clear();
            self.ids.clear();
            return;
        };
        let count = if has_pos[..n].iter().all(|&p| p) {
            n
        } else {
            has_pos[..n].iter().filter(|&&p| p).count()
        };

        // About two nodes per cell, never smaller than an 8-unit node.
        let area = ((x1 - x0) * (y1 - y0)).max(1.0);
        let cell = (2.0 * area / count as f64).sqrt().max(8.0);
        let cols = (((x1 - x0) / cell).floor() as usize + 1).max(1);
        let rows = (((y1 - y0) / cell).floor() as usize + 1).max(1);

        self.x0 = x0;
        self.y0 = y0;
        self.cell = cell;
        self.cols = cols;
        self.rows = rows;

        let total_cells = cols * rows;
        self.off.clear();
        self.off.resize(total_cells + 1, 0);
        self.ids.clear();
        self.ids.resize(count, 0);

        let mut cell_of = Vec::with_capacity(count);
        let mut positioned_rows = Vec::with_capacity(count);
        for i in 0..n {
            if !has_pos[i] {
                continue;
            }
            let c = self.cell_index(x[i], y[i]);
            cell_of.push(c as u32);
            positioned_rows.push(i as u32);
            self.off[c + 1] += 1;
        }
        for k in 0..total_cells {
            self.off[k + 1] += self.off[k];
        }
        let mut fill = self.off.clone();
        for (&row_idx, &c) in positioned_rows.iter().zip(&cell_of) {
            let ci = c as usize;
            self.ids[fill[ci] as usize] = row_idx;
            fill[ci] += 1;
        }
    }

    #[inline]
    fn cell_index(&self, x: f64, y: f64) -> usize {
        let c = ((x - self.x0) / self.cell)
            .floor()
            .clamp(0.0, (self.cols - 1) as f64) as usize;
        let r = ((y - self.y0) / self.cell)
            .floor()
            .clamp(0.0, (self.rows - 1) as f64) as usize;
        r * self.cols + c
    }

    /// Finds the topmost (highest dense row index) node whose hit circle of
    /// radius `node_radii[i] + margin_css / zoom` contains model point `(px, py)`.
    #[allow(clippy::too_many_arguments)]
    pub fn find_model_variable(
        &self,
        x: &[f64],
        y: &[f64],
        node_radii: &[f64],
        max_radius: f64,
        px: f64,
        py: f64,
        zoom: f64,
        margin_css: f64,
    ) -> Option<usize> {
        if self.ids.is_empty()
            || !px.is_finite()
            || !py.is_finite()
            || !zoom.is_finite()
            || zoom <= 0.0
        {
            return None;
        }
        let extra = margin_css / zoom;
        let query_r = max_radius.max(0.5) + extra;
        let clamp_cell = |v: f64, o: f64, max: usize| {
            ((v - o) / self.cell).floor().clamp(0.0, (max - 1) as f64) as usize
        };
        let c0 = clamp_cell(px - query_r, self.x0, self.cols);
        let c1 = clamp_cell(px + query_r, self.x0, self.cols);
        let r0 = clamp_cell(py - query_r, self.y0, self.rows);
        let r1 = clamp_cell(py + query_r, self.y0, self.rows);

        let mut best: Option<usize> = None;
        for row in r0..=r1 {
            for col in c0..=c1 {
                let k = row * self.cols + col;
                let start = self.off[k] as usize;
                let end = self.off[k + 1] as usize;
                for &idx in &self.ids[start..end] {
                    let i = idx as usize;
                    if best.is_none_or(|b| i > b) {
                        let r = node_radii.get(i).copied().unwrap_or(4.0) + extra;
                        let dx = px - x[i];
                        let dy = py - y[i];
                        if dx * dx + dy * dy <= r * r {
                            best = Some(i);
                        }
                    }
                }
            }
        }
        best
    }

    /// Finds the topmost (highest dense row index) node whose hit circle of
    /// radius `node_radius + margin_css / zoom` contains model point `(px, py)`.
    pub fn find_model(
        &self,
        x: &[f64],
        y: &[f64],
        px: f64,
        py: f64,
        zoom: f64,
        node_radius: f64,
        margin_css: f64,
    ) -> Option<usize> {
        if self.ids.is_empty() || !px.is_finite() || !py.is_finite() || !zoom.is_finite() || zoom <= 0.0 {
            return None;
        }
        let r = node_radius + margin_css / zoom;
        let r2 = r * r;
        let clamp_cell = |v: f64, o: f64, max: usize| {
            ((v - o) / self.cell).floor().clamp(0.0, (max - 1) as f64) as usize
        };
        let c0 = clamp_cell(px - r, self.x0, self.cols);
        let c1 = clamp_cell(px + r, self.x0, self.cols);
        let r0 = clamp_cell(py - r, self.y0, self.rows);
        let r1 = clamp_cell(py + r, self.y0, self.rows);

        let mut best: Option<usize> = None;
        for row in r0..=r1 {
            for col in c0..=c1 {
                let k = row * self.cols + col;
                let start = self.off[k] as usize;
                let end = self.off[k + 1] as usize;
                for &idx in &self.ids[start..end] {
                    let i = idx as usize;
                    if best.is_none_or(|b| i > b) {
                        let dx = px - x[i];
                        let dy = py - y[i];
                        if dx * dx + dy * dy <= r2 {
                            best = Some(i);
                        }
                    }
                }
            }
        }
        best
    }

    /// Builds the Boxer-style per-cell incident edge index alongside the node grid.
    ///
    /// Hidden edges (`edge_visible[e] == false`) are excluded upfront so viewport
    /// queries skip them in O(1).
    pub fn rebuild_edge_index(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        src: &[u32],
        dst: &[u32],
        edge_visible: &[bool],
    ) {
        let total_cells = self.cols * self.rows;
        self.edge_off.clear();
        self.edge_entries.clear();
        if total_cells == 0 || src.is_empty() {
            return;
        }
        self.edge_off.resize(total_cells + 1, 0);
        let m = src.len().min(dst.len()).min(edge_visible.len());
        let mut total_entries = 0usize;
        for e in 0..m {
            if !edge_visible[e] {
                continue;
            }
            let s = src[e] as usize;
            let t = dst[e] as usize;
            if !has_pos.get(s).copied().unwrap_or(false)
                || !has_pos.get(t).copied().unwrap_or(false)
            {
                continue;
            }
            let cs = self.cell_index(x[s], y[s]);
            self.edge_off[cs + 1] += 1;
            total_entries += 1;
            if s != t {
                let ct = self.cell_index(x[t], y[t]);
                self.edge_off[ct + 1] += 1;
                total_entries += 1;
            }
        }
        for k in 0..total_cells {
            self.edge_off[k + 1] += self.edge_off[k];
        }
        self.edge_entries.resize(total_entries, 0);
        let mut fill = self.edge_off.clone();
        for e in 0..m {
            if !edge_visible[e] {
                continue;
            }
            let s = src[e] as usize;
            let t = dst[e] as usize;
            if !has_pos.get(s).copied().unwrap_or(false)
                || !has_pos.get(t).copied().unwrap_or(false)
            {
                continue;
            }
            let cs = self.cell_index(x[s], y[s]);
            self.edge_entries[fill[cs] as usize] = (e as u32) << 1;
            fill[cs] += 1;
            if s != t {
                let ct = self.cell_index(x[t], y[t]);
                self.edge_entries[fill[ct] as usize] = ((e as u32) << 1) | 1;
                fill[ct] += 1;
            }
        }
    }

    /// Returns `true` when the per-cell edge endpoint index is populated.
    #[inline]
    pub fn has_edge_index(&self) -> bool {
        !self.edge_off.is_empty()
    }

    /// Invalidates only the per-cell edge index (leaving the node hit grid intact).
    #[inline]
    pub fn invalidate_edge_index(&mut self) {
        self.edge_off.clear();
        self.edge_entries.clear();
    }

    /// Gathers every visible edge with at least one endpoint inside model box
    /// `[min_x..=max_x] × [min_y..=max_y]` (including loops and parallel links,
    /// skipping hidden edges and offscreen crossings), plus any visible
    /// `selected_edges` whose segment crosses the viewport, sorted in original
    /// dense edge order for pixel-identical blending.
    #[allow(clippy::too_many_arguments)]
    pub fn query_local_edges(
        &self,
        x: &[f64],
        y: &[f64],
        src: &[u32],
        dst: &[u32],
        min_x: f64,
        min_y: f64,
        max_x: f64,
        max_y: f64,
        edge_visible: &[bool],
        selected_edges: &[u32],
        out: &mut Vec<u32>,
    ) {
        out.clear();
        if self.cols == 0 || self.rows == 0 || self.edge_off.is_empty() {
            return;
        }
        let in_box = |px: f64, py: f64| px >= min_x && px <= max_x && py >= min_y && py <= max_y;
        let max_grid_x = self.x0 + self.cols as f64 * self.cell;
        let max_grid_y = self.y0 + self.rows as f64 * self.cell;
        if max_x >= self.x0 && min_x <= max_grid_x && max_y >= self.y0 && min_y <= max_grid_y {
            let clamp_cell = |v: f64, o: f64, max: usize| {
                ((v - o) / self.cell).floor().clamp(0.0, (max - 1) as f64) as usize
            };
            let c0 = clamp_cell(min_x, self.x0, self.cols);
            let c1 = clamp_cell(max_x, self.x0, self.cols);
            let r0 = clamp_cell(min_y, self.y0, self.rows);
            let r1 = clamp_cell(max_y, self.y0, self.rows);

            for row in r0..=r1 {
                let start = self.edge_off[row * self.cols + c0] as usize;
                let end = self.edge_off[row * self.cols + c1 + 1] as usize;
                for &packed in &self.edge_entries[start..end] {
                    let e = (packed >> 1) as usize;
                    if !edge_visible.get(e).copied().unwrap_or(false) {
                        continue;
                    }
                    let s = src[e] as usize;
                    let t = dst[e] as usize;
                    if (packed & 1) == 0 {
                        if in_box(x[s], y[s]) {
                            out.push(e as u32);
                        }
                    } else if in_box(x[t], y[t]) && !in_box(x[s], y[s]) {
                        out.push(e as u32);
                    }
                }
            }
        }

        // Preserve selected/highlighted crossings even when both endpoints lie offscreen.
        for &e_u32 in selected_edges {
            let e = e_u32 as usize;
            if !edge_visible.get(e).copied().unwrap_or(false) {
                continue;
            }
            let s = src[e] as usize;
            let t = dst[e] as usize;
            if segment_intersects_box(x[s], y[s], x[t], y[t], min_x, min_y, max_x, max_y) {
                out.push(e_u32);
            }
        }

        out.sort_unstable();
        out.dedup();
    }

    /// Releases grid backing memory (used on view disposal).
    pub fn release_buffers(&mut self) {
        self.cols = 0;
        self.rows = 0;
        self.off = Vec::new();
        self.ids = Vec::new();
        self.edge_off = Vec::new();
        self.edge_entries = Vec::new();
    }

    /// Number of times this grid has been built.
    #[inline]
    pub const fn build_count(&self) -> u64 {
        self.build_count
    }

    /// Approximate retained heap memory in bytes.
    pub fn retained_bytes(&self) -> usize {
        self.off.capacity() * core::mem::size_of::<u32>()
            + self.ids.capacity() * core::mem::size_of::<u32>()
            + self.edge_off.capacity() * core::mem::size_of::<u32>()
            + self.edge_entries.capacity() * core::mem::size_of::<u32>()
    }
}

fn segment_intersects_box(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
) -> bool {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-dx, x0 - xmin),
        (dx, xmax - x0),
        (-dy, y0 - ymin),
        (dy, ymax - y0),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return false;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return false;
                }
                t1 = t1.min(r);
            }
        }
    }
    t0 <= t1
}
