//! Host-agnostic view lifecycle, coalesced frame scheduling, input dispatch,
//! and idempotent resource disposal with `Drop` backstop.

use core::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::graph::Graph;
use crate::id::NodeId;
use crate::scene::Scene;

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);

/// Unique identifier for a mounted [`MountedView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(u64);

impl ViewId {
    pub(crate) fn next() -> Self {
        Self(NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed))
    }

    /// Returns the numeric view identifier.
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ViewId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "view#{}", self.0)
    }
}

/// Host-neutral input and surface events routed to a [`MountedView`].
///
/// Coordinates are canvas-local CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ViewEvent {
    /// Pointer moved over the canvas in CSS pixels.
    PointerMove {
        /// Horizontal CSS pixel relative to canvas top-left.
        css_x: f64,
        /// Vertical CSS pixel relative to canvas top-left.
        css_y: f64,
    },
    /// Primary or auxiliary pointer button pressed.
    PointerDown {
        /// Horizontal CSS pixel relative to canvas top-left.
        css_x: f64,
        /// Vertical CSS pixel relative to canvas top-left.
        css_y: f64,
        /// Mouse button index (`0` = primary).
        button: u32,
    },
    /// Pointer button released.
    PointerUp {
        /// Horizontal CSS pixel relative to canvas top-left.
        css_x: f64,
        /// Vertical CSS pixel relative to canvas top-left.
        css_y: f64,
        /// Mouse button index (`0` = primary).
        button: u32,
    },
    /// Pointer left the canvas surface.
    PointerLeave,
    /// Wheel scroll at canvas-local CSS coordinates.
    Wheel {
        /// Horizontal CSS pixel relative to canvas top-left.
        css_x: f64,
        /// Vertical CSS pixel relative to canvas top-left.
        css_y: f64,
        /// Vertical wheel delta (positive zooms out, negative zooms in).
        delta_y: f64,
    },
    /// Surface resized or device pixel ratio changed.
    Resize {
        /// New logical CSS width.
        css_width: u32,
        /// New logical CSS height.
        css_height: u32,
        /// New device pixel ratio.
        device_scale: f64,
    },
}

/// Result produced by handling a [`ViewEvent`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventOutcome {
    /// Hovered node if hover changed or was queried.
    pub hovered: Option<NodeId>,
    /// Clicked node if a click (pointer down + up without drag) occurred.
    pub clicked: Option<NodeId>,
    /// True if the camera or visual state changed and a frame was requested.
    pub requested_frame: bool,
}

/// Platform host boundary for frame presentation, scheduling, and listener ownership.
///
/// Browser-specific bindings (Tender/Tenon WIT or core-Wasm JS glue) live in
/// application hosts implementing this trait, keeping `cytoscapers` pure Rust.
pub trait ViewHost {
    /// Opaque handle representing one attached host input listener.
    type ListenerHandle;
    /// Opaque handle representing one scheduled animation frame.
    type FrameHandle: Copy;

    /// Monotonic host clock in milliseconds.
    fn now_ms(&self) -> f64;

    /// Presents one finished RGBA frame buffer (`width * height * 4` bytes).
    fn present_rgba(&mut self, width: u32, height: u32, rgba: &[u8]);

    /// Schedules a single animation frame callback for `view_id`.
    fn schedule_frame(&mut self, view_id: ViewId) -> Self::FrameHandle;

    /// Cancels a previously scheduled animation frame.
    fn cancel_frame(&mut self, handle: Self::FrameHandle);

    /// Attaches host input listeners for `view_id` and returns their removal handles.
    fn attach_listeners(&mut self, view_id: ViewId) -> Vec<Self::ListenerHandle>;

    /// Detaches a listener previously returned by [`Self::attach_listeners`].
    fn detach_listener(&mut self, handle: Self::ListenerHandle);
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    start_x: f64,
    start_y: f64,
    last_x: f64,
    last_y: f64,
    moved: bool,
}

/// Lifecycle controller pairing a per-view [`Scene`] with a [`ViewHost`].
///
/// Guarantees:
/// - Coalesced scheduling (at most one pending frame per mounted view).
/// - Strict disposal guard: callbacks or events arriving after [`Self::dispose`]
///   return harmlessly without touching the host or scene.
/// - Idempotent disposal with [`Drop`] as a leak-proof backstop releasing
///   listeners, pending frames, and pixel/cache buffers.
pub struct MountedView<H: ViewHost> {
    id: ViewId,
    active: bool,
    dirty: bool,
    pending_frame: Option<H::FrameHandle>,
    listeners: Vec<H::ListenerHandle>,
    hovered: Option<NodeId>,
    highlight_on_hover: bool,
    drag: Option<DragState>,
    scene: Scene,
    host: H,
}

impl<H: ViewHost> MountedView<H> {
    /// Mounts a new view, attaching host listeners and allocating per-view buffers.
    pub fn mount(mut host: H, css_width: u32, css_height: u32, device_scale: f64) -> Self {
        let id = ViewId::next();
        let listeners = host.attach_listeners(id);
        let scene = Scene::new(css_width, css_height, device_scale);
        Self {
            id,
            active: true,
            dirty: false,
            pending_frame: None,
            listeners,
            hovered: None,
            highlight_on_hover: false,
            drag: None,
            scene,
            host,
        }
    }

    /// Unique view identifier.
    #[inline]
    pub const fn id(&self) -> ViewId {
        self.id
    }

    /// Returns `true` until [`Self::dispose`] is called.
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Returns `true` if a frame callback is currently scheduled.
    #[inline]
    pub const fn has_pending_frame(&self) -> bool {
        self.pending_frame.is_some()
    }

    /// Currently hovered node handle, if any.
    #[inline]
    pub const fn hovered(&self) -> Option<NodeId> {
        self.hovered
    }

    /// Enables or disables automatic neighbourhood highlighting on hover.
    pub fn set_highlight_on_hover(&mut self, graph: &Graph, enabled: bool) {
        self.highlight_on_hover = enabled;
        if !enabled && self.scene.is_highlighted() {
            self.scene.unhighlight(graph);
            self.request_frame();
        }
    }

    /// Borrows the underlying [`Scene`].
    #[inline]
    pub const fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Mutably borrows the underlying [`Scene`].
    #[inline]
    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    /// Borrows the underlying [`ViewHost`].
    #[inline]
    pub const fn host(&self) -> &H {
        &self.host
    }

    /// Mutably borrows the underlying [`ViewHost`].
    #[inline]
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Marks the view dirty and schedules at most one pending host frame.
    /// Does nothing if the view has been disposed.
    pub fn request_frame(&mut self) {
        if !self.active {
            return;
        }
        self.dirty = true;
        if self.pending_frame.is_none() {
            self.pending_frame = Some(self.host.schedule_frame(self.id));
        }
    }

    /// Renders and presents immediately if active (cancelling any redundant pending frame).
    pub fn draw_now(&mut self, graph: &Graph) -> bool {
        if !self.active {
            return false;
        }
        if let Some(handle) = self.pending_frame.take() {
            self.host.cancel_frame(handle);
        }
        self.dirty = false;
        let w = self.scene.buffer_width() as u32;
        let h = self.scene.buffer_height() as u32;
        let bytes = self.scene.render(graph);
        self.host.present_rgba(w, h, bytes);
        true
    }

    /// Delivers a scheduled animation frame callback.
    ///
    /// Returns `false` harmlessly if the view was already disposed or nothing
    /// needed drawing.
    pub fn on_frame(&mut self, graph: &Graph, _time_ms: f64) -> bool {
        if !self.active {
            return false;
        }
        self.pending_frame = None;
        if !self.dirty {
            return false;
        }
        self.dirty = false;
        let w = self.scene.buffer_width() as u32;
        let h = self.scene.buffer_height() as u32;
        let bytes = self.scene.render(graph);
        self.host.present_rgba(w, h, bytes);
        true
    }

    /// Dispatches a host-neutral [`ViewEvent`] into the scene.
    ///
    /// Returns a default outcome without mutating state if the view is disposed.
    pub fn on_event(&mut self, graph: &Graph, event: ViewEvent) -> EventOutcome {
        if !self.active {
            return EventOutcome::default();
        }
        let mut outcome = EventOutcome {
            hovered: self.hovered,
            clicked: None,
            requested_frame: false,
        };
        match event {
            ViewEvent::PointerMove { css_x, css_y } => {
                if let Some(drag) = &mut self.drag {
                    let dx = css_x - drag.last_x;
                    let dy = css_y - drag.last_y;
                    drag.last_x = css_x;
                    drag.last_y = css_y;
                    if (css_x - drag.start_x).abs() + (css_y - drag.start_y).abs() > 3.0 {
                        drag.moved = true;
                    }
                    if drag.moved {
                        self.scene.pan_by(dx, dy);
                        self.request_frame();
                        outcome.requested_frame = true;
                    }
                } else {
                    let hit = self.scene.pick_css(graph, css_x, css_y);
                    if hit != self.hovered {
                        self.hovered = hit;
                        if self.highlight_on_hover {
                            match hit {
                                Some(node) => {
                                    let _ = self.scene.highlight(graph, node);
                                    self.request_frame();
                                    outcome.requested_frame = true;
                                }
                                None => {
                                    if self.scene.is_highlighted() {
                                        self.scene.unhighlight(graph);
                                        self.request_frame();
                                        outcome.requested_frame = true;
                                    }
                                }
                            }
                        }
                    }
                    outcome.hovered = self.hovered;
                }
            }
            ViewEvent::PointerDown {
                css_x,
                css_y,
                button,
            } => {
                if button == 0 {
                    self.drag = Some(DragState {
                        start_x: css_x,
                        start_y: css_y,
                        last_x: css_x,
                        last_y: css_y,
                        moved: false,
                    });
                }
            }
            ViewEvent::PointerUp {
                css_x,
                css_y,
                button,
            } => {
                if button == 0
                    && let Some(drag) = self.drag.take()
                    && !drag.moved
                {
                    let hit = self.scene.pick_css(graph, css_x, css_y);
                    outcome.clicked = hit;
                    outcome.hovered = hit;
                }
            }
            ViewEvent::PointerLeave => {
                self.drag = None;
                if self.hovered.take().is_some() && self.scene.is_highlighted() {
                    self.scene.unhighlight(graph);
                    self.request_frame();
                    outcome.requested_frame = true;
                }
                outcome.hovered = None;
            }
            ViewEvent::Wheel {
                css_x,
                css_y,
                delta_y,
            } => {
                self.scene.zoom_at_css(css_x, css_y, delta_y);
                self.request_frame();
                outcome.requested_frame = true;
            }
            ViewEvent::Resize {
                css_width,
                css_height,
                device_scale,
            } => {
                self.scene.resize(css_width, css_height, device_scale);
                self.request_frame();
                outcome.requested_frame = true;
            }
        }
        outcome
    }

    /// Idempotently disposes the view: cancels any pending frame, detaches all
    /// host listeners, and releases retained pixel/cache buffers.
    pub fn dispose(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.dirty = false;
        self.drag = None;
        self.hovered = None;
        if let Some(handle) = self.pending_frame.take() {
            self.host.cancel_frame(handle);
        }
        for listener in self.listeners.drain(..) {
            self.host.detach_listener(listener);
        }
        self.scene.release_buffers();
    }

    /// Number of currently attached listener handles owned by this view.
    #[inline]
    pub fn live_listener_count(&self) -> usize {
        self.listeners.len()
    }
}

impl<H: ViewHost> Drop for MountedView<H> {
    fn drop(&mut self) {
        self.dispose();
    }
}
