//! Parameterized CPU software rasterizer with per-view edge layer caching.
//!
//! Extracted from `graph-explorer-rust/src/render.rs`, replacing hard-coded
//! frame dimensions with per-view parameterized dimensions and device scale,
//! and keying the cached edge layer by `(width, height, device_scale, zoom,
//! pan_x, pan_y, edge_version)`.

use crate::geometry::{
    ArrowShape, EdgeCurve, EdgeGeometry, NodeGeometry, NodeShape, arrow_vertices,
};
use crate::interaction::OverlayPrimitive;
use crate::style::ExplorerStyleState;
use crate::text::{PlacedLabel, glyph_5x7};
use crate::viewport::Viewport;

const BG: u32 = 0xffffff;
pub(crate) const NODE_RADIUS: f64 = 4.0;

const PAD: usize = 4;
/// Edge alpha is 16-bit fixed point in `0..=ONE`, preserving 0.01 px lines at 1M nodes.
const ONE: f64 = 65536.0;

#[inline(always)]
fn attenuate(t: &mut u16, a: u32) {
    *t -= ((*t as u32 * a) >> 16) as u16;
}

/// Cache key identifying the exact edge-layer image stored in `base`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BaseCacheKey {
    width: usize,
    height: usize,
    device_scale_bits: u64,
    zoom_bits: u64,
    pan_x_bits: u64,
    pan_y_bits: u64,
    edge_version: u64,
}

/// Frame and cache counters for a [`CpuRasterizer`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Total frames rendered by this rasterizer.
    pub total_frames: u64,
    /// Number of times the edge layer was rasterized from scratch.
    pub edge_layer_draws: u64,
    /// Number of frames that reused the cached edge layer.
    pub edge_cache_hits: u64,
}

/// Per-view RGBA CPU rasterizer with isolated scratch and edge-cache buffers.
#[derive(Debug, Clone)]
pub struct CpuRasterizer {
    width: usize,
    height: usize,
    tw: usize,
    th: usize,
    /// Packed `0xAABBGGRR` pixels (RGBA bytes in memory order on little-endian targets).
    pix: Vec<u32>,
    /// Transmittance grid for horizontal-major edges (`tw * th`).
    trans: Vec<u16>,
    /// Transposed transmittance grid for vertical-major edges (`tw * th`).
    trans_t: Vec<u16>,
    /// Sub-pixel node accumulator (`width * height`).
    acc: Vec<[f32; 4]>,
    /// Cached background + edges layer (`width * height`).
    base: Vec<u32>,
    base_key: Option<BaseCacheKey>,
    stats: RenderStats,
}

impl CpuRasterizer {
    /// Allocates buffers for a `width × height` backing pixel surface.
    pub fn new(width: usize, height: usize) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let tw = width + 2 * PAD;
        let th = height + 2 * PAD;
        Self {
            width,
            height,
            tw,
            th,
            pix: vec![0; width * height],
            trans: vec![u16::MAX; tw * th],
            trans_t: vec![u16::MAX; tw * th],
            acc: vec![[0.0; 4]; width * height],
            base: vec![0; width * height],
            base_key: None,
            stats: RenderStats::default(),
        }
    }

    /// Resizes backing buffers if dimensions changed, invalidating the edge cache.
    pub fn resize(&mut self, width: usize, height: usize) {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height && self.pix.len() == width * height {
            return;
        }
        self.width = width;
        self.height = height;
        self.tw = width + 2 * PAD;
        self.th = height + 2 * PAD;
        let px_len = width * height;
        let t_len = self.tw * self.th;
        self.pix.resize(px_len, 0);
        self.trans.resize(t_len, u16::MAX);
        self.trans_t.resize(t_len, u16::MAX);
        self.acc.resize(px_len, [0.0; 4]);
        self.base.resize(px_len, 0);
        self.base_key = None;
    }

    /// Backing pixel width.
    #[inline]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Backing pixel height.
    #[inline]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Returns the rendered RGBA byte slice (`width * height * 4` bytes).
    #[inline]
    pub fn rgba_bytes(&self) -> &[u8] {
        // SAFETY: `u32` has no padding bytes and `pix` is contiguous.
        unsafe { core::slice::from_raw_parts(self.pix.as_ptr() as *const u8, self.pix.len() * 4) }
    }

    /// Returns the rendered `0xAABBGGRR` pixel slice.
    #[inline]
    pub fn pixels(&self) -> &[u32] {
        &self.pix
    }

    /// Returns rendering and cache-hit counters.
    #[inline]
    pub const fn stats(&self) -> RenderStats {
        self.stats
    }

    /// Drops all backing buffers (used on view disposal).
    pub fn release_buffers(&mut self) {
        self.pix = Vec::new();
        self.trans = Vec::new();
        self.trans_t = Vec::new();
        self.acc = Vec::new();
        self.base = Vec::new();
        self.base_key = None;
    }

    /// Approximate heap bytes currently retained by all frame and scratch buffers.
    pub fn retained_bytes(&self) -> usize {
        self.pix.capacity() * 4
            + self.trans.capacity() * 2
            + self.trans_t.capacity() * 2
            + self.acc.capacity() * core::mem::size_of::<[f32; 4]>()
            + self.base.capacity() * 4
    }

    /// Draws the scene, reusing the cached edge layer whenever viewport, device
    /// scale, dimensions, and `edge_version` match.
    pub fn draw(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        viewport: &Viewport,
        force_full: bool,
    ) {
        let bw = viewport.buffer_width();
        let bh = viewport.buffer_height();
        self.resize(bw, bh);

        let scale = viewport.device_scale();
        let k = viewport.zoom() * scale;
        let (pan_x, pan_y) = viewport.pan();
        let ox = pan_x * scale;
        let oy = pan_y * scale;

        let key = BaseCacheKey {
            width: bw,
            height: bh,
            device_scale_bits: scale.to_bits(),
            zoom_bits: viewport.zoom().to_bits(),
            pan_x_bits: pan_x.to_bits(),
            pan_y_bits: pan_y.to_bits(),
            edge_version: style.edge_version,
        };

        if force_full || self.base_key != Some(key) {
            self.draw_edges(style, k, ox, oy);
            self.base_key = Some(key);
            self.stats.edge_layer_draws += 1;
        } else {
            self.stats.edge_cache_hits += 1;
        }

        self.pix.copy_from_slice(&self.base);
        self.draw_nodes(x, y, has_pos, style, k, ox, oy);
        self.stats.total_frames += 1;
    }

    /// Draws all four explicit layers bottom-to-top:
    /// Layer 0 (edges + arrowheads, cached), Layer 1 (node shapes in z-order),
    /// Layer 2 (collision-culled text labels), Layer 3 (selection & focus overlays).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_layered(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        viewport: &Viewport,
        node_geom: &[NodeGeometry],
        node_draw_order: &[usize],
        edge_geom: &[EdgeGeometry],
        edge_draw_order: &[usize],
        placed_labels: &[PlacedLabel],
        overlays: &[OverlayPrimitive],
        force_full: bool,
    ) {
        let bw = viewport.buffer_width();
        let bh = viewport.buffer_height();
        self.resize(bw, bh);

        let scale = viewport.device_scale();
        let k = viewport.zoom() * scale;
        let (pan_x, pan_y) = viewport.pan();
        let ox = pan_x * scale;
        let oy = pan_y * scale;

        let key = BaseCacheKey {
            width: bw,
            height: bh,
            device_scale_bits: scale.to_bits(),
            zoom_bits: viewport.zoom().to_bits(),
            pan_x_bits: pan_x.to_bits(),
            pan_y_bits: pan_y.to_bits(),
            edge_version: style.edge_version,
        };

        if force_full || self.base_key != Some(key) {
            if style.uses_rich_geometry() {
                self.draw_rich_edges(style, edge_geom, edge_draw_order, k, ox, oy);
            } else {
                self.draw_edges(style, k, ox, oy);
            }
            self.base_key = Some(key);
            self.stats.edge_layer_draws += 1;
        } else {
            self.stats.edge_cache_hits += 1;
        }

        self.pix.copy_from_slice(&self.base);
        if style.has_rich_node_geometry {
            self.draw_rich_nodes(has_pos, style, node_geom, node_draw_order, k, ox, oy);
        } else {
            self.draw_nodes(x, y, has_pos, style, k, ox, oy);
        }
        if !placed_labels.is_empty() {
            self.draw_labels(placed_labels, scale);
        }
        if !overlays.is_empty() {
            self.draw_overlays(has_pos, node_geom, edge_geom, overlays, k, ox, oy, scale);
        }
        self.stats.total_frames += 1;
    }

    /// Draws only the indexed subset of `edge_rows` (used for Boxer-style zoom
    /// previews and indexed settled detail redraws) into the pixel buffer.
    ///
    /// When `sample_stride > 1` (motion preview on crowded views), samples
    /// `edge_rows` at fixed stride and compensates stroke alpha so density stays
    /// legible without touching model coordinates.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_indexed(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        viewport: &Viewport,
        edge_rows: &[u32],
        sample_stride: usize,
        invalidate_cache: bool,
    ) {
        let bw = viewport.buffer_width();
        let bh = viewport.buffer_height();
        self.resize(bw, bh);

        let scale = viewport.device_scale();
        let k = viewport.zoom() * scale;
        let (pan_x, pan_y) = viewport.pan();
        let ox = pan_x * scale;
        let oy = pan_y * scale;
        let stride = sample_stride.max(1);

        if let Some(link_rgb) = style.uniform_edge_color {
            self.trans.fill(u16::MAX);
            self.trans_t.fill(u16::MAX);
            let boost = (stride as f64).sqrt();
            for &e_u32 in edge_rows.iter().step_by(stride) {
                let e = e_u32 as usize;
                let [x0, y0, x1, y1] = style.ends[e];
                let op = (style.edge_opacity[e] * boost).min(1.0);
                let w = style.edge_width[e];
                self.line(x0 * k + ox, y0 * k + oy, x1 * k + ox, y1 * k + oy, w * k, op);
            }
            let ch = |c: u32, s: u32| -> u32 { ((c >> s) & 255) * 65535 };
            let (bg, ln) = (
                [ch(BG, 16), ch(BG, 8), ch(BG, 0)],
                [ch(link_rgb, 16), ch(link_rgb, 8), ch(link_rgb, 0)],
            );
            let w = self.width;
            let tw = self.tw;
            let th = self.th;
            for (y_px, row) in self.base.chunks_exact_mut(w).enumerate() {
                let at = (y_px + PAD) * tw + PAD;
                let trans_row = &self.trans[at..at + w];
                for (x_px, (p, &t)) in row.iter_mut().zip(trans_row).enumerate() {
                    let t = t as u64 * self.trans_t[(x_px + PAD) * th + y_px + PAD] as u64 / 65535;
                    let u = 65535 - t;
                    let mix = |i: usize| {
                        ((bg[i] as u64 * t + ln[i] as u64 * u) / (65535 * 65535)) as u32
                    };
                    *p = 0xff00_0000 | (mix(2) << 16) | (mix(1) << 8) | mix(0);
                }
            }
        } else {
            let bg_word = 0xff00_0000 | ((BG & 0xff) << 16) | (BG & 0xff00) | ((BG >> 16) & 0xff);
            self.pix.fill(bg_word);
            let boost = (stride as f64).sqrt();
            for &e_u32 in edge_rows.iter().step_by(stride) {
                let e = e_u32 as usize;
                let [x0, y0, x1, y1] = style.ends[e];
                let op = (style.edge_opacity[e] * boost).min(1.0);
                self.draw_colored_line(
                    x0 * k + ox,
                    y0 * k + oy,
                    x1 * k + ox,
                    y1 * k + oy,
                    style.edge_width[e] * k,
                    style.edge_color[e],
                    op,
                );
            }
            self.base.copy_from_slice(&self.pix);
        }

        if invalidate_cache {
            self.base_key = None;
        } else {
            self.base_key = Some(BaseCacheKey {
                width: bw,
                height: bh,
                device_scale_bits: scale.to_bits(),
                zoom_bits: viewport.zoom().to_bits(),
                pan_x_bits: pan_x.to_bits(),
                pan_y_bits: pan_y.to_bits(),
                edge_version: style.edge_version,
            });
        }
        self.stats.edge_layer_draws += 1;
        self.pix.copy_from_slice(&self.base);
        self.draw_nodes(x, y, has_pos, style, k, ox, oy);
        self.stats.total_frames += 1;
    }

    /// Draws a density-preserving adaptive overview at power-of-two `edge_stride`
    /// and optional `node_stride`, keeping million-node overviews responsive without
    /// altering model coordinates or query semantics.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_sampled_overview(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        viewport: &Viewport,
        edge_stride: usize,
        node_stride: usize,
    ) {
        let bw = viewport.buffer_width();
        let bh = viewport.buffer_height();
        self.resize(bw, bh);

        let scale = viewport.device_scale();
        let k = viewport.zoom() * scale;
        let (pan_x, pan_y) = viewport.pan();
        let ox = pan_x * scale;
        let oy = pan_y * scale;
        let e_stride = edge_stride.max(1);
        let n_stride = node_stride.max(1);

        if let Some(link_rgb) = style.uniform_edge_color {
            self.trans.fill(u16::MAX);
            self.trans_t.fill(u16::MAX);
            let boost = (e_stride as f64).sqrt();
            let m = style.ends.len();
            let mut e = 0usize;
            while e < m {
                let [x0, y0, x1, y1] = style.ends[e];
                let op = (style.edge_opacity[e] * boost).min(1.0);
                let w = style.edge_width[e];
                self.line(x0 * k + ox, y0 * k + oy, x1 * k + ox, y1 * k + oy, w * k, op);
                e += e_stride;
            }
            let ch = |c: u32, s: u32| -> u32 { ((c >> s) & 255) * 65535 };
            let (bg, ln) = (
                [ch(BG, 16), ch(BG, 8), ch(BG, 0)],
                [ch(link_rgb, 16), ch(link_rgb, 8), ch(link_rgb, 0)],
            );
            let w = self.width;
            let tw = self.tw;
            let th = self.th;
            for (y_px, row) in self.base.chunks_exact_mut(w).enumerate() {
                let at = (y_px + PAD) * tw + PAD;
                let trans_row = &self.trans[at..at + w];
                for (x_px, (p, &t)) in row.iter_mut().zip(trans_row).enumerate() {
                    let t = t as u64 * self.trans_t[(x_px + PAD) * th + y_px + PAD] as u64 / 65535;
                    let u = 65535 - t;
                    let mix = |i: usize| {
                        ((bg[i] as u64 * t + ln[i] as u64 * u) / (65535 * 65535)) as u32
                    };
                    *p = 0xff00_0000 | (mix(2) << 16) | (mix(1) << 8) | mix(0);
                }
            }
        } else {
            let bg_word = 0xff00_0000 | ((BG & 0xff) << 16) | (BG & 0xff00) | ((BG >> 16) & 0xff);
            self.pix.fill(bg_word);
            let boost = (e_stride as f64).sqrt();
            let mut e = 0usize;
            while e < style.ends.len() {
                let [x0, y0, x1, y1] = style.ends[e];
                let op = (style.edge_opacity[e] * boost).min(1.0);
                self.draw_colored_line(
                    x0 * k + ox,
                    y0 * k + oy,
                    x1 * k + ox,
                    y1 * k + oy,
                    style.edge_width[e] * k,
                    style.edge_color[e],
                    op,
                );
                e += e_stride;
            }
            self.base.copy_from_slice(&self.pix);
        }

        // Sampled overview invalidates full-detail edge cache so settled render restores exact detail.
        self.base_key = None;
        self.stats.edge_layer_draws += 1;
        self.pix.copy_from_slice(&self.base);

        if n_stride == 1 {
            self.draw_nodes(x, y, has_pos, style, k, ox, oy);
        } else {
            self.splat_nodes_strided(
                x,
                y,
                has_pos,
                style,
                k,
                ox,
                oy,
                style.uniform_node_radius.unwrap_or(NODE_RADIUS) * k,
                n_stride,
            );
        }
        self.stats.total_frames += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn splat_nodes_strided(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        k: f64,
        ox: f64,
        oy: f64,
        r: f64,
        stride: usize,
    ) {
        self.acc.fill([0.0; 4]);
        let area = (core::f64::consts::PI * r * r * stride as f64) as f32;
        let w_i = self.width as i64;
        let h_i = self.height as i64;
        let w_f = self.width as f32;
        let h_f = self.height as f32;
        let mut i = 0usize;
        while i < x.len() {
            if has_pos[i] && style.node_opacity[i] > 0.0 {
                let (fx, fy) = ((x[i] * k + ox - 0.5) as f32, (y[i] * k + oy - 0.5) as f32);
                if (-1.0..w_f).contains(&fx) && (-1.0..h_f).contains(&fy) {
                    let (x0, y0) = (fx.floor(), fy.floor());
                    let (tx, ty) = (fx - x0, fy - y0);
                    let (x0, y0) = (x0 as i64, y0 as i64);
                    let a = area * style.node_opacity[i] as f32;
                    let c = style.node_color[i];
                    let rgb = [
                        ((c >> 16) & 255) as f32,
                        ((c >> 8) & 255) as f32,
                        (c & 255) as f32,
                    ];
                    for (dx, dy, weight) in [
                        (0, 0, (1.0 - tx) * (1.0 - ty)),
                        (1, 0, tx * (1.0 - ty)),
                        (0, 1, (1.0 - tx) * ty),
                        (1, 1, tx * ty),
                    ] {
                        let (px, py) = (x0 + dx, y0 + dy);
                        if px < 0 || py < 0 || px >= w_i || py >= h_i {
                            continue;
                        }
                        let w = a * weight;
                        crate::simd::splat_add_weighted_4(
                            &mut self.acc[py as usize * self.width + px as usize],
                            [rgb[0] * w, rgb[1] * w, rgb[2] * w, w],
                        );
                    }
                }
            }
            i += stride;
        }
        for (p, s) in self.pix.iter_mut().zip(&self.acc) {
            if s[3] <= 0.0 {
                continue;
            }
            let cover = 1.0 - (-s[3]).exp();
            let (keep, take) = (1.0 - cover, cover / s[3]);
            let d = *p;
            let mix = |idx: usize, d: u32| (d as f32 * keep + s[idx] * take + 0.5) as u32;
            *p = 0xff00_0000
                | (mix(2, (d >> 16) & 255) << 16)
                | (mix(1, (d >> 8) & 255) << 8)
                | mix(0, d & 255);
        }
    }

    #[inline]
    fn blend(&mut self, x: i64, y: i64, rgb: u32, a: f64) {
        if a > 0.0 {
            self.blend256(x, y, rgb, (a.min(1.0) * 256.0) as u32);
        }
    }

    #[inline]
    fn blend256(&mut self, x: i64, y: i64, rgb: u32, a: u32) {
        if a == 0 || x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return;
        }
        let p = &mut self.pix[y as usize * self.width + x as usize];
        let d = *p;
        let mix = |s: u32, d: u32| (d * (256 - a) + s * a) >> 8;
        let r = mix((rgb >> 16) & 255, d & 255);
        let g = mix((rgb >> 8) & 255, (d >> 8) & 255);
        let b = mix(rgb & 255, (d >> 16) & 255);
        *p = 0xff00_0000 | (b << 16) | (g << 8) | r;
    }

    #[inline]
    fn cover(&mut self, x: i64, y: i64, a: u32) {
        let (x, y) = (x + PAD as i64, y + PAD as i64);
        if a == 0 || x < 0 || y < 0 || x >= self.tw as i64 || y >= self.th as i64 {
            return;
        }
        attenuate(
            &mut self.trans[y as usize * self.tw + x as usize],
            a.min(65536),
        );
    }

    fn draw_edges(&mut self, style: &ExplorerStyleState, k: f64, ox: f64, oy: f64) {
        if let Some(link_rgb) = style.uniform_edge_color {
            // Fast uniform-colour edge accumulator (exact for any number of same-coloured edges).
            self.trans.fill(u16::MAX);
            self.trans_t.fill(u16::MAX);
            for ((&[x0, y0, x1, y1], &op), &w) in style
                .ends
                .iter()
                .zip(&style.edge_opacity)
                .zip(&style.edge_width)
            {
                self.line(x0 * k + ox, y0 * k + oy, x1 * k + ox, y1 * k + oy, w * k, op);
            }
            let ch = |c: u32, s: u32| -> u32 { ((c >> s) & 255) * 65535 };
            let (bg, ln) = (
                [ch(BG, 16), ch(BG, 8), ch(BG, 0)],
                [ch(link_rgb, 16), ch(link_rgb, 8), ch(link_rgb, 0)],
            );
            let w = self.width;
            let tw = self.tw;
            let th = self.th;
            for (y, row) in self.base.chunks_exact_mut(w).enumerate() {
                let at = (y + PAD) * tw + PAD;
                let trans_row = &self.trans[at..at + w];
                for (x, (p, &t)) in row.iter_mut().zip(trans_row).enumerate() {
                    let t = t as u64 * self.trans_t[(x + PAD) * th + y + PAD] as u64 / 65535;
                    let u = 65535 - t;
                    let mix =
                        |i: usize| ((bg[i] as u64 * t + ln[i] as u64 * u) / (65535 * 65535)) as u32;
                    *p = 0xff00_0000 | (mix(2) << 16) | (mix(1) << 8) | mix(0);
                }
            }
        } else {
            // General multi-colour draw-order edge path: preserves translucent colour layering.
            let bg_word = 0xff00_0000 | ((BG & 0xff) << 16) | (BG & 0xff00) | ((BG >> 16) & 0xff);
            self.pix.fill(bg_word);
            for (((&[x0, y0, x1, y1], &rgb), &op), &w) in style
                .ends
                .iter()
                .zip(&style.edge_color)
                .zip(&style.edge_opacity)
                .zip(&style.edge_width)
            {
                self.draw_colored_line(
                    x0 * k + ox,
                    y0 * k + oy,
                    x1 * k + ox,
                    y1 * k + oy,
                    w * k,
                    rgb,
                    op,
                );
            }
            self.base.copy_from_slice(&self.pix);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_colored_line(
        &mut self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        w: f64,
        rgb: u32,
        a: f64,
    ) {
        if a <= 0.0 || w <= 0.0 {
            return;
        }
        let wf = self.width as f64;
        let hf = self.height as f64;
        let Some((x0, y0, x1, y1)) = clip(x0, y0, x1, y1, w, wf, hf) else {
            return;
        };
        let dx = x1 - x0;
        let dy = y1 - y0;
        let swap = dy.abs() > dx.abs();
        let (u0, v0, u1, v1) = if swap {
            if y0 <= y1 { (y0, x0, y1, x1) } else { (y1, x1, y0, x0) }
        } else if x0 <= x1 {
            (x0, y0, x1, y1)
        } else {
            (x1, y1, x0, y0)
        };
        let len = u1 - u0;
        let slope = if len > 0.0 { (v1 - v0) / len } else { 0.0 };
        let half = 0.5 * w * (1.0 + slope * slope).sqrt();
        for u in u0.floor() as i64..=u1.floor() as i64 {
            let cl = (u as f64).max(u0);
            let cr = (u as f64 + 1.0).min(u1);
            let frac = if len > 0.0 { (cr - cl).max(0.0) } else { 1.0 };
            if frac <= 0.0 {
                continue;
            }
            let vc = v0 + slope * ((cl + cr) * 0.5 - u0);
            let (top, bot) = (vc - half, vc + half);
            for v in top.floor() as i64..=bot.floor() as i64 {
                let cov = (bot.min(v as f64 + 1.0) - top.max(v as f64)).clamp(0.0, 1.0) * frac;
                if cov > 0.0 {
                    if swap {
                        self.blend(v, u, rgb, cov * a);
                    } else {
                        self.blend(u, v, rgb, cov * a);
                    }
                }
            }
        }
    }

    fn draw_nodes(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        k: f64,
        ox: f64,
        oy: f64,
    ) {
        let n = x.len();
        if let Some(uniform_r) = style.uniform_node_radius {
            let r = uniform_r * k;
            if r < 0.7 {
                self.splat_nodes(x, y, has_pos, style, k, ox, oy, r);
                return;
            }
        }
        let w_f = self.width as f64;
        let h_f = self.height as f64;
        for i in 0..n {
            if !has_pos[i] {
                continue;
            }
            let r = style.node_radius[i] * k;
            let (cx, cy) = (x[i] * k + ox, y[i] * k + oy);
            if cx < -r - 1.0 || cy < -r - 1.0 || cx > w_f + r + 1.0 || cy > h_f + r + 1.0 {
                continue;
            }
            self.disc(cx, cy, r, style.node_color[i], style.node_opacity[i]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn splat_nodes(
        &mut self,
        x: &[f64],
        y: &[f64],
        has_pos: &[bool],
        style: &ExplorerStyleState,
        k: f64,
        ox: f64,
        oy: f64,
        r: f64,
    ) {
        self.acc.fill([0.0; 4]);
        let area = (core::f64::consts::PI * r * r) as f32;
        let w_i = self.width as i64;
        let h_i = self.height as i64;
        let w_f = self.width as f32;
        let h_f = self.height as f32;
        for i in 0..x.len() {
            if !has_pos[i] {
                continue;
            }
            let (fx, fy) = ((x[i] * k + ox - 0.5) as f32, (y[i] * k + oy - 0.5) as f32);
            if !(-1.0..w_f).contains(&fx) || !(-1.0..h_f).contains(&fy) {
                continue;
            }
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let a = area * style.node_opacity[i] as f32;
            let c = style.node_color[i];
            let rgb = [
                ((c >> 16) & 255) as f32,
                ((c >> 8) & 255) as f32,
                (c & 255) as f32,
            ];
            for (dx, dy, weight) in [
                (0, 0, (1.0 - tx) * (1.0 - ty)),
                (1, 0, tx * (1.0 - ty)),
                (0, 1, (1.0 - tx) * ty),
                (1, 1, tx * ty),
            ] {
                let (px, py) = (x0 + dx, y0 + dy);
                if px < 0 || py < 0 || px >= w_i || py >= h_i {
                    continue;
                }
                let w = a * weight;
                crate::simd::splat_add_weighted_4(
                    &mut self.acc[py as usize * self.width + px as usize],
                    [rgb[0] * w, rgb[1] * w, rgb[2] * w, w],
                );
            }
        }
        for (p, s) in self.pix.iter_mut().zip(&self.acc) {
            if s[3] <= 0.0 {
                continue;
            }
            let cover = 1.0 - (-s[3]).exp();
            let (keep, take) = (1.0 - cover, cover / s[3]);
            let d = *p;
            let mix = |i: usize, d: u32| (d as f32 * keep + s[i] * take + 0.5) as u32;
            *p = 0xff00_0000
                | (mix(2, (d >> 16) & 255) << 16)
                | (mix(1, (d >> 8) & 255) << 8)
                | mix(0, d & 255);
        }
    }

    fn disc(&mut self, cx: f64, cy: f64, r: f64, rgb: u32, a: f64) {
        let ylo = (cy - r - 0.5).floor().max(0.0) as i64;
        let yhi = (cy + r + 0.5).ceil().min(self.height as f64 - 1.0) as i64;
        let xlo = (cx - r - 0.5).floor().max(0.0) as i64;
        let xhi = (cx + r + 0.5).ceil().min(self.width as f64 - 1.0) as i64;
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

    fn line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, w: f64, a: f64) {
        let wf = self.width as f64;
        let hf = self.height as f64;
        let inside = |x: f64, y: f64| (0.0..=wf).contains(&x) && (0.0..=hf).contains(&y);
        let (x0, y0, x1, y1) = if inside(x0, y0) && inside(x1, y1) {
            (x0, y0, x1, y1)
        } else {
            let Some(c) = clip(x0, y0, x1, y1, w, wf, hf) else {
                return;
            };
            c
        };
        let (dx, dy) = (x1 - x0, y1 - y0);
        if dx.abs() >= dy.abs() {
            self.span(x0, y0, x1, y1, w, a, false);
        } else {
            self.span(y0, x0, y1, x1, w, a, true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn span(&mut self, u0: f64, v0: f64, u1: f64, v1: f64, w: f64, a: f64, swap: bool) {
        let (u0, v0, u1, v1) = if u0 <= u1 {
            (u0, v0, u1, v1)
        } else {
            (u1, v1, u0, v0)
        };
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
        let total = thick * a * ONE;
        if total >= 1.0 {
            let total_u32 = total as u32;
            let vc = ((v0 + slope * (ulo as f64 + 1.5 - u0) - 0.5 + PAD as f64) * ONE) as i64;
            let step = (slope * ONE).round() as i64;
            let us = (ulo + 1 + PAD as i64) as usize..(uhi + PAD as i64) as usize;
            if swap {
                wu(&mut self.trans_t, self.th, us, vc, step, total_u32);
            } else {
                wu(&mut self.trans, self.tw, us, vc, step, total_u32);
            }
        }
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

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn column(
        &mut self,
        u: i64,
        u0: f64,
        v0: f64,
        u1: f64,
        len: f64,
        slope: f64,
        half: f64,
        a: f64,
        swap: bool,
    ) {
        let (cl, cr) = ((u as f64).max(u0), (u as f64 + 1.0).min(u1));
        let frac = if len > 0.0 { (cr - cl).max(0.0) } else { 1.0 };
        if frac <= 0.0 {
            return;
        }
        let vc = v0 + slope * ((cl + cr) * 0.5 - u0);
        let (top, bot) = (vc - half, vc + half);
        for v in top.floor() as i64..=bot.floor() as i64 {
            let cov = (bot.min(v as f64 + 1.0) - top.max(v as f64)).clamp(0.0, 1.0) * frac;
            let alpha = (cov * a * ONE) as u32;
            if swap {
                self.cover(v, u, alpha);
            } else {
                self.cover(u, v, alpha);
            }
        }
    }

    fn draw_rich_edges(
        &mut self,
        style: &ExplorerStyleState,
        edge_geom: &[EdgeGeometry],
        edge_draw_order: &[usize],
        k: f64,
        ox: f64,
        oy: f64,
    ) {
        let bg_word = 0xff00_0000 | ((BG & 0xff) << 16) | (BG & 0xff00) | ((BG >> 16) & 0xff);
        self.pix.fill(bg_word);
        for &row in edge_draw_order {
            let Some(eg) = edge_geom.get(row) else {
                continue;
            };
            let rgb = style.edge_color[row];
            let op = style.edge_opacity[row];
            if op <= 0.0 {
                continue;
            }
            let w_px = (eg.width * k).max(0.5);
            self.draw_edge_curve(&eg.curve, w_px, rgb, op, k, ox, oy);
            let arrow_size_model = (eg.width * 3.5).max(5.5);
            if eg.target_arrow != ArrowShape::None {
                let (tx, ty, ux, uy) = eg.curve.target_tangent();
                self.draw_arrow(
                    eg.target_arrow,
                    tx,
                    ty,
                    ux,
                    uy,
                    arrow_size_model,
                    w_px,
                    rgb,
                    op,
                    k,
                    ox,
                    oy,
                );
            }
            if eg.source_arrow != ArrowShape::None {
                let (sx, sy, ux, uy) = eg.curve.source_tangent();
                self.draw_arrow(
                    eg.source_arrow,
                    sx,
                    sy,
                    ux,
                    uy,
                    arrow_size_model,
                    w_px,
                    rgb,
                    op,
                    k,
                    ox,
                    oy,
                );
            }
        }
        self.base.copy_from_slice(&self.pix);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_edge_curve(
        &mut self,
        curve: &EdgeCurve,
        w_px: f64,
        rgb: u32,
        op: f64,
        k: f64,
        ox: f64,
        oy: f64,
    ) {
        match *curve {
            EdgeCurve::Straight { x0, y0, x1, y1 } => {
                self.draw_colored_line(x0 * k + ox, y0 * k + oy, x1 * k + ox, y1 * k + oy, w_px, rgb, op);
            }
            EdgeCurve::Quadratic { .. } => {
                let steps = 16usize;
                let mut prev = curve.sample(0.0);
                for s in 1..=steps {
                    let cur = curve.sample(s as f64 / steps as f64);
                    self.draw_colored_line(
                        prev.0 * k + ox,
                        prev.1 * k + oy,
                        cur.0 * k + ox,
                        cur.1 * k + oy,
                        w_px,
                        rgb,
                        op,
                    );
                    prev = cur;
                }
            }
            EdgeCurve::SelfLoop { .. } => {
                let steps = 24usize;
                let mut prev = curve.sample(0.0);
                for s in 1..=steps {
                    let cur = curve.sample(s as f64 / steps as f64);
                    self.draw_colored_line(
                        prev.0 * k + ox,
                        prev.1 * k + oy,
                        cur.0 * k + ox,
                        cur.1 * k + oy,
                        w_px,
                        rgb,
                        op,
                    );
                    prev = cur;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_arrow(
        &mut self,
        shape: ArrowShape,
        tip_x: f64,
        tip_y: f64,
        ux: f64,
        uy: f64,
        size_model: f64,
        stroke_px: f64,
        rgb: u32,
        op: f64,
        k: f64,
        ox: f64,
        oy: f64,
    ) {
        let verts = arrow_vertices(tip_x, tip_y, ux, uy, size_model);
        let p0 = (verts[0].0 * k + ox, verts[0].1 * k + oy);
        let p1 = (verts[1].0 * k + ox, verts[1].1 * k + oy);
        let p2 = (verts[2].0 * k + ox, verts[2].1 * k + oy);
        match shape {
            ArrowShape::None => {}
            ArrowShape::Triangle => {
                self.fill_triangle(p0, p1, p2, rgb, op);
            }
            ArrowShape::Vee => {
                let w = stroke_px.max(1.25);
                self.draw_colored_line(p1.0, p1.1, p0.0, p0.1, w, rgb, op);
                self.draw_colored_line(p2.0, p2.1, p0.0, p0.1, w, rgb, op);
            }
        }
    }

    fn fill_triangle(
        &mut self,
        p0: (f64, f64),
        p1: (f64, f64),
        p2: (f64, f64),
        rgb: u32,
        a: f64,
    ) {
        let xmin = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as i64;
        let xmax = p0.0.max(p1.0).max(p2.0).ceil().min(self.width as f64 - 1.0) as i64;
        let ymin = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as i64;
        let ymax = p0.1.max(p1.1).max(p2.1).ceil().min(self.height as f64 - 1.0) as i64;
        let edge_fn = |ax: f64, ay: f64, bx: f64, by: f64, px: f64, py: f64| {
            (px - ax) * (by - ay) - (py - ay) * (bx - ax)
        };
        let area = edge_fn(p0.0, p0.1, p1.0, p1.1, p2.0, p2.1);
        if area.abs() <= 1e-6 {
            return;
        }
        for y in ymin..=ymax {
            let py = y as f64 + 0.5;
            for x in xmin..=xmax {
                let px = x as f64 + 0.5;
                let w0 = edge_fn(p1.0, p1.1, p2.0, p2.1, px, py) / area;
                let w1 = edge_fn(p2.0, p2.1, p0.0, p0.1, px, py) / area;
                let w2 = edge_fn(p0.0, p0.1, p1.0, p1.1, px, py) / area;
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    self.blend(x, y, rgb, a);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_rich_nodes(
        &mut self,
        has_pos: &[bool],
        style: &ExplorerStyleState,
        node_geom: &[NodeGeometry],
        node_draw_order: &[usize],
        k: f64,
        ox: f64,
        oy: f64,
    ) {
        let w_f = self.width as f64;
        let h_f = self.height as f64;
        for &row in node_draw_order {
            if !has_pos[row] {
                continue;
            }
            let Some(ng) = node_geom.get(row) else {
                continue;
            };
            let cx = ng.cx * k + ox;
            let cy = ng.cy * k + oy;
            let rx = (ng.half_w * k).max(0.5);
            let ry = (ng.half_h * k).max(0.5);
            if cx < -rx - 1.0 || cy < -ry - 1.0 || cx > w_f + rx + 1.0 || cy > h_f + ry + 1.0 {
                continue;
            }
            self.draw_node_shape(
                ng.shape,
                cx,
                cy,
                rx,
                ry,
                style.node_color[row],
                style.node_opacity[row],
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_node_shape(
        &mut self,
        shape: NodeShape,
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        rgb: u32,
        a: f64,
    ) {
        if a <= 0.0 {
            return;
        }
        let ylo = (cy - ry - 1.0).floor().max(0.0) as i64;
        let yhi = (cy + ry + 1.0).ceil().min(self.height as f64 - 1.0) as i64;
        let xlo = (cx - rx - 1.0).floor().max(0.0) as i64;
        let xhi = (cx + rx + 1.0).ceil().min(self.width as f64 - 1.0) as i64;
        for y in ylo..=yhi {
            let dy = (y as f64 + 0.5 - cy).abs();
            for x in xlo..=xhi {
                let dx = (x as f64 + 0.5 - cx).abs();
                let sdf = shape_sdf_px(shape, dx, dy, rx, ry);
                let cov = (0.5 - sdf).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, rgb, cov * a);
                }
            }
        }
    }

    fn draw_labels(&mut self, labels: &[PlacedLabel], device_scale: f64) {
        for label in labels {
            let cell_h = ((label.font_size_css * device_scale) / 7.0).max(1.0);
            let cell_w = cell_h * 0.9;
            let start_x = label.css_x * device_scale;
            let start_y = label.css_y * device_scale;
            let mut cursor_x = start_x;
            for ch in label.text.chars() {
                if ch == ' ' {
                    cursor_x += label.font_size_css * 0.42 * device_scale;
                    continue;
                }
                let glyph = glyph_5x7(ch);
                for (gy, &bits) in glyph.iter().enumerate() {
                    if bits == 0 {
                        continue;
                    }
                    let py0 = (start_y + gy as f64 * cell_h).floor() as i64;
                    let py1 = (start_y + (gy as f64 + 1.0) * cell_h).ceil() as i64;
                    for gx in 0..5usize {
                        if (bits & (1 << (4 - gx))) == 0 {
                            continue;
                        }
                        let px0 = (cursor_x + gx as f64 * cell_w).floor() as i64;
                        let px1 = (cursor_x + (gx as f64 + 1.0) * cell_w).ceil() as i64;
                        for py in py0..py1.max(py0 + 1) {
                            for px in px0..px1.max(px0 + 1) {
                                self.blend(px, py, label.color_rgb, label.opacity);
                            }
                        }
                    }
                }
                cursor_x += (cell_w * 5.8).max(label.font_size_css * 0.52 * device_scale);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_overlays(
        &mut self,
        has_pos: &[bool],
        node_geom: &[NodeGeometry],
        edge_geom: &[EdgeGeometry],
        overlays: &[OverlayPrimitive],
        k: f64,
        ox: f64,
        oy: f64,
        device_scale: f64,
    ) {
        for &ov in overlays {
            match ov {
                OverlayPrimitive::SelectionNodeRing { node_row, color_rgb } => {
                    if has_pos.get(node_row).copied().unwrap_or(false)
                        && let Some(ng) = node_geom.get(node_row)
                    {
                        self.draw_shape_ring(
                            ng,
                            2.5 * device_scale,
                            2.0 * device_scale,
                            color_rgb,
                            0.95,
                            k,
                            ox,
                            oy,
                        );
                    }
                }
                OverlayPrimitive::FocusNodeRing { node_row, color_rgb } => {
                    if has_pos.get(node_row).copied().unwrap_or(false)
                        && let Some(ng) = node_geom.get(node_row)
                    {
                        self.draw_shape_ring(
                            ng,
                            4.5 * device_scale,
                            2.0 * device_scale,
                            color_rgb,
                            0.95,
                            k,
                            ox,
                            oy,
                        );
                    }
                }
                OverlayPrimitive::SelectionEdgeHalo { edge_row, color_rgb } => {
                    if let Some(eg) = edge_geom.get(edge_row) {
                        let w_px = (eg.width * k + 3.0 * device_scale).max(2.5);
                        self.draw_edge_curve(&eg.curve, w_px, color_rgb, 0.55, k, ox, oy);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_shape_ring(
        &mut self,
        ng: &NodeGeometry,
        outset_px: f64,
        stroke_px: f64,
        rgb: u32,
        a: f64,
        k: f64,
        ox: f64,
        oy: f64,
    ) {
        let cx = ng.cx * k + ox;
        let cy = ng.cy * k + oy;
        let rx = (ng.half_w * k).max(0.5) + outset_px;
        let ry = (ng.half_h * k).max(0.5) + outset_px;
        let half_s = stroke_px * 0.5;
        let ylo = (cy - ry - half_s - 1.0).floor().max(0.0) as i64;
        let yhi = (cy + ry + half_s + 1.0).ceil().min(self.height as f64 - 1.0) as i64;
        let xlo = (cx - rx - half_s - 1.0).floor().max(0.0) as i64;
        let xhi = (cx + rx + half_s + 1.0).ceil().min(self.width as f64 - 1.0) as i64;
        for y in ylo..=yhi {
            let dy = (y as f64 + 0.5 - cy).abs();
            for x in xlo..=xhi {
                let dx = (x as f64 + 0.5 - cx).abs();
                let dist = shape_sdf_px(ng.shape, dx, dy, rx, ry).abs();
                let cov = (half_s + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, rgb, cov * a);
                }
            }
        }
    }
}

/// Approximate Euclidean signed distance in pixels (`<= 0` inside, `> 0` outside)
/// matching [`NodeGeometry::contains_model_point`] for every [`NodeShape`] variant.
#[inline]
fn shape_sdf_px(shape: NodeShape, dx: f64, dy: f64, rx: f64, ry: f64) -> f64 {
    match shape {
        NodeShape::Ellipse => {
            if (rx - ry).abs() <= 1e-6 {
                (dx * dx + dy * dy).sqrt() - rx
            } else {
                let k0 = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
                if k0 <= 1e-9 {
                    return -rx.min(ry);
                }
                let k1 = ((dx / (rx * rx)).powi(2) + (dy / (ry * ry)).powi(2)).sqrt();
                k0 * (k0 - 1.0) / k1.max(1e-9)
            }
        }
        NodeShape::Rectangle => {
            let qx = dx - rx;
            let qy = dy - ry;
            let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            out + qx.max(qy).min(0.0)
        }
        NodeShape::RoundRectangle => {
            let cr = 0.25 * rx.min(ry);
            let qx = dx - (rx - cr);
            let qy = dy - (ry - cr);
            let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            out + qx.max(qy).min(0.0) - cr
        }
        NodeShape::Diamond => {
            // Exact distance to the boundary line `dx/rx + dy/ry = 1`.
            let norm = (1.0 / (rx * rx) + 1.0 / (ry * ry)).sqrt();
            (dx / rx + dy / ry - 1.0) / norm
        }
    }
}

#[inline(always)]
fn wu(
    t: &mut [u16],
    stride: usize,
    us: core::ops::Range<usize>,
    mut vc: i64,
    step: i64,
    total: u32,
) {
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

fn clip(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    w: f64,
    frame_w: f64,
    frame_h: f64,
) -> Option<(f64, f64, f64, f64)> {
    let m = w + 1.0;
    let (xmin, ymin, xmax, ymax) = (-m, -m, frame_w + m, frame_h + m);
    let (dx, dy) = (x1 - x0, y1 - y0);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-dx, x0 - xmin),
        (dx, xmax - x0),
        (-dy, y0 - ymin),
        (dy, ymax - y0),
    ] {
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
