//! M5 Analysis and layout verification suite:
//! - Weighted Dijkstra, sparse PageRank, and Brandes betweenness vs Cytoscape.js 3.35.1
//! - Linked layout contract: bounded stepping, progress, cancellation, revision checks
//!   (including detach+restore rejection), and output validation
//! - Circle, Grid, BreadthFirst, deterministic non-compound CoSE (Exact + Barnes-Hut),
//!   and Boxer-style Force layout quality comparisons
//! - Viewport edge gathering (x = -200, 0, 10, 200), zoom preview vs settled detail,
//!   and pixel-for-pixel indexed detail vs full scan equivalence

#![cfg(feature = "json")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use cytoscapers::{
    BetweennessOptions, BreadthFirstLayout, BreadthFirstOptions, CircleLayout, CircleOptions,
    ColumnarInput, CoseLayout, CoseMode, CoseOptions, EdgeSpec, ElementId, ForceLayout,
    ForceOptions, Graph, GraphError, GridLayout, GridOptions, LayoutJob, LayoutOutput,
    LayoutRunner, LayoutStatus, NodeSpec, OverlayPrimitive, PageRankOptions, Scene, Stylesheet,
    WeightPolicy, WeightedDistance, measure_layout_quality,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlgoExpectations {
    elements: serde_json::Value,
    dijkstra_directed_from_a: DijExpect,
    dijkstra_undirected_from_e: DijExpect,
    page_rank_unweighted: BTreeMap<String, f64>,
    page_rank_weighted: BTreeMap<String, f64>,
    betweenness_undirected: BcExpect,
    betweenness_directed: BcExpect,
    betweenness_directed_weighted: BcExpect,
}

#[derive(Debug, Deserialize)]
struct DijExpect {
    dist: BTreeMap<String, serde_json::Value>,
    path: BTreeMap<String, Option<Vec<String>>>,
}

#[derive(Debug, Deserialize)]
struct BcExpect {
    raw: BTreeMap<String, f64>,
    normalized: BTreeMap<String, f64>,
}

fn load_algo_fixture() -> (Graph, AlgoExpectations) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/algorithms-expectations.json");
    let raw = fs::read_to_string(path).unwrap();
    let exp: AlgoExpectations = serde_json::from_str(&raw).unwrap();
    let graph = Graph::from_elements_json_value(&exp.elements).unwrap();
    (graph, exp)
}

#[test]
fn weighted_dijkstra_matches_cytoscape_reference_and_rejects_bad_weights() {
    let (mut graph, exp) = load_algo_fixture();
    let view = graph.read();
    let a = view.node_by_id("a").unwrap();
    let e = view.node_by_id("e").unwrap();
    let w_policy = WeightPolicy::column("weight");

    // 1. Directed from `a`
    let dir = view.dijkstra(a, true, &w_policy).unwrap();
    for (id, want_d) in &exp.dijkstra_directed_from_a.dist {
        let node = view.node_by_id(id).unwrap();
        let got_d = dir.distance_to(view, node).unwrap();
        if let Some(num) = want_d.as_f64() {
            assert_eq!(got_d, WeightedDistance::Finite(num), "directed dist for {id}");
        } else {
            assert_eq!(got_d, WeightedDistance::Unreachable, "directed unreachable for {id}");
        }
        let got_path = dir.path_to(view, node).unwrap().map(|els| {
            els.into_iter()
                .map(|el| view.element_external_id(el).unwrap().to_owned())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            got_path,
            exp.dijkstra_directed_from_a.path[id],
            "directed path mismatch for {id}"
        );
    }

    // 2. Undirected from `e`
    let undir = view.dijkstra(e, false, &w_policy).unwrap();
    for (id, want_d) in &exp.dijkstra_undirected_from_e.dist {
        let node = view.node_by_id(id).unwrap();
        let got_d = undir.distance_to(view, node).unwrap();
        if let Some(num) = want_d.as_f64() {
            assert_eq!(got_d, WeightedDistance::Finite(num), "undirected dist for {id}");
        } else {
            assert_eq!(got_d, WeightedDistance::Unreachable);
        }
        let got_path = undir.path_to(view, node).unwrap().map(|els| {
            els.into_iter()
                .map(|el| view.element_external_id(el).unwrap().to_owned())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            got_path,
            exp.dijkstra_undirected_from_e.path[id],
            "undirected path mismatch for {id}"
        );
    }

    // 3. Revision mismatch rejected after edit.
    let mut edit = graph.batch();
    edit.set_position(a, 15.0, 25.0);
    graph.commit(edit).unwrap();
    assert!(matches!(
        dir.distance_to(graph.read(), e),
        Err(GraphError::RevisionMismatch { .. })
    ));

    // 4. Negative weight rejected cleanly.
    let mut bad = Graph::new();
    let mut b = bad.batch();
    b.add_node(NodeSpec::new("u"))
        .add_node(NodeSpec::new("v"))
        .add_edge(EdgeSpec::new("neg", "u", "v").with_data("weight", -1.0));
    bad.commit(b).unwrap();
    let bv = bad.read();
    let u = bv.node_by_id("u").unwrap();
    assert!(matches!(
        bv.dijkstra(u, true, &WeightPolicy::column("weight")),
        Err(GraphError::InvalidEdit { .. })
    ));
}

#[test]
fn sparse_pagerank_matches_cytoscape_reference_to_1e_12() {
    let (graph, exp) = load_algo_fixture();
    let view = graph.read();

    let pr_u = view.page_rank(&PageRankOptions::default()).unwrap();
    assert!(pr_u.converged());
    let sum_u: f64 = pr_u.scores_slice().iter().sum();
    assert!((sum_u - 1.0).abs() < 1e-12);
    for (id, &want) in &exp.page_rank_unweighted {
        let node = view.node_by_id(id).unwrap();
        let got = pr_u.rank(view, node).unwrap();
        assert!(
            (got - want).abs() < 1e-12,
            "unweighted PageRank mismatch for {id}: got {got}, want {want}"
        );
    }

    let pr_w = view
        .page_rank(&PageRankOptions {
            weight: WeightPolicy::column("weight"),
            ..PageRankOptions::default()
        })
        .unwrap();
    assert!(pr_w.converged());
    for (id, &want) in &exp.page_rank_weighted {
        let node = view.node_by_id(id).unwrap();
        let got = pr_w.rank(view, node).unwrap();
        assert!(
            (got - want).abs() < 1e-12,
            "weighted PageRank mismatch for {id}: got {got}, want {want}"
        );
    }

    // Invalid damping rejected.
    assert!(matches!(
        view.page_rank(&PageRankOptions {
            damping_factor: 1.0,
            ..PageRankOptions::default()
        }),
        Err(GraphError::InvalidEdit { .. })
    ));
}

#[test]
fn brandes_betweenness_matches_cytoscape_and_documents_parallel_weight_policy() {
    let (graph, exp) = load_algo_fixture();
    let view = graph.read();

    // 1. Undirected unweighted: exact match with Cytoscape.js 3.35.1.
    let bc_u = view
        .betweenness_centrality(&BetweennessOptions {
            directed: false,
            weight: WeightPolicy::Unit,
        })
        .unwrap();
    for (id, &want_raw) in &exp.betweenness_undirected.raw {
        let node = view.node_by_id(id).unwrap();
        let got_raw = bc_u.raw(view, node).unwrap();
        let got_norm = bc_u.normalized(view, node).unwrap();
        assert!((got_raw - want_raw).abs() < 1e-12, "undirected raw {id}");
        assert!(
            (got_norm - exp.betweenness_undirected.normalized[id]).abs() < 1e-12,
            "undirected norm {id}"
        );
    }

    // 2. Directed unweighted: exact match with Cytoscape.js 3.35.1.
    let bc_d = view
        .betweenness_centrality(&BetweennessOptions {
            directed: true,
            weight: WeightPolicy::Unit,
        })
        .unwrap();
    for (id, &want_raw) in &exp.betweenness_directed.raw {
        let node = view.node_by_id(id).unwrap();
        assert!((bc_d.raw(view, node).unwrap() - want_raw).abs() < 1e-12);
        assert!(
            (bc_d.normalized(view, node).unwrap() - exp.betweenness_directed.normalized[id]).abs()
                < 1e-12
        );
    }

    // 3. Directed weighted with parallel edges `e1 (w=5)` and `e2 (w=2)`:
    // Documented divergence from Cytoscape.js 3.35.1 (which picks `edgesTo(m)[0]` = e1,
    // ignoring cheaper e2 and giving b=0, d=2). Cytoscapers uses min parallel weight (2),
    // so a->b->c (2+3=5) and a->d->c (4+1=5) tie symmetrically: b=1, d=1, c=3!
    assert_eq!(exp.betweenness_directed_weighted.raw["b"], 0.0);
    assert_eq!(exp.betweenness_directed_weighted.raw["d"], 2.0);
    let bc_dw = view
        .betweenness_centrality(&BetweennessOptions {
            directed: true,
            weight: WeightPolicy::column("weight"),
        })
        .unwrap();
    assert!((bc_dw.raw(view, view.node_by_id("b").unwrap()).unwrap() - 1.0).abs() < 1e-12);
    assert!((bc_dw.raw(view, view.node_by_id("d").unwrap()).unwrap() - 1.0).abs() < 1e-12);
    assert!((bc_dw.raw(view, view.node_by_id("c").unwrap()).unwrap() - 3.0).abs() < 1e-12);
    assert!((bc_dw.normalized(view, view.node_by_id("c").unwrap()).unwrap() - 1.0).abs() < 1e-12);
}

#[test]
fn linked_layout_contract_bounded_steps_cancellation_and_stale_revision_rejection() {
    let (mut graph, _) = load_algo_fixture();
    let a = graph.read().node_by_id("a").unwrap();
    let b = graph.read().node_by_id("b").unwrap();

    // 1. Bounded CircleLayout steps (2 nodes per step -> 3 steps for 6 nodes) + preview before accept.
    let mut runner = LayoutRunner::new();
    let orig_a = graph.read().node_position(a).unwrap();
    let req1 = runner.start(CircleLayout::new(
        graph.read(),
        CircleOptions {
            radius: 100.0,
            nodes_per_step: 2,
            ..CircleOptions::default()
        },
    ));
    let st1 = runner.step_budget(1).unwrap();
    assert!(matches!(st1, LayoutStatus::InProgress(p) if p.step == 1 && !p.settled));
    // Preview does NOT mutate live graph before acceptance.
    assert_eq!(graph.read().node_position(a).unwrap(), orig_a);
    assert!(runner.preview_positions().is_some());

    let st2 = runner.step_budget(10).unwrap();
    assert!(matches!(st2, LayoutStatus::Completed(_)));
    assert!(runner.has_pending_output());
    // Still untouched before explicit `accept_into`.
    assert_eq!(graph.read().node_position(a).unwrap(), orig_a);

    let topo_before = graph.read().topology_rebuild_count();
    let applied = runner.accept_into(&mut graph, req1).unwrap().unwrap();
    assert!(applied.positions_changed);
    assert!(!applied.topology_changed);
    assert_eq!(graph.read().topology_rebuild_count(), topo_before);
    // Node `a` is at start_angle = -PI/2 => (0, -100).
    let (ax, ay) = graph.read().node_position(a).unwrap().unwrap();
    assert!(ax.abs() < 1e-9 && (ay + 100.0).abs() < 1e-9);

    // 2. Stale result rejection EVEN AFTER detach + restore of `b` (handle valid again, revision moved!).
    let req2 = runner.start(ForceLayout::new(
        graph.read(),
        ForceOptions {
            max_steps: 20,
            ..ForceOptions::default()
        },
    ));
    let stale_out = match runner.step_budget(25).unwrap() {
        LayoutStatus::Completed(out) => out,
        other => panic!("expected Completed, got {other:?}"),
    };
    let detached = graph.detach_elements(&[ElementId::Node(b)]).unwrap();
    graph.restore(detached.key).unwrap();
    assert!(matches!(
        runner.accept_into(&mut graph, req2),
        Err(GraphError::RevisionMismatch { .. })
    ));
    assert!(matches!(
        graph.apply_layout(&stale_out),
        Err(GraphError::RevisionMismatch { .. })
    ));

    // 3. Cancellation releases buffers and ignores late acceptance.
    let req3 = runner.start(ForceLayout::new(
        graph.read(),
        ForceOptions {
            max_steps: 50,
            ..ForceOptions::default()
        },
    ));
    let _ = runner.step_budget(5).unwrap();
    runner.cancel();
    assert!(!runner.is_running());
    assert!(runner.preview_positions().is_none());
    assert!(runner.accept_into(&mut graph, req3).unwrap().is_none());

    // 4. Output validation rejects duplicate handles, mismatched lengths, and NaN.
    let bad_nan = LayoutOutput {
        graph_id: graph.id(),
        revision: graph.revision(),
        request_id: 99,
        nodes: graph.read().nodes().collect(),
        x: vec![f64::NAN; 6],
        y: vec![0.0; 6],
    };
    assert!(matches!(
        graph.apply_layout(&bad_nan),
        Err(GraphError::NonFinitePosition { .. })
    ));
    let bad_dup = LayoutOutput {
        graph_id: graph.id(),
        revision: graph.revision(),
        request_id: 100,
        nodes: vec![a, a, a, a, a, a],
        x: vec![0.0; 6],
        y: vec![0.0; 6],
    };
    assert!(matches!(
        graph.apply_layout(&bad_dup),
        Err(GraphError::InvalidEdit { .. })
    ));
}

#[test]
fn grid_bfs_cose_and_force_layouts_produce_deterministic_quality_results() {
    // Seeded 80-node clustered ring graph (4 rings of 20 nodes linked by bridges).
    let n = 80usize;
    let mut src = Vec::new();
    let mut dst = Vec::new();
    for ring in 0..4usize {
        let base = ring * 20;
        for i in 0..20 {
            src.push((base + i) as u32);
            dst.push((base + (i + 1) % 20) as u32);
            src.push((base + i) as u32);
            dst.push((base + (i + 3) % 20) as u32);
        }
        if ring > 0 {
            src.push((base - 20) as u32);
            dst.push(base as u32);
        }
    }
    let graph = Graph::from_columns(ColumnarInput::new(
        (0..n).map(|i| (i % 10) as f64 * 12.0).collect(),
        (0..n).map(|i| (i / 10) as f64 * 12.0).collect(),
        src,
        dst,
    ))
    .unwrap();
    let view = graph.read();

    // Grid & BFS complete cleanly with zero overlaps.
    let mut grid = GridLayout::new(view, GridOptions::default());
    let LayoutStatus::Completed(grid_out) = grid.step_budget(1) else {
        panic!("grid did not complete");
    };
    let grid_q = measure_layout_quality(view, &grid_out.x, &grid_out.y, 16.0, None);
    assert_eq!(grid_q.overlap_pairs, 0);

    let mut bfs = BreadthFirstLayout::new(view, BreadthFirstOptions::default());
    let LayoutStatus::Completed(bfs_out) = bfs.step_budget(1) else {
        panic!("bfs did not complete");
    };
    let bfs_q = measure_layout_quality(view, &bfs_out.x, &bfs_out.y, 16.0, None);
    assert_eq!(bfs_q.overlap_pairs, 0);

    // Exact CoSE enforces max_exact_nodes guard and is bit-for-bit deterministic.
    assert!(CoseLayout::new(
        view,
        CoseOptions {
            mode: CoseMode::Exact { max_exact_nodes: 50 },
            ..CoseOptions::default()
        }
    )
    .is_err());

    let cose_opts = CoseOptions {
        num_iter: 200,
        cooling: 0.96,
        mode: CoseMode::Exact { max_exact_nodes: 200 },
        ..CoseOptions::default()
    };
    let mut cose1 = CoseLayout::new(view, cose_opts).unwrap();
    let mut cose2 = CoseLayout::new(view, cose_opts).unwrap();
    let LayoutStatus::Completed(c1) = cose1.step_budget(250) else {
        panic!("cose1 did not complete");
    };
    let LayoutStatus::Completed(c2) = cose2.step_budget(250) else {
        panic!("cose2 did not complete");
    };
    assert_eq!(c1.x, c2.x);
    assert_eq!(c1.y, c2.y);

    // Barnes–Hut CoSE and Boxer-style Force both keep linked neighbours close.
    let mut bh = CoseLayout::new(
        view,
        CoseOptions {
            num_iter: 200,
            cooling: 0.96,
            mode: CoseMode::BarnesHut { theta: 0.8 },
            ..CoseOptions::default()
        },
    )
    .unwrap();
    let LayoutStatus::Completed(bh_out) = bh.step_budget(250) else {
        panic!("bh did not complete");
    };
    let bh_q = measure_layout_quality(view, &bh_out.x, &bh_out.y, 8.0, Some((&c1.x, &c1.y)));
    assert!(
        bh_q.edge_to_random_pair_ratio < 0.55,
        "Barnes-Hut CoSE edge_to_random_pair_ratio={}",
        bh_q.edge_to_random_pair_ratio
    );

    let mut force = ForceLayout::new(
        view,
        ForceOptions {
            max_steps: 120,
            ..ForceOptions::default()
        },
    );
    let LayoutStatus::Completed(f_out) = force.step_budget(150) else {
        panic!("force did not complete");
    };
    let f_q = measure_layout_quality(view, &f_out.x, &f_out.y, 8.0, None);
    assert!(
        f_q.edge_to_random_pair_ratio < 0.35,
        "force layout should cluster linked neighbours tightly, got ratio {}",
        f_q.edge_to_random_pair_ratio
    );
    assert_eq!(f_q.overlap_pairs, 0);
}

#[test]
fn boxer_viewport_example_and_indexed_detail_pixel_equality() {
    // 1. Exact Boxer viewport example: nodes at x = -200, 0, 10, 200.
    // View [-15, 15] must include incoming/outgoing links, loop, and both parallel links,
    // skip hidden link and [-200 -> 200] crossing; selecting crossing includes it;
    // shifting view to x=200 makes crossing local!
    let mut g = Graph::new();
    let mut b = g.batch();
    b.add_node(NodeSpec::new("left").with_position(-200.0, 0.0))
        .add_node(NodeSpec::new("mid0").with_position(0.0, 0.0))
        .add_node(NodeSpec::new("mid1").with_position(10.0, 0.0))
        .add_node(NodeSpec::new("right").with_position(200.0, 0.0))
        .add_edge(EdgeSpec::new("incoming", "left", "mid0"))
        .add_edge(EdgeSpec::new("outgoing", "mid1", "right"))
        .add_edge(EdgeSpec::new("loop0", "mid0", "mid0"))
        .add_edge(EdgeSpec::new("par1", "mid0", "mid1"))
        .add_edge(EdgeSpec::new("par2", "mid1", "mid0"))
        .add_edge(EdgeSpec::new("hidden_e", "mid0", "mid1").with_class("hidden"))
        .add_edge(EdgeSpec::new("crossing", "left", "right"));
    g.commit(b).unwrap();

    let sheet = Stylesheet::parse(
        r#"
        node { width: 8; height: 8; background-color: #2563eb; }
        edge { width: 1; line-color: #64748b; opacity: 1; }
        edge.hidden { opacity: 0; }
        "#,
    )
    .unwrap();

    // Configure viewport so model X in [-15, 15] maps to CSS X in [0, 300] (zoom=10, pan_x=150).
    let mut scene = Scene::with_stylesheet(300, 200, 1.0, sheet.clone());
    scene.viewport_mut().set_camera(10.0, 150.0, 100.0);

    let local_ids: Vec<String> = scene
        .local_viewport_edges(&g)
        .into_iter()
        .map(|e| g.read().edge_external_id(e).unwrap().to_owned())
        .collect();
    assert_eq!(
        local_ids,
        vec!["incoming", "outgoing", "loop0", "par1", "par2"],
        "view [-15, 15] must include local/incoming/outgoing/loop/parallel and skip hidden + crossing"
    );

    // Select the crossing edge -> now it IS preserved during zoom preview and local query!
    let crossing_edge = g.read().edge_by_id("crossing").unwrap();
    let crossing_row = g.read().edge_row(crossing_edge).unwrap();
    scene.set_overlays(
        vec![OverlayPrimitive::SelectionEdgeHalo {
            edge_row: crossing_row,
            color_rgb: 0x2563eb,
        }],
        Vec::new(),
    );
    let local_with_sel: Vec<String> = scene
        .local_viewport_edges(&g)
        .into_iter()
        .map(|e| g.read().edge_external_id(e).unwrap().to_owned())
        .collect();
    assert!(local_with_sel.contains(&"crossing".to_owned()));

    // Clear selection and pan to `right` (x=200 -> pan_x = 150 - 2000 = -1850): crossing becomes local!
    scene.set_overlays(Vec::new(), Vec::new());
    scene.viewport_mut().set_camera(10.0, -1850.0, 100.0);
    let local_right: Vec<String> = scene
        .local_viewport_edges(&g)
        .into_iter()
        .map(|e| g.read().edge_external_id(e).unwrap().to_owned())
        .collect();
    assert_eq!(local_right, vec!["outgoing", "crossing"]);

    // 2. Pixel-for-pixel indexed detail vs full streaming scan after zoom preview & hiding elements!
    // Build a 1,200-node sparse-centre graph where no offscreen edge crosses the zoomed-in centre.
    let mut big_x = Vec::with_capacity(1200);
    let mut big_y = Vec::with_capacity(1200);
    let mut big_src = Vec::new();
    let mut big_dst = Vec::new();
    // 20 local nodes in a 5×4 grid near origin (0..48, 0..36) with short grid-adjacent edges
    // (zero long wrap-around crossings) + 1180 far cluster nodes at (2000+, 2000+).
    for i in 0..20usize {
        big_x.push((i % 5) as f64 * 12.0);
        big_y.push((i / 5) as f64 * 12.0);
        if i % 5 != 0 {
            big_src.push((i - 1) as u32);
            big_dst.push(i as u32);
        }
        if i >= 5 {
            big_src.push((i - 5) as u32);
            big_dst.push(i as u32);
        }
    }
    for i in 20..1200usize {
        let j = i - 20;
        big_x.push(2000.0 + (j % 40) as f64 * 20.0);
        big_y.push(2000.0 + (j / 40) as f64 * 20.0);
        if j > 0 {
            big_src.push((i - 1) as u32);
            big_dst.push(i as u32);
        }
    }
    let mut big = Graph::from_columns(ColumnarInput::new(big_x, big_y, big_src, big_dst)).unwrap();

    let mut big_scene = Scene::with_stylesheet(320, 240, 1.0, sheet);
    for &zoom in &[2.0, 4.0, 8.0] {
        big_scene.viewport_mut().set_camera(zoom, 80.0, 60.0);
        let (_preview, p_stats) = big_scene.render_zoom_preview(&big, 8);
        assert!(p_stats.used_index);
        if p_stats.candidate_edges > 8 {
            assert!(p_stats.sample_stride >= 2, "budget=8 over {} local edges should sample", p_stats.candidate_edges);
        }

        let (indexed_px, d_stats) = big_scene.render_indexed_detail(&big, false);
        let indexed_copy = indexed_px.to_vec();
        assert!(d_stats.used_index);
        assert!(d_stats.candidate_edges > 0 && d_stats.candidate_edges <= 31);
        let full_copy = big_scene.render_full(&big).to_vec();
        assert_eq!(
            indexed_copy, full_copy,
            "indexed detail frame must match full scan pixel for pixel at zoom {zoom}"
        );
    }

    // Hide a local edge via `.hidden` class at zoom=2 (all 31 local edges in view) and re-verify pixel equality.
    big_scene.viewport_mut().set_camera(2.0, 80.0, 60.0);
    let e0 = big.read().edge_by_id("e0").unwrap();
    let mut hide = big.batch();
    hide.add_class(e0, "hidden");
    let ch = big.commit(hide).unwrap();
    big_scene.notify_change(&big, &ch);
    let (indexed_after, stats_after) = big_scene.render_indexed_detail(&big, false);
    let indexed_after = indexed_after.to_vec();
    assert!(stats_after.used_index);
    assert_eq!(stats_after.candidate_edges, 30);
    let full_after = big_scene.render_full(&big).to_vec();
    assert_eq!(indexed_after, full_after);

    // When `crossings_visible == true`, indexed detail safely declines index and uses full scan.
    let (_px, fb_stats) = big_scene.render_indexed_detail(&big, true);
    assert!(!fb_stats.used_index);
}
