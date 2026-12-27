//! M7 acceptance tests: stabilized linked extension trait, validated external
//! layout plugin boundary (ABI, limits, revision/restore staleness, NaN/length
//! rejection), and zero-dependency CSV edge-list exchange format.

use cytoscapers::{
    ChangeRecord, EdgeSpec, ElementId, Graph, GraphError, GraphExtension,
    LINKED_EXTENSION_ABI_VERSION, NodeSpec, PluginLayoutRequest, PluginLayoutResponse,
    PluginLimits, validate_plugin_layout_response,
};

struct ConstantScoreExtension {
    runs: u32,
}

impl GraphExtension for ConstantScoreExtension {
    fn name(&self) -> &'static str {
        "constant-score"
    }

    fn apply(&mut self, graph: &mut Graph) -> Result<Option<ChangeRecord>, GraphError> {
        if self.runs > 0 {
            return Ok(None);
        }
        let patch = {
            let view = graph.read();
            let mut p = view.node_patch::<f64>("const_score");
            for node in view.nodes() {
                p.set(node, 42.0)?;
            }
            p.finish()?
        };
        self.runs += 1;
        Ok(Some(graph.apply_patch(patch)?))
    }
}

fn sample_graph() -> Graph {
    let mut g = Graph::new();
    let mut b = g.batch();
    b.add_node(NodeSpec::new("a").with_position(0.0, 0.0))
        .add_node(NodeSpec::new("b").with_position(10.0, 0.0))
        .add_node(NodeSpec::new("c").with_position(20.0, 0.0))
        .add_edge(EdgeSpec::new("e0", "a", "b"))
        .add_edge(EdgeSpec::new("e1", "b", "c"));
    g.commit(b).unwrap();
    g
}

#[test]
fn linked_extension_trait_contract_works_once_per_batch() {
    let mut g = sample_graph();
    let mut ext = ConstantScoreExtension { runs: 0 };
    assert_eq!(ext.name(), "constant-score");
    assert_eq!(ext.abi_version(), LINKED_EXTENSION_ABI_VERSION);

    let first = ext.apply(&mut g).unwrap();
    assert!(first.is_some());
    assert!(ext.apply(&mut g).unwrap().is_none());

    let view = g.read();
    let a = view.node_by_id("a").unwrap();
    let col = view.f64_column("const_score").unwrap();
    assert_eq!(col.get(view.node_row(a).unwrap()), Some(&42.0));
}

#[test]
fn plugin_layout_request_and_response_validation_rejects_invalid_and_stale_outputs() {
    let mut g = sample_graph();
    let limits = PluginLimits::default();

    // Enforce node & edge limits on request construction.
    let tiny_node_limit = PluginLimits {
        max_nodes: 2,
        ..limits
    };
    assert!(PluginLayoutRequest::from_graph(g.read(), &tiny_node_limit).is_err());

    let tiny_edge_limit = PluginLimits {
        max_edges: 1,
        ..limits
    };
    assert!(PluginLayoutRequest::from_graph(g.read(), &tiny_edge_limit).is_err());

    let req = PluginLayoutRequest::from_graph(g.read(), &limits).unwrap();
    assert_eq!(req.abi_version, LINKED_EXTENSION_ABI_VERSION);
    assert_eq!(req.nodes.len(), 3);
    assert_eq!(req.sources.len(), 2);
    assert_eq!(req.transfer_bytes(), (3 + 3) * 8 + (2 + 2) * 4);

    // 1. Valid response applies cleanly.
    let valid_resp = PluginLayoutResponse {
        abi_version: LINKED_EXTENSION_ABI_VERSION,
        x: vec![100.0, 200.0, 300.0],
        y: vec![-10.0, 0.0, 10.0],
    };
    let output = validate_plugin_layout_response(g.read(), &req, &valid_resp, &limits).unwrap();
    g.apply_layout(&output).unwrap();
    {
        let view = g.read();
        let a = view.node_by_id("a").unwrap();
        assert_eq!(view.node_position(a).unwrap(), Some((100.0, -10.0)));
    }

    // 2. Old request is now stale because apply_layout bumped revision.
    let stale_err = validate_plugin_layout_response(g.read(), &req, &valid_resp, &limits)
        .expect_err("stale revision must be rejected");
    assert!(matches!(stale_err, GraphError::RevisionMismatch { .. }));

    // Take fresh request for negative response tests.
    let req2 = PluginLayoutRequest::from_graph(g.read(), &limits).unwrap();

    // 3. Wrong ABI version rejected.
    let bad_abi = PluginLayoutResponse {
        abi_version: 99,
        x: vec![1.0, 2.0, 3.0],
        y: vec![1.0, 2.0, 3.0],
    };
    assert!(validate_plugin_layout_response(g.read(), &req2, &bad_abi, &limits).is_err());

    // 4. Foreign graph rejected.
    let other_graph = sample_graph();
    let foreign_err =
        validate_plugin_layout_response(other_graph.read(), &req2, &valid_resp, &limits)
            .expect_err("foreign graph must be rejected");
    assert!(matches!(foreign_err, GraphError::ForeignHandle { .. }));

    // 5. Wrong output length rejected.
    let wrong_len = PluginLayoutResponse {
        abi_version: LINKED_EXTENSION_ABI_VERSION,
        x: vec![1.0, 2.0],
        y: vec![1.0, 2.0, 3.0],
    };
    assert!(matches!(
        validate_plugin_layout_response(g.read(), &req2, &wrong_len, &limits),
        Err(GraphError::InvalidColumnInput { .. })
    ));

    // 6. Non-finite coordinates (NaN / Infinity) rejected.
    let nan_resp = PluginLayoutResponse {
        abi_version: LINKED_EXTENSION_ABI_VERSION,
        x: vec![f64::NAN, 2.0, 3.0],
        y: vec![1.0, 2.0, 3.0],
    };
    assert!(matches!(
        validate_plugin_layout_response(g.read(), &req2, &nan_resp, &limits),
        Err(GraphError::NonFinitePosition { .. })
    ));

    let inf_resp = PluginLayoutResponse {
        abi_version: LINKED_EXTENSION_ABI_VERSION,
        x: vec![1.0, 2.0, 3.0],
        y: vec![1.0, f64::INFINITY, 3.0],
    };
    assert!(matches!(
        validate_plugin_layout_response(g.read(), &req2, &inf_resp, &limits),
        Err(GraphError::NonFinitePosition { .. })
    ));

    // 7. Detach + restore node `b`: even though `b`'s handle is valid again,
    //    revision advanced so the pre-detach plugin output must be rejected!
    let b_handle = g.read().node_by_id("b").unwrap();
    let detach = g.detach_elements(&[ElementId::Node(b_handle)]).unwrap();
    g.restore(detach.key).unwrap();
    assert!(g.read().node_by_id("b").is_some());
    let after_restore_err =
        validate_plugin_layout_response(g.read(), &req2, &valid_resp, &limits)
            .expect_err("output from before detach+restore must be rejected");
    assert!(matches!(
        after_restore_err,
        GraphError::RevisionMismatch { .. }
    ));
}

#[test]
fn csv_edge_list_round_trip_and_diagnostics() {
    let csv = "\
# Sample weighted edge list
source,target,weight,id

a, b, 1.5, e_ab
b, c, 2.25, e_bc
a, a, , e_loop
";
    let g = Graph::from_edge_list_csv(csv).unwrap();
    let view = g.read();
    assert_eq!(view.node_count(), 3);
    assert_eq!(view.edge_count(), 3);

    let e_ab = view.edge_by_id("e_ab").unwrap();
    assert_eq!(
        view.edge_data_field(e_ab, "weight")
            .unwrap()
            .and_then(|v| v.as_f64()),
        Some(1.5)
    );
    let e_loop = view.edge_by_id("e_loop").unwrap();
    assert!(view.edge_data_field(e_loop, "weight").unwrap().is_none());

    // Round-trip export -> import preserves exact edge list, IDs, and weights.
    let exported = view.to_edge_list_csv();
    let g2 = Graph::from_edge_list_csv(&exported).unwrap();
    assert_eq!(g2.read().to_edge_list_csv(), exported);

    // Headerless 2-column CSV auto-generates edge IDs.
    let minimal = Graph::from_edge_list_csv("n0,n1\nn1,n2\n").unwrap();
    assert_eq!(minimal.read().node_count(), 3);
    assert_eq!(minimal.read().edge_count(), 2);

    // Invalid inputs produce typed errors with line diagnostics.
    assert!(Graph::from_edge_list_csv("only_one_column").is_err());
    assert!(Graph::from_edge_list_csv(",target").is_err());
    assert!(Graph::from_edge_list_csv("a,b,not_a_number").is_err());
    assert!(Graph::from_edge_list_csv("a,b,NaN").is_err());
    assert!(Graph::from_edge_list_csv("a,b,inf").is_err());
}
