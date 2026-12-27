//! Shared shape geometry, arrowhead geometry, parallel-edge and self-loop
//! routing, and explicit draw-layer ordering used by both CPU rendering and
//! pointer picking.

use std::collections::BTreeMap;

use crate::graph::GraphRead;

/// Built-in node shapes (exhaustive enum: rendering, bounds, and picking all handle every variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NodeShape {
    /// Circle or ellipse bounded by `width × height`.
    #[default]
    Ellipse,
    /// Axis-aligned sharp rectangle bounded by `width × height`.
    Rectangle,
    /// Axis-aligned rounded rectangle (`corner_radius = 0.25 * min(width, height)`).
    RoundRectangle,
    /// Four-point diamond inscribed in `width × height`.
    Diamond,
}

/// Built-in edge endpoint arrowhead shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ArrowShape {
    /// No arrowhead.
    #[default]
    None,
    /// Filled triangular arrowhead.
    Triangle,
    /// Indented vee arrowhead.
    Vee,
}

/// Edge routing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CurveStyle {
    /// Straight centre-to-centre or boundary-clipped segments (default fast path).
    #[default]
    Straight,
    /// Automatically routes parallel edges as symmetric quadratic Beziers and self-loops as cubic loops.
    Bezier,
}

/// Explicit draw layers rendered bottom-to-top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DrawLayer {
    /// Layer 0: straight, curved, and loop edges + arrowheads.
    Edges = 0,
    /// Layer 1: node shapes.
    Nodes = 1,
    /// Layer 2: collision-culled text labels (selected/focused placed first).
    Labels = 2,
    /// Layer 3: non-interactive overlays (selection outlines, keyboard focus rings).
    Overlays = 3,
}

/// Resolved model-space geometry for one node, shared by drawing and picking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeGeometry {
    /// Dense row index in the current graph revision.
    pub row: usize,
    /// Node shape variant.
    pub shape: NodeShape,
    /// Centre X in model coordinates.
    pub cx: f64,
    /// Centre Y in model coordinates.
    pub cy: f64,
    /// Half width (`width * 0.5`) in model units.
    pub half_w: f64,
    /// Half height (`height * 0.5`) in model units.
    pub half_h: f64,
    /// Explicit draw-order `z-index` (higher draws on top; ties break by insertion order).
    pub z_index: i32,
}

impl NodeGeometry {
    /// Exact shape hit test in model space with an additive picking `margin`.
    #[inline]
    pub fn contains_model_point(&self, mx: f64, my: f64, margin: f64) -> bool {
        let rx = (self.half_w + margin).max(0.5);
        let ry = (self.half_h + margin).max(0.5);
        let dx = (mx - self.cx).abs();
        let dy = (my - self.cy).abs();
        if dx > rx || dy > ry {
            return false;
        }
        match self.shape {
            NodeShape::Ellipse => {
                let nx = dx / rx;
                let ny = dy / ry;
                nx * nx + ny * ny <= 1.0
            }
            NodeShape::Rectangle => true,
            NodeShape::RoundRectangle => {
                let cr = 0.25 * rx.min(ry);
                let ix = (rx - cr).max(0.0);
                let iy = (ry - cr).max(0.0);
                if dx <= ix || dy <= iy {
                    true
                } else {
                    let cx = dx - ix;
                    let cy = dy - iy;
                    cx * cx + cy * cy <= cr * cr
                }
            }
            NodeShape::Diamond => (dx / rx) + (dy / ry) <= 1.0,
        }
    }

    /// Computes where a ray arriving from `(from_x, from_y)` toward `(self.cx, self.cy)`
    /// intersects this node's boundary so arrowheads rest cleanly on the node edge.
    pub fn boundary_point_from(&self, from_x: f64, from_y: f64) -> (f64, f64) {
        let vx = from_x - self.cx;
        let vy = from_y - self.cy;
        let len = (vx * vx + vy * vy).sqrt();
        if len <= 1e-9 {
            return (self.cx + self.half_w, self.cy);
        }
        let ux = vx / len;
        let uy = vy / len;
        let t = match self.shape {
            NodeShape::Ellipse => {
                let denom = ((ux / self.half_w).powi(2) + (uy / self.half_h).powi(2)).sqrt();
                if denom > 1e-9 { 1.0 / denom } else { self.half_w }
            }
            NodeShape::Rectangle | NodeShape::RoundRectangle => {
                let tx = if ux.abs() > 1e-9 {
                    self.half_w / ux.abs()
                } else {
                    f64::INFINITY
                };
                let ty = if uy.abs() > 1e-9 {
                    self.half_h / uy.abs()
                } else {
                    f64::INFINITY
                };
                tx.min(ty)
            }
            NodeShape::Diamond => {
                let denom = (ux.abs() / self.half_w) + (uy.abs() / self.half_h);
                if denom > 1e-9 { 1.0 / denom } else { self.half_w }
            }
        };
        (self.cx + ux * t, self.cy + uy * t)
    }
}

/// Routed model-space curve for one edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EdgeCurve {
    /// Straight segment `(x0, y0) -> (x1, y1)`.
    Straight {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    /// Quadratic Bezier `(x0, y0) -> (cx, cy) -> (x1, y1)` for parallel edges.
    Quadratic {
        x0: f64,
        y0: f64,
        cx: f64,
        cy: f64,
        x1: f64,
        y1: f64,
    },
    /// Cubic Bezier self-loop `(x0, y0) -> (c1x, c1y) -> (c2x, c2y) -> (x1, y1)`.
    SelfLoop {
        x0: f64,
        y0: f64,
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        x1: f64,
        y1: f64,
    },
}

impl EdgeCurve {
    /// Evaluates a point along the curve for `t in 0.0..=1.0`.
    #[inline]
    pub fn sample(&self, t: f64) -> (f64, f64) {
        let u = 1.0 - t;
        match *self {
            EdgeCurve::Straight { x0, y0, x1, y1 } => (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t),
            EdgeCurve::Quadratic {
                x0,
                y0,
                cx,
                cy,
                x1,
                y1,
            } => (
                u * u * x0 + 2.0 * u * t * cx + t * t * x1,
                u * u * y0 + 2.0 * u * t * cy + t * t * y1,
            ),
            EdgeCurve::SelfLoop {
                x0,
                y0,
                c1x,
                c1y,
                c2x,
                c2y,
                x1,
                y1,
            } => (
                u * u * u * x0
                    + 3.0 * u * u * t * c1x
                    + 3.0 * u * t * t * c2x
                    + t * t * t * x1,
                u * u * u * y0
                    + 3.0 * u * u * t * c1y
                    + 3.0 * u * t * t * c2y
                    + t * t * t * y1,
            ),
        }
    }

    /// Returns `(tip_x, tip_y, unit_dir_x, unit_dir_y)` at the target endpoint (`t = 1`).
    pub fn target_tangent(&self) -> (f64, f64, f64, f64) {
        let (x1, y1, prev_x, prev_y) = match *self {
            EdgeCurve::Straight { x0, y0, x1, y1 } => (x1, y1, x0, y0),
            EdgeCurve::Quadratic { cx, cy, x1, y1, .. } => (x1, y1, cx, cy),
            EdgeCurve::SelfLoop { c2x, c2y, x1, y1, .. } => (x1, y1, c2x, c2y),
        };
        let dx = x1 - prev_x;
        let dy = y1 - prev_y;
        let len = (dx * dx + dy * dy).sqrt().max(1e-9);
        (x1, y1, dx / len, dy / len)
    }

    /// Returns `(tip_x, tip_y, unit_dir_x, unit_dir_y)` pointing into the source endpoint (`t = 0`).
    pub fn source_tangent(&self) -> (f64, f64, f64, f64) {
        let (x0, y0, next_x, next_y) = match *self {
            EdgeCurve::Straight { x0, y0, x1, y1 } => (x0, y0, x1, y1),
            EdgeCurve::Quadratic { x0, y0, cx, cy, .. } => (x0, y0, cx, cy),
            EdgeCurve::SelfLoop { x0, y0, c1x, c1y, .. } => (x0, y0, c1x, c1y),
        };
        let dx = x0 - next_x;
        let dy = y0 - next_y;
        let len = (dx * dx + dy * dy).sqrt().max(1e-9);
        (x0, y0, dx / len, dy / len)
    }

    /// Computes minimum Euclidean distance in model coordinates from `(mx, my)` to this edge.
    pub fn distance_to_point(&self, mx: f64, my: f64) -> f64 {
        match *self {
            EdgeCurve::Straight { x0, y0, x1, y1 } => point_to_segment_dist(mx, my, x0, y0, x1, y1),
            EdgeCurve::Quadratic { .. } => {
                let steps = 16usize;
                let mut best = f64::INFINITY;
                let mut prev = self.sample(0.0);
                for s in 1..=steps {
                    let cur = self.sample(s as f64 / steps as f64);
                    best = best.min(point_to_segment_dist(mx, my, prev.0, prev.1, cur.0, cur.1));
                    prev = cur;
                }
                best
            }
            EdgeCurve::SelfLoop { .. } => {
                let steps = 24usize;
                let mut best = f64::INFINITY;
                let mut prev = self.sample(0.0);
                for s in 1..=steps {
                    let cur = self.sample(s as f64 / steps as f64);
                    best = best.min(point_to_segment_dist(mx, my, prev.0, prev.1, cur.0, cur.1));
                    prev = cur;
                }
                best
            }
        }
    }
}

/// Resolved model-space geometry for one edge, shared by drawing and picking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeGeometry {
    /// Dense edge row index in the current graph revision.
    pub row: usize,
    /// Routed curve (straight, parallel Bezier, or self-loop).
    pub curve: EdgeCurve,
    /// Stroke width in model units.
    pub width: f64,
    /// Explicit draw-order `z-index`.
    pub z_index: i32,
    /// Target arrowhead shape.
    pub target_arrow: ArrowShape,
    /// Source arrowhead shape.
    pub source_arrow: ArrowShape,
}

impl EdgeGeometry {
    /// Shared hit test for picking an edge within `half_width + margin`.
    #[inline]
    pub fn contains_model_point(&self, mx: f64, my: f64, margin: f64) -> bool {
        self.curve.distance_to_point(mx, my) <= self.width * 0.5 + margin
    }
}

/// Computes arrowhead polygon vertices (`[tip, left_wing, right_wing]` or vee notch)
/// in model space for a given tip, unit direction `(ux, uy)`, and `size`.
pub fn arrow_vertices(tip_x: f64, tip_y: f64, ux: f64, uy: f64, size: f64) -> [(f64, f64); 3] {
    let bx = tip_x - ux * size;
    let by = tip_y - uy * size;
    let px = -uy * size * 0.48;
    let py = ux * size * 0.48;
    [(tip_x, tip_y), (bx + px, by + py), (bx - px, by - py)]
}

#[inline]
fn point_to_segment_dist(px: f64, py: f64, x0: f64, y0: f64, x1: f64, y1: f64) -> f64 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-12 {
        return ((px - x0).powi(2) + (py - y0).powi(2)).sqrt();
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
    let cx = x0 + t * dx;
    let cy = y0 + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// Builds shared per-node and per-edge routed geometry + stable `(z_index, insertion_order)`
/// draw-order tables. Used whenever rich M4 features (non-ellipse shapes, arrowheads,
/// Bezier/parallel/loop curves, or non-zero `z-index`) are active.
pub(crate) fn build_scene_geometry(
    view: GraphRead<'_>,
    node_shapes: &[NodeShape],
    node_half_w: &[f64],
    node_half_h: &[f64],
    node_z: &[i32],
    edge_width: &[f64],
    edge_z: &[i32],
    edge_curve_style: &[CurveStyle],
    edge_target_arrow: &[ArrowShape],
    edge_source_arrow: &[ArrowShape],
) -> (Vec<NodeGeometry>, Vec<usize>, Vec<EdgeGeometry>, Vec<usize>) {
    let n = view.node_count();
    let m = view.edge_count();
    let x = view.x_slice();
    let y = view.y_slice();
    let src = view.sources();
    let dst = view.targets();

    let mut nodes = Vec::with_capacity(n);
    for row in 0..n {
        nodes.push(NodeGeometry {
            row,
            shape: node_shapes[row],
            cx: x[row],
            cy: y[row],
            half_w: node_half_w[row],
            half_h: node_half_h[row],
            z_index: node_z[row],
        });
    }

    // Observable insertion order for stable tie-breaking within each z-index.
    let mut node_draw_order: Vec<usize> = view
        .nodes()
        .filter_map(|id| view.node_row(id).ok())
        .collect();
    node_draw_order.sort_by_key(|&row| node_z[row]);

    // Group parallel edges and self-loops so Bezier routing spreads them cleanly.
    let mut pair_groups: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    let mut loop_groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for row in 0..m {
        if edge_curve_style[row] == CurveStyle::Bezier {
            let s = src[row];
            let t = dst[row];
            if s == t {
                loop_groups.entry(s).or_default().push(row);
            } else {
                let key = if s < t { (s, t) } else { (t, s) };
                pair_groups.entry(key).or_default().push(row);
            }
        }
    }

    let mut parallel_rank = vec![(0usize, 1usize); m];
    for group in pair_groups.values() {
        let count = group.len();
        for (idx, &row) in group.iter().enumerate() {
            parallel_rank[row] = (idx, count);
        }
    }
    let mut loop_rank = vec![(0usize, 1usize); m];
    for group in loop_groups.values() {
        let count = group.len();
        for (idx, &row) in group.iter().enumerate() {
            loop_rank[row] = (idx, count);
        }
    }

    let mut edges = Vec::with_capacity(m);
    for row in 0..m {
        let s = src[row] as usize;
        let t = dst[row] as usize;
        let ns = &nodes[s];
        let nt = &nodes[t];
        let curve = if s == t {
            // Self-loop: emit outside node boundary at distinct angles per loop.
            let (idx, _count) = loop_rank[row];
            let base_angle = -core::f64::consts::FRAC_PI_2 + (idx as f64) * 0.85;
            let spread = 0.55;
            let r = ns.half_w.max(ns.half_h).max(4.0);
            let loop_reach = r * (3.2 + idx as f64 * 1.1);
            let a0 = base_angle - spread;
            let a1 = base_angle + spread;
            let (x0, y0) = (ns.cx + a0.cos() * r, ns.cy + a0.sin() * r);
            let (x1, y1) = (ns.cx + a1.cos() * r, ns.cy + a1.sin() * r);
            let (c1x, c1y) = (ns.cx + (base_angle - 0.8).cos() * loop_reach, ns.cy + (base_angle - 0.8).sin() * loop_reach);
            let (c2x, c2y) = (ns.cx + (base_angle + 0.8).cos() * loop_reach, ns.cy + (base_angle + 0.8).sin() * loop_reach);
            EdgeCurve::SelfLoop {
                x0,
                y0,
                c1x,
                c1y,
                c2x,
                c2y,
                x1,
                y1,
            }
        } else if edge_curve_style[row] == CurveStyle::Bezier && parallel_rank[row].1 > 1 {
            let (idx, count) = parallel_rank[row];
            let (sx, sy) = (ns.cx, ns.cy);
            let (tx, ty) = (nt.cx, nt.cy);
            let dx = tx - sx;
            let dy = ty - sy;
            let len = (dx * dx + dy * dy).sqrt().max(1e-6);
            // Canonical perpendicular direction for the unordered pair (min(s,t), max(s,t)).
            let sign = if s < t { 1.0 } else { -1.0 };
            let nx = -dy / len * sign;
            let ny = dx / len * sign;
            let centered = idx as f64 - (count as f64 - 1.0) * 0.5;
            let step = (len * 0.25).clamp(14.0, 48.0);
            let offset = centered * step;
            let cx = (sx + tx) * 0.5 + nx * offset;
            let cy = (sy + ty) * 0.5 + ny * offset;
            let (x0, y0) = if edge_source_arrow[row] != ArrowShape::None {
                ns.boundary_point_from(cx, cy)
            } else {
                (sx, sy)
            };
            let (x1, y1) = if edge_target_arrow[row] != ArrowShape::None {
                nt.boundary_point_from(cx, cy)
            } else {
                (tx, ty)
            };
            EdgeCurve::Quadratic {
                x0,
                y0,
                cx,
                cy,
                x1,
                y1,
            }
        } else {
            let (x0, y0) = if edge_source_arrow[row] != ArrowShape::None {
                ns.boundary_point_from(nt.cx, nt.cy)
            } else {
                (ns.cx, ns.cy)
            };
            let (x1, y1) = if edge_target_arrow[row] != ArrowShape::None {
                nt.boundary_point_from(ns.cx, ns.cy)
            } else {
                (nt.cx, nt.cy)
            };
            EdgeCurve::Straight { x0, y0, x1, y1 }
        };

        edges.push(EdgeGeometry {
            row,
            curve,
            width: edge_width[row],
            z_index: edge_z[row],
            target_arrow: edge_target_arrow[row],
            source_arrow: edge_source_arrow[row],
        });
    }

    let mut edge_draw_order: Vec<usize> = view
        .edges()
        .filter_map(|id| view.edge_row(id).ok())
        .collect();
    edge_draw_order.sort_by_key(|&row| edge_z[row]);

    (nodes, node_draw_order, edges, edge_draw_order)
}
