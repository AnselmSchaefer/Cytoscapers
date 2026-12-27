//! Per-view camera and coordinate-space transforms.
//!
//! Model coordinates project to CSS pixels as `css = model * zoom + pan`, and
//! CSS pixels scale to backing-buffer pixels as `buffer = css * device_scale`.

/// Camera and surface geometry for a single graph view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    css_width: u32,
    css_height: u32,
    device_scale: f64,
    zoom: f64,
    pan_x: f64,
    pan_y: f64,
}

impl Viewport {
    /// Minimum allowed zoom factor.
    pub const MIN_ZOOM: f64 = 0.01;
    /// Maximum allowed zoom factor.
    pub const MAX_ZOOM: f64 = 20.0;

    /// Creates a viewport with the given CSS dimensions and device pixel ratio.
    ///
    /// Dimensions are clamped to at least `1 × 1` and `device_scale` is clamped
    /// to a positive finite value (defaulting to `1.0`).
    pub fn new(css_width: u32, css_height: u32, device_scale: f64) -> Self {
        let scale = if device_scale.is_finite() && device_scale > 0.0 {
            device_scale
        } else {
            1.0
        };
        Self {
            css_width: css_width.max(1),
            css_height: css_height.max(1),
            device_scale: scale,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }

    /// Updates CSS dimensions and device pixel ratio without altering the camera.
    pub fn resize(&mut self, css_width: u32, css_height: u32, device_scale: f64) {
        self.css_width = css_width.max(1);
        self.css_height = css_height.max(1);
        if device_scale.is_finite() && device_scale > 0.0 {
            self.device_scale = device_scale;
        }
    }

    /// Logical CSS width in pixels.
    #[inline]
    pub const fn css_width(&self) -> u32 {
        self.css_width
    }

    /// Logical CSS height in pixels.
    #[inline]
    pub const fn css_height(&self) -> u32 {
        self.css_height
    }

    /// Device pixel scale factor (e.g. `1.0` or `2.0`).
    #[inline]
    pub const fn device_scale(&self) -> f64 {
        self.device_scale
    }

    /// Backing pixel buffer width (`round(css_width * device_scale)`).
    #[inline]
    pub fn buffer_width(&self) -> usize {
        ((self.css_width as f64) * self.device_scale)
            .round()
            .max(1.0) as usize
    }

    /// Backing pixel buffer height (`round(css_height * device_scale)`).
    #[inline]
    pub fn buffer_height(&self) -> usize {
        ((self.css_height as f64) * self.device_scale)
            .round()
            .max(1.0) as usize
    }

    /// Current camera zoom factor (`css_px / model_unit`).
    #[inline]
    pub const fn zoom(&self) -> f64 {
        self.zoom
    }

    /// Current camera pan offset `(pan_x, pan_y)` in CSS pixels.
    #[inline]
    pub const fn pan(&self) -> (f64, f64) {
        (self.pan_x, self.pan_y)
    }

    /// Sets camera zoom and pan explicitly. Non-finite inputs are ignored.
    pub fn set_camera(&mut self, zoom: f64, pan_x: f64, pan_y: f64) {
        if zoom.is_finite() && pan_x.is_finite() && pan_y.is_finite() {
            self.zoom = zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
            self.pan_x = pan_x;
            self.pan_y = pan_y;
        }
    }

    /// Translates the camera by `(dx_css, dy_css)` CSS pixels.
    #[inline]
    pub fn pan_by(&mut self, dx_css: f64, dy_css: f64) {
        if dx_css.is_finite() && dy_css.is_finite() {
            self.pan_x += dx_css;
            self.pan_y += dy_css;
        }
    }

    /// Applies wheel zoom (`zoom * 2^(-delta_y / 200)`, clamped to `2x` per step)
    /// while keeping CSS point `(px_css, py_css)` stationary on screen.
    pub fn zoom_at_css(&mut self, px_css: f64, py_css: f64, delta_y: f64) {
        if !px_css.is_finite() || !py_css.is_finite() || !delta_y.is_finite() {
            return;
        }
        let next_zoom = (self.zoom * 2f64.powf((-delta_y / 200.0).clamp(-1.0, 1.0)))
            .clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let ratio = next_zoom / self.zoom;
        self.pan_x = px_css - (px_css - self.pan_x) * ratio;
        self.pan_y = py_css - (py_css - self.pan_y) * ratio;
        self.zoom = next_zoom;
    }

    /// Projects a model-space point `(mx, my)` to CSS pixel coordinates.
    #[inline]
    pub fn model_to_css(&self, mx: f64, my: f64) -> (f64, f64) {
        (mx * self.zoom + self.pan_x, my * self.zoom + self.pan_y)
    }

    /// Inverse-projects a CSS pixel coordinate `(cx, cy)` to model space.
    #[inline]
    pub fn css_to_model(&self, cx: f64, cy: f64) -> (f64, f64) {
        ((cx - self.pan_x) / self.zoom, (cy - self.pan_y) / self.zoom)
    }

    /// Scales a CSS pixel coordinate `(cx, cy)` to backing-buffer pixel coordinates.
    #[inline]
    pub fn css_to_buffer(&self, cx: f64, cy: f64) -> (f64, f64) {
        (cx * self.device_scale, cy * self.device_scale)
    }

    /// Projects a model-space point directly to backing-buffer pixel coordinates.
    #[inline]
    pub fn model_to_buffer(&self, mx: f64, my: f64) -> (f64, f64) {
        let (cx, cy) = self.model_to_css(mx, my);
        self.css_to_buffer(cx, cy)
    }

    /// Bulk-projects slices of model coordinates `(x, y)` into CSS coordinates `(out_x, out_y)`.
    #[inline]
    pub fn project_model_to_css_batch(
        &self,
        x: &[f64],
        y: &[f64],
        out_x: &mut [f64],
        out_y: &mut [f64],
    ) {
        crate::simd::project_xy_slice(x, y, self.zoom, self.pan_x, self.pan_y, out_x, out_y);
    }

    /// Fits node coordinates `(x, y)` (expanded by `node_radius`) into the
    /// viewport with `padding_css` margin on every side (matching `cy.fit(undefined, 20)`).
    pub fn fit(&mut self, x: &[f64], y: &[f64], has_pos: &[bool], padding_css: f64, node_radius: f64) {
        let Some((min_x, max_x, min_y, max_y)) = crate::simd::bounds_min_max(x, y, has_pos) else {
            self.zoom = 1.0;
            self.pan_x = self.css_width as f64 * 0.5;
            self.pan_y = self.css_height as f64 * 0.5;
            return;
        };
        let x1 = min_x - node_radius;
        let x2 = max_x + node_radius;
        let y1 = min_y - node_radius;
        let y2 = max_y + node_radius;
        let w = self.css_width as f64;
        let h = self.css_height as f64;
        let span_x = (x2 - x1).max(1e-6);
        let span_y = (y2 - y1).max(1e-6);
        let avail_w = (w - 2.0 * padding_css).max(1.0);
        let avail_h = (h - 2.0 * padding_css).max(1.0);
        self.zoom = (avail_w / span_x)
            .min(avail_h / span_y)
            .clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.pan_x = (w - self.zoom * (x1 + x2)) * 0.5;
        self.pan_y = (h - self.zoom * (y1 + y2)) * 0.5;
    }
}
