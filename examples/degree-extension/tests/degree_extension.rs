//! Acceptance tests for the external `degree-extension` package from
//! `docs/features/rust-extensions.md`.

use std::fs;
use std::path::PathBuf;

use cytoscapers::{Graph, GraphExtension, LINKED_EXTENSION_ABI_VERSION, Scene, Stylesheet};
use degree_extension::DegreeExtension;

fn fixture_json() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/network.json");
    fs::read_to_string(path).unwrap()
}

#[test]
fn degree_extension_maps_through_stylesheet_with_zero_recalcs_on_camera_moves() {
    let mut graph = Graph::from_elements_json_str(&fixture_json()).unwrap();

    // When the extension is omitted, no `"degree"` column exists.
    assert!(graph.read().u32_column("degree").is_none());

    let sheet = Stylesheet::parse(
        r#"
        node {
          width: 8;
          height: 8;
          background-color: mapData(degree, 0, 4, #2b83ba, #d7191c);
        }
        edge {
          width: 1;
          line-color: #b4b4b4;
        }
        "#,
    )
    .unwrap();
    let mut scene = Scene::with_stylesheet(320, 200, 1.0, sheet);
    scene.fit(&graph);

    let mut ext = DegreeExtension::new();

    // State 1: Initial network.json -> a=4 (#d7191c), b=2 (midpoint), c=0 (#2b83ba).
    let change = ext.refresh(&mut graph).unwrap().expect("initial calc runs");
    assert!(!change.topology_changed);
    assert!(change.data_changed);
    assert_eq!(ext.recalculation_count(), 1);
    scene.notify_change(&graph, &change);
    let _ = scene.render(&graph);

    {
        let view = graph.read();
        let a = view.node_by_id("a").unwrap();
        let b = view.node_by_id("b").unwrap();
        let c = view.node_by_id("c").unwrap();
        let col = view.u32_column("degree").unwrap();
        assert_eq!(col.get(view.node_row(a).unwrap()), Some(&4));
        assert_eq!(col.get(view.node_row(b).unwrap()), Some(&2));
        assert_eq!(col.get(view.node_row(c).unwrap()), Some(&0));

        // Stylesheet mapped degree 4 -> #d7191c, degree 0 -> #2b83ba.
        assert_eq!(scene.style().node_color_rgb(view.node_row(a).unwrap()), Some(0xd7191c));
        assert_eq!(scene.style().node_color_rgb(view.node_row(c).unwrap()), Some(0x2b83ba));
    }

    // Move camera 100 times (pan + zoom) and re-render; degree extension must NOT recalculate!
    for i in 0..100 {
        if i % 2 == 0 {
            scene.pan_by(2.0, -1.0);
        } else {
            scene.zoom_at_css(160.0, 100.0, if i % 4 == 1 { -60.0 } else { 60.0 });
        }
        assert!(ext.refresh(&mut graph).unwrap().is_none());
        let _ = scene.render(&graph);
    }
    assert_eq!(ext.recalculation_count(), 1, "camera moves must cause zero recalculations");

    // State 2: Remove loop e0 -> a=2, b=2, c=0.
    let e0 = graph.read().edge_by_id("e0").unwrap();
    let mut b1 = graph.batch();
    b1.remove_edge(e0);
    let c1 = graph.commit(b1).unwrap();
    scene.notify_change(&graph, &c1);

    let upd1 = ext.refresh(&mut graph).unwrap().expect("topology edit triggers recalc");
    assert_eq!(ext.recalculation_count(), 2);
    scene.notify_change(&graph, &upd1);
    let _ = scene.render(&graph);
    {
        let view = graph.read();
        let a = view.node_by_id("a").unwrap();
        let b = view.node_by_id("b").unwrap();
        let c = view.node_by_id("c").unwrap();
        let col = view.u32_column("degree").unwrap();
        assert_eq!(col.get(view.node_row(a).unwrap()), Some(&2));
        assert_eq!(col.get(view.node_row(b).unwrap()), Some(&2));
        assert_eq!(col.get(view.node_row(c).unwrap()), Some(&0));
        // a and b now have identical degree (2) -> identical mapped colour.
        assert_eq!(
            scene.style().node_color_rgb(view.node_row(a).unwrap()),
            scene.style().node_color_rgb(view.node_row(b).unwrap())
        );
    }

    // State 3: Remove node b with its links -> a=0, c=0 (b absent).
    let b_node = graph.read().node_by_id("b").unwrap();
    let mut b2 = graph.batch();
    b2.remove_node(b_node);
    let c2 = graph.commit(b2).unwrap();
    scene.notify_change(&graph, &c2);

    let upd2 = ext.refresh(&mut graph).unwrap().expect("node removal triggers recalc");
    assert_eq!(ext.recalculation_count(), 3);
    scene.notify_change(&graph, &upd2);
    let _ = scene.render(&graph);
    {
        let view = graph.read();
        let a = view.node_by_id("a").unwrap();
        let c = view.node_by_id("c").unwrap();
        assert!(view.node_by_id("b").is_none());
        let col = view.u32_column("degree").unwrap();
        assert_eq!(col.get(view.node_row(a).unwrap()), Some(&0));
        assert_eq!(col.get(view.node_row(c).unwrap()), Some(&0));
        assert_eq!(scene.style().node_color_rgb(view.node_row(a).unwrap()), Some(0x2b83ba));
    }
}

#[test]
fn degree_extension_works_via_stabilized_graph_extension_trait() {
    let mut graph = Graph::from_elements_json_str(&fixture_json()).unwrap();
    let mut concrete = DegreeExtension::new();
    let ext: &mut dyn GraphExtension = &mut concrete;

    assert_eq!(ext.name(), "degree-extension");
    assert_eq!(ext.abi_version(), LINKED_EXTENSION_ABI_VERSION);

    // First apply computes degrees once; second apply without topology change is a no-op.
    let first = ext.apply(&mut graph).unwrap();
    assert!(first.is_some());
    let second = ext.apply(&mut graph).unwrap();
    assert!(second.is_none());

    // After a topology edit, trait apply recomputes.
    let e0 = graph.read().edge_by_id("e0").unwrap();
    let mut batch = graph.batch();
    batch.remove_edge(e0);
    graph.commit(batch).unwrap();

    let third = ext.apply(&mut graph).unwrap();
    assert!(third.is_some());
    assert_eq!(concrete.recalculation_count(), 2);

    let view = graph.read();
    let a = view.node_by_id("a").unwrap();
    assert_eq!(view.u32_column("degree").unwrap().get(view.node_row(a).unwrap()), Some(&2));
}
