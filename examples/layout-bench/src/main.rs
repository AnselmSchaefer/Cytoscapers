//! Reproducible M5 layout & indexed redraw benchmark comparing Circle, Grid,
//! BreadthFirst, Exact CoSE (bounded), Barnes–Hut CoSE, and Boxer-style Force
//! layouts across graph sizes, plus separate wheel-preview vs settled-detail
//! redraw timings.

use std::time::Instant;

use cytoscapers::{
    BreadthFirstLayout, BreadthFirstOptions, CircleLayout, CircleOptions, ColumnarInput,
    CoseLayout, CoseMode, CoseOptions, ForceLayout, ForceOptions, Graph, GridLayout, GridOptions,
    LayoutJob, LayoutStatus, Scene, Stylesheet, measure_layout_quality,
};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LayoutRow {
    algorithm: String,
    nodes: usize,
    edges: usize,
    status: String,
    runtime_ms: f64,
    overlap_pairs: Option<usize>,
    edge_mean: Option<f64>,
    edge_median: Option<f64>,
    edge_p95: Option<f64>,
    edge_to_random_ratio: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ZoomRow {
    nodes: usize,
    edges: usize,
    zoom: f64,
    preview_ms: f64,
    preview_candidates: usize,
    preview_stride: usize,
    indexed_detail_ms: f64,
    full_scan_ms: f64,
    pixel_identical: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BenchReport {
    layouts: Vec<LayoutRow>,
    zoom_redraw: Vec<ZoomRow>,
}

fn seeded_clustered_graph(n: usize) -> Graph {
    let mut src = Vec::with_capacity(n * 2);
    let mut dst = Vec::with_capacity(n * 2);
    let cluster = 25usize.min(n.max(1));
    let mut rng = 0x1234_5678_9abc_def0u64;
    let mut next_u32 = || {
        rng = rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) as u32
    };
    for i in 0..n {
        let base = (i / cluster) * cluster;
        let len = (n - base).min(cluster);
        let local = i - base;
        src.push(i as u32);
        dst.push((base + (local + 1) % len) as u32);
        let hop = (local + 1 + (next_u32() as usize % len.saturating_sub(1).max(1))) % len;
        if base + hop != i {
            src.push(i as u32);
            dst.push((base + hop) as u32);
        }
        if local == 0 && base > 0 {
            src.push((base - cluster) as u32);
            dst.push(base as u32);
        }
    }
    let cols = (n as f64).sqrt().ceil() as usize;
    let x: Vec<f64> = (0..n).map(|i| (i % cols) as f64 * 16.0).collect();
    let y: Vec<f64> = (0..n).map(|i| (i / cols) as f64 * 16.0).collect();
    Graph::from_columns(ColumnarInput::new(x, y, src, dst)).unwrap()
}

fn bench_job(graph: &Graph, mut job: impl LayoutJob, step_limit: u32) -> LayoutRow {
    let view = graph.read();
    let name = job.name().to_owned();
    let t0 = Instant::now();
    let status = job.step_budget(step_limit);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    match status {
        LayoutStatus::Completed(out) => {
            let q = measure_layout_quality(view, &out.x, &out.y, 8.0, None);
            LayoutRow {
                algorithm: name,
                nodes: view.node_count(),
                edges: view.edge_count(),
                status: "ok".to_owned(),
                runtime_ms: (ms * 100.0).round() / 100.0,
                overlap_pairs: Some(q.overlap_pairs),
                edge_mean: Some((q.edge_length_mean * 10.0).round() / 10.0),
                edge_median: Some((q.edge_length_median * 10.0).round() / 10.0),
                edge_p95: Some((q.edge_length_p95 * 10.0).round() / 10.0),
                edge_to_random_ratio: Some((q.edge_to_random_pair_ratio * 1000.0).round() / 1000.0),
            }
        }
        other => LayoutRow {
            algorithm: name,
            nodes: view.node_count(),
            edges: view.edge_count(),
            status: format!("incomplete:{other:?}"),
            runtime_ms: (ms * 100.0).round() / 100.0,
            overlap_pairs: None,
            edge_mean: None,
            edge_median: None,
            edge_p95: None,
            edge_to_random_ratio: None,
        },
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkedCircleRow {
    nodes: usize,
    edges: usize,
    samples: usize,
    linked_circle_median_ms: f64,
}

fn run_linked_circle_compare() {
    let mut rows = Vec::new();
    for &(n, m) in &[(10_000usize, 20_000usize), (50_000, 100_000)] {
        let x: Vec<f64> = (0..n).map(|i| (i % 100) as f64 * 10.0).collect();
        let y: Vec<f64> = (0..n).map(|i| (i / 100) as f64 * 10.0).collect();
        let src: Vec<u32> = (0..m).map(|e| (e % n) as u32).collect();
        let dst: Vec<u32> = (0..m).map(|e| ((e * 7 + 1) % n) as u32).collect();
        let mut g = Graph::from_columns(ColumnarInput::new(x, y, src, dst)).unwrap();
        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            let mut job = CircleLayout::new(g.read(), CircleOptions::default());
            if let LayoutStatus::Completed(out) = job.step_budget(1) {
                g.apply_layout(&out).unwrap();
            }
            samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        let med = samples[samples.len() / 2];
        rows.push(LinkedCircleRow {
            nodes: n,
            edges: m,
            samples: samples.len(),
            linked_circle_median_ms: (med * 100.0).round() / 100.0,
        });
    }
    println!("{}", serde_json::to_string_pretty(&rows).unwrap());
}

fn main() {
    if std::env::args().any(|a| a == "--linked-circle") {
        run_linked_circle_compare();
        return;
    }
    let mut layouts = Vec::new();
    for &n in &[50usize, 200, 1000, 5000] {
        let g = seeded_clustered_graph(n);
        let view = g.read();
        layouts.push(bench_job(&g, CircleLayout::new(view, CircleOptions::default()), 1));
        layouts.push(bench_job(&g, GridLayout::new(view, GridOptions::default()), 1));
        layouts.push(bench_job(
            &g,
            BreadthFirstLayout::new(view, BreadthFirstOptions::default()),
            1,
        ));
        // Exact CoSE guarded at <= 500 nodes: record explicit guard refusal at 1000 and 5000!
        match CoseLayout::new(
            view,
            CoseOptions {
                num_iter: 80,
                mode: CoseMode::Exact { max_exact_nodes: 500 },
                ..CoseOptions::default()
            },
        ) {
            Ok(job) => layouts.push(bench_job(&g, job, 100)),
            Err(err) => layouts.push(LayoutRow {
                algorithm: "cose-exact".to_owned(),
                nodes: n,
                edges: view.edge_count(),
                status: format!("bounded_rejected: {err}"),
                runtime_ms: 0.0,
                overlap_pairs: None,
                edge_mean: None,
                edge_median: None,
                edge_p95: None,
                edge_to_random_ratio: None,
            }),
        }
        let bh_iters = if n <= 1000 { 80 } else { 40 };
        let bh = CoseLayout::new(
            view,
            CoseOptions {
                num_iter: bh_iters,
                mode: CoseMode::BarnesHut { theta: 0.8 },
                ..CoseOptions::default()
            },
        )
        .unwrap();
        layouts.push(bench_job(&g, bh, bh_iters + 10));

        let force_steps = if n <= 1000 { 150 } else { 100 };
        layouts.push(bench_job(
            &g,
            ForceLayout::new(
                view,
                ForceOptions {
                    max_steps: force_steps,
                    ..ForceOptions::default()
                },
            ),
            force_steps + 10,
        ));
    }

    // Separate wheel-preview vs settled indexed-detail vs full-scan measurements on 5,000 nodes.
    let g5k = seeded_clustered_graph(5000);
    let mut force5k = ForceLayout::new(
        g5k.read(),
        ForceOptions {
            max_steps: 100,
            ..ForceOptions::default()
        },
    );
    let mut g5k = g5k;
    if let LayoutStatus::Completed(out) = force5k.step_budget(120) {
        g5k.apply_layout(&out).unwrap();
    }
    let sheet = Stylesheet::parse("node { width: 8; height: 8; background-color: #2563eb; } edge { width: 1; line-color: #94a3b8; }").unwrap();
    let mut scene = Scene::with_stylesheet(800, 500, 1.0, sheet);
    scene.fit(&g5k);
    let _ = scene.render(&g5k);

    let mut zoom_redraw = Vec::new();
    for &zoom in &[2.0, 8.0] {
        scene.viewport_mut().set_camera(zoom, 400.0, 250.0);
        let t0 = Instant::now();
        let (_, p_stats) = scene.render_zoom_preview(&g5k, 1024);
        let preview_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let (idx_px, _d_stats) = scene.render_indexed_detail(&g5k, false);
        let idx_copy = idx_px.to_vec();
        let indexed_detail_ms = t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        let full_copy = scene.render_full(&g5k).to_vec();
        let full_scan_ms = t2.elapsed().as_secs_f64() * 1000.0;

        zoom_redraw.push(ZoomRow {
            nodes: g5k.read().node_count(),
            edges: g5k.read().edge_count(),
            zoom,
            preview_ms: (preview_ms * 100.0).round() / 100.0,
            preview_candidates: p_stats.candidate_edges,
            preview_stride: p_stats.sample_stride,
            indexed_detail_ms: (indexed_detail_ms * 100.0).round() / 100.0,
            full_scan_ms: (full_scan_ms * 100.0).round() / 100.0,
            pixel_identical: idx_copy == full_copy,
        });
    }

    let report = BenchReport {
        layouts,
        zoom_redraw,
    };
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
