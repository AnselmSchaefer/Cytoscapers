//! M2 scene, coordinate-space, cache equivalence, two-view isolation, and
//! 100-cycle mount/dispose resource accounting tests.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use cytoscapers::{
    EdgeSpec, Graph, MountedView, NodeSpec, Scene, ViewEvent, ViewHost, ViewId, Viewport,
};

#[derive(Default)]
struct HostCounters {
    next_listener: u64,
    next_frame: u64,
    live_listeners: HashSet<u64>,
    live_frames: HashSet<u64>,
    presented_views: Vec<(ViewId, u32, u32, usize)>,
    cancelled_frames: u64,
}

#[derive(Clone)]
struct CountingHost {
    view_id: Option<ViewId>,
    counters: Rc<RefCell<HostCounters>>,
    now: f64,
}

impl CountingHost {
    fn new(counters: Rc<RefCell<HostCounters>>) -> Self {
        Self {
            view_id: None,
            counters,
            now: 0.0,
        }
    }
}

impl ViewHost for CountingHost {
    type ListenerHandle = u64;
    type FrameHandle = u64;

    fn now_ms(&self) -> f64 {
        self.now
    }

    fn present_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) {
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        self.counters.borrow_mut().presented_views.push((
            self.view_id.expect("attached"),
            width,
            height,
            rgba.len(),
        ));
    }

    fn schedule_frame(&mut self, _view_id: ViewId) -> Self::FrameHandle {
        let mut c = self.counters.borrow_mut();
        c.next_frame += 1;
        let id = c.next_frame;
        c.live_frames.insert(id);
        id
    }

    fn cancel_frame(&mut self, handle: Self::FrameHandle) {
        let mut c = self.counters.borrow_mut();
        if c.live_frames.remove(&handle) {
            c.cancelled_frames += 1;
        }
    }

    fn attach_listeners(&mut self, view_id: ViewId) -> Vec<Self::ListenerHandle> {
        self.view_id = Some(view_id);
        let mut c = self.counters.borrow_mut();
        // Simulate 4 browser listeners: pointermove, pointerdown, pointerup, wheel.
        let mut handles = Vec::with_capacity(4);
        for _ in 0..4 {
            c.next_listener += 1;
            let id = c.next_listener;
            c.live_listeners.insert(id);
            handles.push(id);
        }
        handles
    }

    fn detach_listener(&mut self, handle: Self::ListenerHandle) {
        let removed = self.counters.borrow_mut().live_listeners.remove(&handle);
        assert!(removed, "listener handle detached twice or never attached");
    }
}

fn small_graph() -> Graph {
    let mut g = Graph::new();
    let mut b = g.batch();
    b.add_node(NodeSpec::new("a").with_position(0.0, 0.0).with_data("score", 0.25))
        .add_node(NodeSpec::new("b").with_position(60.0, 0.0).with_data("score", 0.75))
        .add_node(NodeSpec::new("c").with_position(0.0, 60.0).with_data("score", 0.50))
        .add_edge(EdgeSpec::new("e0", "a", "a"))
        .add_edge(EdgeSpec::new("e1", "a", "b"))
        .add_edge(EdgeSpec::new("e2", "a", "b"));
    g.commit(b).unwrap();
    g
}

#[test]
fn coordinate_spaces_and_picking_at_unit_and_doubled_device_scale() {
    let mut vp = Viewport::new(200, 120, 2.0);
    vp.set_camera(2.0, 10.0, 5.0);
    assert_eq!(vp.model_to_css(20.0, 10.0), (50.0, 25.0));
    assert_eq!(vp.model_to_buffer(20.0, 10.0), (100.0, 50.0));
    assert_eq!(vp.css_to_model(50.0, 25.0), (20.0, 10.0));

    let mut g = Graph::new();
    let mut b = g.batch();
    b.add_node(NodeSpec::new("p").with_position(20.0, 10.0).with_data("score", 0.5));
    g.commit(b).unwrap();
    let p = g.read().node_by_id("p").unwrap();

    for scale in [1.0, 2.0] {
        let mut scene = Scene::new(200, 120, scale);
        scene.viewport_mut().set_camera(2.0, 10.0, 5.0);
        // Pointer at CSS (50, 25) hits the node regardless of device scale.
        assert_eq!(scene.pick_css(&g, 50.0, 25.0), Some(p));
        let rgba = scene.render(&g);
        assert_eq!(
            rgba.len(),
            (200.0 * scale) as usize * (120.0 * scale) as usize * 4
        );
    }

    // Moving the node invalidates the hit grid immediately.
    g.set_all_positions(&[80.0], &[40.0]).unwrap();
    let mut scene = Scene::new(300, 200, 1.0);
    scene.viewport_mut().set_camera(1.0, 0.0, 0.0);
    assert_eq!(scene.pick_css(&g, 20.0, 10.0), None);
    assert_eq!(scene.pick_css(&g, 80.0, 40.0), Some(p));
}

#[test]
fn edge_cache_reuses_for_filter_and_hops_and_matches_full_redraw_byte_for_byte() {
    let g = small_graph();
    let a = g.read().node_by_id("a").unwrap();
    let mut scene = Scene::new(320, 200, 1.0);
    scene.fit(&g);

    // First draw builds edge layer.
    let _ = scene.render(&g);
    assert_eq!(scene.stats().edge_layer_draws, 1);
    assert_eq!(scene.stats().edge_cache_hits, 0);

    // Filter touches only nodes -> zero extra edge draws, exact match vs full redraw.
    assert_eq!(scene.filter(&g, 0.3), 1);
    let inc_filter = scene.render(&g).to_vec();
    assert_eq!(scene.stats().edge_layer_draws, 1);
    assert_eq!(scene.stats().edge_cache_hits, 1);
    let full_filter = scene.render_full(&g).to_vec();
    assert_eq!(inc_filter, full_filter);

    // Hop colouring touches only nodes -> zero extra edge draws, exact match vs full redraw.
    assert_eq!(scene.hops_from(&g, a).unwrap(), (2, 1));
    let inc_hops = scene.render(&g).to_vec();
    assert_eq!(scene.stats().edge_cache_hits, 2);
    let full_hops = scene.render_full(&g).to_vec();
    assert_eq!(inc_hops, full_hops);

    // Highlighting `a` keeps all 3 edges unfaded (unchanged!), so edge layer is reused!
    let before_draws = scene.stats().edge_layer_draws;
    assert_eq!(scene.highlight(&g, a).unwrap(), 5);
    let inc_hl_a = scene.render(&g).to_vec();
    assert_eq!(scene.stats().edge_layer_draws, before_draws);
    assert_eq!(inc_hl_a, scene.render_full(&g).to_vec());

    // Highlighting isolated `c` fades all 3 edges -> rebuilds edge layer, matches full redraw.
    let c = g.read().node_by_id("c").unwrap();
    let before_c_draws = scene.stats().edge_layer_draws;
    assert_eq!(scene.highlight(&g, c).unwrap(), 1);
    let inc_hl_c = scene.render(&g).to_vec();
    assert_eq!(scene.stats().edge_layer_draws, before_c_draws + 1);
    let full_hl_c = scene.render_full(&g).to_vec();
    assert_eq!(inc_hl_c, full_hl_c);

    // Resizing or changing device scale invalidates edge cache cleanly.
    let before_resize_draws = scene.stats().edge_layer_draws;
    scene.resize(320, 200, 2.0);
    let _ = scene.render(&g);
    assert_eq!(scene.stats().edge_layer_draws, before_resize_draws + 1);
    assert_eq!(scene.buffer_width(), 640);
    assert_eq!(scene.buffer_height(), 400);
}

#[test]
fn two_views_with_different_sizes_and_dispose_during_pending_frame() {
    let g = small_graph();
    let a = g.read().node_by_id("a").unwrap();
    let counters = Rc::new(RefCell::new(HostCounters::default()));

    let mut v1 = MountedView::mount(CountingHost::new(counters.clone()), 640, 400, 1.0);
    let mut v2 = MountedView::mount(CountingHost::new(counters.clone()), 320, 240, 2.0);
    assert_eq!(counters.borrow().live_listeners.len(), 8);

    v1.scene_mut().fit(&g);
    v2.scene_mut().fit(&g);

    // Highlight only in v1; v2 remains isolated.
    v1.scene_mut().highlight(&g, a).unwrap();
    assert!(v1.scene().is_highlighted());
    assert!(!v2.scene().is_highlighted());

    // Coalesced scheduling: multiple request_frame calls schedule only ONE frame per view.
    v1.request_frame();
    v1.request_frame();
    v2.request_frame();
    assert_eq!(counters.borrow().live_frames.len(), 2);

    // Dispose v1 while its frame is still pending.
    v1.dispose();
    assert!(!v1.is_active());
    assert!(!v1.has_pending_frame());
    assert_eq!(v1.scene().retained_bytes(), 0);
    assert_eq!(counters.borrow().live_listeners.len(), 4);
    assert_eq!(counters.borrow().live_frames.len(), 1);
    assert_eq!(counters.borrow().cancelled_frames, 1);

    // Late callbacks/events targeting disposed v1 must be harmless no-ops.
    assert!(!v1.on_frame(&g, 16.7));
    let outcome = v1.on_event(
        &g,
        ViewEvent::Wheel {
            css_x: 10.0,
            css_y: 10.0,
            delta_y: -120.0,
        },
    );
    assert!(!outcome.requested_frame);
    assert!(counters.borrow().presented_views.is_empty());

    // v2's pending frame fires and presents its 640x480 (@2x) buffer.
    let v2_frame_handle = *counters.borrow().live_frames.iter().next().unwrap();
    counters.borrow_mut().live_frames.remove(&v2_frame_handle);
    assert!(v2.on_frame(&g, 16.7));
    {
        let c = counters.borrow();
        assert_eq!(c.presented_views.len(), 1);
        assert_eq!(c.presented_views[0], (v2.id(), 640, 480, 640 * 480 * 4));
    }

    // Drop cleans up v2 automatically via Drop backstop.
    drop(v1);
    drop(v2);
    assert_eq!(counters.borrow().live_listeners.len(), 0);
    assert_eq!(counters.borrow().live_frames.len(), 0);
}

#[test]
fn hundred_mount_and_dispose_cycles_return_all_resources_to_baseline() {
    let g = small_graph();
    let counters = Rc::new(RefCell::new(HostCounters::default()));

    for i in 0..100u32 {
        let w = 240 + (i % 5) * 40;
        let h = 160 + (i % 3) * 30;
        let mut view = MountedView::mount(CountingHost::new(counters.clone()), w, h, 1.0);
        view.scene_mut().fit(&g);
        view.draw_now(&g);
        view.on_event(
            &g,
            ViewEvent::Wheel {
                css_x: w as f64 * 0.5,
                css_y: h as f64 * 0.5,
                delta_y: -120.0,
            },
        );
        assert!(view.has_pending_frame());
        assert!(view.scene().retained_bytes() > 0);

        // Dispose twice (idempotent) while a frame is pending.
        view.dispose();
        view.dispose();
        assert_eq!(view.scene().retained_bytes(), 0);
        assert!(!view.on_frame(&g, 33.3));
    }

    let c = counters.borrow();
    assert_eq!(c.live_listeners.len(), 0, "no listeners leaked");
    assert_eq!(c.live_frames.len(), 0, "no pending frames leaked");
    assert_eq!(c.cancelled_frames, 100, "all 100 pending frames cancelled");
    assert_eq!(c.presented_views.len(), 100, "no frame presented after disposal");
}
