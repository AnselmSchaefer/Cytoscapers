//! Hit testing with a uniform grid over node centres. Cytoscape's findNearestElements visits every
//! element on every pointer move; the grid visits the nodes near the pointer. Same rule for nodes:
//! the circle of radius 4 + 2/zoom (an 8 px node plus a 2 px margin), topmost
//! (latest) node first. Hidden nodes are not in the grid.

use super::graph::{CompactGraph, HIDDEN};

/// Limit random lookups and sorting when a sequential scan is cheaper.
pub(crate) const VIEW_LIMIT: usize = 60_000;

#[derive(Default)]
pub struct CompactGrid {
    x0: f64,
    y0: f64,
    cell: f64,
    cols: usize,
    rows: usize,
    off: Vec<u32>,
    ids: Vec<u32>,
    // Optional for large, settled graphs. Each cell has a contiguous range
    // of incident edges, encoded as edge index * 2 + target-end flag.
    link_off: Vec<u32>,
    links: Vec<u32>,
}

impl CompactGrid {
    /// `class`: the nodes' class bytes come first.
    pub fn build(x: &[f64], y: &[f64], class: &[u8]) -> CompactGrid {
        let n = x.len();
        let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for i in 0..n {
            x0 = x0.min(x[i]);
            x1 = x1.max(x[i]);
            y0 = y0.min(y[i]);
            y1 = y1.max(y[i]);
        }
        if n == 0 {
            return CompactGrid::default();
        }
        // About two nodes per cell, and never smaller than a node.
        let area = ((x1 - x0) * (y1 - y0)).max(1.0);
        let cell = (2.0 * area / n as f64).sqrt().max(8.0);
        let cols = (((x1 - x0) / cell).floor() as usize + 1).max(1);
        let rows = (((y1 - y0) / cell).floor() as usize + 1).max(1);
        let mut g = CompactGrid { x0, y0, cell, cols, rows, off: vec![0; cols * rows + 1], ..CompactGrid::default() };
        let shown = |i: &usize| class[*i] & HIDDEN == 0;
        let mut cell_of = vec![0u32; n];
        for i in (0..n).filter(shown) {
            let c = g.cell_index(x[i], y[i]);
            cell_of[i] = c as u32;
            g.off[c + 1] += 1;
        }
        for k in 0..cols * rows {
            g.off[k + 1] += g.off[k];
        }
        let mut fill = g.off.clone();
        g.ids = vec![0; g.off[cols * rows] as usize];
        for i in (0..n).filter(shown) {
            let c = cell_of[i] as usize;
            g.ids[fill[c] as usize] = i as u32;
            fill[c] += 1;
        }
        g
    }

    /// Share the picking grid and its invalidation on drag, hide and layout.
    /// No link walk on the first wheel event or subsequent changes of scale.
    pub fn with_links(g: &CompactGraph) -> CompactGrid {
        let mut grid = Self::build(&g.x, &g.y, &g.class);
        grid.links.reserve(g.src.len() * 2);
        grid.link_off.reserve(grid.off.len());
        grid.link_off.push(0);
        for cell in grid.off.windows(2) {
            for &id in &grid.ids[cell[0] as usize..cell[1] as usize] {
                for &e in g.incident(id as usize) {
                    if g.class[g.n + e as usize] & HIDDEN == 0 {
                        let incoming = g.src[e as usize] != id;
                        grid.links.push(2 * e + u32::from(incoming));
                    }
                }
            }
            grid.link_off.push(grid.links.len() as u32);
        }
        grid
    }

    /// One contiguous range per grid row, even across many empty cells.
    fn spans<'a>(&'a self, [left, top, right, bottom]: [f64; 4], offsets: &'a [u32])
        -> impl Iterator<Item = (usize, usize)> + Clone + 'a
    {
        let first = self.cell_index(left, top);
        let last = self.cell_index(right, bottom);
        (first / self.cols..=last / self.cols).map(move |row| {
            let at = row * self.cols;
            (offsets[at + first % self.cols] as usize, offsets[at + last % self.cols + 1] as usize)
        })
    }

    /// Keep original draw order. For wide views streaming the coordinate
    /// columns is cheaper than sorting and random lookups.
    pub fn view_nodes(&self, bounds: [f64; 4], limit: usize, out: &mut Vec<u32>) -> bool {
        out.clear();
        if self.ids.is_empty() {
            return true;
        }
        let spans = self.spans(bounds, &self.off);
        if spans.clone().map(|(start, end)| end - start).sum::<usize>() > limit {
            return false;
        }
        for (start, end) in spans {
            out.extend_from_slice(&self.ids[start..end]);
        }
        out.sort_unstable();
        true
    }

    /// Full detail needs the original blend order. Bound the scratch space
    /// and sort cost by counting endpoint entries before gathering any IDs.
    /// A picking-only grid has no link offsets and must fall back to a scan.
    pub(crate) fn detail_links(&self, g: &CompactGraph, bounds: [f64; 4], out: &mut Vec<u32>) -> bool {
        out.clear();
        if self.links.is_empty() {
            return false;
        }
        let count: usize = self.spans(bounds, &self.link_off).map(|(start, end)| end - start).sum();
        if count > VIEW_LIMIT.min(g.ends.len() / 6) {
            return false;
        }
        self.view_links(g, bounds, usize::MAX, out);
        out.sort_unstable();
        true
    }

    /// Return the sampling stride and unique local edges. Cell rows take two
    /// offset lookups each, even if a row contains millions of endpoints.
    pub fn view_links(&self, g: &CompactGraph, bounds: [f64; 4], budget: usize, out: &mut Vec<u32>) -> usize {
        out.clear();
        if self.links.is_empty() {
            return 1;
        }
        let [left, top, right, bottom] = bounds;
        let spans = self.spans(bounds, &self.link_off);
        let count: usize = spans.clone().map(|(start, end)| end - start).sum();
        let stride = count.div_ceil(budget).max(1).next_power_of_two();
        let inside = |x, y| left <= x && x <= right && top <= y && y <= bottom;
        for (start, end) in spans {
            // A stable phase per 1024 entries makes each finer sample a
            // superset of the coarser one. Vary it across the grid to avoid
            // consistently choosing paired targets instead of sources.
            for block in start / stride..end.div_ceil(stride) {
                let base = block * stride;
                let phase = ((base >> 10) as u32).wrapping_mul(0x9e37_79b9).rotate_right(16) as usize;
                let at = base + (phase & (stride - 1));
                if at < start || at >= end {
                    continue;
                }
                let entry = self.links[at];
                let e = entry >> 1;
                let [x0, y0, x1, y1] = g.edge_ends(e as usize);
                // Source owns an edge visible at both ends. Include incoming
                // links with an offscreen source, and self-loops just once.
                if (entry & 1 == 0 && inside(x0, y0))
                    || (entry & 1 != 0 && !inside(x0, y0) && inside(x1, y1))
                {
                    out.push(e);
                }
            }
        }
        stride
    }

    fn cell_index(&self, x: f64, y: f64) -> usize {
        let c = ((x - self.x0) / self.cell).floor().clamp(0.0, (self.cols - 1) as f64) as usize;
        let r = ((y - self.y0) / self.cell).floor().clamp(0.0, (self.rows - 1) as f64) as usize;
        r * self.cols + c
    }

    /// The topmost node whose hit circle contains model point (px, py), or -1.
    pub fn find(&self, x: &[f64], y: &[f64], px: f64, py: f64, zoom: f64) -> i32 {
        if self.ids.is_empty() {
            return -1;
        }
        let r = 4.0 + 2.0 / zoom;
        let cell = |v: f64, o: f64, max: usize| ((v - o) / self.cell).floor().clamp(0.0, (max - 1) as f64) as usize;
        let (c0, c1) = (cell(px - r, self.x0, self.cols), cell(px + r, self.x0, self.cols));
        let (r0, r1) = (cell(py - r, self.y0, self.rows), cell(py + r, self.y0, self.rows));
        let mut best = -1i32;
        for row in r0..=r1 {
            for col in c0..=c1 {
                let k = row * self.cols + col;
                for &i in &self.ids[self.off[k] as usize..self.off[k + 1] as usize] {
                    if (i as i32) > best {
                        let (dx, dy) = (px - x[i as usize], py - y[i as usize]);
                        if dx * dx + dy * dy <= r * r {
                            best = i as i32;
                        }
                    }
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_follows_both_ends_and_filters_hidden_links() {
        let mut g = CompactGraph::new(
            vec![-200., 0., 10., 200.], vec![0.; 4], vec![0; 4],
            vec![0, 1, 2, 0, 1, 1, 1], vec![1, 2, 3, 3, 1, 2, 3],
        );
        g.hide(|_| false, |e| e == 6);
        let grid = CompactGrid::with_links(&g);
        let mut links = Vec::new();
        let mut check = |x, expected: &[u32]| {
            assert_eq!(grid.view_links(&g, [x - 15., -1., x + 15., 1.], 16, &mut links), 1);
            links.sort_unstable();
            assert_eq!(links, expected);
        };
        check(0., &[0, 1, 2, 4, 5]); // incoming, parallel, outgoing, self-loop
        check(-200., &[0, 3]);
        check(200., &[2, 3]);
        check(500., &[]);
        let mut ids = Vec::new();
        assert!(grid.view_nodes([-15., -1., 15., 1.], 2, &mut ids));
        assert_eq!(ids, [1, 2]);
        assert!(!grid.view_nodes([-300., -1., 300., 1.], 2, &mut ids));
        assert!(ids.is_empty());
    }

    #[test]
    fn sampling_depends_on_local_density_and_is_stable() {
        let mut src = vec![0; 2000];
        let mut dst = vec![1; 2000];
        src.push(2);
        dst.push(3);
        let g = CompactGraph::new(vec![0., 5., 200., 205.], vec![0.; 4], vec![0; 4], src, dst);
        let grid = CompactGrid::with_links(&g);
        let mut links = Vec::new();
        let wide = [-50., -1., 250., 1.];
        assert!(grid.view_links(&g, wide, 128, &mut links) > 1);
        assert!(!links.is_empty() && links.len() <= 128);
        let first = links.clone();
        grid.view_links(&g, wide, 128, &mut links);
        assert_eq!(links, first);
        grid.view_links(&g, wide, 256, &mut links);
        assert!(first.iter().all(|e| links.contains(e)));
        assert_eq!(grid.view_links(&g, [190., -1., 220., 1.], 128, &mut links), 1);
        assert_eq!(links, [2000]);
    }

    #[test]
    fn finds_the_topmost_visible_node() {
        let (x, y) = ([0.0, 1.0, 50.0], [0.0, 0.0, 50.0]);
        assert_eq!(CompactGrid::build(&x, &y, &[0, 0, 0]).find(&x, &y, 0.5, 0.0, 1.0), 1);
        assert_eq!(CompactGrid::build(&x, &y, &[0, HIDDEN, 0]).find(&x, &y, 0.5, 0.0, 1.0), 0);
        assert_eq!(CompactGrid::build(&x, &y, &[HIDDEN; 3]).find(&x, &y, 0.5, 0.0, 1.0), -1);
        assert_eq!(CompactGrid::build(&x, &y, &[0; 3]).find(&x, &y, 25.0, 25.0, 1.0), -1);
    }
}
