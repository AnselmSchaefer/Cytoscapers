//! Reproducible M6 scale profiler across 10k, 50k, and 1,000,000-node unlabelled
//! explorer graphs plus 10k and 50k realistic labelled multi-cluster networks.
//!
//! Records median & p95 latencies with sample counts, graph density, long-edge
//! share, visible label counts, retained scene memory, isolated technique
//! timings (culling, edge cache, gesture preview, adaptive detail), and
//! layout-only vs end-to-end timings.

use std::time::Instant;

use cytoscapers::{
    AdaptiveDetailConfig, ColumnarInput, ForceLayout, ForceOptions, Graph, LayoutJob,
    LayoutStatus, Scene, Stylesheet,
};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatMs {
    samples: usize,
    median_ms: f64,
    p95_ms: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkloadProfile {
    name: String,
    labelled: bool,
    nodes: usize,
    edges: usize,
    avg_degree: f64,
    long_edge_pct: f64,
    load_ms: f64,
    retained_scene_kb: usize,
    visible_labels_fit: usize,
    visible_labels_zoomed: usize,
    full_fit_frame: StatMs,
    cached_filter_frame: StatMs,
    highlight_frame: StatMs,
    hops_frame: StatMs,
    zoomed_full_frame: StatMs,
    zoomed_indexed_detail: StatMs,
    zoomed_gesture_preview: StatMs,
    adaptive_balanced_fit: StatMs,
    adaptive_fast_overview_fit: StatMs,
    pick_node: StatMs,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LayoutVsEndToEnd {
    nodes: usize,
    edges: usize,
    single_step_ms: StatMs,
    full_force_layout_only_ms: f64,
    apply_and_render_ms: f64,
    end_to_end_ms: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScaleReport {
    viewport_css: [u32; 2],
    workloads: Vec<WorkloadProfile>,
    layout_interactivity: Vec<LayoutVsEndToEnd>,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn measure(samples: usize, mut f: impl FnMut()) -> StatMs {
    // 1 warm-up call outside measured samples
    f();
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let t0 = Instant::now();
        f();
        times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let med = times[times.len() / 2];
    let p95 = times[((times.len() - 1) * 95) / 100];
    StatMs {
        samples,
        median_ms: round2(med),
        p95_ms: round2(p95),
    }
}

fn make_explorer_graph(n: usize) -> (Graph, f64) {
    let t0 = Instant::now();
    let mut x = Vec::with_capacity(n);
    let mut y = Vec::with_capacity(n);
    let mut scores = Vec::with_capacity(n);
    let mut src = Vec::with_capacity((n * 5) / 4);
    let mut dst = Vec::with_capacity((n * 5) / 4);
    let cols = (n as f64).sqrt().ceil() as usize;
    let mut rng = 7u64;
    let mut next_u32 = || {
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (rng >> 32) as u32
    };
    for i in 0..n {
        let jx = ((next_u32() & 0xffff) as f64 / 65535.0 - 0.5) * 10.0;
        let jy = ((next_u32() & 0xffff) as f64 / 65535.0 - 0.5) * 10.0;
        x.push((i % cols) as f64 * 20.0 + jx);
        y.push((i / cols) as f64 * 20.0 + jy);
        scores.push((next_u32() as f64) / (u32::MAX as f64));
        if i % cols != 0 {
            src.push(i as u32);
            dst.push((i - 1) as u32);
        }
        if i >= cols && i % 4 == 0 {
            src.push(i as u32);
            dst.push((i - cols) as u32);
        }
    }
    let g = Graph::from_columns(ColumnarInput::new(x, y, src, dst).with_node_f64_column("score", scores))
        .unwrap();
    (g, t0.elapsed().as_secs_f64() * 1000.0)
}

fn make_labelled_multicluster_graph(n: usize) -> (Graph, f64) {
    let t0 = Instant::now();
    let mut x = Vec::with_capacity(n);
    let mut y = Vec::with_capacity(n);
    let mut scores = Vec::with_capacity(n);
    let mut src = Vec::with_capacity((n * 5) / 2);
    let mut dst = Vec::with_capacity((n * 5) / 2);
    let clusters = 25usize;
    let per_c = n.div_ceil(clusters);
    let mut rng = 42u64;
    let mut next_u32 = || {
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (rng >> 32) as u32
    };
    for i in 0..n {
        let cid = i / per_c;
        let local = i % per_c;
        let cx = (cid % 5) as f64 * 1200.0;
        let cy = (cid / 5) as f64 * 1200.0;
        let angle = (local as f64) * 2.399_963_229_728_653;
        let rad = (local as f64).sqrt() * 18.0;
        x.push(cx + rad * angle.cos());
        y.push(cy + rad * angle.sin());
        scores.push((next_u32() as f64) / (u32::MAX as f64));

        // 2 local cluster edges per node
        if local > 0 {
            src.push(i as u32);
            dst.push((i - 1) as u32);
        }
        let peer = cid * per_c + ((local + 7) % per_c.min(n - cid * per_c));
        if peer != i && peer < n {
            src.push(i as u32);
            dst.push(peer as u32);
        }
        // ~15% long cross-cluster edges
        if i % 7 == 0 {
            let target = (next_u32() as usize) % n;
            if target != i {
                src.push(i as u32);
                dst.push(target as u32);
            }
        }
    }
    let g = Graph::from_columns(ColumnarInput::new(x, y, src, dst).with_node_f64_column("score", scores))
        .unwrap();
    (g, t0.elapsed().as_secs_f64() * 1000.0)
}

fn long_edge_fraction(graph: &Graph) -> f64 {
    let view = graph.read();
    let x = view.x_slice();
    let y = view.y_slice();
    if x.is_empty() || view.edge_count() == 0 {
        return 0.0;
    }
    let (mut x0, mut x1, mut y0, mut y1) =
        (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    for i in 0..x.len() {
        x0 = x0.min(x[i]);
        x1 = x1.max(x[i]);
        y0 = y0.min(y[i]);
        y1 = y1.max(y[i]);
    }
    let diag = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt().max(1.0);
    let thresh = diag * 0.25;
    let src = view.sources();
    let dst = view.targets();
    let long = src
        .iter()
        .zip(dst)
        .filter(|&(&s, &t)| {
            let dx = x[t as usize] - x[s as usize];
            let dy = y[t as usize] - y[s as usize];
            (dx * dx + dy * dy).sqrt() > thresh
        })
        .count();
    (long as f64 / src.len() as f64) * 100.0
}

fn profile_workload(
    name: &str,
    graph: &Graph,
    load_ms: f64,
    labelled: bool,
    samples: usize,
) -> WorkloadProfile {
    let sheet = if labelled {
        Stylesheet::parse(
            r#"
            node { width: 8; height: 8; background-color: mapData(score, 0, 1, #2b83ba, #d7191c); label: data(id); font-size: 11; color: #1f2937; }
            edge { width: 1; line-color: #b4b4b4; }
            node.dim { opacity: 0.15; }
            .faded { opacity: 0.12; }
            node.hops { background-color: mapData(hops, 0, 8, #1c4f8c, #c6dbef); }
            "#,
        )
        .unwrap()
    } else {
        Stylesheet::explorer_default()
    };

    let mut scene = Scene::with_stylesheet(814, 432, 1.0, sheet);
    scene.fit(graph);
    let _ = scene.render(graph);
    let visible_labels_fit = scene.placed_labels().len();
    let retained_scene_kb = scene.retained_bytes() / 1024;
    let mid_node = graph.read().node_at_row(graph.read().node_count() / 2).unwrap();

    let full_fit_frame = measure(samples, || {
        let _ = scene.render_full(graph);
    });

    // Warm edge cache at fit, then measure filter (reuses edge layer!)
    let _ = scene.render(graph);
    let mut toggle = false;
    let cached_filter_frame = measure(samples, || {
        toggle = !toggle;
        scene.filter(graph, if toggle { 0.5 } else { 0.3 });
        let _ = scene.render(graph);
    });
    scene.filter(graph, 0.0);

    let highlight_frame = measure(samples, || {
        let _ = scene.highlight(graph, mid_node);
        let _ = scene.render(graph);
        scene.unhighlight(graph);
    });

    let _ = scene.render(graph);
    let hops_frame = measure(samples, || {
        let _ = scene.hops_from(graph, mid_node);
        let _ = scene.render(graph);
        scene.clear_hops(graph);
    });

    let adaptive_balanced_fit = measure(samples, || {
        let _ = scene.render_adaptive(graph, AdaptiveDetailConfig::balanced());
    });
    let adaptive_fast_overview_fit = measure(samples, || {
        let _ = scene.render_adaptive(graph, AdaptiveDetailConfig::fast_overview());
    });

    // Zoomed-in 16× around centre node
    let (mx, my) = graph.read().node_position(mid_node).unwrap().unwrap();
    let zoom_in = scene.viewport().zoom() * 16.0;
    scene
        .viewport_mut()
        .set_camera(zoom_in, 407.0 - mx * zoom_in, 216.0 - my * zoom_in);
    let _ = scene.render(graph);
    let visible_labels_zoomed = scene.placed_labels().len();

    let zoomed_full_frame = measure(samples, || {
        let _ = scene.render_full(graph);
    });
    let zoomed_indexed_detail = measure(samples, || {
        let _ = scene.render_indexed_detail(graph, false);
    });
    let zoomed_gesture_preview = measure(samples, || {
        let _ = scene.render_zoom_preview(graph, 8192);
    });

    scene.ensure_hit_grid(graph);
    let pick_node = measure(samples.max(20), || {
        let _ = scene.pick_css(graph, 407.0, 216.0);
    });

    let view = graph.read();
    WorkloadProfile {
        name: name.to_owned(),
        labelled,
        nodes: view.node_count(),
        edges: view.edge_count(),
        avg_degree: round2(2.0 * view.edge_count() as f64 / view.node_count().max(1) as f64),
        long_edge_pct: round2(long_edge_fraction(graph)),
        load_ms: round2(load_ms),
        retained_scene_kb,
        visible_labels_fit,
        visible_labels_zoomed,
        full_fit_frame,
        cached_filter_frame,
        highlight_frame,
        hops_frame,
        zoomed_full_frame,
        zoomed_indexed_detail,
        zoomed_gesture_preview,
        adaptive_balanced_fit,
        adaptive_fast_overview_fit,
        pick_node,
    }
}

fn profile_layout_interactivity(n: usize) -> LayoutVsEndToEnd {
    let (mut g, _) = make_explorer_graph(n);
    let mut job = ForceLayout::new(
        g.read(),
        ForceOptions {
            max_steps: 60,
            ..ForceOptions::default()
        },
    );
    let single_step_ms = measure(10, || {
        let _ = job.step_budget(1);
    });

    // Fresh layout-only vs apply+render end-to-end
    let mut job2 = ForceLayout::new(
        g.read(),
        ForceOptions {
            max_steps: 60,
            ..ForceOptions::default()
        },
    );
    let t0 = Instant::now();
    let LayoutStatus::Completed(out) = job2.step_budget(80) else {
        panic!("force layout did not settle");
    };
    let layout_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut scene = Scene::new(814, 432, 1.0);
    let t1 = Instant::now();
    g.apply_layout(&out).unwrap();
    scene.fit(&g);
    let _ = scene.render(&g);
    let apply_render_ms = t1.elapsed().as_secs_f64() * 1000.0;

    LayoutVsEndToEnd {
        nodes: g.read().node_count(),
        edges: g.read().edge_count(),
        single_step_ms,
        full_force_layout_only_ms: round2(layout_ms),
        apply_and_render_ms: round2(apply_render_ms),
        end_to_end_ms: round2(layout_ms + apply_render_ms),
    }
}

fn main() {
    let mut workloads = Vec::new();

    let (g10k, l10k) = make_explorer_graph(10_000);
    workloads.push(profile_workload("explorer_10k_unlabelled", &g10k, l10k, false, 15));

    let (g50k, l50k) = make_explorer_graph(50_000);
    workloads.push(profile_workload("explorer_50k_unlabelled", &g50k, l50k, false, 11));

    let (gl10k, ll10k) = make_labelled_multicluster_graph(10_000);
    workloads.push(profile_workload("multicluster_10k_labelled", &gl10k, ll10k, true, 15));

    let (gl50k, ll50k) = make_labelled_multicluster_graph(50_000);
    workloads.push(profile_workload("multicluster_50k_labelled", &gl50k, ll50k, true, 11));

    let (g1m, l1m) = make_explorer_graph(1_000_000);
    workloads.push(profile_workload("explorer_1m_stress", &g1m, l1m, false, 5));

    let layout_interactivity = vec![
        profile_layout_interactivity(1_000),
        profile_layout_interactivity(5_000),
    ];

    let report = ScaleReport {
        viewport_css: [814, 432],
        workloads,
        layout_interactivity,
    };
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
