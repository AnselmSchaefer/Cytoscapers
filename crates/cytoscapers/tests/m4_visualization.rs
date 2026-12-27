//! M4 Visualization and editing verification suite:
//! - Reversible removal with bounded history matching Cytoscape.js 3.35.1 restore semantics
//! - Shared shape geometry, arrowheads, parallel-edge & self-loop routing, draw layers, and hit order
//! - Resizing, device_scale (1x & 2x), visual fixture settings, and incremental-vs-full equivalence
//! - Multi-script text measurement, bounded metric cache, priority label culling, and inspector fallback
//! - Selection, pointer-captured drag + cancellation, keyboard navigation, accessibility & batched events

#![cfg(feature = "json")]

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use cytoscapers::{
    ArrowShape, CurveStyle, EdgeCurve, EdgeSpec, EditorController, ElementId, Graph, GraphError,
    GraphEvent, KeyCommand, NodeShape, NodeSpec, OverlayPrimitive, Scene, Stylesheet,
    TextMetricCache, Value,
};

fn load_network_fixture() -> Graph {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/network.json");
    let raw = fs::read_to_string(path).unwrap();
    Graph::from_elements_json_str(&raw).unwrap()
}

fn non_white_pixel_count(rgba: &[u8]) -> usize {
    rgba.chunks_exact(4)
        .filter(|px| px[0] != 255 || px[1] != 255 || px[2] != 255)
        .count()
}

fn pixel_rgb_at(rgba: &[u8], width: usize, x: usize, y: usize) -> [u8; 3] {
    let idx = (y * width + x) * 4;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2]]
}

#[test]
fn reversible_removal_matches_cytoscape_reference_order_identity_and_bounds() {
    let mut graph = load_network_fixture();
    let (a, b, c, e0, e1, e2) = {
        let view = graph.read();
        (
            view.node_by_id("a").unwrap(),
            view.node_by_id("b").unwrap(),
            view.node_by_id("c").unwrap(),
            view.edge_by_id("e0").unwrap(),
            view.edge_by_id("e1").unwrap(),
            view.edge_by_id("e2").unwrap(),
        )
    };

    // Match reference.mjs: remove loop `e0` first, then reversibly detach `b`.
    let mut del_e0 = graph.batch();
    del_e0.remove_edge(e0);
    graph.commit(del_e0).unwrap();

    let outcome = graph.detach_elements(&[ElementId::Node(b)]).unwrap();
    assert_eq!(outcome.removed_order, vec!["e2", "e1", "b"]);
    assert!(outcome.retained_bytes > 0);
    assert_eq!(graph.detached_batch_count(), 1);
    assert_eq!(graph.history_used_bytes(), outcome.retained_bytes);

    // While detached: handle reports DetachedHandle, view.is_detached is true,
    // dense rows compacted (`c` occupies row 1), and external ID `"b"` stays reserved.
    {
        let view = graph.read();
        assert!(view.is_detached(b));
        assert!(view.is_detached(e1));
        assert!(view.is_detached(e2));
        assert_eq!(view.node_count(), 2);
        assert_eq!(view.edge_count(), 0);
        assert_eq!(view.node_row(c).unwrap(), 1);
        assert!(matches!(
            view.node_row(b),
            Err(GraphError::DetachedHandle { .. })
        ));
        assert!(matches!(
            view.edge_row(e1),
            Err(GraphError::DetachedHandle { .. })
        ));
    }

    // Attempting to reuse reserved external ID `"b"` while in undo history is rejected.
    let mut dup = graph.batch();
    dup.add_node(NodeSpec::new("b"));
    assert!(matches!(
        graph.commit(dup),
        Err(GraphError::DuplicateId { ref id }) if id == "b"
    ));

    // Restore batch: original handles `b`, `e1`, `e2` become live again in Cytoscape.js order.
    let restored = graph.restore(outcome.key).unwrap();
    assert_eq!(restored.added_nodes, vec![b]);
    assert_eq!(restored.added_edges, vec![e2, e1]);
    assert_eq!(graph.detached_batch_count(), 0);
    assert_eq!(graph.history_used_bytes(), 0);

    {
        let view = graph.read();
        assert!(!view.is_detached(b));
        let nodes: Vec<&str> = view
            .nodes()
            .map(|n| view.node_external_id(n).unwrap())
            .collect();
        assert_eq!(nodes, vec!["a", "c", "b"]);

        let a_edges: Vec<&str> = view
            .connected_edges(a)
            .unwrap()
            .into_iter()
            .map(|e| view.edge_external_id(e).unwrap())
            .collect();
        assert_eq!(a_edges, vec!["e2", "e1"]);

        let a_closed: Vec<&str> = view
            .closed_neighborhood(a)
            .unwrap()
            .into_iter()
            .map(|el| view.element_external_id(el).unwrap())
            .collect();
        assert_eq!(a_closed, vec!["b", "e2", "e1", "a"]);
        assert_eq!(view.degree(a, true).unwrap(), 2);
        assert_eq!(view.node_data_field(b, "score").unwrap(), Some(&Value::Float(0.75)));
    }

    // Second restore with spent key fails cleanly.
    assert!(matches!(
        graph.restore(outcome.key),
        Err(GraphError::InvalidBatchKey { .. })
    ));

    // Foreign key is rejected with ForeignHandle.
    let mut other = Graph::new();
    let mut ob = other.batch();
    ob.add_node(NodeSpec::new("x"));
    let oc = other.commit(ob).unwrap();
    let other_out = other
        .detach_elements(&[ElementId::Node(oc.added_nodes[0])])
        .unwrap();
    assert!(matches!(
        graph.restore(other_out.key),
        Err(GraphError::ForeignHandle { .. })
    ));

    // History budget enforcement rejects oversized detach before mutating graph.
    graph.set_history_budget_bytes(32);
    let rev_before = graph.revision();
    assert!(matches!(
        graph.detach_elements(&[ElementId::Node(b)]),
        Err(GraphError::HistoryBudgetExceeded { .. })
    ));
    assert_eq!(graph.revision(), rev_before);
    assert_eq!(graph.read().node_count(), 3);
    graph.set_history_budget_bytes(1024 * 1024);

    // Failed restore when an external endpoint (`a`) was deleted leaves batch recoverable.
    let out2 = graph.detach_elements(&[ElementId::Node(b)]).unwrap();
    let mut del_a = graph.batch();
    del_a.remove_node(a);
    graph.commit(del_a).unwrap();
    assert!(matches!(
        graph.restore(out2.key),
        Err(GraphError::MissingEndpoint { .. })
    ));
    assert_eq!(graph.detached_batch_count(), 1);

    // Discarding the batch releases reserved ID and permanently retires `b` to StaleHandle.
    graph.discard_detached(out2.key).unwrap();
    assert_eq!(graph.detached_batch_count(), 0);
    assert_eq!(graph.history_used_bytes(), 0);
    assert!(matches!(
        graph.read().node_row(b),
        Err(GraphError::StaleHandle { .. })
    ));
    assert!(matches!(
        graph.restore(out2.key),
        Err(GraphError::InvalidBatchKey { .. })
    ));
}

#[test]
fn shared_geometry_overlapping_shapes_parallel_edges_loops_arrows_and_device_scale() {
    let mut graph = Graph::new();
    let mut batch = graph.batch();
    batch
        .add_node(
            NodeSpec::new("rect")
                .with_position(100.0, 120.0)
                .with_class("box")
                .with_data("label", "Rect"),
        )
        .add_node(
            NodeSpec::new("diamond")
                .with_position(112.0, 120.0)
                .with_class("dia")
                .with_data("label", "Dia"),
        )
        .add_node(
            NodeSpec::new("round")
                .with_position(260.0, 120.0)
                .with_class("pill")
                .with_data("label", "Round"),
        )
        .add_edge(EdgeSpec::new("loop0", "rect", "rect").with_class("directed"))
        .add_edge(EdgeSpec::new("p1", "diamond", "round").with_class("directed"))
        .add_edge(EdgeSpec::new("p2", "round", "diamond").with_class("directed"));
    graph.commit(batch).unwrap();

    let sheet = Stylesheet::parse(
        r#"
        node { width: 32; height: 24; background-color: #2563eb; label: data(label); font-size: 12; color: #111111; }
        node.box { shape: rectangle; z-index: 5; background-color: #dc2626; }
        node.dia { shape: diamond; z-index: 1; background-color: #16a34a; width: 40; height: 40; }
        node.pill { shape: round-rectangle; width: 44; height: 24; background-color: #9333ea; }
        edge { width: 2.5; line-color: #475569; curve-style: bezier; }
        edge.directed { target-arrow-shape: triangle; source-arrow-shape: vee; }
        "#,
    )
    .unwrap();

    let mut scene = Scene::with_stylesheet(400, 260, 1.0, sheet.clone());
    // 1:1 model-to-CSS identity viewport for exact coordinate checks.
    scene.viewport_mut().set_camera(1.0, 0.0, 0.0);

    let view = graph.read();
    let rect = view.node_by_id("rect").unwrap();
    let diamond = view.node_by_id("diamond").unwrap();
    let loop0 = view.edge_by_id("loop0").unwrap();
    let p1 = view.edge_by_id("p1").unwrap();
    let p2 = view.edge_by_id("p2").unwrap();

    // Verify resolved stylesheet metadata.
    let rect_style = sheet.resolve_node(view, rect).unwrap();
    assert_eq!(rect_style.shape, NodeShape::Rectangle);
    assert_eq!(rect_style.z_index, 5);
    assert_eq!(rect_style.label.as_deref(), Some("Rect"));
    let p1_style = sheet.resolve_edge(view, p1).unwrap();
    assert_eq!(p1_style.curve_style, CurveStyle::Bezier);
    assert_eq!(p1_style.target_arrow_shape, ArrowShape::Triangle);
    assert_eq!(p1_style.source_arrow_shape, ArrowShape::Vee);

    // Overlapping region (108, 120): both `rect` (z=5) and `diamond` (z=1) contain it -> `rect` wins!
    assert_eq!(scene.pick_css(&graph, 108.0, 120.0), Some(rect));
    assert_eq!(
        scene.pick_element_css(&graph, 108.0, 120.0),
        Some(ElementId::Node(rect))
    );
    // Point inside `diamond` right tip (128, 120) outside `rect` (max x = 116+2=118) -> `diamond` wins!
    assert_eq!(scene.pick_css(&graph, 128.0, 120.0), Some(diamond));
    // Diamond corner outside diamond boundary (112 + 16 = 128, 120 + 16 = 136 -> |16|/22 + |16|/22 > 1) misses!
    assert_eq!(scene.pick_css(&graph, 128.0, 136.0), None);

    // Parallel edges `p1` and `p2` are routed on opposite sides of midpoint y=120 and pick distinctly.
    let edges = scene.edge_geometries(&graph).to_vec();
    let p1_row = view.edge_row(p1).unwrap();
    let p2_row = view.edge_row(p2).unwrap();
    let loop_row = view.edge_row(loop0).unwrap();
    assert!(matches!(edges[p1_row].curve, EdgeCurve::Quadratic { .. }));
    assert!(matches!(edges[p2_row].curve, EdgeCurve::Quadratic { .. }));
    assert!(matches!(edges[loop_row].curve, EdgeCurve::SelfLoop { .. }));

    let p1_mid = edges[p1_row].curve.sample(0.5);
    let p2_mid = edges[p2_row].curve.sample(0.5);
    assert!((p1_mid.1 - p2_mid.1).abs() > 10.0, "parallel edges must separate visually");
    assert_eq!(
        scene.pick_element_css(&graph, p1_mid.0, p1_mid.1),
        Some(ElementId::Edge(p1))
    );
    assert_eq!(
        scene.pick_element_css(&graph, p2_mid.0, p2_mid.1),
        Some(ElementId::Edge(p2))
    );

    // Self-loop midpoint outside node `rect` hits `loop0`.
    let loop_mid = edges[loop_row].curve.sample(0.5);
    assert_eq!(
        scene.pick_element_css(&graph, loop_mid.0, loop_mid.1),
        Some(ElementId::Edge(loop0))
    );

    // Render 1x frame: overlapping pixel at (108, 120) has `rect` red (#dc2626), proving z-order matches hit order!
    let frame_1x = scene.render(&graph).to_vec();
    let overlap_px = pixel_rgb_at(&frame_1x, scene.buffer_width(), 108, 120);
    assert_eq!(overlap_px, [0xdc, 0x26, 0x26]);
    assert!(non_white_pixel_count(&frame_1x) > 1500);

    // Incremental render reuses cached edge layer and matches full redraw byte-for-byte.
    let draws_before = scene.stats().edge_layer_draws;
    let inc = scene.render(&graph).to_vec();
    assert_eq!(scene.stats().edge_layer_draws, draws_before);
    assert!(scene.stats().edge_cache_hits >= 1);
    let full = scene.render_full(&graph).to_vec();
    assert_eq!(inc, full, "cached layered frame must match full redraw byte-for-byte");

    // Resize & device_scale = 2.0 produces crisp 2x backing buffer (800x520) with higher ink count.
    scene.resize(400, 260, 2.0);
    assert_eq!((scene.buffer_width(), scene.buffer_height()), (800, 520));
    let frame_2x = scene.render(&graph).to_vec();
    assert_eq!(frame_2x.len(), 800 * 520 * 4);
    assert!(non_white_pixel_count(&frame_2x) > non_white_pixel_count(&frame_1x) * 3);
    assert_eq!(pixel_rgb_at(&frame_2x, 800, 216, 240), [0xdc, 0x26, 0x26]);
}

#[test]
fn text_measurement_cache_multi_script_and_priority_label_culling() {
    // Verify multi-script deterministic measurements across zoom/device scales & cache hit rate.
    let mut cache = TextMetricCache::new(64);
    let samples = [
        ("Latin", "Alpha-Node"),
        ("CJK", "ネットワーク"),
        ("Arabic", "شَبَكَة"), // includes combining harakat marks (zero advance)
        ("Emoji", "🔗Graph"),
    ];
    for &scale in &[1.0, 2.0] {
        for &font_size in &[10.0, 12.0, 18.0] {
            for &(script, text) in &samples {
                let m1 = cache.measure(text, font_size, scale);
                let m2 = cache.measure(text, font_size, scale);
                assert_eq!(m1, m2, "cached metrics must match for {script}");
                assert!(m1.width > 0.0 && m1.height >= font_size);
                if script == "Arabic" {
                    // 4 base letters, 3 combining marks -> only 4 visible clusters counted.
                    assert_eq!(m1.glyph_count, 4);
                }
            }
        }
    }
    let stats = cache.stats();
    assert_eq!(stats.misses, 24);
    assert_eq!(stats.hits, 24);
    assert!(stats.entries <= stats.capacity);

    // Bounded capacity eviction stays within configured cap.
    for i in 0..100 {
        let _ = cache.measure(&format!("node-{i}"), 12.0, 1.0);
    }
    assert!(cache.stats().entries <= 64);

    // Priority placement: two nodes at nearly the same position have colliding labels.
    // Selecting/focusing the second node promotes its label ahead of the first!
    let mut graph = Graph::new();
    let mut batch = graph.batch();
    batch
        .add_node(NodeSpec::new("n1").with_position(100.0, 100.0).with_data("label", "First Node"))
        .add_node(NodeSpec::new("n2").with_position(104.0, 100.0).with_data("label", "Second Node"));
    graph.commit(batch).unwrap();
    let n2 = graph.read().node_by_id("n2").unwrap();
    let n2_row = graph.read().node_row(n2).unwrap();

    let sheet = Stylesheet::parse("node { width: 12; label: data(label); font-size: 12; }").unwrap();
    let mut scene = Scene::with_stylesheet(300, 200, 1.0, sheet);
    scene.viewport_mut().set_camera(1.0, 0.0, 0.0);

    // Without priority, `n1` places first and `n2` is culled due to AABB collision.
    let _ = scene.render(&graph);
    assert_eq!(scene.placed_labels().len(), 1);
    assert_eq!(scene.placed_labels()[0].text, "First Node");

    // With `n2` prioritized (selected/focused), `n2`'s label wins!
    scene.set_overlays(
        vec![OverlayPrimitive::FocusNodeRing {
            node_row: n2_row,
            color_rgb: 0xf59e0b,
        }],
        vec![n2_row],
    );
    let _ = scene.render(&graph);
    assert_eq!(scene.placed_labels().len(), 1);
    assert_eq!(scene.placed_labels()[0].text, "Second Node");
    assert!(scene.placed_labels()[0].prioritized);
    assert!(scene.text_cache_stats().hits > 0);
}

#[test]
fn interaction_pointer_drag_cancel_keyboard_accessibility_and_batched_events() {
    let mut graph = load_network_fixture();
    let a = graph.read().node_by_id("a").unwrap();
    let b = graph.read().node_by_id("b").unwrap();

    let sheet = Stylesheet::parse(
        r#"
        node { width: 20; height: 20; label: data(id); background-color: #3b82f6; }
        edge { width: 2; curve-style: bezier; target-arrow-shape: triangle; }
        "#,
    )
    .unwrap();
    let mut scene = Scene::with_stylesheet(400, 300, 1.0, sheet);
    scene.viewport_mut().set_camera(1.0, 0.0, 0.0);

    let mut editor = EditorController::new();
    let received: Rc<RefCell<Vec<Vec<GraphEvent>>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&received);
    let guard = editor.events().subscribe(move |batch| {
        sink.borrow_mut().push(batch.events().to_vec());
    });
    assert_eq!(editor.events().subscriber_count(), 1);

    // 1. Pointer down on node `a` at (10, 20) selects, focuses, acquires capture, and updates overlays.
    let orig_a = graph.read().node_position(a).unwrap().unwrap();
    editor.pointer_down(&graph, &mut scene, 1, orig_a.0, orig_a.1, false);
    assert_eq!(editor.selected(), &[ElementId::Node(a)]);
    assert_eq!(editor.focused(), Some(ElementId::Node(a)));
    assert!(editor.pointer_capture().is_some());
    assert!(!scene.overlays().is_empty());

    // Overlays never intercept or alter hit order.
    assert_eq!(
        scene.pick_element_css(&graph, orig_a.0, orig_a.1),
        Some(ElementId::Node(a))
    );

    // 2. Drag node `a` by (+40, +30), then cancel with Escape -> original position restored!
    assert!(editor.pointer_move(&mut graph, &mut scene, 1, orig_a.0 + 40.0, orig_a.1 + 30.0).unwrap());
    assert_eq!(
        graph.read().node_position(a).unwrap(),
        Some((orig_a.0 + 40.0, orig_a.1 + 30.0))
    );
    editor.handle_key(&mut graph, &mut scene, KeyCommand::Escape).unwrap();
    assert!(editor.pointer_capture().is_none());
    assert_eq!(graph.read().node_position(a).unwrap(), Some(orig_a));
    assert!(editor.last_announcement().contains("Drag cancelled"));

    // 3. Keyboard Tab moves focus from `a` -> `b`, directional arrow moves spatially,
    //    ToggleSelectFocused selects `b`, inspector exposes full details & ARIA summary.
    editor.handle_key(&mut graph, &mut scene, KeyCommand::FocusNext).unwrap();
    assert_eq!(editor.focused(), Some(ElementId::Node(b)));
    let snap = editor.inspect(&graph);
    assert_eq!(snap.kind, "node");
    assert_eq!(snap.external_id.as_deref(), Some("b"));
    assert_eq!(snap.degrees, Some((2, 2, 0)));
    assert!(snap.aria_summary.contains("Node b"));

    // Select only `b` (clear selection first via Escape, then ToggleSelectFocused).
    editor.handle_key(&mut graph, &mut scene, KeyCommand::Escape).unwrap();
    editor.handle_key(&mut graph, &mut scene, KeyCommand::ToggleSelectFocused).unwrap();
    assert_eq!(editor.selected(), &[ElementId::Node(b)]);

    // 4. Delete detaches `b` + incident edges reversibly; Undo restores `b` with identical handle.
    editor.handle_key(&mut graph, &mut scene, KeyCommand::DetachSelected).unwrap();
    assert!(graph.read().is_detached(b));
    assert_eq!(editor.undo_depth(), 1);
    assert!(editor.last_announcement().contains("Removed 3 element(s)"));

    editor.handle_key(&mut graph, &mut scene, KeyCommand::Undo).unwrap();
    assert!(!graph.read().is_detached(b));
    assert_eq!(editor.undo_depth(), 0);
    assert_eq!(editor.focused(), Some(ElementId::Node(b)));
    assert!(editor.last_announcement().contains("Restored 1 node(s) and 2 edge(s)"));

    // Verify batched event stream delivered ordered events to subscriber, then drop guard.
    let batch_count_before_drop = received.borrow().len();
    assert!(batch_count_before_drop >= 6);
    assert!(received.borrow().iter().flatten().any(|e| matches!(e, GraphEvent::Detached { .. })));
    assert!(received.borrow().iter().flatten().any(|e| matches!(e, GraphEvent::Restored { .. })));

    drop(guard);
    assert_eq!(editor.events().subscriber_count(), 0);
    editor.handle_key(&mut graph, &mut scene, KeyCommand::FocusNext).unwrap();
    assert_eq!(
        received.borrow().len(),
        batch_count_before_drop,
        "dropped SubscriptionGuard must stop all further deliveries"
    );
}
