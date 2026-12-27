//! Per-view resolved visual columns evaluated from a compiled [`Stylesheet`].
//!
//! Replaces M2's hard-coded `.faded` / `.dim` precedence with general
//! declaration-order rule evaluation while preserving flat slice performance
//! on 50k+ node graphs.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::GraphError;
use crate::geometry::{ArrowShape, CurveStyle, NodeShape};
use crate::graph::GraphRead;
use crate::id::NodeId;
use crate::stylesheet::{
    AttrPredicate, AttrValue, ColorExpr, DEFAULT_EDGE_COLOR, DEFAULT_EDGE_WIDTH,
    DEFAULT_FONT_SIZE, DEFAULT_NODE_COLOR, DEFAULT_NODE_SIZE, DEFAULT_TEXT_COLOR, Declaration,
    NumberExpr, Selector, StyleStats, Stylesheet, TargetKind, compare_f64, eval_map_color,
    eval_map_number, eval_text_node, lookup_node_f64, match_attr_edge, match_attr_node,
    parse_color_literal,
};

/// View-local overlay bit for `.faded`.
pub const CLASS_FADED: u8 = 1;
/// View-local overlay bit for `.dim`.
pub const CLASS_DIM: u8 = 2;
/// View-local overlay bit for `.hops`.
pub const CLASS_HOPS: u8 = 4;

static NEXT_EDGE_VERSION: AtomicU64 = AtomicU64::new(1);

/// JS `Math.round` (halves toward `+infinity`), matching Cytoscape.js `mapData`.
#[inline]
pub(crate) fn js_round(x: f64) -> u32 {
    let f = x.floor();
    (if x - f >= 0.5 { f + 1.0 } else { f }) as u32
}

/// Evaluates Cytoscape.js `mapData(v, lo, hi, c1, c2)` into packed `0x00RRGGBB`.
#[inline]
pub fn map_color_rgb(v: f64, lo: f64, hi: f64, c1: [f64; 3], c2: [f64; 3]) -> u32 {
    let p = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    let ch = |i: usize| js_round(c1[i] + (c2[i] - c1[i]) * p);
    (ch(0) << 16) | (ch(1) << 8) | ch(2)
}

/// Per-view resolved visual columns produced by evaluating a [`Stylesheet`].
#[derive(Debug, Clone, Default)]
pub struct ExplorerStyleState {
    /// View-local class overlay bits (`CLASS_DIM`, `CLASS_FADED`, `CLASS_HOPS`) per dense node row.
    pub(crate) node_overlay: Vec<u8>,
    /// View-local class overlay bits (`CLASS_FADED`) per dense edge row.
    pub(crate) edge_overlay: Vec<u8>,
    /// Optional view-local hop distances (`f64::INFINITY` for unreachable) for `mapData(hops, ...)`.
    view_hops: Vec<f64>,

    /// Resolved `0x00RRGGBB` fill colour per dense node row.
    pub(crate) node_color: Vec<u32>,
    /// Resolved opacity (`0.0..=1.0`) per dense node row.
    pub(crate) node_opacity: Vec<f64>,
    /// Resolved node half-width (`width * 0.5`) per dense node row.
    pub(crate) node_radius: Vec<f64>,
    /// Resolved node half-height (`height * 0.5`) per dense node row.
    pub(crate) node_half_h: Vec<f64>,
    /// Resolved node shape per dense node row.
    pub(crate) node_shape: Vec<NodeShape>,
    /// Resolved node draw-order `z-index` per dense node row.
    pub(crate) node_z: Vec<i32>,
    /// Optional resolved node label text (empty vec when stylesheet has no `label` declarations).
    pub(crate) node_label: Vec<Option<String>>,
    /// Resolved node label font size in CSS pixels (empty vec when stylesheet has no `label` declarations).
    pub(crate) node_font_size: Vec<f64>,
    /// Resolved node label text colour (`0x00RRGGBB`, empty vec when stylesheet has no `label` declarations).
    pub(crate) node_text_color: Vec<u32>,
    /// Maximum node radius across all nodes (used to bound spatial hit queries).
    pub(crate) max_node_radius: f64,
    /// True if all nodes currently share the same circular radius (`node_radius[0]`).
    pub(crate) uniform_node_radius: Option<f64>,
    /// True when any node uses a non-ellipse shape, non-square dimensions, or non-zero `z-index`.
    pub(crate) has_rich_node_geometry: bool,
    /// True when at least one node resolved to a non-empty label.
    pub(crate) has_labels: bool,

    /// Resolved `0x00RRGGBB` stroke colour per dense edge row.
    pub(crate) edge_color: Vec<u32>,
    /// Resolved opacity (`0.0..=1.0`) per dense edge row.
    pub(crate) edge_opacity: Vec<f64>,
    /// Resolved edge stroke width per dense edge row.
    pub(crate) edge_width: Vec<f64>,
    /// Resolved edge draw-order `z-index` per dense edge row.
    pub(crate) edge_z: Vec<i32>,
    /// Resolved edge curve routing policy per dense edge row.
    pub(crate) edge_curve_style: Vec<CurveStyle>,
    /// Resolved target arrowhead shape per dense edge row.
    pub(crate) edge_target_arrow: Vec<ArrowShape>,
    /// Resolved source arrowhead shape per dense edge row.
    pub(crate) edge_source_arrow: Vec<ArrowShape>,
    /// `Some(rgb)` when all edges share a single colour (enables fast Wu transmittance path).
    pub(crate) uniform_edge_color: Option<u32>,
    /// True when any edge uses curves, arrowheads, or non-zero `z-index`.
    pub(crate) has_rich_edge_geometry: bool,

    /// Packed edge endpoints `[x0, y0, x1, y1]` for sequential streaming during rasterization.
    pub(crate) ends: Vec<[f64; 4]>,
    pub(crate) edge_version: u64,
    pub(crate) faded: bool,
    pub(crate) hops_on: bool,
    pub(crate) filter_threshold: f64,
    pub(crate) stats: StyleStats,
}

impl ExplorerStyleState {
    /// Creates an empty style state.
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub(crate) fn touch_edges(&mut self) {
        self.edge_version = NEXT_EDGE_VERSION.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn uses_rich_geometry(&self) -> bool {
        self.has_rich_node_geometry || self.has_rich_edge_geometry
    }

    /// Rebuilds per-element overlay buffers, packed edge endpoints, and resolves
    /// both nodes and edges against `stylesheet`.
    pub fn sync_from_graph(&mut self, view: GraphRead<'_>, stylesheet: &Stylesheet) {
        let n = view.node_count();
        let m = view.edge_count();
        self.node_overlay.clear();
        self.node_overlay.resize(n, 0);
        self.edge_overlay.clear();
        self.edge_overlay.resize(m, 0);
        self.view_hops.clear();
        self.faded = false;
        self.hops_on = false;

        if self.filter_threshold > 0.0 {
            self.set_filter_bits(view, self.filter_threshold);
        }

        let _ = self.evaluate_nodes(view, stylesheet);
        let _ = self.evaluate_edges(view, stylesheet);
        self.refresh_ends(view);
    }

    /// Recomputes packed edge endpoints after node positions change.
    pub fn refresh_ends(&mut self, view: GraphRead<'_>) {
        self.touch_edges();
        let x = view.x_slice();
        let y = view.y_slice();
        let src = view.sources();
        let dst = view.targets();
        self.ends.clear();
        self.ends
            .reserve(src.len().saturating_sub(self.ends.capacity()));
        for (&s, &t) in src.iter().zip(dst) {
            let (s, t) = (s as usize, t as usize);
            self.ends.push([x[s], y[s], x[t], y[t]]);
        }
    }

    fn set_filter_bits(&mut self, view: GraphRead<'_>, threshold: f64) -> u32 {
        let mut dimmed = 0u32;
        if let Some(scores) = view.f64_column("score") {
            for (c, (&s, &present)) in self
                .node_overlay
                .iter_mut()
                .zip(scores.values().iter().zip(scores.present()))
            {
                if present && s < threshold {
                    *c |= CLASS_DIM;
                    dimmed += 1;
                } else {
                    *c &= !CLASS_DIM;
                }
            }
        } else {
            for c in &mut self.node_overlay {
                *c &= !CLASS_DIM;
            }
        }
        dimmed
    }

    /// Evaluates all matching stylesheet rules for nodes in declaration order.
    ///
    /// Returns `true` if any node geometry (`width`, `height`, `shape`, `z-index`)
    /// changed compared to the prior evaluation.
    pub fn evaluate_nodes(&mut self, view: GraphRead<'_>, stylesheet: &Stylesheet) -> bool {
        let n = view.node_count();
        let prev_radii_len = self.node_radius.len();
        let mut prev_radii = Vec::new();
        let mut prev_half_h = Vec::new();
        let mut prev_shapes = Vec::new();
        let mut prev_z = Vec::new();
        if prev_radii_len == n {
            prev_radii.extend_from_slice(&self.node_radius);
            prev_half_h.extend_from_slice(&self.node_half_h);
            prev_shapes.extend_from_slice(&self.node_shape);
            prev_z.extend_from_slice(&self.node_z);
        }

        let has_explicit_height = stylesheet
            .rules
            .iter()
            .any(|r| r.declarations.iter().any(|d| matches!(d, Declaration::Height(_))));
        let has_label_decl = stylesheet
            .rules
            .iter()
            .any(|r| r.declarations.iter().any(|d| matches!(d, Declaration::Label(_))));

        self.node_color.clear();
        self.node_color.resize(n, DEFAULT_NODE_COLOR);
        self.node_opacity.clear();
        self.node_opacity.resize(n, 1.0);
        self.node_radius.clear();
        self.node_radius.resize(n, DEFAULT_NODE_SIZE * 0.5);
        self.node_half_h.clear();
        self.node_half_h.resize(n, DEFAULT_NODE_SIZE * 0.5);
        self.node_shape.clear();
        self.node_shape.resize(n, NodeShape::Ellipse);
        self.node_z.clear();
        self.node_z.resize(n, 0);
        self.node_label.clear();
        self.node_font_size.clear();
        self.node_text_color.clear();
        if has_label_decl {
            self.node_label.resize(n, None);
            self.node_font_size.resize(n, DEFAULT_FONT_SIZE);
            self.node_text_color.resize(n, DEFAULT_TEXT_COLOR);
        }

        let mut matched = vec![false; n];
        for rule in &stylesheet.rules {
            let has_node_sel = rule.selectors.iter().any(|s| s.target != TargetKind::Edge);
            if !has_node_sel {
                continue;
            }
            let has_node_decl = rule.declarations.iter().any(Declaration::applies_to_nodes);
            if !has_node_decl {
                continue;
            }

            // Fast path: single unconditional `node` or `*` selector.
            let unconditional = rule.selectors.len() == 1
                && rule.selectors[0].target != TargetKind::Edge
                && rule.selectors[0].classes.is_empty()
                && rule.selectors[0].attrs.is_empty();

            if !unconditional {
                matched.fill(false);
                let mut any_match = false;
                for sel in &rule.selectors {
                    if sel.target == TargetKind::Edge {
                        continue;
                    }
                    if self.mark_matching_nodes(view, sel, &mut matched) {
                        any_match = true;
                    }
                }
                if !any_match {
                    continue;
                }
            }

            for decl in &rule.declarations {
                self.apply_node_decl(
                    view,
                    decl,
                    unconditional,
                    &matched,
                    has_explicit_height,
                    has_label_decl,
                );
            }
        }

        // Compute uniform/max radius summary and detect rich geometry & changes.
        let mut max_r = 0.5f64;
        let mut uniform_r = self.node_radius.first().copied();
        let mut rich_node = false;
        for row in 0..n {
            let rw = self.node_radius[row];
            let rh = self.node_half_h[row];
            let r = rw.max(rh);
            if r > max_r {
                max_r = r;
            }
            if (rw - rh).abs() > 1e-12
                || self.node_shape[row] != NodeShape::Ellipse
                || self.node_z[row] != 0
            {
                rich_node = true;
                uniform_r = None;
            } else if let Some(u) = uniform_r
                && (rw - u).abs() > 1e-12
            {
                uniform_r = None;
            }
        }
        self.max_node_radius = max_r;
        self.uniform_node_radius = uniform_r;
        self.has_rich_node_geometry = rich_node;
        self.has_labels = has_label_decl && self.node_label.iter().any(Option::is_some);
        self.stats.node_evals += 1;

        let geometry_changed = prev_radii.len() != n
            || prev_radii
                .iter()
                .zip(&self.node_radius)
                .any(|(&a, &b)| (a - b).abs() > 1e-12)
            || prev_half_h
                .iter()
                .zip(&self.node_half_h)
                .any(|(&a, &b)| (a - b).abs() > 1e-12)
            || prev_shapes != self.node_shape
            || prev_z != self.node_z;
        if geometry_changed {
            self.stats.geometry_invalidations += 1;
        } else {
            self.stats.paint_only_updates += 1;
        }
        geometry_changed
    }

    fn mark_matching_nodes(
        &self,
        view: GraphRead<'_>,
        sel: &Selector,
        matched: &mut [bool],
    ) -> bool {
        let n = view.node_count();
        // Resolve each required class into (overlay_bit, Option<graph_class_id>).
        let mut class_checks: Vec<(u8, Option<u32>)> = Vec::with_capacity(sel.classes.len());
        for cls in &sel.classes {
            let ov = overlay_bit_for(cls);
            let gid = view.class_id(cls);
            // If class is neither a view overlay nor registered in graph, zero nodes can match.
            if ov == 0 && gid.is_none() {
                return false;
            }
            class_checks.push((ov, gid));
        }

        // Fast path: single class check, no attr predicates (e.g. `node.dim`, `.faded`, `node.hops`).
        if class_checks.len() == 1 && sel.attrs.is_empty() {
            let (ov, gid) = class_checks[0];
            let mut any = false;
            match (ov, gid) {
                (bit, None) if bit != 0 => {
                    for (m, &o) in matched.iter_mut().zip(&self.node_overlay) {
                        if o & bit != 0 {
                            *m = true;
                            any = true;
                        }
                    }
                }
                (0, Some(cid)) => {
                    for (row, m) in matched.iter_mut().enumerate().take(n) {
                        if view.node_has_class_id_row(row, cid) {
                            *m = true;
                            any = true;
                        }
                    }
                }
                (bit, Some(cid)) => {
                    for row in 0..n {
                        if (self.node_overlay[row] & bit) != 0
                            || view.node_has_class_id_row(row, cid)
                        {
                            matched[row] = true;
                            any = true;
                        }
                    }
                }
                _ => {}
            }
            return any;
        }

        // Fast path: single numeric comparison on a dense f64 column, no classes (e.g. `node[score < 0.3]`).
        if class_checks.is_empty()
            && sel.attrs.len() == 1
            && let AttrPredicate::Compare {
                field,
                op,
                rhs: AttrValue::Number(rhs),
            } = &sel.attrs[0]
            && let Some(col) = view.f64_column(field)
        {
            let mut any = false;
            for ((m, &val), &pres) in matched
                .iter_mut()
                .zip(col.values())
                .zip(col.present())
            {
                if pres && compare_f64(val, *op, *rhs) {
                    *m = true;
                    any = true;
                }
            }
            return any;
        }

        // General path.
        let mut any = false;
        for row in 0..n {
            if matched[row] {
                any = true;
                continue;
            }
            let classes_ok = class_checks.iter().all(|&(ov, gid)| {
                (ov != 0 && (self.node_overlay[row] & ov) != 0)
                    || gid.is_some_and(|cid| view.node_has_class_id_row(row, cid))
            });
            if !classes_ok {
                continue;
            }
            let data = view.node_data_row(row);
            let attrs_ok = sel
                .attrs
                .iter()
                .all(|pred| match_attr_node(pred, view, row, data));
            if attrs_ok {
                matched[row] = true;
                any = true;
            }
        }
        any
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_node_decl(
        &mut self,
        view: GraphRead<'_>,
        decl: &Declaration,
        unconditional: bool,
        matched: &[bool],
        has_explicit_height: bool,
        has_label_decl: bool,
    ) {
        let n = view.node_count();
        match decl {
            Declaration::BackgroundColor(ColorExpr::Literal(rgb)) => {
                if unconditional {
                    self.node_color.fill(*rgb);
                } else {
                    for (dst, &m) in self.node_color.iter_mut().zip(matched) {
                        if m {
                            *dst = *rgb;
                        }
                    }
                }
            }
            Declaration::BackgroundColor(ColorExpr::Data(field)) => {
                for row in 0..n {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(s) = view.node_data_row(row).get(field).and_then(|v| v.as_str())
                        && let Some(rgb) = parse_color_literal(s)
                    {
                        self.node_color[row] = rgb;
                    }
                }
            }
            Declaration::BackgroundColor(ColorExpr::MapData {
                field,
                lo,
                hi,
                c1,
                c2,
            }) => {
                // View-local `hops` column fast path (when hops overlay is active).
                if field == "hops" && self.hops_on && self.view_hops.len() == n {
                    for row in 0..n {
                        if unconditional || matched[row] {
                            self.node_color[row] =
                                eval_map_color(self.view_hops[row], *lo, *hi, *c1, *c2);
                        }
                    }
                } else if let Some(col) = view.f64_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..n {
                        if (unconditional || matched[row]) && pres[row] {
                            self.node_color[row] = eval_map_color(vals[row], *lo, *hi, *c1, *c2);
                        }
                    }
                } else if let Some(col) = view.u32_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..n {
                        if (unconditional || matched[row]) && pres[row] {
                            self.node_color[row] =
                                eval_map_color(f64::from(vals[row]), *lo, *hi, *c1, *c2);
                        }
                    }
                } else if let Some(col) = view.i64_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..n {
                        if (unconditional || matched[row]) && pres[row] {
                            self.node_color[row] =
                                eval_map_color(vals[row] as f64, *lo, *hi, *c1, *c2);
                        }
                    }
                } else {
                    for row in 0..n {
                        if !unconditional && !matched[row] {
                            continue;
                        }
                        if let Some(v) = lookup_node_f64(view, row, view.node_data_row(row), field) {
                            self.node_color[row] = eval_map_color(v, *lo, *hi, *c1, *c2);
                        }
                    }
                }
            }
            Declaration::Opacity(expr) => {
                self.apply_node_number(view, expr, unconditional, matched, |st, row, v| {
                    st.node_opacity[row] = v.clamp(0.0, 1.0);
                });
            }
            Declaration::Width(expr) => {
                self.apply_node_number(view, expr, unconditional, matched, |st, row, v| {
                    if v > 0.0 {
                        let half = (v * 0.5).max(0.5);
                        st.node_radius[row] = half;
                        if !has_explicit_height {
                            st.node_half_h[row] = half;
                        }
                    }
                });
            }
            Declaration::Height(expr) => {
                self.apply_node_number(view, expr, unconditional, matched, |st, row, v| {
                    if v > 0.0 {
                        st.node_half_h[row] = (v * 0.5).max(0.5);
                    }
                });
            }
            Declaration::Shape(shape) => {
                if unconditional {
                    self.node_shape.fill(*shape);
                } else {
                    for (dst, &m) in self.node_shape.iter_mut().zip(matched) {
                        if m {
                            *dst = *shape;
                        }
                    }
                }
            }
            Declaration::ZIndex(z) => {
                if unconditional {
                    self.node_z.fill(*z);
                } else {
                    for (dst, &m) in self.node_z.iter_mut().zip(matched) {
                        if m {
                            *dst = *z;
                        }
                    }
                }
            }
            Declaration::Label(expr) if has_label_decl => {
                for row in 0..n {
                    if unconditional || matched[row] {
                        self.node_label[row] =
                            eval_text_node(expr, view, row, view.node_data_row(row));
                    }
                }
            }
            Declaration::FontSize(expr) if has_label_decl => {
                self.apply_node_number(view, expr, unconditional, matched, |st, row, v| {
                    if v > 0.0 {
                        st.node_font_size[row] = v;
                    }
                });
            }
            Declaration::TextColor(ColorExpr::Literal(rgb)) if has_label_decl => {
                if unconditional {
                    self.node_text_color.fill(*rgb);
                } else {
                    for (dst, &m) in self.node_text_color.iter_mut().zip(matched) {
                        if m {
                            *dst = *rgb;
                        }
                    }
                }
            }
            Declaration::TextColor(ColorExpr::Data(field)) if has_label_decl => {
                for row in 0..n {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(s) = view.node_data_row(row).get(field).and_then(|v| v.as_str())
                        && let Some(rgb) = parse_color_literal(s)
                    {
                        self.node_text_color[row] = rgb;
                    }
                }
            }
            Declaration::TextColor(ColorExpr::MapData {
                field,
                lo,
                hi,
                c1,
                c2,
            }) if has_label_decl => {
                for row in 0..n {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(v) = lookup_node_f64(view, row, view.node_data_row(row), field) {
                        self.node_text_color[row] = eval_map_color(v, *lo, *hi, *c1, *c2);
                    }
                }
            }
            Declaration::Label(_)
            | Declaration::FontSize(_)
            | Declaration::TextColor(_)
            | Declaration::LineColor(_)
            | Declaration::TargetArrowShape(_)
            | Declaration::SourceArrowShape(_)
            | Declaration::CurveStyle(_) => {}
        }
    }

    fn apply_node_number(
        &mut self,
        view: GraphRead<'_>,
        expr: &NumberExpr,
        unconditional: bool,
        matched: &[bool],
        mut write: impl FnMut(&mut Self, usize, f64),
    ) {
        let n = view.node_count();
        match expr {
            NumberExpr::Literal(v) => {
                for row in 0..n {
                    if unconditional || matched[row] {
                        write(self, row, *v);
                    }
                }
            }
            NumberExpr::Data(field) => {
                if let Some(col) = view.f64_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..n {
                        if (unconditional || matched[row]) && pres[row] {
                            write(self, row, vals[row]);
                        }
                    }
                } else {
                    for row in 0..n {
                        if !unconditional && !matched[row] {
                            continue;
                        }
                        if let Some(v) = lookup_node_f64(view, row, view.node_data_row(row), field) {
                            write(self, row, v);
                        }
                    }
                }
            }
            NumberExpr::MapData {
                field,
                lo,
                hi,
                out_lo,
                out_hi,
            } => {
                if let Some(col) = view.f64_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..n {
                        if (unconditional || matched[row]) && pres[row] {
                            write(self, row, eval_map_number(vals[row], *lo, *hi, *out_lo, *out_hi));
                        }
                    }
                } else if let Some(col) = view.u32_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..n {
                        if (unconditional || matched[row]) && pres[row] {
                            write(
                                self,
                                row,
                                eval_map_number(f64::from(vals[row]), *lo, *hi, *out_lo, *out_hi),
                            );
                        }
                    }
                } else {
                    for row in 0..n {
                        if !unconditional && !matched[row] {
                            continue;
                        }
                        if let Some(v) = lookup_node_f64(view, row, view.node_data_row(row), field) {
                            write(self, row, eval_map_number(v, *lo, *hi, *out_lo, *out_hi));
                        }
                    }
                }
            }
        }
    }

    /// Evaluates all matching stylesheet rules for edges in declaration order.
    ///
    /// Returns `true` if any edge visual property changed (which invalidates the
    /// cached edge layer via `touch_edges()`).
    pub fn evaluate_edges(&mut self, view: GraphRead<'_>, stylesheet: &Stylesheet) -> bool {
        let m = view.edge_count();
        let prev_colors = self.edge_color.clone();
        let prev_opacities = self.edge_opacity.clone();
        let prev_widths = self.edge_width.clone();
        let prev_z = self.edge_z.clone();
        let prev_curves = self.edge_curve_style.clone();
        let prev_target_arrows = self.edge_target_arrow.clone();
        let prev_source_arrows = self.edge_source_arrow.clone();

        self.edge_color.clear();
        self.edge_color.resize(m, DEFAULT_EDGE_COLOR);
        self.edge_opacity.clear();
        self.edge_opacity.resize(m, 1.0);
        self.edge_width.clear();
        self.edge_width.resize(m, DEFAULT_EDGE_WIDTH);
        self.edge_z.clear();
        self.edge_z.resize(m, 0);
        self.edge_curve_style.clear();
        self.edge_curve_style.resize(m, CurveStyle::Straight);
        self.edge_target_arrow.clear();
        self.edge_target_arrow.resize(m, ArrowShape::None);
        self.edge_source_arrow.clear();
        self.edge_source_arrow.resize(m, ArrowShape::None);

        let mut matched = vec![false; m];
        for rule in &stylesheet.rules {
            let has_edge_sel = rule.selectors.iter().any(|s| s.target != TargetKind::Node);
            if !has_edge_sel {
                continue;
            }
            let has_edge_decl = rule.declarations.iter().any(Declaration::applies_to_edges);
            if !has_edge_decl {
                continue;
            }

            let unconditional = rule.selectors.len() == 1
                && rule.selectors[0].target != TargetKind::Node
                && rule.selectors[0].classes.is_empty()
                && rule.selectors[0].attrs.is_empty();

            if !unconditional {
                matched.fill(false);
                let mut any_match = false;
                for sel in &rule.selectors {
                    if sel.target == TargetKind::Node {
                        continue;
                    }
                    if self.mark_matching_edges(view, sel, &mut matched) {
                        any_match = true;
                    }
                }
                if !any_match {
                    continue;
                }
            }

            for decl in &rule.declarations {
                self.apply_edge_decl(view, decl, unconditional, &matched);
            }
        }

        let mut uniform_c = self.edge_color.first().copied();
        for &c in &self.edge_color {
            if Some(c) != uniform_c {
                uniform_c = None;
                break;
            }
        }
        self.uniform_edge_color = uniform_c;
        self.has_rich_edge_geometry = self.edge_z.iter().any(|&z| z != 0)
            || self
                .edge_curve_style
                .iter()
                .any(|&cs| cs != CurveStyle::Straight)
            || self
                .edge_target_arrow
                .iter()
                .any(|&a| a != ArrowShape::None)
            || self
                .edge_source_arrow
                .iter()
                .any(|&a| a != ArrowShape::None);
        self.stats.edge_evals += 1;

        let changed = prev_colors != self.edge_color
            || prev_opacities != self.edge_opacity
            || prev_widths != self.edge_width
            || prev_z != self.edge_z
            || prev_curves != self.edge_curve_style
            || prev_target_arrows != self.edge_target_arrow
            || prev_source_arrows != self.edge_source_arrow;
        if changed {
            self.touch_edges();
        }
        changed
    }

    fn mark_matching_edges(
        &self,
        view: GraphRead<'_>,
        sel: &Selector,
        matched: &mut [bool],
    ) -> bool {
        let m = view.edge_count();
        let mut class_checks: Vec<(u8, Option<u32>)> = Vec::with_capacity(sel.classes.len());
        for cls in &sel.classes {
            let ov = if cls == "faded" { CLASS_FADED } else { 0 };
            let gid = view.class_id(cls);
            if ov == 0 && gid.is_none() {
                return false;
            }
            class_checks.push((ov, gid));
        }

        if class_checks.len() == 1 && sel.attrs.is_empty() {
            let (ov, gid) = class_checks[0];
            let mut any = false;
            match (ov, gid) {
                (bit, None) if bit != 0 => {
                    for (flag, &o) in matched.iter_mut().zip(&self.edge_overlay) {
                        if o & bit != 0 {
                            *flag = true;
                            any = true;
                        }
                    }
                }
                (0, Some(cid)) => {
                    for (row, flag) in matched.iter_mut().enumerate().take(m) {
                        if view.edge_has_class_id_row(row, cid) {
                            *flag = true;
                            any = true;
                        }
                    }
                }
                (bit, Some(cid)) => {
                    for row in 0..m {
                        if (self.edge_overlay[row] & bit) != 0
                            || view.edge_has_class_id_row(row, cid)
                        {
                            matched[row] = true;
                            any = true;
                        }
                    }
                }
                _ => {}
            }
            return any;
        }

        let mut any = false;
        for row in 0..m {
            if matched[row] {
                any = true;
                continue;
            }
            let classes_ok = class_checks.iter().all(|&(ov, gid)| {
                (ov != 0 && (self.edge_overlay[row] & ov) != 0)
                    || gid.is_some_and(|cid| view.edge_has_class_id_row(row, cid))
            });
            if !classes_ok {
                continue;
            }
            let data = view.edge_data_row(row);
            let attrs_ok = sel
                .attrs
                .iter()
                .all(|pred| match_attr_edge(pred, view, row, data));
            if attrs_ok {
                matched[row] = true;
                any = true;
            }
        }
        any
    }

    fn apply_edge_decl(
        &mut self,
        view: GraphRead<'_>,
        decl: &Declaration,
        unconditional: bool,
        matched: &[bool],
    ) {
        let m = view.edge_count();
        match decl {
            Declaration::LineColor(ColorExpr::Literal(rgb)) => {
                if unconditional {
                    self.edge_color.fill(*rgb);
                } else {
                    for (dst, &flag) in self.edge_color.iter_mut().zip(matched) {
                        if flag {
                            *dst = *rgb;
                        }
                    }
                }
            }
            Declaration::LineColor(ColorExpr::Data(field)) => {
                for row in 0..m {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(s) = view.edge_data_row(row).get(field).and_then(|v| v.as_str())
                        && let Some(rgb) = parse_color_literal(s)
                    {
                        self.edge_color[row] = rgb;
                    }
                }
            }
            Declaration::LineColor(ColorExpr::MapData {
                field,
                lo,
                hi,
                c1,
                c2,
            }) => {
                if let Some(col) = view.edge_f64_column(field) {
                    let vals = col.values();
                    let pres = col.present();
                    for row in 0..m {
                        if (unconditional || matched[row]) && pres[row] {
                            self.edge_color[row] = eval_map_color(vals[row], *lo, *hi, *c1, *c2);
                        }
                    }
                } else {
                    for row in 0..m {
                        if !unconditional && !matched[row] {
                            continue;
                        }
                        if let Some(v) = view.edge_data_row(row).get(field).and_then(|v| v.as_f64())
                        {
                            self.edge_color[row] = eval_map_color(v, *lo, *hi, *c1, *c2);
                        }
                    }
                }
            }
            Declaration::Opacity(NumberExpr::Literal(v)) => {
                let v = v.clamp(0.0, 1.0);
                if unconditional {
                    self.edge_opacity.fill(v);
                } else {
                    for (dst, &flag) in self.edge_opacity.iter_mut().zip(matched) {
                        if flag {
                            *dst = v;
                        }
                    }
                }
            }
            Declaration::Opacity(NumberExpr::Data(field)) => {
                for row in 0..m {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(v) = view.edge_data_row(row).get(field).and_then(|v| v.as_f64()) {
                        self.edge_opacity[row] = v.clamp(0.0, 1.0);
                    }
                }
            }
            Declaration::Opacity(NumberExpr::MapData {
                field,
                lo,
                hi,
                out_lo,
                out_hi,
            }) => {
                for row in 0..m {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(v) = view.edge_data_row(row).get(field).and_then(|v| v.as_f64()) {
                        self.edge_opacity[row] =
                            eval_map_number(v, *lo, *hi, *out_lo, *out_hi).clamp(0.0, 1.0);
                    }
                }
            }
            Declaration::Width(NumberExpr::Literal(v)) => {
                if *v > 0.0 {
                    if unconditional {
                        self.edge_width.fill(*v);
                    } else {
                        for (dst, &flag) in self.edge_width.iter_mut().zip(matched) {
                            if flag {
                                *dst = *v;
                            }
                        }
                    }
                }
            }
            Declaration::Width(NumberExpr::Data(field)) => {
                for row in 0..m {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(v) = view.edge_data_row(row).get(field).and_then(|v| v.as_f64())
                        && v > 0.0
                    {
                        self.edge_width[row] = v;
                    }
                }
            }
            Declaration::Width(NumberExpr::MapData {
                field,
                lo,
                hi,
                out_lo,
                out_hi,
            }) => {
                for row in 0..m {
                    if !unconditional && !matched[row] {
                        continue;
                    }
                    if let Some(v) = view.edge_data_row(row).get(field).and_then(|v| v.as_f64()) {
                        let w = eval_map_number(v, *lo, *hi, *out_lo, *out_hi);
                        if w > 0.0 {
                            self.edge_width[row] = w;
                        }
                    }
                }
            }
            Declaration::ZIndex(z) => {
                if unconditional {
                    self.edge_z.fill(*z);
                } else {
                    for (dst, &flag) in self.edge_z.iter_mut().zip(matched) {
                        if flag {
                            *dst = *z;
                        }
                    }
                }
            }
            Declaration::CurveStyle(cs) => {
                if unconditional {
                    self.edge_curve_style.fill(*cs);
                } else {
                    for (dst, &flag) in self.edge_curve_style.iter_mut().zip(matched) {
                        if flag {
                            *dst = *cs;
                        }
                    }
                }
            }
            Declaration::TargetArrowShape(a) => {
                if unconditional {
                    self.edge_target_arrow.fill(*a);
                } else {
                    for (dst, &flag) in self.edge_target_arrow.iter_mut().zip(matched) {
                        if flag {
                            *dst = *a;
                        }
                    }
                }
            }
            Declaration::SourceArrowShape(a) => {
                if unconditional {
                    self.edge_source_arrow.fill(*a);
                } else {
                    for (dst, &flag) in self.edge_source_arrow.iter_mut().zip(matched) {
                        if flag {
                            *dst = *a;
                        }
                    }
                }
            }
            Declaration::BackgroundColor(_)
            | Declaration::Height(_)
            | Declaration::Shape(_)
            | Declaration::Label(_)
            | Declaration::FontSize(_)
            | Declaration::TextColor(_) => {}
        }
    }

    /// Dims nodes whose `score < threshold` via the view-local `.dim` overlay and
    /// re-evaluates only nodes through `stylesheet`. Never touches edges unless
    /// `node_radius` geometry changed.
    ///
    /// Returns `(dimmed_count, geometry_changed)`.
    pub fn apply_filter(
        &mut self,
        view: GraphRead<'_>,
        stylesheet: &Stylesheet,
        threshold: f64,
    ) -> (u32, bool) {
        self.filter_threshold = threshold;
        let dimmed = self.set_filter_bits(view, threshold);
        let geom_changed = self.evaluate_nodes(view, stylesheet);
        if geom_changed {
            self.touch_edges();
        }
        (dimmed, geom_changed)
    }

    /// Fades every element except the closed neighbourhood of `node` and evaluates
    /// nodes and edges through `stylesheet`.
    ///
    /// Returns `(unfaded_count, geometry_changed)`.
    pub fn highlight(
        &mut self,
        view: GraphRead<'_>,
        stylesheet: &Stylesheet,
        node: NodeId,
    ) -> Result<(u32, bool), GraphError> {
        let row = view.node_row(node)?;
        for c in &mut self.node_overlay {
            *c |= CLASS_FADED;
        }
        for c in &mut self.edge_overlay {
            *c |= CLASS_FADED;
        }
        self.node_overlay[row] &= !CLASS_FADED;

        let inc_off = view.incident_offsets();
        let inc = view.incident_edges_slice();
        let inc_slice = &inc[inc_off[row] as usize..inc_off[row + 1] as usize];
        for &e_row in inc_slice {
            self.edge_overlay[e_row as usize] &= !CLASS_FADED;
        }

        let nbr_off = view.neighbour_offsets();
        let nbr = view.neighbours_slice();
        let nbr_slice = &nbr[nbr_off[row] as usize..nbr_off[row + 1] as usize];
        for &n_row in nbr_slice {
            self.node_overlay[n_row as usize] &= !CLASS_FADED;
        }

        self.faded = true;
        let geom_changed = self.evaluate_nodes(view, stylesheet);
        let edges_changed = self.evaluate_edges(view, stylesheet);
        if geom_changed && !edges_changed {
            self.touch_edges();
        }
        Ok((1 + inc_slice.len() as u32 + nbr_slice.len() as u32, geom_changed))
    }

    /// Clears `.faded` overlay from all elements and re-evaluates through `stylesheet`.
    /// Returns `true` if node geometry changed.
    pub fn unhighlight(&mut self, view: GraphRead<'_>, stylesheet: &Stylesheet) -> bool {
        if !self.faded {
            return false;
        }
        for c in &mut self.node_overlay {
            *c &= !CLASS_FADED;
        }
        for c in &mut self.edge_overlay {
            *c &= !CLASS_FADED;
        }
        self.faded = false;
        let geom_changed = self.evaluate_nodes(view, stylesheet);
        let edges_changed = self.evaluate_edges(view, stylesheet);
        if geom_changed && !edges_changed {
            self.touch_edges();
        }
        geom_changed
    }

    /// Runs undirected unit-weight BFS from `root`, populates the view-local `hops`
    /// column + `.hops` class, and re-evaluates only nodes through `stylesheet`.
    pub fn hops_from(
        &mut self,
        view: GraphRead<'_>,
        stylesheet: &Stylesheet,
        root: NodeId,
    ) -> Result<(u32, u32, bool), GraphError> {
        let root_row = view.node_row(root)?;
        let n = view.node_count();
        const UNREACHED: u32 = u32::MAX;
        let mut hops = vec![UNREACHED; n];
        let mut queue = Vec::with_capacity(n);
        hops[root_row] = 0;
        queue.push(root_row as u32);
        let nbr_off = view.neighbour_offsets();
        let nbr = view.neighbours_slice();
        let mut head = 0usize;
        while head < queue.len() {
            let v = queue[head] as usize;
            head += 1;
            let d = hops[v] + 1;
            for &other in &nbr[nbr_off[v] as usize..nbr_off[v + 1] as usize] {
                let o = other as usize;
                if hops[o] == UNREACHED {
                    hops[o] = d;
                    queue.push(other);
                }
            }
        }
        self.view_hops.clear();
        self.view_hops.reserve(n.saturating_sub(self.view_hops.capacity()));
        for &h in &hops {
            self.view_hops
                .push(if h == UNREACHED { f64::INFINITY } else { h as f64 });
        }
        for c in &mut self.node_overlay {
            *c |= CLASS_HOPS;
        }
        self.hops_on = true;
        let geom_changed = self.evaluate_nodes(view, stylesheet);
        if geom_changed {
            self.touch_edges();
        }
        let max_hops = queue.last().map_or(0, |&v| hops[v as usize]);
        Ok((queue.len() as u32, max_hops, geom_changed))
    }

    /// Clears `.hops` overlay and re-evaluates only nodes through `stylesheet`.
    pub fn clear_hops(&mut self, view: GraphRead<'_>, stylesheet: &Stylesheet) -> bool {
        if !self.hops_on {
            return false;
        }
        for c in &mut self.node_overlay {
            *c &= !CLASS_HOPS;
        }
        self.hops_on = false;
        let geom_changed = self.evaluate_nodes(view, stylesheet);
        if geom_changed {
            self.touch_edges();
        }
        geom_changed
    }

    /// Returns the resolved `0x00RRGGBB` colour for a dense node row.
    #[inline]
    pub fn node_color_rgb(&self, row: usize) -> Option<u32> {
        self.node_color.get(row).copied()
    }

    /// Returns the resolved opacity for a dense node row.
    #[inline]
    pub fn node_opacity(&self, row: usize) -> Option<f64> {
        self.node_opacity.get(row).copied()
    }

    /// Returns the resolved disc radius (`width / 2`) for a dense node row.
    #[inline]
    pub fn node_radius(&self, row: usize) -> Option<f64> {
        self.node_radius.get(row).copied()
    }

    /// Returns the resolved node shape for a dense node row.
    #[inline]
    pub fn node_shape(&self, row: usize) -> Option<NodeShape> {
        self.node_shape.get(row).copied()
    }

    /// Returns the resolved node `z-index` for a dense node row.
    #[inline]
    pub fn node_z_index(&self, row: usize) -> Option<i32> {
        self.node_z.get(row).copied()
    }

    /// Returns the resolved node label text for a dense node row, if any.
    #[inline]
    pub fn node_label(&self, row: usize) -> Option<&str> {
        self.node_label.get(row).and_then(Option::as_deref)
    }

    /// Returns the resolved edge curve style for a dense edge row.
    #[inline]
    pub fn edge_curve_style(&self, row: usize) -> Option<CurveStyle> {
        self.edge_curve_style.get(row).copied()
    }

    /// Returns the resolved edge target arrowhead shape for a dense edge row.
    #[inline]
    pub fn edge_target_arrow(&self, row: usize) -> Option<ArrowShape> {
        self.edge_target_arrow.get(row).copied()
    }

    /// Returns style evaluation and invalidation counters.
    #[inline]
    pub const fn stats(&self) -> StyleStats {
        self.stats
    }

    /// Releases retained visual buffers (used on disposal).
    pub fn release_buffers(&mut self) {
        self.node_overlay = Vec::new();
        self.edge_overlay = Vec::new();
        self.view_hops = Vec::new();
        self.node_color = Vec::new();
        self.node_opacity = Vec::new();
        self.node_radius = Vec::new();
        self.node_half_h = Vec::new();
        self.node_shape = Vec::new();
        self.node_z = Vec::new();
        self.node_label = Vec::new();
        self.node_font_size = Vec::new();
        self.node_text_color = Vec::new();
        self.edge_color = Vec::new();
        self.edge_opacity = Vec::new();
        self.edge_width = Vec::new();
        self.edge_z = Vec::new();
        self.edge_curve_style = Vec::new();
        self.edge_target_arrow = Vec::new();
        self.edge_source_arrow = Vec::new();
        self.ends = Vec::new();
        self.faded = false;
        self.hops_on = false;
        self.has_rich_node_geometry = false;
        self.has_rich_edge_geometry = false;
        self.has_labels = false;
    }

    /// Approximate retained heap memory in bytes.
    pub fn retained_bytes(&self) -> usize {
        self.node_overlay.capacity()
            + self.edge_overlay.capacity()
            + self.view_hops.capacity() * 8
            + self.node_color.capacity() * 4
            + self.node_opacity.capacity() * 8
            + self.node_radius.capacity() * 8
            + self.node_half_h.capacity() * 8
            + self.node_shape.capacity() * core::mem::size_of::<NodeShape>()
            + self.node_z.capacity() * 4
            + self.node_label.capacity() * core::mem::size_of::<Option<String>>()
            + self.node_font_size.capacity() * 8
            + self.node_text_color.capacity() * 4
            + self.edge_color.capacity() * 4
            + self.edge_opacity.capacity() * 8
            + self.edge_width.capacity() * 8
            + self.edge_z.capacity() * 4
            + self.edge_curve_style.capacity() * core::mem::size_of::<CurveStyle>()
            + self.edge_target_arrow.capacity() * core::mem::size_of::<ArrowShape>()
            + self.edge_source_arrow.capacity() * core::mem::size_of::<ArrowShape>()
            + self.ends.capacity() * core::mem::size_of::<[f64; 4]>()
    }
}

#[inline]
fn overlay_bit_for(class: &str) -> u8 {
    match class {
        "faded" => CLASS_FADED,
        "dim" => CLASS_DIM,
        "hops" => CLASS_HOPS,
        _ => 0,
    }
}
