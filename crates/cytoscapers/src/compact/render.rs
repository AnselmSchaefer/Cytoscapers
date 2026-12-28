//! Software renderer: the whole frame is drawn into one RGBA buffer in Wasm memory and handed to
//! the canvas with a single putImageData. Antialiased by area coverage: 1-unit grey links under
//! 8-unit discs, nodes in index order, faded elements nearly transparent, plus arrowheads, curved
//! and looping links, marks for selected and pinned nodes, and a size that follows the window.

use super::graph::{CompactGraph, CompactPick, CompactShape, FADED, HIDDEN, NODE_RADIUS, PINNED};
use super::hit::{CompactGrid, VIEW_LIMIT};

const BG: u32 = 0xffffff;
const LINK: u32 = 0xb4b4b4;
/// Arrowheads need nodes of at least this radius on screen, and not too many edges to matter.
const ARROW_RADIUS: f64 = 2.5;
const ARROW_EDGES: usize = 20_000;
const RING: u32 = 0x1d1d1f;
const LINK_WIDTH: f64 = 1.0;
/// Nodes never get smaller than this on screen, so the colours of a large graph stay visible.
const MIN_RADIUS: f64 = 0.6;
/// The most of the drawing's area that links may cover on average, seen from afar.
const LINK_INK: f64 = 0.35;

/// Base opacity factor and bounding-box area from the graph's edge ink (independent of zoom `k`).
fn link_ink_stats(g: &CompactGraph) -> (f64, f64) {
    let stride = if g.ends.len() > 1_250_000 { (g.ends.len() / 1_250_000).max(1) } else { 1 };
    let (mut ink, mut x, mut y) = (0.0, (f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
    for e in (0..g.ends.len()).step_by(stride) {
        let [x0, y0, x1, y1] = g.edge_ends(e);
        ink += ((x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0)).sqrt() * LINK_WIDTH;
        x = (x.0.min(x0).min(x1), x.1.max(x0).max(x1));
        y = (y.0.min(y0).min(y1), y.1.max(y0).max(y1));
    }
    ink *= stride as f64;
    let area = ((x.1 - x.0) * (y.1 - y.0)).max(1.0);
    (LINK_INK * area / ink.max(1.0), area)
}

#[inline]
fn opacity(class: u8) -> f64 {
    if class & FADED != 0 { 0.12 } else { 1.0 }
}

/// One aligned 128-bit vector per pixel, with coverage in the fourth lane.
#[derive(Clone, Copy, Default)]
#[repr(C, align(16))]
struct Coverage([f32; 4]);

impl Coverage {
    #[inline(always)]
    fn add(&mut self, rgb: [f32; 3], weight: f32) {
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use std::arch::wasm32::*;
            let color = f32x4(rgb[0], rgb[1], rgb[2], 1.0);
            let delta = f32x4_mul(color, f32x4_splat(weight));
            // SAFETY: this exclusive reference covers exactly four initialized f32 values.
            let p = self.0.as_mut_ptr().cast::<v128>();
            unsafe { v128_store(p, f32x4_add(v128_load(p), delta)) }
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
        {
            for (c, v) in self.0.iter_mut().zip(rgb) {
                *c += v * weight;
            }
            self.0[3] += weight;
        }
    }
}

pub struct CompactFrame {
    /// Size in pixels.
    pub w: usize,
    pub h: usize,
    /// One 0xAABBGGRR word per pixel (RGBA bytes in memory order on little-endian Wasm).
    pub pix: Vec<u32>,
    /// Edge pass: how much of the background still shows through, 65535 = all, on a grid with a
    /// PAD-pixel border so the clipped fast path needs no per-pixel bounds test. Every edge has
    /// the same colour, so stacking them is one multiply per pixel here and one composite at the
    /// end, which equals blending each edge in turn.
    trans: Vec<u16>,
    /// The same for the fast path of lines steeper than 45 degrees, stored transposed (column
    /// after column) so they too walk memory in order instead of jumping a row per pixel. The
    /// composite multiplies the two, which is exact because attenuation commutes.
    trans_t: Vec<u16>,
    /// Sub-pixel node pass: per pixel the summed coverage-weighted colour and summed coverage.
    /// Discs below a pixel are far too faint for 8-bit source-over (at 1M nodes one adds about
    /// 1% of a pixel, which rounds away), so they are summed in floats and resolved once.
    acc: Vec<Coverage>,
    /// The background with the edges composited, and what it was drawn for: (zoom, pan x, pan y,
    /// CompactGraph::edge_version). Node-only changes start from it.
    base: Vec<u32>,
    base_key: Option<(f64, f64, f64, u64)>,
    /// Cached `(edge_version, link_ink_base, bbox_area)`.
    ink_cache: Option<(u64, f64, f64)>,
    /// Scratch space shared by wheel previews and settled redraws.
    points: Vec<(f64, f64)>,
    view_links: Vec<u32>,
    view_nodes: Vec<u32>,
    pub zoom_stride: usize,
}

const PAD: usize = 4;
/// Edge alpha is fixed point in 0..=ONE (16 bits), fine enough for 0.01 px lines at 1M nodes.
const ONE: f64 = 65536.0;

/// transmittance *= 1 - a, with a in 0..=65536 (65535 * 65536 still fits a u32).
#[inline(always)]
fn attenuate(t: &mut u16, a: u32) {
    *t -= ((*t as u32 * a) >> 16) as u16;
}

impl CompactFrame {
    pub fn new(w: usize, h: usize) -> CompactFrame {
        let (n, padded) = (w * h, (w + 2 * PAD) * (h + 2 * PAD));
        CompactFrame {
            w,
            h,
            pix: vec![0; n],
            trans: vec![u16::MAX; padded],
            trans_t: vec![u16::MAX; padded],
            acc: vec![Coverage::default(); n],
            base: vec![0; n],
            base_key: None,
            ink_cache: None,
            points: Vec::with_capacity(15),
            view_links: Vec::new(),
            view_nodes: Vec::new(),
            zoom_stride: 1,
        }
    }

    /// The size of the padded grids.
    #[inline(always)]
    fn padded(&self) -> (usize, usize) {
        (self.w + 2 * PAD, self.h + 2 * PAD)
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: u32 has no padding; the slice covers exactly the vector's bytes.
        unsafe { std::slice::from_raw_parts(self.pix.as_ptr() as *const u8, self.pix.len() * 4) }
    }

    #[inline]
    fn blend(&mut self, x: i64, y: i64, rgb: u32, a: f64) {
        if a > 0.0 {
            self.blend256(x, y, rgb, (a.min(1.0) * 256.0) as u32);
        }
    }

    /// Source-over with an integer alpha in 0..=256.
    #[inline]
    fn blend256(&mut self, x: i64, y: i64, rgb: u32, a: u32) {
        if a == 0 || x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let p = &mut self.pix[y as usize * self.w + x as usize];
        let d = *p;
        let mix = |s: u32, d: u32| (d * (256 - a) + s * a) >> 8;
        let r = mix((rgb >> 16) & 255, d & 255);
        let g = mix((rgb >> 8) & 255, (d >> 8) & 255);
        let b = mix(rgb & 255, (d >> 16) & 255);
        *p = 0xff00_0000 | (b << 16) | (g << 8) | r;
    }

    /// Edge coverage with a fixed-point alpha in 0..=65536 (see `ONE`).
    #[inline]
    fn cover(&mut self, x: i64, y: i64, a: u32) {
        let (x, y) = (x + PAD as i64, y + PAD as i64);
        let (tw, th) = self.padded();
        if a == 0 || x < 0 || y < 0 || x >= tw as i64 || y >= th as i64 {
            return;
        }
        attenuate(&mut self.trans[y as usize * tw + x as usize], a.min(65536));
    }

    /// Draws the graph at zoom `k` and pan (`ox`, `oy`): screen = model * k + offset.
    pub fn draw(&mut self, g: &CompactGraph, k: f64, ox: f64, oy: f64) {
        self.draw_with_grid(g, None, k, ox, oy);
    }

    /// The grid must match the graph's positions and visibility.
    pub fn draw_with_grid(&mut self, g: &CompactGraph, grid: Option<&CompactGrid>, k: f64, ox: f64, oy: f64) {
        let key = Some((k, ox, oy, g.edge_version));
        if self.base_key != key {
            self.draw_edges::<false>(g, k, ox, oy, grid);
            self.base_key = key;
        }
        self.pix.copy_from_slice(&self.base);
        self.visible_nodes::<false>(g, grid, k, ox, oy);
    }

    /// Draw at the actual camera scale throughout a wheel gesture. Keep this
    /// layer out of the full-detail cache, even if the gesture returns to fit.
    pub fn draw_zoom(&mut self, g: &CompactGraph, grid: &CompactGrid, k: f64, ox: f64, oy: f64) {
        self.base_key = None;
        self.draw_edges::<true>(g, k, ox, oy, Some(grid));
        // Both buffers are owned by this frame. The next settled draw
        // rebuilds the invalidated edge layer before reading it.
        std::mem::swap(&mut self.pix, &mut self.base);
        self.visible_nodes::<true>(g, Some(grid), k, ox, oy);
    }

    fn visible_nodes<const MOVING: bool>(&mut self, g: &CompactGraph, grid: Option<&CompactGrid>, k: f64, ox: f64, oy: f64) {
        let pad = (NODE_RADIUS * k).max(MIN_RADIUS) + 1.0;
        let bounds = [
            (-ox - pad) / k, (-oy - pad) / k,
            (self.w as f64 - ox + pad) / k, (self.h as f64 - oy + pad) / k,
        ];
        let mut nodes = std::mem::take(&mut self.view_nodes);
        let limit = VIEW_LIMIT.min(g.n / 6);
        nodes.clear();
        if grid.is_some() {
            nodes.reserve_exact(limit);
        }
        if grid.is_some_and(|grid| grid.view_nodes(bounds, limit, &mut nodes)) {
            self.draw_nodes::<MOVING>(g, k, ox, oy, nodes.iter().map(|&id| id as usize));
        } else if MOVING && g.n > 200_000 {
            // Wide gesture on very large graphs: stride dots so 1x zoom/pan previews stay interactive.
            let stride = (g.n / 150_000).max(1);
            let selected = match g.selected {
                Some(CompactPick::Node(i)) => Some(i),
                _ => None,
            };
            self.draw_nodes::<MOVING>(
                g,
                k,
                ox,
                oy,
                (0..g.n).step_by(stride).chain(selected.into_iter().filter(|&i| i % stride != 0)),
            );
        } else if !MOVING && g.n > 1_000_000 {
            // Above 1M nodes, a full 1x overview oversamples every pixel many times; stride to ~1M
            // evenly spaced nodes while keeping <=1M graphs bit-for-bit exact and zoomed views exact.
            let stride = (g.n / 1_000_000).max(1);
            let selected = match g.selected {
                Some(CompactPick::Node(i)) => Some(i),
                _ => None,
            };
            self.draw_nodes::<MOVING>(
                g,
                k,
                ox,
                oy,
                (0..g.n).step_by(stride).chain(selected.into_iter().filter(|&i| i % stride != 0)),
            );
        } else {
            self.draw_nodes::<MOVING>(g, k, ox, oy, 0..g.n);
        }
        self.view_nodes = nodes;
    }

    pub fn zoom_link_count(&self) -> usize {
        self.view_links.len()
    }

    fn zoom_dots(&mut self, g: &CompactGraph, k: f64, ox: f64, oy: f64, ids: impl Iterator<Item = usize>) {
        // At overview scale a subpixel disc covers roughly one pixel.
        for i in ids {
            let x = g.x[i] * k + ox;
            let y = g.y[i] * k + oy;
            if x >= 0.0 && x < self.w as f64 && y >= 0.0 && y < self.h as f64 && g.class[i] & HIDDEN == 0 {
                // Coordinates are already clipped. Blend red and blue in
                // parallel, with a byte between them to hold the carry.
                let a: u32 = if g.class[i] & FADED == 0 { 173 } else { 32 };
                let p = &mut self.pix[y as usize * self.w + x as usize];
                let rgb = g.color[i].swap_bytes() >> 8;
                let mix = |mask: u32| (((*p & mask) * (256 - a) + (rgb & mask) * a) >> 8) & mask;
                *p = 0xff00_0000u32 | mix(0xff00ff) | mix(0x00ff00);
            }
        }
    }

    /// The edge layer, composited over the background into `base`.
    fn draw_edges<const MOVING: bool>(&mut self, g: &CompactGraph, k: f64, ox: f64, oy: f64, grid: Option<&CompactGrid>) {
        self.trans.fill(u16::MAX);
        self.trans_t.fill(u16::MAX);
        let n = g.n;
        let width = LINK_WIDTH * k;
        // Model-space viewport bounds for fast off-screen rejection and flyover edge detection.
        let inv_k = 1.0 / k;
        let margin = (width * 2.5 + 1.0) * inv_k;
        let (vx0, vy0) = (-ox * inv_k - margin, -oy * inv_k - margin);
        let (vx1, vy1) = ((self.w as f64 - ox) * inv_k + margin, (self.h as f64 - oy) * inv_k + margin);
        let dense_large = g.ends.len() > 10_000;
        let (mut local_solid, mut flyover_solid) = if g.ends.len() > 1_000 {
            let (base, graph_area) = match self.ink_cache {
                Some((ver, b, a)) if ver == g.edge_version => (b, a),
                _ => {
                    let (b, a) = link_ink_stats(g);
                    self.ink_cache = Some((g.edge_version, b, a));
                    (b, a)
                }
            };
            if dense_large {
                let view_area = ((vx1 - vx0).max(0.0) * (vy1 - vy0).max(0.0)).max(1.0);
                let view_frac = (view_area / graph_area).clamp(0.0, 1.0);
                // Smoothly fade out "flyover" edges (neither endpoint on screen) when zoomed into
                // a large graph so off-screen crossings do not turn the canvas into a grey wall.
                let flyover_fade = ((view_frac - 0.08) / 0.42).clamp(0.0, 1.0);
                let flyover = (base * flyover_fade).min(1.0);
                // Edges attached to visible nodes grow clearer as the viewport narrows.
                let local = (base / view_frac.sqrt().max(0.02)).min(0.75).max(base.min(1.0));
                (local, flyover)
            } else {
                let s = base.max(k).min(1.0);
                (s, s)
            }
        } else {
            (1.0, 1.0)
        };
        let has_selection = g.selected.is_some();
        let straight = g.all_straight() || NODE_RADIUS * k < 1.5;
        let picked = match g.selected {
            Some(CompactPick::Edge(e)) => e,
            _ => usize::MAX,
        };
        let in_view = |x: f64, y: f64| x >= vx0 && x <= vx1 && y >= vy0 && y <= vy1;
        let mut points = std::mem::take(&mut self.points);
        let mut local = std::mem::take(&mut self.view_links);
        local.clear();
        if grid.is_some() {
            local.reserve_exact(VIEW_LIMIT.min(g.ends.len()));
        }
        let mut sample_width = width;
        // When flyovers are fully transparent, every contributing edge
        // has an endpoint inside these bounds. Keep selected flyovers and
        // wide views on the streaming path. Never sample settled frames.
        let bounds = [vx0, vy0, vx1, vy1];
        let indexed = !MOVING && dense_large && !has_selection && flyover_solid == 0.0
            && grid.is_some_and(|grid| grid.detail_links(g, bounds, &mut local));
        if MOVING {
            let grid = grid.expect("wheel preview needs a grid");
            // Thin lines cost less per frame at overview scale. Compensate
            // for skipped ink so the graph stays connected as density grows.
            let budget = if width < 0.07 { 12_288 } else { 8_192 };
            let stride = grid.view_links(g, bounds, budget, &mut local);
            self.zoom_stride = stride;
            if stride > 1 {
                sample_width = width.max((width * stride as f64).min(0.18));
                local_solid = (local_solid * stride as f64 * width / sample_width).min(1.0);
            }
            // Draw highlights once, independent of sampling and flyover culling.
            if let Some(pick) = g.selected {
                local.retain(|&e| g.class[n + e as usize] & FADED != 0);
                match pick {
                    CompactPick::Node(i) => local.extend_from_slice(g.incident(i)),
                    CompactPick::Edge(e) => local.push(e as u32),
                }
            }
        }
        let full = if MOVING || indexed { 0 } else { g.ends.len() };
        let overview_stride = if full > 1_250_000 { (full / 1_250_000).max(1) } else { 1 };
        if overview_stride > 1 {
            sample_width = width.max((width * overview_stride as f64).min(0.18));
            let boost = overview_stride as f64 * width / sample_width;
            local_solid = (local_solid * boost).min(1.0);
            flyover_solid = (flyover_solid * boost).min(1.0);
            if let Some(pick) = g.selected {
                match pick {
                    CompactPick::Node(i) => local.extend(g.incident(i).iter().copied().filter(|&e| (e as usize) % overview_stride != 0)),
                    CompactPick::Edge(e) if e % overview_stride != 0 => local.push(e as u32),
                    _ => {}
                }
            }
        }
        for e in (0..full).step_by(overview_stride).chain(local.iter().map(|&e| e as usize)) {
            let [x0, y0, x1, y1] = g.edge_ends(e);
            let class = g.class[n + e];
            if class & HIDDEN != 0 {
                continue;
            }
            let highlighted = has_selection && (class & FADED == 0);
            let width = if e == picked { width * 2.5 } else if highlighted { width } else { sample_width };
            if straight {
                if (x0 < vx0 && x1 < vx0) || (x0 > vx1 && x1 > vx1) || (y0 < vy0 && y1 < vy0) || (y0 > vy1 && y1 > vy1) {
                    continue;
                }
                let a = if highlighted {
                    1.0
                } else {
                    let s = if !dense_large || in_view(x0, y0) || in_view(x1, y1) { local_solid } else { flyover_solid };
                    if s <= 0.0 {
                        continue;
                    }
                    s * opacity(class)
                };
                self.line(x0 * k + ox, y0 * k + oy, x1 * k + ox, y1 * k + oy, width, a);
                continue;
            }
            let a = if highlighted {
                1.0
            } else {
                let s = if !dense_large || in_view(x0, y0) || in_view(x1, y1) { local_solid } else { flyover_solid };
                if s <= 0.0 {
                    continue;
                }
                s * opacity(class)
            };
            if g.shape(e) == CompactShape::Line {
                if (x0 < vx0 && x1 < vx0) || (x0 > vx1 && x1 > vx1) || (y0 < vy0 && y1 < vy0) || (y0 > vy1 && y1 > vy1) {
                    continue;
                }
                self.line(x0 * k + ox, y0 * k + oy, x1 * k + ox, y1 * k + oy, width, a);
            } else {
                g.polyline(e, &mut points);
                for p in points.windows(2) {
                    self.line(p[0].0 * k + ox, p[0].1 * k + oy, p[1].0 * k + ox, p[1].1 * k + oy, width, a);
                }
            }
        }
        self.points = points;
        if !MOVING {
            local.clear();
        }
        self.view_links = local;
        if !MOVING && NODE_RADIUS * k >= ARROW_RADIUS && g.ends.len() <= ARROW_EDGES {
            for (e, &class) in g.class[n..].iter().enumerate() {
                if class & HIDDEN != 0 {
                    continue;
                }
                let [x0, y0, x1, y1] = g.edge_ends(e);
                // Where the link comes from, as seen from its target.
                let (fx, fy) = match g.shape(e) {
                    CompactShape::Line => (x0, y0),
                    CompactShape::Curve(cx, cy) => (cx, cy),
                    CompactShape::Loop(cx, cy, r) => (cx - r * 0.8, cy + r * 0.6),
                };
                if (x1 - fx).hypot(y1 - fy) > NODE_RADIUS * if x0 == x1 && y0 == y1 { 1.0 } else { 3.0 } {
                    self.arrow(fx * k + ox, fy * k + oy, x1 * k + ox, y1 * k + oy, k, opacity(class));
                }
            }
        }
        let (bg_gray, ln_gray) = (BG & 255, LINK & 255);
        let diff_gray = bg_gray - ln_gray;
        let (w, (tw, th)) = (self.w, self.padded());
        for (y, row) in self.base.chunks_exact_mut(w).enumerate() {
            let at = (y + PAD) * tw + PAD;
            let y_pad = y + PAD;
            for (x, (p, &t)) in row.iter_mut().zip(&self.trans[at..at + w]).enumerate() {
                let tt = self.trans_t[(x + PAD) * th + y_pad];
                if t == u16::MAX && tt == u16::MAX {
                    *p = 0xff00_0000 | (bg_gray << 16) | (bg_gray << 8) | bg_gray;
                } else {
                    let combined = (t as u32 * tt as u32) / 65535;
                    let v = (ln_gray * 65535 + diff_gray * combined) / 65535;
                    *p = 0xff00_0000 | (v << 16) | (v << 8) | v;
                }
            }
        }
    }

    fn draw_nodes<const MOVING: bool>(&mut self, g: &CompactGraph, k: f64, ox: f64, oy: f64, ids: impl Iterator<Item = usize>) {
        let r = (NODE_RADIUS * k).max(MIN_RADIUS);
        if r < 0.7 {
            if MOVING && g.n > 100_000 {
                self.zoom_dots(g, k, ox, oy, ids);
            } else {
                self.splat_nodes(g, k, ox, oy, r, ids);
            }
            return;
        }
        let inv_k = 1.0 / k;
        let pad = (r + 1.0) * inv_k;
        let (vx0, vy0) = (-ox * inv_k - pad, -oy * inv_k - pad);
        let (vx1, vy1) = ((self.w as f64 - ox) * inv_k + pad, (self.h as f64 - oy) * inv_k + pad);
        for i in ids {
            let (gx, gy) = (g.x[i], g.y[i]);
            if gx < vx0 || gx > vx1 || gy < vy0 || gy > vy1 || g.class[i] & HIDDEN != 0 {
                continue;
            }
            let (cx, cy) = (gx * k + ox, gy * k + oy);
            if g.selected == Some(CompactPick::Node(i)) {
                self.disc(cx, cy, r + 2.5, RING, 1.0);
            }
            self.disc(cx, cy, r, g.color[i], opacity(g.class[i]));
            if g.class[i] & PINNED != 0 && r >= 3.0 {
                self.disc(cx, cy, r * 0.35, BG, opacity(g.class[i]));
            }
        }
    }

    /// Two strokes from the edge of the target node back along the line.
    fn arrow(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, k: f64, a: f64) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = dx.hypot(dy);
        let r = NODE_RADIUS * k;
        let (ux, uy) = (dx / len, dy / len);
        let (tx, ty) = (x1 - ux * r, y1 - uy * r);
        let size = (r * 0.9).min(9.0);
        for side in [0.45, -0.45] {
            let (wx, wy) = (ux + uy * side, uy - ux * side);
            self.line(tx, ty, tx - wx * size, ty - wy * size, LINK_WIDTH * k * 1.2, a);
        }
    }

    /// Discs below a pixel: each node's area is splatted bilinearly (smooth when moving) into
    /// float sums, then every touched pixel gets the mean colour at coverage 1 - e^-sum. For
    /// faint overlapping marks that equals source-over in any order, which is what lets the sums
    /// replace the per-node blend.
    fn splat_nodes(&mut self, g: &CompactGraph, k: f64, ox: f64, oy: f64, r: f64, ids: impl Iterator<Item = usize>) {
        self.acc.fill(Coverage::default());
        let area = (std::f64::consts::PI * r * r) as f32;
        for i in ids {
            let (fx, fy) = ((g.x[i] * k + ox - 0.5) as f32, (g.y[i] * k + oy - 0.5) as f32);
            let outside = !(-1.0..self.w as f32).contains(&fx) || !(-1.0..self.h as f32).contains(&fy);
            if outside || g.class[i] & HIDDEN != 0 {
                continue;
            }
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let a = area * opacity(g.class[i]) as f32;
            let c = g.color[i];
            let rgb = [((c >> 16) & 255) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32];
            for (dx, dy, w) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
                let (x, y) = (x0 + dx, y0 + dy);
                if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
                    continue;
                }
                let s = &mut self.acc[y as usize * self.w + x as usize];
                s.add(rgb, a * w);
            }
        }
        for (p, Coverage(s)) in self.pix.iter_mut().zip(&self.acc) {
            if s[3] <= 0.0 {
                continue;
            }
            let cover = 1.0 - (-s[3]).exp();
            let (keep, take) = (1.0 - cover, cover / s[3]);
            let d = *p;
            let mix = |i: usize, d: u32| (d as f32 * keep + s[i] * take + 0.5) as u32;
            *p = 0xff00_0000 | (mix(2, (d >> 16) & 255) << 16) | (mix(1, (d >> 8) & 255) << 8) | mix(0, d & 255);
        }
    }

    /// A disc of radius `r` px (r >= 0.7): each pixel gets the coverage of a one-pixel ramp
    /// across the edge.
    fn disc(&mut self, cx: f64, cy: f64, r: f64, rgb: u32, a: f64) {
        let (ylo, yhi) = ((cy - r - 0.5).floor().max(0.0) as i64, (cy + r + 0.5).ceil().min(self.h as f64 - 1.0) as i64);
        let (xlo, xhi) = ((cx - r - 0.5).floor().max(0.0) as i64, (cx + r + 0.5).ceil().min(self.w as f64 - 1.0) as i64);
        for y in ylo..=yhi {
            let dy = y as f64 + 0.5 - cy;
            for x in xlo..=xhi {
                let dx = x as f64 + 0.5 - cx;
                let cov = (r + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, rgb, cov * a);
                }
            }
        }
    }

    /// A line `w` px wide, clipped to the frame. Walks the major axis one pixel column (or row) at a
    /// time; each pixel gets the length of its overlap with the line's cross-section, so a 0.07 px
    /// line at a far zoom comes out as a faint 7% grey, the way a canvas draws it.
    fn line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, w: f64, a: f64) {
        let (fw, fh) = (self.w as f64, self.h as f64);
        let inside = |x: f64, y: f64| (0.0..=fw).contains(&x) && (0.0..=fh).contains(&y);
        let (x0, y0, x1, y1) = if inside(x0, y0) && inside(x1, y1) {
            (x0, y0, x1, y1)
        } else {
            let Some(c) = clip((x0, y0, x1, y1), w, fw, fh) else { return };
            c
        };
        let (dx, dy) = (x1 - x0, y1 - y0);
        if dx.abs() >= dy.abs() {
            self.span(x0, y0, x1, y1, w, a, false);
        } else {
            self.span(y0, x0, y1, x1, w, a, true);
        }
    }

    /// Major axis u, minor axis v (`swap`: u is y).
    #[allow(clippy::too_many_arguments)]
    fn span(&mut self, u0: f64, v0: f64, u1: f64, v1: f64, w: f64, a: f64, swap: bool) {
        let (u0, v0, u1, v1) = if u0 <= u1 { (u0, v0, u1, v1) } else { (u1, v1, u0, v0) };
        let len = u1 - u0;
        let slope = if len > 0.0 { (v1 - v0) / len } else { 0.0 };
        let thick = w * (1.0 + slope * slope).sqrt();
        let (ulo, uhi) = (u0.floor() as i64, u1.floor() as i64);
        if thick > 1.0 || uhi - ulo < 2 {
            for u in ulo..=uhi {
                self.column(u, u0, v0, u1, len, slope, thick * 0.5, a, swap);
            }
            return;
        }
        // Sub-pixel lines (the usual case zoomed out): each interior column splits the line's
        // coverage between the two rows nearest its centre (Wu's method), in 16.16 fixed point on
        // the padded grid. Clipping keeps v within 2 px of the frame, inside the PAD border, so
        // the only test left is the slice bound.
        let total = thick * a * ONE;
        if total >= 1.0 {
            let total = total as u32;
            let vc = ((v0 + slope * (ulo as f64 + 1.5 - u0) - 0.5 + PAD as f64) * ONE) as i64;
            let step = (slope * ONE).round() as i64;
            let us = (ulo + 1 + PAD as i64) as usize..(uhi + PAD as i64) as usize;
            let (tw, th) = self.padded();
            if swap {
                wu(&mut self.trans_t, th, us, vc, step, total);
            } else {
                wu(&mut self.trans, tw, us, vc, step, total);
            }
        }
        // The two end columns are partial: the same split, scaled by the length inside them.
        for u in [ulo, uhi] {
            let (cl, cr) = ((u as f64).max(u0), (u as f64 + 1.0).min(u1));
            let vc = v0 + slope * ((cl + cr) * 0.5 - u0) - 0.5;
            let (j, f) = (vc.floor(), vc - vc.floor());
            let (part, j) = (total * (cr - cl).max(0.0), j as i64);
            let (lo, hi) = ((part * (1.0 - f)) as u32, (part * f) as u32);
            if swap {
                self.cover(j, u, lo);
                self.cover(j + 1, u, hi);
            } else {
                self.cover(u, j, lo);
                self.cover(u, j + 1, hi);
            }
        }
    }

    /// One major-axis column of a line, by exact overlap of each pixel with the line's
    /// cross-section (end columns are partial).
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn column(&mut self, u: i64, u0: f64, v0: f64, u1: f64, len: f64, slope: f64, half: f64, a: f64, swap: bool) {
        let (cl, cr) = ((u as f64).max(u0), (u as f64 + 1.0).min(u1));
        let frac = if len > 0.0 { (cr - cl).max(0.0) } else { 1.0 };
        if frac <= 0.0 {
            return;
        }
        let vc = v0 + slope * ((cl + cr) * 0.5 - u0);
        let (top, bot) = (vc - half, vc + half);
        for v in top.floor() as i64..=bot.floor() as i64 {
            let cov = (bot.min(v as f64 + 1.0) - top.max(v as f64)).clamp(0.0, 1.0) * frac;
            let a = (cov * a * ONE) as u32;
            if swap {
                self.cover(v, u, a);
            } else {
                self.cover(u, v, a);
            }
        }
    }
}

/// Wu's inner loop on a padded grid whose major axis is contiguous: rows of `stride` cells,
/// minor coordinate `vc` in 16.16 fixed point (row index), major coordinate `us` (cell in row).
/// Clipping keeps the minor coordinate within 2 px of the frame, inside the PAD border, so the
/// only test left is the slice bound.
#[inline(always)]
fn wu(t: &mut [u16], stride: usize, us: std::ops::Range<usize>, mut vc: i64, step: i64, total: u32) {
    for u in us {
        let j = (vc >> 16) as usize;
        let hi = (total * (vc & 0xffff) as u32) >> 16;
        let at = j.wrapping_mul(stride).wrapping_add(u);
        if at.wrapping_add(stride) < t.len() {
            attenuate(&mut t[at], total - hi);
            attenuate(&mut t[at + stride], hi);
        }
        vc += step;
    }
}

/// Liang-Barsky clip to the frame plus a margin of the line width.
fn clip((x0, y0, x1, y1): (f64, f64, f64, f64), w: f64, fw: f64, fh: f64) -> Option<(f64, f64, f64, f64)> {
    let m = w + 1.0;
    let (xmin, ymin, xmax, ymax) = (-m, -m, fw + m, fh + m);
    let (dx, dy) = (x1 - x0, y1 - y0);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, x0 - xmin), (dx, xmax - x0), (-dy, y0 - ymin), (dy, ymax - y0)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    Some((x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 1200;
    const H: usize = 680;

    fn pixel(f: &CompactFrame, x: usize, y: usize) -> u32 {
        let p = f.pix[y * f.w + x];
        (p & 255) << 16 | (p >> 8 & 255) << 8 | (p >> 16 & 255)
    }

    #[test]
    fn draws_nodes_links_and_an_arrow_at_the_target() {
        let g = CompactGraph::new(vec![0.0, 100.0], vec![0.0, 0.0], vec![0xff0000, 0x0000ff], vec![0], vec![1]);
        let mut f = CompactFrame::new(W, H);
        f.draw(&g, 2.0, 100.0, 100.5);
        assert_eq!((pixel(&f, 100, 100), pixel(&f, 300, 100)), (0xff0000, 0x0000ff));
        assert_eq!((pixel(&f, 200, 100), pixel(&f, 200, 200)), (LINK, BG));
        // Off the line, just before the target and just after the source.
        assert_ne!(pixel(&f, 286, 102), BG);
        assert_eq!(pixel(&f, 114, 102), BG);
    }

    #[test]
    fn hidden_curved_looping_and_pinned() {
        // 0 => 1 twice, and a loop at 1.
        let mut g = CompactGraph::new(vec![0.0, 100.0], vec![0.0; 2], vec![0xff0000, 0x0000ff], vec![0, 0, 1], vec![1, 1, 1]);
        g.class[0] |= PINNED;
        let (mut f, k, ox, oy) = (CompactFrame::new(400, 300), 2.0, 100.0, 100.5);
        let at = |f: &CompactFrame, (x, y): (f64, f64)| {
            let p = f.pix[(y * k + oy) as usize * 400 + (x * k + ox) as usize];
            (p & 255) << 16 | (p >> 8 & 255) << 8 | (p >> 16 & 255)
        };
        f.draw(&g, k, ox, oy);
        // Both curves and the loop are there, nothing between the curves, and the pinned node has its dot.
        for e in 0..3 {
            assert_ne!(at(&f, g.middle(e)), BG, "edge {e}");
        }
        assert_eq!((at(&f, (50.0, 0.0)), at(&f, (0.0, 0.0)), at(&f, (2.5, 0.0))), (BG, BG, 0xff0000));
        g.hide(|i| i == 1, |_| false);
        f.draw(&g, k, ox, oy);
        assert!((0..3).all(|e| at(&f, g.middle(e)) == BG) && at(&f, (100.0, 0.0)) == BG);
    }

    #[test]
    fn dense_zoom_suppresses_flyover_edges_and_keeps_local_and_selected() {
        // 10,005 edges: 10,003 long off-screen flyover edges crossing through (0, 0), plus 1 local
        // edge touching a visible node at (0, 0), plus 1 selected flyover edge.
        let (mut x, mut y) = (vec![-10_000.0, 10_000.0, 0.0, 50.0], vec![0.0, 0.0, 20.0, 20.0]);
        x.extend([-10_000.0, 10_000.0]);
        y.extend([-20.0, -20.0]);
        let mut src = vec![0u32; 10_003];
        let mut dst = vec![1u32; 10_003];
        src.push(2);
        dst.push(3);
        src.push(4);
        dst.push(5);
        let mut g = CompactGraph::new(x, y, vec![0x4c78a8; 6], src, dst);
        let mut f = CompactFrame::new(400, 300);
        // Zoomed in around (0, 0) (tiny fraction of the 20,000-unit graph).
        f.draw(&g, 2.0, 200.0, 150.5);
        // Flyover band at y=0 (canvas y=150) stays clean white background; local edge at y=20 (canvas y=190) is drawn.
        let at = |f: &CompactFrame, px: usize, py: usize| {
            let p = f.pix[py * 400 + px];
            (p & 255) << 16 | (p >> 8 & 255) << 8 | (p >> 16 & 255)
        };
        assert_eq!(at(&f, 200, 150), BG, "flyover edges should be suppressed when zoomed in");
        assert_ne!(at(&f, 250, 190), BG, "local edge touching visible node should still draw");
        let full = f.pix.clone();
        let grid = CompactGrid::with_links(&g);
        let mut indexed = CompactFrame::new(400, 300);
        indexed.draw_with_grid(&g, Some(&grid), 2.0, 200.0, 150.5);
        assert!(indexed.pix == full);
        f.draw_zoom(&g, &CompactGrid::with_links(&g), 2.0, 200.0, 150.5);
        assert_eq!(f.view_links, [10_003]);
        assert_ne!(at(&f, 250, 190), BG);
        assert_eq!(at(&f, 200, 150), BG);
        f.draw(&g, 2.0, 200.0, 150.5);
        assert!(f.pix == full, "a preview must never poison the edge cache");
        // Selecting the flyover edge at y=-20 (canvas y=110) draws it clearly despite both ends being off-screen.
        g.select(Some(CompactPick::Edge(10_004)));
        f.draw(&g, 2.0, 200.0, 150.5);
        assert_eq!(at(&f, 200, 110), LINK, "selected edge should draw at full opacity");
        indexed.draw_with_grid(&g, Some(&grid), 2.0, 200.0, 150.5);
        assert!(indexed.pix == f.pix, "selected flyovers must survive grid reuse");
        f.draw_zoom(&g, &CompactGrid::with_links(&g), 2.0, 200.0, 150.5);
        assert_eq!(at(&f, 200, 110), LINK);
        assert_eq!(f.view_links, [10_003, 10_004], "keep local context with selection");
        g.select(Some(CompactPick::Node(2)));
        f.draw_zoom(&g, &CompactGrid::with_links(&g), 2.0, 200.0, 150.5);
        assert_eq!(f.view_links, [10_003], "do not double draw the selected node's links");
    }

    #[test]
    fn zoom_plots_subpixel_nodes_at_camera_scale_and_respects_visibility() {
        let n = 100_001;
        let mut x = vec![-500.0; n];
        x[..3].copy_from_slice(&[0., 10., 20.]);
        let mut g = CompactGraph::new(x, vec![0.; n], vec![0; n], vec![], vec![]);
        g.class[1] = HIDDEN;
        g.class[2] = FADED;
        let mut f = CompactFrame::new(10, 10);
        f.draw_zoom(&g, &CompactGrid::with_links(&g), 0.1, 3., 5.);
        assert_eq!(pixel(&f, 4, 5), BG);
        assert!(pixel(&f, 3, 5) < pixel(&f, 5, 5) && pixel(&f, 5, 5) < BG);
    }

    #[test]
    fn indexed_detail_matches_streaming_after_preview_and_hide() {
        // Sparse centre with two coincident nodes, a loop and parallel links.
        // The large exterior ring keeps flyover opacity at zero when zoomed in.
        let n = 12_000;
        let mut x = vec![0., 0., 12., -15.];
        let mut y = vec![0., 0., 2., -2.];
        for i in 4..n {
            let angle = std::f64::consts::TAU * i as f64 / n as f64;
            x.push(angle.cos() * 20_000.);
            y.push(angle.sin() * 20_000.);
        }
        let mut g = CompactGraph::new(x, y, (0..n).map(|i| i * 713).collect(),
            (4..n).chain([2, 0, 1, 0, 3, 5, 0]).collect(),
            (5..n).chain([4, 0, 0, 2, 2, 0, 1, 6]).collect());
        let mut indexed = CompactFrame::new(160, 90);
        for hide in [false, true] {
            g.hide(|i| hide && i == 2, |e| hide && e == 3);
            let grid = CompactGrid::with_links(&g);
            let mut ids = Vec::new();
            assert!(grid.detail_links(&g, [-50., -50., 50., 50.], &mut ids));
            assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(ids.contains(&(n - 3))); // loop
            assert!(!grid.detail_links(&g, [-30_000., -30_000., 30_000., 30_000.], &mut ids));
            assert!(ids.is_empty());
            for k in [0.002, 0.1, 0.2, 2.0] {
                let mut reference = CompactFrame::new(160, 90);
                reference.draw(&g, k, 80., 45.);
                indexed.draw_zoom(&g, &grid, k, 79., 46.);
                indexed.draw_with_grid(&g, Some(&grid), k, 80., 45.);
                assert!(reference.pix == indexed.pix, "k={k}, hide={hide}");
            }
        }
    }

    /// `N=1000000 cargo test --release --lib draw_time -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn draw_time() {
        let n: usize = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
        let side = (n as f64).sqrt().ceil() as usize;
        let at = |i: usize| ((i % side) as f64 * 30.0, (i / side) as f64 * 30.0);
        let (x, y) = (0..n).map(at).unzip();
        let (src, dst) = (0..2 * n as u32).map(|e| (e % n as u32, (e % n as u32 + 1 + e % 7 * side as u32) % n as u32)).unzip();
        let g = CompactGraph::new(x, y, vec![0x4c78a8; n], src, dst);
        let k = H as f64 / (side as f64 * 30.0);
        let mut f = CompactFrame::new(W, H);
        let t = std::time::Instant::now();
        for i in 0..5 {
            f.draw(&g, k, i as f64 * 1e-9, 0.0); // a new view each time: full redraw
        }
        println!("{n} nodes, {} edges: {:.1} ms per frame", 2 * n, t.elapsed().as_secs_f64() * 1e3 / 5.0);
    }
}
