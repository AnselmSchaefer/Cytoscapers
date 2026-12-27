//! Core M1 invariants: handles, slot reuse, compaction, JSON round-trip,
//! diagnostics, atomic edits, change tracking, and validated columnar loading.

use cytoscapers::{
    ColumnarInput, Distance, EdgeSpec, ElementId, EndpointRole, Graph, GraphError, NodeSpec,
    Revision, Value,
};

#[test]
fn slot_reuse_invalidates_old_handle_and_foreign_handle_fails() {
    let mut g1 = Graph::new();
    let mut b1 = g1.batch();
    b1.add_node(NodeSpec::new("a").with_position(0.0, 0.0))
        .add_node(NodeSpec::new("b").with_position(10.0, 0.0))
        .add_node(NodeSpec::new("c").with_position(20.0, 0.0))
        .add_edge(EdgeSpec::new("e1", "a", "b"))
        .add_edge(EdgeSpec::new("e2", "c", "a"));
    g1.commit(b1).unwrap();

    let (old_b, c_handle, old_e1) = {
        let view = g1.read();
        (
            view.node_by_id("b").unwrap(),
            view.node_by_id("c").unwrap(),
            view.edge_by_id("e1").unwrap(),
        )
    };
    let old_b_slot = old_b.slot();
    let old_e1_slot = old_e1.slot();

    // Permanently delete `b`. Compaction moves `c` into row 1 and repairs `e2` endpoints.
    let mut del = g1.batch();
    del.remove_node(old_b);
    g1.commit(del).unwrap();

    {
        let view = g1.read();
        // Old handles are stale immediately.
        assert!(matches!(
            view.node_external_id(old_b),
            Err(GraphError::StaleHandle { kind: "node", .. })
        ));
        assert!(matches!(
            view.edge_external_id(old_e1),
            Err(GraphError::StaleHandle { kind: "edge", .. })
        ));
        // Surviving node `c` moved to dense row 1, keeps its handle, position, and edges.
        assert_eq!(view.node_row(c_handle).unwrap(), 1);
        assert_eq!(view.node_position(c_handle).unwrap(), Some((20.0, 0.0)));
        let e2 = view.edge_by_id("e2").unwrap();
        assert_eq!(
            view.edge_endpoints(e2).unwrap(),
            (c_handle, view.node_by_id("a").unwrap())
        );
    }

    // Add replacement node `d` and edge `e3`, which reuse the retired slots with bumped generations.
    let mut add = g1.batch();
    add.add_node(NodeSpec::new("d").with_position(30.0, 0.0))
        .add_edge(EdgeSpec::new("e3", "a", "d"));
    g1.commit(add).unwrap();

    let (new_d, new_e3) = {
        let view = g1.read();
        (view.node_by_id("d").unwrap(), view.edge_by_id("e3").unwrap())
    };
    assert_eq!(new_d.slot(), old_b_slot, "node slot should be reused");
    assert_ne!(new_d.generation(), old_b.generation(), "generation must advance");
    assert_eq!(new_e3.slot(), old_e1_slot, "edge slot should be reused");
    assert_ne!(new_e3.generation(), old_e1.generation());

    // Old handles STILL cannot resolve to the replacement elements.
    {
        let view = g1.read();
        assert!(matches!(
            view.node_external_id(old_b),
            Err(GraphError::StaleHandle { kind: "node", .. })
        ));
        assert!(matches!(
            view.degree(old_b, true),
            Err(GraphError::StaleHandle { kind: "node", .. })
        ));
        assert!(matches!(
            view.edge_external_id(old_e1),
            Err(GraphError::StaleHandle { kind: "edge", .. })
        ));
        // Observable order is insertion order: ["a", "c", "d"].
        let order: Vec<&str> = view
            .nodes()
            .map(|n| view.node_external_id(n).unwrap())
            .collect();
        assert_eq!(order, vec!["a", "c", "d"]);
    }

    // A handle from a second graph fails with ForeignHandle.
    let mut g2 = Graph::new();
    let mut b2 = g2.batch();
    b2.add_node(NodeSpec::new("a"));
    g2.commit(b2).unwrap();
    let g2_a = g2.read().node_by_id("a").unwrap();

    assert!(matches!(
        g1.read().node_external_id(g2_a),
        Err(GraphError::ForeignHandle { .. })
    ));
    let mut bad_batch = g1.batch();
    bad_batch.remove_node(g2_a);
    assert!(matches!(
        g1.commit(bad_batch),
        Err(GraphError::ForeignHandle { .. })
    ));
}

#[test]
fn atomic_batch_failure_leaves_graph_and_revision_intact_then_recovers() {
    let mut graph = Graph::new();
    let mut init = graph.batch();
    init.add_node(NodeSpec::new("a").with_position(1.0, 2.0).with_data("score", 0.5))
        .add_node(NodeSpec::new("b").with_position(3.0, 4.0))
        .add_edge(EdgeSpec::new("e1", "a", "b"));
    graph.commit(init).unwrap();

    let rev = graph.revision();
    let rebuilds = graph.read().topology_rebuild_count();
    let a = graph.read().node_by_id("a").unwrap();

    // Batch starts with valid mutations, then fails on a missing endpoint.
    let mut failing = graph.batch();
    failing
        .set_position(a, 99.0, 99.0)
        .add_class(a, "dim")
        .add_node(NodeSpec::new("temp"))
        .add_edge(EdgeSpec::new("bad_edge", "a", "ghost"));

    let err = graph.commit(failing).unwrap_err();
    assert_eq!(
        err,
        GraphError::MissingEndpoint {
            edge_id: "bad_edge".to_owned(),
            role: EndpointRole::Target,
            endpoint: "ghost".to_owned(),
        }
    );

    // Nothing changed!
    let view = graph.read();
    assert_eq!(graph.revision(), rev);
    assert_eq!(view.topology_rebuild_count(), rebuilds);
    assert_eq!(view.node_count(), 2);
    assert_eq!(view.edge_count(), 1);
    assert_eq!(view.node_position(a).unwrap(), Some((1.0, 2.0)));
    assert!(!view.has_class(a, "dim").unwrap());
    assert!(view.node_by_id("temp").is_none());

    // Recovery batch commits cleanly.
    let mut recovery = graph.batch();
    recovery
        .add_node(NodeSpec::new("ghost").with_position(5.0, 6.0))
        .add_edge(EdgeSpec::new("good_edge", "a", "ghost"));
    let change = graph.commit(recovery).unwrap();
    assert_eq!(change.previous_revision, rev);
    assert_eq!(change.new_revision, graph.revision());
    assert!(change.topology_changed);
    assert_eq!(graph.node_count(), 3);
    assert_eq!(graph.edge_count(), 2);
}

#[test]
fn non_structural_edits_track_changes_without_rebuilding_topology() {
    let mut graph = Graph::new();
    let mut init = graph.batch();
    init.add_node(NodeSpec::new("a").with_position(0.0, 0.0).with_data("score", 0.25))
        .add_node(NodeSpec::new("b").with_position(10.0, 0.0).with_data("score", 0.75))
        .add_edge(EdgeSpec::new("e1", "a", "b"));
    graph.commit(init).unwrap();

    let a = graph.read().node_by_id("a").unwrap();
    let e1 = graph.read().edge_by_id("e1").unwrap();
    let rebuilds_after_init = graph.read().topology_rebuild_count();

    // 1. Position-only edit
    let mut pos_batch = graph.batch();
    pos_batch.set_position(a, 5.0, 15.0);
    let pos_change = graph.commit(pos_batch).unwrap();
    assert!(!pos_change.topology_changed);
    assert!(pos_change.positions_changed);
    assert!(!pos_change.data_changed);
    assert!(!pos_change.classes_changed);
    assert_eq!(pos_change.position_nodes, vec![a]);
    assert_eq!(graph.read().topology_rebuild_count(), rebuilds_after_init);

    // 2. Class-only edit
    let mut cls_batch = graph.batch();
    cls_batch.add_class(a, "dim").add_class(e1, "faded");
    let cls_change = graph.commit(cls_batch).unwrap();
    assert!(!cls_change.topology_changed);
    assert!(!cls_change.positions_changed);
    assert!(!cls_change.data_changed);
    assert!(cls_change.classes_changed);
    assert_eq!(
        cls_change.class_elements,
        vec![ElementId::Node(a), ElementId::Edge(e1)]
    );
    assert_eq!(graph.read().topology_rebuild_count(), rebuilds_after_init);

    // 3. Data-only edit via NodePatch
    let patch = {
        let view = graph.read();
        let mut p = view.node_patch::<u32>("degree");
        for n in view.nodes() {
            p.set(n, view.degree(n, true).unwrap() as u32).unwrap();
        }
        p.finish().unwrap()
    };
    let stale_patch = patch.clone();
    let data_change = graph.apply_patch(patch).unwrap();
    assert!(!data_change.topology_changed);
    assert!(!data_change.positions_changed);
    assert!(data_change.data_changed);
    assert!(!data_change.classes_changed);
    assert!(data_change.changed_data_keys.contains("degree"));
    assert_eq!(graph.read().topology_rebuild_count(), rebuilds_after_init);

    // Re-applying a stale revision patch fails without mutating anything.
    assert!(matches!(
        graph.apply_patch(stale_patch),
        Err(GraphError::RevisionMismatch { .. })
    ));
}

#[test]
fn edge_first_batch_with_loops_parallel_edges_and_isolated_node() {
    let mut graph = Graph::new();
    let mut batch = graph.batch();
    // Edges queued BEFORE their endpoint nodes.
    batch
        .add_edge(EdgeSpec::new("loop_a", "a", "a"))
        .add_edge(EdgeSpec::new("par1", "a", "b"))
        .add_edge(EdgeSpec::new("par2", "a", "b"))
        .add_node(NodeSpec::new("a"))
        .add_node(NodeSpec::new("b"))
        .add_node(NodeSpec::new("iso"));
    graph.commit(batch).unwrap();

    let view = graph.read();
    let a = view.node_by_id("a").unwrap();
    let b = view.node_by_id("b").unwrap();
    let iso = view.node_by_id("iso").unwrap();

    assert_eq!(view.degree(a, true).unwrap(), 4);
    assert_eq!(view.degree(a, false).unwrap(), 2);
    assert_eq!(view.degree(iso, true).unwrap(), 0);
    let bfs = view.bfs_distances(a, false).unwrap();
    assert_eq!(bfs.distance_to(a).unwrap(), Distance::Finite(0));
    assert_eq!(bfs.distance_to(b).unwrap(), Distance::Finite(1));
    assert_eq!(bfs.distance_to(iso).unwrap(), Distance::Unreachable);
}

#[test]
fn validated_columnar_constructor_checks_bounds_and_preserves_ids() {
    let bad = ColumnarInput::new(vec![0.0, 1.0], vec![0.0, 1.0], vec![0], vec![2]);
    assert!(matches!(
        Graph::from_columns(bad),
        Err(GraphError::InvalidColumnInput { .. })
    ));

    let bad_nan = ColumnarInput::new(vec![f64::NAN], vec![0.0], vec![], vec![]);
    assert!(matches!(
        Graph::from_columns(bad_nan),
        Err(GraphError::NonFinitePosition { .. })
    ));

    let ok = ColumnarInput::new(
        vec![0.0, 60.0, 0.0],
        vec![0.0, 0.0, 60.0],
        vec![0, 0, 0],
        vec![0, 1, 1],
    )
    .with_node_ids(vec!["a".into(), "b".into(), "c".into()])
    .with_edge_ids(vec!["e0".into(), "e1".into(), "e2".into()])
    .with_node_f64_column("score", vec![0.25, 0.75, 0.5]);

    let graph = Graph::from_columns(ok).unwrap();
    let view = graph.read();
    assert_eq!(view.revision(), Revision::INITIAL);
    let a = view.node_by_id("a").unwrap();
    assert_eq!(view.degree(a, true).unwrap(), 4);
    assert_eq!(view.x_slice(), &[0.0, 60.0, 0.0]);
    assert_eq!(view.f64_column("score").unwrap().values(), &[0.25, 0.75, 0.5]);
}

#[test]
fn explorer_seeded_10k_graph_matches_unmodified_explorer_semantics() {
    // Reproduces the exact xorshift32 (seed = 7) clustered network from
    // graph-explorer-Cytoscapejs/web/data.js and verifies Cytoscapers M1 matches
    // the unmodified explorer's semantic results at 10,000 nodes.
    let n = 10_000usize;
    let mut s = 7u32;
    let mut rand = || -> f64 {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s as f64 / 4_294_967_296.0
    };
    let normal = |r: &mut dyn FnMut() -> f64| -> f64 {
        (r() + r() + r() + r() - 2.0) * 1.7320508075688772
    };

    let k = ((n as f64).sqrt() / 4.0).floor().max(4.0) as usize;
    let side = 40.0 * (n as f64).sqrt();
    let cols = ((k as f64 * 1.6).sqrt()).ceil() as usize;
    let rows = (k as f64 / cols as f64).ceil() as usize;
    let mut cx = vec![0.0; k];
    let mut cy = vec![0.0; k];
    for c in 0..k {
        cx[c] = ((c % cols) as f64 + 0.5 + (rand() - 0.5) * 0.6) * side * 1.6 / cols as f64;
        cy[c] = ((c / cols) as f64 + 0.5 + (rand() - 0.5) * 0.6) * side / rows as f64;
    }
    let spread = side / (k as f64).sqrt() / 4.0;
    let mut x = vec![0.0; n];
    let mut y = vec![0.0; n];
    let mut score = vec![0.0; n];
    let mut cluster = vec![0usize; n];
    let mut members: Vec<Vec<usize>> = (0..k).map(|_| Vec::new()).collect();
    let mut src = Vec::with_capacity(n + n / 4);
    let mut dst = Vec::with_capacity(n + n / 4);
    for i in 0..n {
        let c = if i < k { i } else { (rand() * k as f64).floor() as usize };
        cluster[i] = c;
        x[i] = cx[c] + normal(&mut rand) * spread;
        y[i] = cy[c] + normal(&mut rand) * spread;
        score[i] = rand();
        if i > 0 {
            let own = &members[c];
            let j = if !own.is_empty() && rand() < 0.95 {
                own[(rand() * own.len() as f64).floor() as usize]
            } else {
                (rand() * i as f64).floor() as usize
            };
            src.push(i as u32);
            dst.push(j as u32);
        }
        members[c].push(i);
    }
    for _ in 0..(n / 4) {
        let a = (rand() * n as f64).floor() as usize;
        let own = &members[cluster[a]];
        let b = if rand() < 0.9 {
            own[(rand() * own.len() as f64).floor() as usize]
        } else {
            (rand() * n as f64).floor() as usize
        };
        if a != b {
            src.push(a as u32);
            dst.push(b as u32);
        }
    }

    let graph = Graph::from_columns(
        ColumnarInput::new(x, y, src, dst).with_node_f64_column("score", score),
    )
    .unwrap();

    let view = graph.read();
    assert_eq!(view.node_count(), 10_000);
    assert_eq!(view.edge_count(), 12_494);

    let scores = view.f64_column("score").unwrap();
    let dimmed: Vec<usize> = [0.20, 0.40, 0.60, 0.80, 0.30, 0.0]
        .iter()
        .map(|&t| scores.values().iter().filter(|&&v| v < t).count())
        .collect();
    assert_eq!(dimmed, vec![1914, 4039, 6069, 8034, 2998, 0]);

    let probe = view.node_by_id("n6045").unwrap();
    assert_eq!(view.closed_neighborhood(probe).unwrap().len(), 5);

    let bfs = view.bfs_distances(probe, false).unwrap();
    assert_eq!(bfs.reached_count(), 10_000);
    assert_eq!(bfs.max_hops(), 19);
}

#[cfg(feature = "json")]
mod json_tests {
    use super::*;

    #[test]
    fn flat_and_grouped_elements_json_round_trip_preserves_missing_null_zero_classes_positions() {
        let flat = r#"[
            {
                "data": { "id": "e0", "source": "a", "target": "b", "weight": 0, "note": null, "meta": { "tags": ["x", 1] } },
                "classes": ["highlighted", "faded"]
            },
            {
                "data": { "id": "a", "score": 0, "empty": null, "label": "Node A" },
                "position": { "x": 12.5, "y": -4.0 },
                "classes": "dim selected"
            },
            {
                "data": { "id": "b", "score": 0.75 }
            }
        ]"#;

        let g_flat = Graph::from_elements_json_str(flat).unwrap();
        let exported_grouped = g_flat.to_grouped_elements_json_string();
        let g_grouped = Graph::from_elements_json_str(&exported_grouped).unwrap();
        let exported_flat = g_grouped.to_flat_elements_json_string();
        let g_roundtrip = Graph::from_elements_json_str(&exported_flat).unwrap();

        let view = g_roundtrip.read();
        let a = view.node_by_id("a").unwrap();
        let b = view.node_by_id("b").unwrap();
        let e0 = view.edge_by_id("e0").unwrap();

        // Missing vs null vs 0 all stay distinct.
        assert_eq!(view.node_data_field(a, "score").unwrap(), Some(&Value::Int(0)));
        assert_eq!(view.node_data_field(a, "empty").unwrap(), Some(&Value::Null));
        assert_eq!(view.node_data_field(a, "missing_key").unwrap(), None);
        assert_eq!(view.node_data_field(b, "empty").unwrap(), None);
        assert_eq!(view.node_data_field(b, "score").unwrap(), Some(&Value::Float(0.75)));

        // Positions preserved (present on `a`, absent on `b`).
        assert_eq!(view.node_position(a).unwrap(), Some((12.5, -4.0)));
        assert_eq!(view.node_position(b).unwrap(), None);

        // Classes preserved in order.
        assert_eq!(view.node_classes(a).unwrap(), vec!["dim", "selected"]);
        assert_eq!(view.edge_classes(e0).unwrap(), vec!["highlighted", "faded"]);

        // Arbitrary nested edge data preserved.
        assert_eq!(view.edge_data_field(e0, "weight").unwrap(), Some(&Value::Int(0)));
        assert_eq!(view.edge_data_field(e0, "note").unwrap(), Some(&Value::Null));
        assert!(matches!(
            view.edge_data_field(e0, "meta").unwrap(),
            Some(Value::Object(_))
        ));
    }

    #[test]
    fn json_diagnostics_report_errors_without_panicking() {
        // Duplicate ID across node and edge
        let dup = r#"[
            { "data": { "id": "x" } },
            { "data": { "id": "x", "source": "x", "target": "x" } }
        ]"#;
        assert_eq!(
            Graph::from_elements_json_str(dup).unwrap_err(),
            GraphError::DuplicateId { id: "x".to_owned() }
        );

        // Missing endpoint
        let missing_ep = r#"{
            "nodes": [{ "data": { "id": "a" } }],
            "edges": [{ "data": { "id": "e0", "source": "a", "target": "nope" } }]
        }"#;
        assert_eq!(
            Graph::from_elements_json_str(missing_ep).unwrap_err(),
            GraphError::MissingEndpoint {
                edge_id: "e0".to_owned(),
                role: EndpointRole::Target,
                endpoint: "nope".to_owned(),
            }
        );

        // Unsupported compound parent
        let compound = r#"[
            { "data": { "id": "p" } },
            { "data": { "id": "child", "parent": "p" } }
        ]"#;
        assert_eq!(
            Graph::from_elements_json_str(compound).unwrap_err(),
            GraphError::UnsupportedCompoundParent {
                node_id: "child".to_owned(),
                parent: "p".to_owned(),
            }
        );

        // Missing ID
        let missing_id = r#"[{ "data": {} }]"#;
        assert!(matches!(
            Graph::from_elements_json_str(missing_id),
            Err(GraphError::MissingId { .. })
        ));
    }
}
