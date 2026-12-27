//! M6 Scale, adaptive detail, viewport label culling, and semantic preservation tests.

use cytoscapers::{
    AdaptiveDetailConfig, ColumnarInput, Distance, EdgeSpec, ForceLayout, ForceOptions, Graph,
    LayoutJob, NodeSpec, OverlayPrimitive, PageRankOptions, QualityProfile, Scene, Stylesheet,
    Viewport, WeightPolicy,
};

fn build_seeded_graph(n: usize) -> Graph {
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
        x.push((i % cols) as f64 * 16.0);
        y.push((i / cols) as f64 * 16.0);
        scores.push((next_u32() as f64) / (u32::MAX as f64));
        if i > 0 {
            src.push(i as u32);
            dst.push((i - 1) as u32);
        }
        if i % 4 == 0 && i + 7 < n {
            src.push(i as u32);
            dst.push((i + 7) as u32);
        }
    }
    Graph::from_columns(ColumnarInput::new(x, y, src, dst).with_node_f64_column("score", scores))
        .unwrap()
}

#[test]
fn adaptive_detail_simplifies_overview_while_preserving_exact_queries_and_picking() {
    let graph = build_seeded_graph(10_000);
    let view = graph.read();
    let n0 = view.node_by_id("n0").unwrap();
    let n100 = view.node_by_id("n100").unwrap();

    // Capture ground-truth semantics before any visual simplification.
    let deg0 = view.degree(n0, true).unwrap();
    let bfs0 = view.bfs_distances(n0, false).unwrap();
    let dist_100 = bfs0.distance_to(n100).unwrap();
    let pr_before = view.page_rank(&PageRankOptions::default()).unwrap();
    let dij_before = view.dijkstra(n0, false, &WeightPolicy::Unit).unwrap();
    assert!(matches!(dist_100, Distance::Finite(_)));

    let mut scene = Scene::new(800, 500, 1.0);
    scene.fit(&graph);

    // Aggressive FastOverview simplifies edges when budget < edge_count (12,498 > 4,096).
    let cfg = AdaptiveDetailConfig {
        profile: QualityProfile::FastOverview,
        edge_budget: 4_096,
        node_budget: 4_096,
        max_label_candidates: 128,
    };
    let (overview_px, stats) = scene.render_adaptive(&graph, cfg);
    assert!(stats.simplified);
    assert!(stats.edge_stride >= 4);
    assert!(stats.node_stride >= 4);
    assert!(stats.edges_drawn <= 4_096);
    assert!(overview_px.chunks_exact(4).any(|p| p[0] != 255 || p[1] != 255 || p[2] != 255));

    // Queries remain 100% identical after adaptive visual simplification.
    let view2 = graph.read();
    assert_eq!(view2.degree(n0, true).unwrap(), deg0);
    assert_eq!(view2.bfs_distances(n0, false).unwrap().distance_to(n100).unwrap(), dist_100);
    assert_eq!(
        view2.page_rank(&PageRankOptions::default()).unwrap().scores_slice(),
        pr_before.scores_slice()
    );
    assert_eq!(
        view2.dijkstra(n0, false, &WeightPolicy::Unit).unwrap().distance_to(view2, n100).unwrap(),
        dij_before.distance_to(view2, n100).unwrap()
    );

    // Picking remains exact even immediately after simplified overview.
    let (mx, my) = view2.node_position(n100).unwrap().unwrap();
    let (cx, cy) = scene.viewport().model_to_css(mx, my);
    assert_eq!(scene.pick_css(&graph, cx, cy), Some(n100));

    // Full quality profile restores exact full-detail pixels (byte-for-byte with render_full).
    let (full_adaptive, full_stats) = scene.render_adaptive(&graph, AdaptiveDetailConfig::full());
    let full_adaptive = full_adaptive.to_vec();
    assert!(!full_stats.simplified);
    assert_eq!(full_stats.edge_stride, 1);
    let forced_full = scene.render_full(&graph).to_vec();
    assert_eq!(full_adaptive, forced_full);
}

#[test]
fn labelled_10k_graph_viewport_culls_labels_and_keeps_selected_priority() {
    let mut graph = Graph::new();
    let mut batch = graph.batch();
    for i in 0..2_000usize {
        let col = i % 50;
        let row = i / 50;
        batch.add_node(
            NodeSpec::new(format!("node_{i}"))
                .with_position(col as f64 * 40.0, row as f64 * 40.0)
                .with_data("label", format!("Label-{i}")),
        );
    }
    batch.add_edge(EdgeSpec::new("e0", "node_0", "node_1"));
    graph.commit(batch).unwrap();

    let sheet = Stylesheet::parse(
        "node { width: 10; height: 10; background-color: #2563eb; label: data(label); font-size: 12; }",
    )
    .unwrap();
    let mut scene = Scene::with_stylesheet(400, 300, 1.0, sheet);
    // Zoom into top-left corner so only a small fraction of the 2,000 nodes are visible.
    scene.viewport_mut().set_camera(1.0, 20.0, 20.0);

    let target = graph.read().node_by_id("node_1").unwrap();
    let target_row = graph.read().node_row(target).unwrap();
    scene.set_overlays(
        vec![OverlayPrimitive::SelectionNodeRing {
            node_row: target_row,
            color_rgb: 0x2563eb,
        }],
        vec![target_row],
    );

    let _ = scene.render(&graph);
    let stats = scene.text_cache_stats();
    assert!(
        stats.misses < 250,
        "viewport label culling must avoid measuring off-screen labels (measured {} of 2000)",
        stats.misses
    );
    assert!(
        scene.placed_labels().iter().any(|l| l.node_row == target_row && l.prioritized),
        "prioritized selected node label must be placed"
    );
}

#[test]
fn bulk_projection_matches_scalar_model_to_css_and_bounded_force_steps_work() {
    let mut vp = Viewport::new(800, 600, 2.0);
    vp.set_camera(1.75, -42.5, 19.25);

    for &len in &[0usize, 1, 7, 128, 1001] {
        let x: Vec<f64> = (0..len).map(|i| i as f64 * 3.1 - 50.0).collect();
        let y: Vec<f64> = (0..len).map(|i| i as f64 * -2.3 + 17.0).collect();
        let mut ox = vec![0.0; len];
        let mut oy = vec![0.0; len];
        vp.project_model_to_css_batch(&x, &y, &mut ox, &mut oy);
        for i in 0..len {
            let (ex, ey) = vp.model_to_css(x[i], y[i]);
            assert_eq!(ox[i], ex);
            assert_eq!(oy[i], ey);
        }
    }

    let g = build_seeded_graph(500);
    let mut force = ForceLayout::new(
        g.read(),
        ForceOptions {
            max_steps: 40,
            ..ForceOptions::default()
        },
    );
    let st = force.step_budget(2);
    assert!(matches!(st, cytoscapers::LayoutStatus::InProgress(p) if p.step == 2));
}
