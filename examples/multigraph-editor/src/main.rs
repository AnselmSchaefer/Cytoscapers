//! Runnable M4 multigraph editor walkthrough using only public `cytoscapers` APIs.
//!
//! Demonstrates:
//! - Mixed node shapes (`rectangle`, `round-rectangle`, `diamond`, `ellipse`) & `z-index`
//! - Parallel Bezier edges, self-loops, `triangle` and `vee` arrowheads
//! - Multi-script labels (`Latin`, `CJK`, `Arabic`, `Emoji`) & bounded `TextMetricCache`
//! - Pointer-captured drag + cancellation (`Escape`), keyboard navigation, textual inspector,
//!   screen-reader announcements, reversible removal + undo, and 1x / 2x device-scale rendering.

use std::cell::RefCell;
use std::rc::Rc;

use cytoscapers::{
    EdgeSpec, EditorController, ElementId, Graph, GraphEvent, KeyCommand, NodeSpec, Scene,
    Stylesheet,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Build a labelled multigraph with loops, parallel edges, and multi-script labels.
    let mut graph = Graph::new();
    let mut batch = graph.batch();
    batch
        .add_node(
            NodeSpec::new("gateway")
                .with_position(110.0, 130.0)
                .with_class("gateway")
                .with_data("label", "Gateway"),
        )
        .add_node(
            NodeSpec::new("router")
                .with_position(260.0, 90.0)
                .with_class("router")
                .with_data("label", "ネットワーク"),
        )
        .add_node(
            NodeSpec::new("replica")
                .with_position(260.0, 185.0)
                .with_class("replica")
                .with_data("label", "شَبَكَة"),
        )
        .add_node(
            NodeSpec::new("sink")
                .with_position(410.0, 130.0)
                .with_class("sink")
                .with_data("label", "🔗Sink"),
        )
        .add_edge(EdgeSpec::new("self_check", "gateway", "gateway").with_class("directed"))
        .add_edge(EdgeSpec::new("primary", "gateway", "router").with_class("directed"))
        .add_edge(EdgeSpec::new("failover", "router", "gateway").with_class("bidi"))
        .add_edge(EdgeSpec::new("sync", "gateway", "replica").with_class("directed"))
        .add_edge(EdgeSpec::new("drain", "router", "sink").with_class("directed"))
        .add_edge(EdgeSpec::new("mirror", "replica", "sink").with_class("directed"));
    graph.commit(batch)?;

    let stylesheet = Stylesheet::parse(
        r#"
        node { width: 34; height: 24; background-color: #2563eb; label: data(label); font-size: 12; color: #111827; }
        node.gateway { shape: rectangle; z-index: 4; background-color: #0f766e; }
        node.router { shape: diamond; width: 38; height: 38; z-index: 2; background-color: #d97706; }
        node.replica { shape: round-rectangle; width: 42; height: 26; z-index: 2; background-color: #7c3aed; }
        node.sink { shape: ellipse; width: 30; height: 30; z-index: 1; background-color: #be123c; }
        edge { width: 2; line-color: #475569; curve-style: bezier; }
        edge.directed { target-arrow-shape: triangle; }
        edge.bidi { target-arrow-shape: triangle; source-arrow-shape: vee; line-color: #0284c7; }
        "#,
    )?;

    let mut scene = Scene::with_stylesheet(520, 260, 1.0, stylesheet);
    scene.viewport_mut().set_camera(1.0, 0.0, 0.0);

    // 2. Attach an event subscriber acting as an external inspector/a11y live region.
    let mut editor = EditorController::new();
    let announcements: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let a_log = Rc::clone(&announcements);
    let _sub = editor.events().subscribe(move |ev_batch| {
        for ev in ev_batch.events() {
            if let GraphEvent::Announcement { text } = ev {
                a_log.borrow_mut().push(text.clone());
            }
        }
    });

    // 3. Pointer select, drag, and cancel with Escape.
    editor.pointer_down(&graph, &mut scene, 1, 110.0, 130.0, false);
    assert_eq!(
        editor.selected(),
        &[ElementId::Node(graph.read().node_by_id("gateway").unwrap())]
    );
    editor.pointer_move(&mut graph, &mut scene, 1, 165.0, 155.0)?;
    editor.handle_key(&mut graph, &mut scene, KeyCommand::Escape)?;
    assert_eq!(
        graph
            .read()
            .node_position(graph.read().node_by_id("gateway").unwrap())?,
        Some((110.0, 130.0))
    );

    // 4. Keyboard walk -> select `router` -> reversible delete -> undo.
    editor.handle_key(&mut graph, &mut scene, KeyCommand::FocusNext)?;
    editor.handle_key(&mut graph, &mut scene, KeyCommand::Escape)?;
    editor.handle_key(&mut graph, &mut scene, KeyCommand::ToggleSelectFocused)?;
    let inspector_before = editor.inspect(&graph);
    editor.handle_key(&mut graph, &mut scene, KeyCommand::DetachSelected)?;
    assert_eq!(graph.read().node_count(), 3);
    editor.handle_key(&mut graph, &mut scene, KeyCommand::Undo)?;
    assert_eq!(graph.read().node_count(), 4);
    assert_eq!(graph.read().edge_count(), 6);

    // 5. Render 1x and 2x visual fixtures and verify pixel determinism.
    let frame_1x = scene.render(&graph).to_vec();
    let full_1x = scene.render_full(&graph).to_vec();
    assert_eq!(frame_1x, full_1x);
    let placed_1x = scene.placed_labels().len();
    let hash_1x = fnv1a_64(&frame_1x);

    scene.resize(520, 260, 2.0);
    let frame_2x = scene.render(&graph).to_vec();
    let hash_2x = fnv1a_64(&frame_2x);
    let text_stats = scene.text_cache_stats();

    println!(
        "multigraph-editor OK: nodes={}, edges={}, inspected={} ({}), labels_1x={}, text_cache={}/{}, bytes_1x={}, hash_1x={:016x}, bytes_2x={}, hash_2x={:016x}, announcements={}",
        graph.read().node_count(),
        graph.read().edge_count(),
        inspector_before.external_id.as_deref().unwrap_or("?"),
        inspector_before.aria_summary,
        placed_1x,
        text_stats.hits,
        text_stats.misses,
        frame_1x.len(),
        hash_1x,
        frame_2x.len(),
        hash_2x,
        announcements.borrow().len(),
    );
    Ok(())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
