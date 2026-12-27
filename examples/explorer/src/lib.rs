//! Rebuilt Cytoscapers M2 Graph Explorer on Tender (Polder + consolidated Tenon).
//!
//! Replaces application-owned graph storage, spatial picking, and CPU drawing
//! with `cytoscapers::{Graph, ColumnarInput, MountedView, ViewHost}` while
//! retaining the exact seeded generator and scripted benchmark interactions,
//! plus a two-view Tender lifecycle + 100-cycle disposal harness.

wit_bindgen::generate!({ path: "wit", world: "app", generate_all });

mod data;
mod host_v4;

use std::cell::RefCell;

use cytoscapers::{ColumnarInput, Graph, MountedView, NodeId, ViewId};
use host_v4::{self as host, El, ListenerGuard, TenderCanvasHost};
use polder_macros::view;
use polder_runtime::{DomElement, DomHost, Signal, ViewScope, create_effect, telemetry};

const PRIMARY_W: u32 = 958;
const PRIMARY_H: u32 = 598;
const SECONDARY_W: u32 = 420;
const SECONDARY_H: u32 = 260;

struct Out {
    plot: El,
    canvas: El,
    info: El,
    t_load: El,
    t_action: El,
    t_render: El,
    t_hit: El,
    fps: El,
    n_nodes: El,
    n_edges: El,
    secondary_host: El,
    lifecycle_out: El,
}

struct Drag {
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    moved: bool,
}

struct Anim {
    bx: Vec<f64>,
    by: Vec<f64>,
    ax: Vec<f64>,
    ay: Vec<f64>,
    f: u32,
    times: Vec<f64>,
}

struct SecondaryMount {
    view: MountedView<TenderCanvasHost>,
    scope: ViewScope<El>,
    label_signal: Signal<String>,
}

impl SecondaryMount {
    fn dispose(mut self) {
        self.view.dispose();
        self.scope.dispose();
        self.label_signal.dispose();
    }
}

struct App {
    dom: host::BrowserDom,
    out: Out,
    graph: Graph,
    primary: MountedView<TenderCanvasHost>,
    secondary: Option<SecondaryMount>,
    secondary_frames_after_dispose: u64,
    filter_t: f64,
    hovered: Option<NodeId>,
    actions: u32,
    renders: u32,
    loading: bool,
    drag: Option<Drag>,
    anim: Option<Anim>,
    _root_listeners: Vec<ListenerGuard>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with_borrow_mut(|app| app.as_mut().map(f))
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl App {
    fn report(&self, attr: &str, value: f64, show: Option<&El>) {
        self.out.plot.set_attr(attr, &value.to_string());
        if let Some(el) = show {
            el.set_text(&format!("{value:.1}"));
        }
    }

    fn action<R>(&mut self, name: &str, f: impl FnOnce(&mut Self) -> R) -> R {
        let t = host::now();
        let out = f(self);
        let ms = host::now() - t;
        self.actions += 1;
        self.report("data-action-ms", ms, Some(&self.out.t_action));
        self.out
            .plot
            .set_attr("data-actions", &self.actions.to_string());
        self.out.plot.set_attr("data-last-action", name);
        self.primary.request_frame();
        if let Some(sec) = &mut self.secondary {
            sec.view.request_frame();
        }
        out
    }

    fn load(&mut self, n: usize) {
        self.out.plot.set_attr("data-ready", "0");
        self.anim = None;
        let t = host::now();
        let d = data::generate(n);
        self.report("data-gen-ms", host::now() - t, None);

        let t = host::now();
        let input = ColumnarInput::new(d.x, d.y, d.src, d.dst)
            .with_node_f64_column("score", d.score);
        self.graph = Graph::from_columns(input).expect("seeded generator produces valid graph");
        self.primary.scene_mut().fit(&self.graph);
        self.primary.scene_mut().ensure_hit_grid(&self.graph);
        if let Some(sec) = &mut self.secondary {
            sec.view.scene_mut().fit(&self.graph);
        }
        self.report("data-load-ms", host::now() - t, Some(&self.out.t_load));
        self.out.n_nodes.set_text(&thousands(self.graph.node_count()));
        self.out.n_edges.set_text(&thousands(self.graph.edge_count()));
        self.hovered = None;
        self.loading = true;
        let t_filter = self.filter_t;
        self.apply_filter(t_filter);
    }

    fn fit(&mut self) {
        self.primary.scene_mut().fit(&self.graph);
        self.primary.request_frame();
    }

    fn apply_filter(&mut self, threshold: f64) {
        self.filter_t = threshold;
        let dimmed = self.action("filter", |a| a.primary.scene_mut().filter(&a.graph, threshold));
        self.out.plot.set_attr("data-dimmed", &dimmed.to_string());
    }

    fn on_primary_frame(&mut self, time: f64) {
        if let Some(anim) = &mut self.anim {
            anim.f += 1;
            let f = anim.f as usize;
            let n = anim.bx.len();
            for i in 0..n {
                anim.ax[i] = anim.bx[i] + (((i * 7 + f * 3) % 21) as f64 - 10.0) * 0.6;
                anim.ay[i] = anim.by[i] + (((i * 11 + f * 5) % 17) as f64 - 8.0) * 0.6;
            }
            let _ = self.graph.set_all_positions(&anim.ax, &anim.ay);
            anim.times.push(time);
            if anim.times.len() > 30 {
                anim.times.remove(0);
            }
            if anim.times.len() > 1 {
                let fps = 1000.0 * (anim.times.len() - 1) as f64
                    / (anim.times[anim.times.len() - 1] - anim.times[0]);
                self.report("data-fps", fps, Some(&self.out.fps));
            }
            let t = host::now();
            self.primary.on_frame(&self.graph, time);
            self.finish_draw_telemetry(t);
            self.primary.request_frame();
            return;
        }
        let t = host::now();
        if self.primary.on_frame(&self.graph, time) {
            self.finish_draw_telemetry(t);
        }
    }

    fn finish_draw_telemetry(&mut self, started_ms: f64) {
        let render_ms = host::now() - started_ms;
        self.report("data-present-ms", self.primary.host().last_present_ms(), None);
        self.renders += 1;
        self.report("data-render-ms", render_ms, Some(&self.out.t_render));
        self.out
            .plot
            .set_attr("data-renders", &self.renders.to_string());
        let r = host::rect(&self.out.plot);
        let view = self.graph.read();
        if view.node_count() > 0 {
            let (cx, cy) = self
                .primary
                .scene()
                .viewport()
                .model_to_css(view.x_slice()[0], view.y_slice()[0]);
            self.out
                .plot
                .set_attr("data-probe-x", &(r.left() + 1.0 + cx).to_string());
            self.out
                .plot
                .set_attr("data-probe-y", &(r.top() + 1.0 + cy).to_string());
        }
        if self.loading {
            self.loading = false;
            self.out.plot.set_attr("data-ready", "1");
        }
    }

    fn draw_primary_now(&mut self) {
        let t = host::now();
        if self.primary.draw_now(&self.graph) {
            self.finish_draw_telemetry(t);
        }
    }

    fn hit(&mut self, client_x: f64, client_y: f64) -> Option<NodeId> {
        let t = host::now();
        let r = host::rect(&self.out.plot);
        let css_x = client_x - r.left() - 1.0;
        let css_y = client_y - r.top() - 1.0;
        let found = self.primary.scene_mut().pick_css(&self.graph, css_x, css_y);
        let ms = host::now() - t;
        self.report("data-hit-ms", ms, None);
        self.out.t_hit.set_text(&format!("{ms:.3}"));
        found
    }

    fn hover(&mut self, node: Option<NodeId>, highlight: bool) {
        if node == self.hovered {
            return;
        }
        if self.hovered.take().is_some() {
            self.out.plot.set_attr("data-hovered", "-1");
            if self.primary.scene().is_highlighted() {
                self.action("unhighlight", |a| a.primary.scene_mut().unhighlight(&a.graph));
            }
        }
        let Some(node) = node else {
            return;
        };
        self.hovered = Some(node);
        let (row_str, id_str, deg_str, score_str) = {
            let view = self.graph.read();
            let row = view.node_row(node).unwrap_or(0);
            let id = view.node_external_id(node).unwrap_or("?").to_owned();
            let deg = view.degree(node, true).unwrap_or(0).to_string();
            let score = view
                .f64_column("score")
                .and_then(|c| c.get(row).copied())
                .unwrap_or(0.0);
            (row.to_string(), id, deg, format!("{score:.3}"))
        };
        self.out.plot.set_attr("data-hovered", &row_str);
        host::set_rich(
            &self.dom,
            &self.out.info,
            &[
                ("node ", false),
                (&id_str, true),
                (" · degree ", false),
                (&deg_str, true),
                (" · score ", false),
                (&score_str, true),
            ],
        );
        if highlight {
            let kept = self.action("highlight", |a| {
                a.primary.scene_mut().highlight(&a.graph, node).unwrap_or(0)
            });
            self.out.plot.set_attr("data-unfaded", &kept.to_string());
        }
    }

    fn select(&mut self, node: NodeId) {
        let (reached, max_hops) = self.action("hops", |a| {
            a.primary
                .scene_mut()
                .hops_from(&a.graph, node)
                .unwrap_or((0, 0))
        });
        self.out.plot.set_attr("data-reached", &reached.to_string());
        self.out
            .plot
            .set_attr("data-max-hops", &max_hops.to_string());
        let id_str = self
            .graph
            .read()
            .node_external_id(node)
            .unwrap_or("?")
            .to_owned();
        let r = thousands(reached as usize);
        let m = max_hops.to_string();
        host::set_rich(
            &self.dom,
            &self.out.info,
            &[
                ("from ", false),
                (&id_str, true),
                (": ", false),
                (&r, true),
                (" nodes reached, up to ", false),
                (&m, true),
                (" hops (dark = near)", false),
            ],
        );
    }

    fn clear_hops(&mut self) {
        if self.primary.scene().is_hops_active() {
            self.action("score colours", |a| a.primary.scene_mut().clear_hops(&a.graph));
        }
    }

    fn toggle_animation(&mut self, on: bool) {
        if on {
            let view = self.graph.read();
            let bx = view.x_slice().to_vec();
            let by = view.y_slice().to_vec();
            let ax = bx.clone();
            let ay = by.clone();
            self.anim = Some(Anim {
                bx,
                by,
                ax,
                ay,
                f: 0,
                times: Vec::new(),
            });
            self.primary.request_frame();
        } else if let Some(anim) = self.anim.take() {
            let _ = self.graph.set_all_positions(&anim.bx, &anim.by);
            self.primary.request_frame();
        }
    }

    fn zoom_at(&mut self, client_x: f64, client_y: f64, delta_y: f64) {
        let r = host::rect(&self.out.plot);
        self.primary
            .scene_mut()
            .zoom_at_css(client_x - r.left() - 1.0, client_y - r.top() - 1.0, delta_y);
        self.primary.request_frame();
    }

    fn drag_to(&mut self, client_x: f64, client_y: f64) {
        if let Some(d) = &mut self.drag {
            d.dx = client_x - d.x;
            d.dy = client_y - d.y;
            if d.dx.abs() + d.dy.abs() > 3.0 {
                d.moved = true;
            }
            if d.moved {
                self.out
                    .canvas
                    .set_attr("style", &format!("transform:translate({}px,{}px)", d.dx, d.dy));
            }
        }
    }

    fn drag_end(&mut self) -> bool {
        match self.drag.take() {
            Some(d) if d.moved => {
                self.primary.scene_mut().pan_by(d.dx, d.dy);
                self.draw_primary_now();
                self.out.canvas.set_attr("style", "");
                false
            }
            Some(_) => true,
            None => false,
        }
    }

    /// Mounts a second independently sized view (`420 × 260`) over the same graph
    /// with its own Polder `ViewScope`, signals, listeners, and pixel buffer.
    fn mount_secondary(&mut self, w: u32, h: u32) -> ViewId {
        if let Some(old) = self.secondary.take() {
            old.dispose();
        }
        let sec_label = Signal::new(format!("Secondary view ({w}×{h})"));
        let container = self.dom.create_element("div");
        container.set_class("secondary-card");
        let mut sec_scope = ViewScope::new(container.clone());
        let caption = self.dom.create_element("div");
        caption.set_class("secondary-caption");
        let cap_el = caption.clone();
        sec_scope.push_effect(create_effect(move || {
            cap_el.set_text(&sec_label.get());
        }));
        let canvas = self.dom.create_element("canvas");
        canvas.set_attr("width", &w.to_string());
        canvas.set_attr("height", &h.to_string());
        container.append_child(&caption);
        container.append_child(&canvas);
        self.out.secondary_host.append_child(&container);

        let host_inst = TenderCanvasHost::new(canvas, w, h, |el, _vid| {
            vec![
                host::attach_mouse(el, "mousemove", |_| {}),
                host::attach_wheel(el, |e| e.prevent_default()),
            ]
        });
        let mut mounted = MountedView::mount(host_inst, w, h, 1.0);
        let vid = mounted.id();
        host::register_view_frame_handler(vid, move |time| {
            with_app(|a| a.on_secondary_frame(vid, time));
        });
        mounted.scene_mut().fit(&self.graph);
        mounted.draw_now(&self.graph);
        self.secondary = Some(SecondaryMount {
            view: mounted,
            scope: sec_scope,
            label_signal: sec_label,
        });
        self.update_lifecycle_attrs("mounted-secondary");
        vid
    }

    fn on_secondary_frame(&mut self, vid: ViewId, time: f64) {
        if let Some(sec) = &mut self.secondary
            && sec.view.id() == vid
        {
            sec.view.on_frame(&self.graph, time);
        } else {
            self.secondary_frames_after_dispose += 1;
        }
    }

    fn dispose_secondary(&mut self) {
        if let Some(sec) = self.secondary.take() {
            sec.dispose();
        }
        self.update_lifecycle_attrs("disposed-secondary");
    }

    /// Exercises two differently sized views, disposes the second during a pending
    /// frame, then repeats mount -> draw -> schedule -> dispose 100 times and
    /// verifies live listeners, frames, and retained buffers return to baseline.
    fn run_lifecycle_stress_100(&mut self) {
        let base_listeners = host::live_listeners();
        let base_frames = host::live_frames();
        let base_cancelled = host::cancelled_frames();
        let base_tel = telemetry();

        // 1. Two simultaneous views with different sizes; dispose secondary while frame pending.
        let _vid = self.mount_secondary(SECONDARY_W, SECONDARY_H);
        if let Some(sec) = &mut self.secondary {
            sec.view.scene_mut().pan_by(18.0, 12.0);
            sec.view.request_frame();
        }
        let sec_bytes_live = self
            .secondary
            .as_ref()
            .map_or(0, |s| s.view.scene().retained_bytes());
        self.dispose_secondary();

        // 2. 100 consecutive mount -> draw -> schedule pending frame -> dispose cycles.
        for i in 0..100u32 {
            let w = 240 + (i % 4) * 30;
            let h = 160 + (i % 3) * 24;
            let _ = self.mount_secondary(w, h);
            if let Some(sec) = &mut self.secondary {
                sec.view
                    .scene_mut()
                    .zoom_at_css(w as f64 * 0.5, h as f64 * 0.5, -120.0);
                sec.view.request_frame();
            }
            self.dispose_secondary();
        }

        let end_listeners = host::live_listeners();
        let end_frames = host::live_frames();
        let cancelled_delta = host::cancelled_frames() - base_cancelled;
        let end_tel = telemetry();
        let sec_bytes_after = self
            .secondary
            .as_ref()
            .map_or(0, |s| s.view.scene().retained_bytes());

        self.out.lifecycle_out.set_attr("data-stress-done", "1");
        self.out
            .lifecycle_out
            .set_attr("data-base-listeners", &base_listeners.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-end-listeners", &end_listeners.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-base-frames", &base_frames.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-end-frames", &end_frames.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-base-effects", &base_tel.active_effects.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-end-effects", &end_tel.active_effects.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-base-signals", &base_tel.active_signals.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-end-signals", &end_tel.active_signals.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-cancelled-delta", &cancelled_delta.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-sec-bytes-live", &sec_bytes_live.to_string());
        self.out
            .lifecycle_out
            .set_attr("data-sec-bytes-after", &sec_bytes_after.to_string());
        self.out.lifecycle_out.set_attr(
            "data-frames-after-dispose",
            &self.secondary_frames_after_dispose.to_string(),
        );
        self.out.lifecycle_out.set_text(&format!(
            "100x mount/dispose passed: listeners {base_listeners}->{end_listeners}, effects {}->{}, signals {}->{}, frames {base_frames}->{end_frames}, cancelled {cancelled_delta}, secondary buffer {sec_bytes_live}->{sec_bytes_after} B",
            base_tel.active_effects,
            end_tel.active_effects,
            base_tel.active_signals,
            end_tel.active_signals,
        ));
    }

    fn update_lifecycle_attrs(&self, state: &str) {
        self.out.lifecycle_out.set_attr("data-state", state);
        self.out
            .lifecycle_out
            .set_attr("data-live-listeners", &host::live_listeners().to_string());
        self.out
            .lifecycle_out
            .set_attr("data-live-frames", &host::live_frames().to_string());
    }
}

fn boot() {
    let dom = host::BrowserDom::new();
    let nodes = Signal::new(5u32);
    let filter = Signal::new(0u32);
    let highlight = Signal::new(false);
    let animating = Signal::new(false);
    let (plot, canvas, info, nodes_in);
    let (t_load, t_action, t_render, t_hit, fps, n_nodes, n_edges);
    let (secondary_host, lifecycle_out);

    let scope = view!(&dom, {
        <main>
            <h1>"Graph explorer · Cytoscapers M2 (Tender)"</h1>
            <p class="sub">"Library-backed headless graph core + per-view CPU scene + consolidated Tenon host (listener removal & frame cancellation)"</p>
            <div class="controls">
                <div>
                    <label for="nodes">"Nodes " <output id="nodes-out">{move || thousands(nodes.get() as usize * 10_000)}</output></label>
                    <input id="nodes" type="range" min="1" max="100" step="1" bind:value={nodes} node_ref={nodes_in} />
                </div>
                <div>
                    <label for="filter">"Dim nodes with score below " <output id="filter-out">{move || format!("{:.2}", filter.get() as f64 / 100.0)}</output></label>
                    <input id="filter" type="range" min="0" max="100" step="1" bind:value={filter} />
                </div>
                <div>
                    <label for="highlight">"Highlight neighbourhood on hover " <input id="highlight" type="checkbox" bind:checked={highlight} /></label>
                </div>
            </div>
            <div class="bar">
                <button id="animate" type="button" on:click={move || toggle_animation(animating)}>
                    {move || if animating.get() { "Stop animation".to_string() } else { "Animate all nodes".to_string() }}
                </button>
                <button id="fit" type="button" on:click={move || { with_app(|a| a.fit()); }}>"Fit"</button>
                <button id="reset" type="button" on:click={move || { with_app(|a| a.clear_hops()); }}>"Colour by score"</button>
                <button id="toggle-secondary" type="button" on:click={move || {
                    with_app(|a| {
                        if a.secondary.is_some() { a.dispose_secondary(); }
                        else { a.mount_secondary(SECONDARY_W, SECONDARY_H); }
                    });
                }}>"Toggle 2nd view"</button>
                <button id="stress-100" type="button" on:click={move || {
                    with_app(|a| a.run_lifecycle_stress_100());
                }}>"Run 100× mount/dispose"</button>
                <span class="stat"><span>"load"</span>" "<b id="t-load" node_ref={t_load}>"–"</b>" ms"</span>
                <span class="stat"><span>"action"</span>" "<b id="t-action" node_ref={t_action}>"–"</b>" ms"</span>
                <span class="stat"><span>"render"</span>" "<b id="t-render" node_ref={t_render}>"–"</b>" ms"</span>
                <span class="stat"><span>"hit test"</span>" "<b id="t-hit" node_ref={t_hit}>"–"</b>" ms"</span>
                <span class="stat"><span>"animate"</span>" "<b id="fps" node_ref={fps}>"–"</b>" fps"</span>
                <span class="engine" title={host::BOOT_LABEL}>"Cytoscapers · Tender · "<span id="n-nodes" node_ref={n_nodes}>"–"</span>" nodes · "<span id="n-edges" node_ref={n_edges}>"–"</span>" edges"</span>
            </div>
            <div id="plot" node_ref={plot}>
                <canvas id="canvas" width="958" height="598" node_ref={canvas}></canvas>
            </div>
            <div class="info" id="info" node_ref={info}>"Hover a node; click one to colour the network by hop distance from it."</div>
            <div class="info" id="lifecycle" node_ref={lifecycle_out}>"Lifecycle ready."</div>
            <div id="secondary-host" node_ref={secondary_host}></div>
        </main>
    });
    dom.mount_body(&scope.root);

    let out = Out {
        plot: plot.expect("plot"),
        canvas: canvas.expect("canvas"),
        info: info.expect("info"),
        t_load: t_load.expect("t-load"),
        t_action: t_action.expect("t-action"),
        t_render: t_render.expect("t-render"),
        t_hit: t_hit.expect("t-hit"),
        fps: fps.expect("fps"),
        n_nodes: n_nodes.expect("n-nodes"),
        n_edges: n_edges.expect("n-edges"),
        secondary_host: secondary_host.expect("secondary-host"),
        lifecycle_out: lifecycle_out.expect("lifecycle"),
    };
    let nodes_in: El = nodes_in.expect("nodes");
    let canvas_el = out.canvas.clone();

    let primary_host = TenderCanvasHost::new(canvas_el, PRIMARY_W, PRIMARY_H, move |el, _vid| {
        vec![
            host::attach_mouse(el, "mousedown", |e| {
                e.prevent_default();
                let (x, y) = (e.client_x(), e.client_y());
                with_app(|a| {
                    a.drag = Some(Drag {
                        x,
                        y,
                        dx: 0.0,
                        dy: 0.0,
                        moved: false,
                    });
                });
            }),
            host::attach_mouse(el, "mousemove", move |e| {
                let (x, y) = (e.client_x(), e.client_y());
                let hl = highlight.get_untracked();
                with_app(|a| {
                    if a.drag.is_some() {
                        a.drag_to(x, y);
                        if a.drag.as_ref().is_some_and(|d| d.moved) {
                            return;
                        }
                    }
                    let node = a.hit(x, y);
                    a.hover(node, hl);
                });
            }),
            host::attach_mouse(el, "mouseup", |e| {
                let (x, y) = (e.client_x(), e.client_y());
                with_app(|a| {
                    if a.drag_end() {
                        match a.hit(x, y) {
                            None => a.clear_hops(),
                            Some(node) => a.select(node),
                        }
                    }
                });
            }),
            host::attach_mouse(el, "mouseleave", |_| {
                with_app(|a| {
                    a.drag_end();
                    a.hover(None, false);
                });
            }),
            host::attach_wheel(el, |e| {
                e.prevent_default();
                let (x, y, dy) = (e.client_x(), e.client_y(), e.delta_y());
                with_app(|a| a.zoom_at(x, y, dy));
            }),
        ]
    });

    let primary = MountedView::mount(primary_host, PRIMARY_W, PRIMARY_H, 1.0);
    let primary_id = primary.id();
    host::register_view_frame_handler(primary_id, |time| {
        with_app(|a| a.on_primary_frame(time));
    });

    let nodes_el = nodes_in.clone();
    let nodes_listener = host::attach_event(&nodes_in, "change", move |_| {
        let v: usize = host::input_value(&nodes_el).parse().unwrap_or(5);
        animating.set(false);
        with_app(|a| a.load(v * 10_000));
    });

    APP.with_borrow_mut(|app| {
        *app = Some(App {
            dom,
            out,
            graph: Graph::new(),
            primary,
            secondary: None,
            secondary_frames_after_dispose: 0,
            filter_t: 0.0,
            hovered: None,
            actions: 0,
            renders: 0,
            loading: false,
            drag: None,
            anim: None,
            _root_listeners: vec![nodes_listener],
        });
    });

    with_app(|a| a.load(nodes.get_untracked() as usize * 10_000));

    let _effect = create_effect(move || {
        let t = filter.get() as f64 / 100.0;
        with_app(|a| a.apply_filter(t));
    });

    host::log("[cytoscapers-explorer] mounted");
    std::mem::forget(scope);
}

fn toggle_animation(animating: Signal<bool>) {
    let on = !animating.get_untracked();
    animating.set(on);
    with_app(|a| a.toggle_animation(on));
}

struct Component;

impl Guest for Component {
    fn init() {
        boot();
    }
}

export!(Component);
