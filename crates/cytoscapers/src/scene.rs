//! Per-view graph scene combining camera, spatial hit grid, compiled
//! [`Stylesheet`] evaluation, and CPU rasterizer with isolated caches.

use crate::edit::ChangeRecord;
use crate::error::GraphError;
use crate::geometry::{EdgeGeometry, NodeGeometry, build_scene_geometry};
use crate::graph::Graph;
use crate::hit::HitGrid;
use crate::id::{EdgeId, ElementId, GraphId, NodeId, Revision};
use crate::interaction::OverlayPrimitive;
use crate::render::{CpuRasterizer, NODE_RADIUS, RenderStats};
use crate::style::ExplorerStyleState;
use crate::stylesheet::{StyleStats, Stylesheet};
use crate::text::{LabelCandidate, PlacedLabel, TextCacheStats, TextMetricCache, place_labels};
use crate::viewport::Viewport;

const DEFAULT_FIT_PADDING_CSS: f64 = 20.0;
const DEFAULT_PICK_MARGIN_CSS: f64 = 2.0;

/// Diagnostic summary returned by [`Scene::render_zoom_preview`] and [`Scene::render_indexed_detail`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ZoomPreviewStats {
    /// Number of candidate local/selected edges gathered from the spatial grid.
    pub candidate_edges: usize,
    /// Power-of-two sampling stride used (`1` = every candidate edge drawn).
    pub sample_stride: usize,
    /// True if the indexed spatial path was used; `false` if full scan fallback ran.
    pub used_index: bool,
}

/// Quality profile for [`Scene::render_adaptive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QualityProfile {
    /// Draw every visible edge and node at full fidelity (reusing edge cache when valid).
    #[default]
    Full,
    /// Prefer spatial indexing when zoomed in and density-preserving sampling above edge/node budgets.
    Balanced,
    /// Aggressive gesture/overview budget targeting interactive frame times up to 1M nodes.
    FastOverview,
}

/// Explicit budgets for [`Scene::render_adaptive`]. Visual simplification never
/// alters graph storage, queries, or picking semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveDetailConfig {
    /// Quality profile preset.
    pub profile: QualityProfile,
    /// Target maximum edges rasterized in one adaptive frame before power-of-two sampling kicks in.
    pub edge_budget: usize,
    /// Target maximum nodes splatted in one adaptive overview frame before power-of-two sampling kicks in.
    pub node_budget: usize,
    /// Maximum unselected on-screen label candidates scanned before collision culling.
    pub max_label_candidates: usize,
}

impl Default for AdaptiveDetailConfig {
    fn default() -> Self {
        Self::balanced()
    }
}

impl AdaptiveDetailConfig {
    /// Full fidelity with zero simplification.
    pub const fn full() -> Self {
        Self {
            profile: QualityProfile::Full,
            edge_budget: usize::MAX,
            node_budget: usize::MAX,
            max_label_candidates: 4096,
        }
    }

    /// Balanced adaptive profile suitable for 10k–50k interactive exploration.
    pub const fn balanced() -> Self {
        Self {
            profile: QualityProfile::Balanced,
            edge_budget: 32_768,
            node_budget: 131_072,
            max_label_candidates: 512,
        }
    }

    /// Fast gesture/million-node overview profile targeting sub-16.7 ms interaction.
    pub const fn fast_overview() -> Self {
        Self {
            profile: QualityProfile::FastOverview,
            edge_budget: 12_288,
            node_budget: 65_536,
            max_label_candidates: 128,
        }
    }
}

/// Per-frame detail and simplification counters returned by [`Scene::render_adaptive`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameDetailStats {
    /// Whether visual simplification (indexing or strided sampling) was applied.
    pub simplified: bool,
    /// True if the spatial edge index was used (zoomed-in local path).
    pub used_spatial_index: bool,
    /// Effective edge sampling stride (`1` = full detail).
    pub edge_stride: usize,
    /// Effective node sampling stride (`1` = full detail).
    pub node_stride: usize,
    /// Number of edges actually submitted to the rasterizer.
    pub edges_drawn: usize,
    /// Number of labels placed on screen.
    pub labels_placed: usize,
}

/// Self-contained per-view rendering, styling, and picking scene.
///
/// Each `Scene` owns its own [`Viewport`], [`HitGrid`], [`Stylesheet`],
/// resolved [`ExplorerStyleState`], and [`CpuRasterizer`]. Two views inspecting
/// the same [`Graph`] (or separate graphs) can have different stylesheets,
/// canvas sizes, device scales, cameras, filters, highlights, and hop overlays
/// without sharing mutable cache state.
#[derive(Debug, Clone)]
pub struct Scene {
    viewport: Viewport,
    grid: HitGrid,
    grid_stale: bool,
    stylesheet: Stylesheet,
    style: ExplorerStyleState,
    raster: CpuRasterizer,
    synced_graph_id: Option<GraphId>,
    synced_revision: Revision,
    synced_topology_rebuilds: u64,
    pending_node_style_eval: bool,
    pending_edge_style_eval: bool,
    cached_node_geom: Vec<NodeGeometry>,
    node_draw_order: Vec<usize>,
    cached_edge_geom: Vec<EdgeGeometry>,
    edge_draw_order: Vec<usize>,
    geom_stale: bool,
    text_cache: TextMetricCache,
    placed_labels: Vec<PlacedLabel>,
    overlays: Vec<OverlayPrimitive>,
    prioritized_label_rows: Vec<usize>,
}

impl Scene {
    /// Creates a new per-view scene sized to `css_width × css_height` at `device_scale`,
    /// configured with [`Stylesheet::explorer_default`].
    pub fn new(css_width: u32, css_height: u32, device_scale: f64) -> Self {
        Self::with_stylesheet(css_width, css_height, device_scale, Stylesheet::explorer_default())
    }

    /// Creates a new per-view scene with a custom compiled [`Stylesheet`].
    pub fn with_stylesheet(
        css_width: u32,
        css_height: u32,
        device_scale: f64,
        stylesheet: Stylesheet,
    ) -> Self {
        let viewport = Viewport::new(css_width, css_height, device_scale);
        let raster = CpuRasterizer::new(viewport.buffer_width(), viewport.buffer_height());
        Self {
            viewport,
            grid: HitGrid::new(),
            grid_stale: true,
            stylesheet,
            style: ExplorerStyleState::new(),
            raster,
            synced_graph_id: None,
            synced_revision: Revision::INITIAL,
            synced_topology_rebuilds: 0,
            pending_node_style_eval: false,
            pending_edge_style_eval: false,
            cached_node_geom: Vec::new(),
            node_draw_order: Vec::new(),
            cached_edge_geom: Vec::new(),
            edge_draw_order: Vec::new(),
            geom_stale: true,
            text_cache: TextMetricCache::default(),
            placed_labels: Vec::new(),
            overlays: Vec::new(),
            prioritized_label_rows: Vec::new(),
        }
    }

    /// Borrows the active compiled [`Stylesheet`].
    #[inline]
    pub const fn stylesheet(&self) -> &Stylesheet {
        &self.stylesheet
    }

    /// Replaces the scene's [`Stylesheet`] and marks both node and edge styles
    /// for coalesced re-evaluation on the next render or query.
    pub fn set_stylesheet(&mut self, stylesheet: Stylesheet) {
        self.stylesheet = stylesheet;
        self.pending_node_style_eval = true;
        self.pending_edge_style_eval = true;
    }

    /// Borrows the scene's [`Viewport`].
    #[inline]
    pub const fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    /// Mutably borrows the scene's [`Viewport`].
    #[inline]
    pub fn viewport_mut(&mut self) -> &mut Viewport {
        &mut self.viewport
    }

    /// Updates CSS dimensions and device pixel ratio, resizing the raster buffers
    /// and invalidating the cached edge layer.
    pub fn resize(&mut self, css_width: u32, css_height: u32, device_scale: f64) {
        self.viewport.resize(css_width, css_height, device_scale);
        self.raster
            .resize(self.viewport.buffer_width(), self.viewport.buffer_height());
    }

    /// Records a [`ChangeRecord`] produced by [`Graph::commit`] or [`Graph::apply_patch`],
    /// consulting [`Stylesheet::dependencies`] to separate geometry changes from
    /// paint-only updates and coalesce multiple edits before the next frame.
    pub fn notify_change(&mut self, graph: &Graph, change: &ChangeRecord) {
        if self.synced_graph_id != Some(graph.id()) || change.topology_changed {
            // Full structural resync will run on next sync_graph().
            self.synced_graph_id = None;
            return;
        }
        let view = graph.read();
        let deps = self.stylesheet.dependencies();

        if change.positions_changed {
            self.style.refresh_ends(view);
            self.grid_stale = true;
            self.geom_stale = true;
        }
        if change.data_changed {
            let touches_node_data = change.changed_data_keys.iter().any(|k| {
                deps.node_paint_data.contains(k) || deps.node_geometry_data.contains(k)
            });
            let touches_edge_data = change
                .changed_data_keys
                .iter()
                .any(|k| deps.data_affects_edges(k));
            if touches_node_data {
                self.pending_node_style_eval = true;
            }
            if touches_edge_data {
                self.pending_edge_style_eval = true;
            }
        }
        if change.classes_changed {
            let mut touched_nodes = false;
            let mut touched_edges = false;
            for el in &change.class_elements {
                match el {
                    crate::id::ElementId::Node(_) => touched_nodes = true,
                    crate::id::ElementId::Edge(_) => touched_edges = true,
                }
            }
            if touched_nodes {
                self.pending_node_style_eval = true;
            }
            if touched_edges {
                self.pending_edge_style_eval = true;
            }
        }
        self.synced_revision = graph.revision();
    }

    /// Synchronizes per-view style buffers and invalidation flags with `graph`.
    ///
    /// - On a new graph or structural topology rebuild: resyncs visual columns,
    ///   packed edge endpoints, and marks the picking grid stale.
    /// - On an unnotified non-structural revision change (e.g. `set_all_positions`
    ///   or direct `graph.commit` without `notify_change`): refreshes packed edge
    ///   endpoints if positions changed and re-evaluates coalesced styles.
    /// - On an unchanged revision with no pending style dirty flags: no-op.
    pub fn sync_graph(&mut self, graph: &Graph) {
        let view = graph.read();
        let topo_rebuilds = view.topology_rebuild_count();
        let graph_changed = self.synced_graph_id != Some(graph.id())
            || self.synced_topology_rebuilds != topo_rebuilds;

        if graph_changed {
            self.style.sync_from_graph(view, &self.stylesheet);
            self.grid_stale = true;
            self.geom_stale = true;
            self.synced_graph_id = Some(graph.id());
            self.synced_revision = graph.revision();
            self.synced_topology_rebuilds = topo_rebuilds;
            self.pending_node_style_eval = false;
            self.pending_edge_style_eval = false;
            return;
        }

        if self.synced_revision != graph.revision() {
            // Check whether positions actually moved before touching edges or hit grid.
            let positions_changed = self.ends_differ(view);
            if positions_changed {
                self.style.refresh_ends(view);
                self.grid_stale = true;
                self.geom_stale = true;
            }
            self.pending_node_style_eval = true;
            self.pending_edge_style_eval = true;
            self.synced_revision = graph.revision();
        }

        if self.pending_node_style_eval {
            self.pending_node_style_eval = false;
            let geom_changed = self.style.evaluate_nodes(view, &self.stylesheet);
            if geom_changed {
                self.grid_stale = true;
                self.geom_stale = true;
                self.style.touch_edges();
            }
        }
        if self.pending_edge_style_eval {
            self.pending_edge_style_eval = false;
            if self.style.evaluate_edges(view, &self.stylesheet) {
                self.geom_stale = true;
                self.grid.invalidate_edge_index();
            }
        }
    }

    fn ends_differ(&self, view: crate::graph::GraphRead<'_>) -> bool {
        let src = view.sources();
        let dst = view.targets();
        if self.style.ends.len() != src.len() {
            return true;
        }
        let x = view.x_slice();
        let y = view.y_slice();
        for (i, &[ex0, ey0, ex1, ey1]) in self.style.ends.iter().enumerate() {
            let s = src[i] as usize;
            let t = dst[i] as usize;
            if ex0.to_bits() != x[s].to_bits()
                || ey0.to_bits() != y[s].to_bits()
                || ex1.to_bits() != x[t].to_bits()
                || ey1.to_bits() != y[t].to_bits()
            {
                return true;
            }
        }
        false
    }

    /// Fits the current graph into the viewport with 20 CSS px padding.
    pub fn fit(&mut self, graph: &Graph) {
        self.sync_graph(graph);
        let view = graph.read();
        let pad_radius = self.style.max_node_radius.max(NODE_RADIUS);
        self.viewport.fit(
            view.x_slice(),
            view.y_slice(),
            view.has_position_slice(),
            DEFAULT_FIT_PADDING_CSS,
            pad_radius,
        );
    }

    /// Translates the camera by `(dx_css, dy_css)` CSS pixels.
    #[inline]
    pub fn pan_by(&mut self, dx_css: f64, dy_css: f64) {
        self.viewport.pan_by(dx_css, dy_css);
    }

    /// Applies wheel zoom anchored at CSS pixel `(px_css, py_css)`.
    #[inline]
    pub fn zoom_at_css(&mut self, px_css: f64, py_css: f64, delta_y: f64) {
        self.viewport.zoom_at_css(px_css, py_css, delta_y);
    }

    /// Rebuilds the spatial picking grid immediately if stale.
    pub fn ensure_hit_grid(&mut self, graph: &Graph) {
        self.sync_graph(graph);
        if self.grid_stale {
            let view = graph.read();
            self.grid
                .rebuild(view.x_slice(), view.y_slice(), view.has_position_slice());
            self.grid_stale = false;
        }
    }

    /// Rebuilds shared node/edge routed geometry and draw-order tables if stale.
    pub fn ensure_geometry(&mut self, graph: &Graph) {
        self.sync_graph(graph);
        if self.geom_stale {
            let view = graph.read();
            let (nodes, node_order, edges, edge_order) = build_scene_geometry(
                view,
                &self.style.node_shape,
                &self.style.node_radius,
                &self.style.node_half_h,
                &self.style.node_z,
                &self.style.edge_width,
                &self.style.edge_z,
                &self.style.edge_curve_style,
                &self.style.edge_target_arrow,
                &self.style.edge_source_arrow,
            );
            self.cached_node_geom = nodes;
            self.node_draw_order = node_order;
            self.cached_edge_geom = edges;
            self.edge_draw_order = edge_order;
            self.geom_stale = false;
        }
    }

    /// Returns the shared resolved node geometry table used by rendering and picking.
    pub fn node_geometries(&mut self, graph: &Graph) -> &[NodeGeometry] {
        self.ensure_geometry(graph);
        &self.cached_node_geom
    }

    /// Returns the shared resolved edge geometry table used by rendering and picking.
    pub fn edge_geometries(&mut self, graph: &Graph) -> &[EdgeGeometry] {
        self.ensure_geometry(graph);
        &self.cached_edge_geom
    }

    /// Picks the topmost node under canvas-local CSS coordinates `(css_x, css_y)`.
    ///
    /// Uses shared shape geometry and `z-index` draw order when rich node shapes
    /// or `z-index` are active; otherwise uses the fast spatial [`HitGrid`].
    pub fn pick_css(&mut self, graph: &Graph, css_x: f64, css_y: f64) -> Option<NodeId> {
        self.sync_graph(graph);
        let (mx, my) = self.viewport.css_to_model(css_x, css_y);
        if self.style.has_rich_node_geometry {
            self.ensure_geometry(graph);
            let view = graph.read();
            let has_pos = view.has_position_slice();
            let margin_model = DEFAULT_PICK_MARGIN_CSS / self.viewport.zoom().max(1e-6);
            for &row in self.node_draw_order.iter().rev() {
                if !has_pos[row] {
                    continue;
                }
                if self.cached_node_geom[row].contains_model_point(mx, my, margin_model) {
                    return view.node_at_row(row);
                }
            }
            return None;
        }
        self.ensure_hit_grid(graph);
        let view = graph.read();
        let row = if let Some(uniform_r) = self.style.uniform_node_radius {
            self.grid.find_model(
                view.x_slice(),
                view.y_slice(),
                mx,
                my,
                self.viewport.zoom(),
                uniform_r,
                DEFAULT_PICK_MARGIN_CSS,
            )?
        } else {
            self.grid.find_model_variable(
                view.x_slice(),
                view.y_slice(),
                &self.style.node_radius,
                self.style.max_node_radius,
                mx,
                my,
                self.viewport.zoom(),
                DEFAULT_PICK_MARGIN_CSS,
            )?
        };
        view.node_at_row(row)
    }

    /// Picks the topmost interactive element (node in Layer 1, then edge in Layer 0)
    /// under canvas-local CSS coordinates `(css_x, css_y)`, respecting `z-index`
    /// and insertion order. Labels (Layer 2) and overlays (Layer 3) do not intercept hits.
    pub fn pick_element_css(&mut self, graph: &Graph, css_x: f64, css_y: f64) -> Option<ElementId> {
        self.ensure_geometry(graph);
        let (mx, my) = self.viewport.css_to_model(css_x, css_y);
        let view = graph.read();
        let has_pos = view.has_position_slice();
        let zoom = self.viewport.zoom().max(1e-6);
        let node_margin = DEFAULT_PICK_MARGIN_CSS / zoom;
        for &row in self.node_draw_order.iter().rev() {
            if !has_pos[row] {
                continue;
            }
            if self.cached_node_geom[row].contains_model_point(mx, my, node_margin) {
                return view.node_at_row(row).map(ElementId::Node);
            }
        }
        let edge_margin = (DEFAULT_PICK_MARGIN_CSS + 2.0) / zoom;
        for &row in self.edge_draw_order.iter().rev() {
            if self.cached_edge_geom[row].contains_model_point(mx, my, edge_margin) {
                return view.edge_at_row(row).map(ElementId::Edge);
            }
        }
        None
    }

    /// Sets Layer 3 non-interactive overlay primitives and prioritized node rows
    /// whose labels are placed ahead of unselected labels.
    pub fn set_overlays(
        &mut self,
        overlays: Vec<OverlayPrimitive>,
        prioritized_label_rows: Vec<usize>,
    ) {
        self.overlays = overlays;
        self.prioritized_label_rows = prioritized_label_rows;
    }

    /// Returns currently attached Layer 3 overlay primitives.
    #[inline]
    pub fn overlays(&self) -> &[OverlayPrimitive] {
        &self.overlays
    }

    /// Returns the collision-culled labels placed on the most recent render pass.
    #[inline]
    pub fn placed_labels(&self) -> &[PlacedLabel] {
        &self.placed_labels
    }

    /// Returns text measurement cache hit/miss statistics.
    #[inline]
    pub fn text_cache_stats(&self) -> TextCacheStats {
        self.text_cache.stats()
    }

    /// Applies the score filter (`score < threshold` gets view-local `.dim`) through
    /// the active [`Stylesheet`]. Returns the number of dimmed nodes without
    /// invalidating the edge layer when `.dim` only affects node paint.
    pub fn filter(&mut self, graph: &Graph, threshold: f64) -> u32 {
        self.sync_graph(graph);
        let (dimmed, geom_changed) =
            self.style
                .apply_filter(graph.read(), &self.stylesheet, threshold);
        if geom_changed {
            self.grid_stale = true;
            self.geom_stale = true;
        }
        dimmed
    }

    /// Highlights the closed neighbourhood of `node` by setting view-local `.faded`
    /// on all other elements and evaluating the active [`Stylesheet`].
    /// Returns the count of unfaded elements.
    pub fn highlight(&mut self, graph: &Graph, node: NodeId) -> Result<u32, GraphError> {
        self.sync_graph(graph);
        let (kept, geom_changed) =
            self.style
                .highlight(graph.read(), &self.stylesheet, node)?;
        if geom_changed {
            self.grid_stale = true;
            self.geom_stale = true;
        }
        Ok(kept)
    }

    /// Clears view-local `.faded` highlighting and re-evaluates through the active [`Stylesheet`].
    pub fn unhighlight(&mut self, graph: &Graph) {
        self.sync_graph(graph);
        if self.style.unhighlight(graph.read(), &self.stylesheet) {
            self.grid_stale = true;
            self.geom_stale = true;
        }
    }

    /// Colours nodes by undirected unit-weight hop distance from `root` through
    /// the active [`Stylesheet`]. Returns `(nodes_reached, max_hops)`.
    pub fn hops_from(&mut self, graph: &Graph, root: NodeId) -> Result<(u32, u32), GraphError> {
        self.sync_graph(graph);
        let (reached, max_hops, geom_changed) =
            self.style
                .hops_from(graph.read(), &self.stylesheet, root)?;
        if geom_changed {
            self.grid_stale = true;
            self.geom_stale = true;
        }
        Ok((reached, max_hops))
    }

    /// Clears view-local hop colouring and re-evaluates through the active [`Stylesheet`].
    pub fn clear_hops(&mut self, graph: &Graph) {
        self.sync_graph(graph);
        if self.style.clear_hops(graph.read(), &self.stylesheet) {
            self.grid_stale = true;
            self.geom_stale = true;
        }
    }

    /// Returns `true` if neighbourhood highlight (`.faded`) is currently active.
    #[inline]
    pub const fn is_highlighted(&self) -> bool {
        self.style.faded
    }

    /// Returns `true` if hop-distance colouring is currently active.
    #[inline]
    pub const fn is_hops_active(&self) -> bool {
        self.style.hops_on
    }

    /// Borrows the current per-view style state for diagnostics or tests.
    #[inline]
    pub const fn style(&self) -> &ExplorerStyleState {
        &self.style
    }

    /// Style evaluation and geometry-vs-paint invalidation counters.
    #[inline]
    pub const fn style_stats(&self) -> StyleStats {
        self.style.stats()
    }

    /// Renders a frame (reusing the cached edge layer when valid) and returns
    /// the backing RGBA pixel slice (`buffer_width * buffer_height * 4` bytes).
    pub fn render(&mut self, graph: &Graph) -> &[u8] {
        self.render_inner(graph, false)
    }

    /// Forces a full redraw bypassing the edge layer cache (used to verify
    /// incremental-vs-full pixel equivalence).
    pub fn render_full(&mut self, graph: &Graph) -> &[u8] {
        self.render_inner(graph, true)
    }

    fn render_inner(&mut self, graph: &Graph, force_full: bool) -> &[u8] {
        self.sync_graph(graph);
        if !self.style.uses_rich_geometry()
            && !self.style.has_labels
            && self.overlays.is_empty()
        {
            self.placed_labels.clear();
            let view = graph.read();
            self.raster.draw(
                view.x_slice(),
                view.y_slice(),
                view.has_position_slice(),
                &self.style,
                &self.viewport,
                force_full,
            );
            return self.raster.rgba_bytes();
        }

        self.ensure_geometry(graph);
        let view = graph.read();
        if self.style.has_labels {
            let has_pos = view.has_position_slice();
            let zoom = self.viewport.zoom();
            let (pan_x, pan_y) = self.viewport.pan();
            let css_w = f64::from(self.viewport.css_width());
            let css_h = f64::from(self.viewport.css_height());
            let mut candidates = Vec::new();
            let mut unselected_added = 0usize;
            const MAX_UNSELECTED_LABEL_CANDIDATES: usize = 512;
            for &row in &self.node_draw_order {
                if !has_pos[row] {
                    continue;
                }
                let Some(text) = self.style.node_label.get(row).and_then(Option::as_deref) else {
                    continue;
                };
                let ng = &self.cached_node_geom[row];
                let anchor_css_x = ng.cx * zoom + pan_x;
                let anchor_css_y = (ng.cy + ng.half_h) * zoom + pan_y + 4.0;
                // Viewport-cull off-screen label anchors before measuring or sorting.
                if anchor_css_x < -200.0
                    || anchor_css_x > css_w + 200.0
                    || anchor_css_y < -40.0
                    || anchor_css_y > css_h + 40.0
                {
                    continue;
                }
                let prioritized = self.prioritized_label_rows.contains(&row);
                if !prioritized {
                    if unselected_added >= MAX_UNSELECTED_LABEL_CANDIDATES {
                        continue;
                    }
                    unselected_added += 1;
                }
                candidates.push(LabelCandidate {
                    node_row: row,
                    text,
                    anchor_css_x,
                    anchor_css_y,
                    font_size_css: self.style.node_font_size[row],
                    color_rgb: self.style.node_text_color[row],
                    opacity: self.style.node_opacity[row],
                    prioritized,
                });
            }
            self.placed_labels = place_labels(
                &candidates,
                css_w,
                css_h,
                self.viewport.device_scale(),
                &mut self.text_cache,
            );
        } else {
            self.placed_labels.clear();
        }

        self.raster.draw_layered(
            view.x_slice(),
            view.y_slice(),
            view.has_position_slice(),
            &self.style,
            &self.viewport,
            &self.cached_node_geom,
            &self.node_draw_order,
            &self.cached_edge_geom,
            &self.edge_draw_order,
            &self.placed_labels,
            &self.overlays,
            force_full,
        );
        self.raster.rgba_bytes()
    }

    fn ensure_edge_index(&mut self, graph: &Graph) {
        self.ensure_hit_grid(graph);
        if !self.grid.has_edge_index() {
            let view = graph.read();
            let visible: Vec<bool> = self.style.edge_opacity.iter().map(|&op| op > 0.0).collect();
            self.grid.rebuild_edge_index(
                view.x_slice(),
                view.y_slice(),
                view.has_position_slice(),
                view.sources(),
                view.targets(),
                &visible,
            );
        }
    }

    fn viewport_model_bounds(&self, pad_css: f64) -> (f64, f64, f64, f64) {
        let (x0, y0) = self.viewport.css_to_model(-pad_css, -pad_css);
        let (x1, y1) = self.viewport.css_to_model(
            f64::from(self.viewport.css_width()) + pad_css,
            f64::from(self.viewport.css_height()) + pad_css,
        );
        (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
    }

    fn selected_edge_rows(&self) -> Vec<u32> {
        self.overlays
            .iter()
            .filter_map(|ov| match *ov {
                OverlayPrimitive::SelectionEdgeHalo { edge_row, .. } => Some(edge_row as u32),
                _ => None,
            })
            .collect()
    }

    /// Returns visible edges touching the current viewport (including loops and
    /// parallel links, skipping hidden edges and offscreen crossings unless
    /// selected in Layer 3 overlays), in dense edge order.
    pub fn local_viewport_edges(&mut self, graph: &Graph) -> Vec<EdgeId> {
        self.ensure_edge_index(graph);
        let view = graph.read();
        let (min_x, min_y, max_x, max_y) = self.viewport_model_bounds(4.0);
        let visible: Vec<bool> = self.style.edge_opacity.iter().map(|&op| op > 0.0).collect();
        let selected = self.selected_edge_rows();
        let mut rows = Vec::new();
        self.grid.query_local_edges(
            view.x_slice(),
            view.y_slice(),
            view.sources(),
            view.targets(),
            min_x,
            min_y,
            max_x,
            max_y,
            &visible,
            &selected,
            &mut rows,
        );
        rows.into_iter()
            .filter_map(|r| view.edge_at_row(r as usize))
            .collect()
    }

    /// Renders a Boxer-style motion zoom preview drawing only local viewport edges
    /// (and selected crossings), down-sampling at a power-of-two stride above
    /// `edge_budget` without altering model coordinates.
    pub fn render_zoom_preview(
        &mut self,
        graph: &Graph,
        edge_budget: usize,
    ) -> (&[u8], ZoomPreviewStats) {
        self.ensure_edge_index(graph);
        let view = graph.read();
        let (min_x, min_y, max_x, max_y) = self.viewport_model_bounds(4.0);
        let visible: Vec<bool> = self.style.edge_opacity.iter().map(|&op| op > 0.0).collect();
        let selected = self.selected_edge_rows();
        let mut rows = Vec::new();
        self.grid.query_local_edges(
            view.x_slice(),
            view.y_slice(),
            view.sources(),
            view.targets(),
            min_x,
            min_y,
            max_x,
            max_y,
            &visible,
            &selected,
            &mut rows,
        );
        let budget = edge_budget.max(1);
        let mut stride = 1usize;
        while rows.len() / stride > budget {
            stride *= 2;
        }
        self.raster.draw_indexed(
            view.x_slice(),
            view.y_slice(),
            view.has_position_slice(),
            &self.style,
            &self.viewport,
            &rows,
            stride,
            true,
        );
        (
            self.raster.rgba_bytes(),
            ZoomPreviewStats {
                candidate_edges: rows.len(),
                sample_stride: stride,
                used_index: true,
            },
        )
    }

    /// Renders a settled detail frame using the spatial edge index when safe
    /// (local edges <= `max_indexed_edges` and no offscreen non-selected crossings
    /// when `crossings_visible` is false), or falls back cleanly to a full scan.
    pub fn render_indexed_detail(
        &mut self,
        graph: &Graph,
        crossings_visible: bool,
    ) -> (&[u8], ZoomPreviewStats) {
        self.ensure_edge_index(graph);
        let view = graph.read();
        let m = view.edge_count();
        if crossings_visible || self.style.uses_rich_geometry() {
            let _ = self.render_full(graph);
            return (
                self.raster.rgba_bytes(),
                ZoomPreviewStats {
                    candidate_edges: m,
                    sample_stride: 1,
                    used_index: false,
                },
            );
        }
        let (min_x, min_y, max_x, max_y) = self.viewport_model_bounds(4.0);
        let visible: Vec<bool> = self.style.edge_opacity.iter().map(|&op| op > 0.0).collect();
        let selected = self.selected_edge_rows();
        let mut rows = Vec::new();
        self.grid.query_local_edges(
            view.x_slice(),
            view.y_slice(),
            view.sources(),
            view.targets(),
            min_x,
            min_y,
            max_x,
            max_y,
            &visible,
            &selected,
            &mut rows,
        );
        let limit = 60_000usize.min(m / 6).max(64);
        if rows.len() <= limit {
            self.raster.draw_indexed(
                view.x_slice(),
                view.y_slice(),
                view.has_position_slice(),
                &self.style,
                &self.viewport,
                &rows,
                1,
                false,
            );
            (
                self.raster.rgba_bytes(),
                ZoomPreviewStats {
                    candidate_edges: rows.len(),
                    sample_stride: 1,
                    used_index: true,
                },
            )
        } else {
            let _ = self.render_full(graph);
            (
                self.raster.rgba_bytes(),
                ZoomPreviewStats {
                    candidate_edges: m,
                    sample_stride: 1,
                    used_index: false,
                },
            )
        }
    }

    /// Renders a frame using the configured [`AdaptiveDetailConfig`].
    ///
    /// - `QualityProfile::Full` delegates directly to [`Scene::render`].
    /// - `Balanced` and `FastOverview` keep exact detail when edge and node counts
    ///   fit within budget, use indexed viewport gathering when zoomed in, and
    ///   apply deterministic power-of-two density-preserving sampling for
    ///   massive overviews (e.g. 1M nodes) without altering graph queries or picking.
    pub fn render_adaptive(
        &mut self,
        graph: &Graph,
        config: AdaptiveDetailConfig,
    ) -> (&[u8], FrameDetailStats) {
        self.sync_graph(graph);
        let m = graph.read().edge_count();
        let n = graph.read().node_count();

        if config.profile == QualityProfile::Full
            || (m <= config.edge_budget && n <= config.node_budget)
            || self.style.uses_rich_geometry()
        {
            let _ = self.render(graph);
            return (
                self.raster.rgba_bytes(),
                FrameDetailStats {
                    simplified: false,
                    used_spatial_index: false,
                    edge_stride: 1,
                    node_stride: 1,
                    edges_drawn: m,
                    labels_placed: self.placed_labels.len(),
                },
            );
        }

        let mut e_stride = 1usize;
        while m / e_stride > config.edge_budget.max(1) {
            e_stride *= 2;
        }
        let mut n_stride = 1usize;
        while n / n_stride > config.node_budget.max(1) {
            n_stride *= 2;
        }
        let view = graph.read();
        self.placed_labels.clear();
        self.raster.draw_sampled_overview(
            view.x_slice(),
            view.y_slice(),
            view.has_position_slice(),
            &self.style,
            &self.viewport,
            e_stride,
            n_stride,
        );
        (
            self.raster.rgba_bytes(),
            FrameDetailStats {
                simplified: e_stride > 1 || n_stride > 1,
                used_spatial_index: false,
                edge_stride: e_stride,
                node_stride: n_stride,
                edges_drawn: m.div_ceil(e_stride),
                labels_placed: 0,
            },
        )
    }

    /// Returns the last rendered RGBA bytes without redrawing.
    #[inline]
    pub fn rgba_bytes(&self) -> &[u8] {
        self.raster.rgba_bytes()
    }

    /// Backing pixel buffer width in pixels.
    #[inline]
    pub fn buffer_width(&self) -> usize {
        self.viewport.buffer_width()
    }

    /// Backing pixel buffer height in pixels.
    #[inline]
    pub fn buffer_height(&self) -> usize {
        self.viewport.buffer_height()
    }

    /// Frame and edge-cache hit statistics.
    #[inline]
    pub const fn stats(&self) -> RenderStats {
        self.raster.stats()
    }

    /// Spatial hit-grid rebuild counter.
    #[inline]
    pub const fn hit_grid_builds(&self) -> u64 {
        self.grid.build_count()
    }

    /// Releases all retained frame, scratch, style, geometry, text, and picking buffers.
    pub fn release_buffers(&mut self) {
        self.raster.release_buffers();
        self.grid.release_buffers();
        self.style.release_buffers();
        self.cached_node_geom = Vec::new();
        self.node_draw_order = Vec::new();
        self.cached_edge_geom = Vec::new();
        self.edge_draw_order = Vec::new();
        self.text_cache.clear();
        self.placed_labels = Vec::new();
        self.overlays = Vec::new();
        self.prioritized_label_rows = Vec::new();
        self.grid_stale = true;
        self.geom_stale = true;
        self.synced_graph_id = None;
    }

    /// Total approximate heap bytes retained across raster, hit grid, geometry, and style buffers.
    pub fn retained_bytes(&self) -> usize {
        self.raster.retained_bytes()
            + self.grid.retained_bytes()
            + self.style.retained_bytes()
            + self.cached_node_geom.capacity() * core::mem::size_of::<NodeGeometry>()
            + self.node_draw_order.capacity() * core::mem::size_of::<usize>()
            + self.cached_edge_geom.capacity() * core::mem::size_of::<EdgeGeometry>()
            + self.edge_draw_order.capacity() * core::mem::size_of::<usize>()
            + self.placed_labels.capacity() * core::mem::size_of::<PlacedLabel>()
            + self.overlays.capacity() * core::mem::size_of::<OverlayPrimitive>()
    }
}
