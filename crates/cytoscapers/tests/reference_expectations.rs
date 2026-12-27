//! Verifies that the Rust graph core matches the pinned Cytoscape.js 3.35.1
//! machine-readable expectations in `docs/examples/reference-expectations.json`.

#![cfg(feature = "json")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use cytoscapers::{Distance, Graph};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceExpectations {
    reference: ReferenceMeta,
    initial: InitialExpectations,
    after_remove_e0: EditStepExpectations,
    after_remove_b: RemoveBExpectations,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceMeta {
    library: String,
    version: String,
    unreachable_encoding: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitialExpectations {
    nodes: Vec<String>,
    edges: Vec<String>,
    queries: BTreeMap<String, NodeQueryExpectation>,
    bfs: BfsExpectations,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeQueryExpectation {
    connected_edges: Vec<String>,
    degree: usize,
    degree_without_loops: usize,
    indegree: usize,
    indegree_without_loops: usize,
    outdegree: usize,
    outdegree_without_loops: usize,
    neighborhood: Vec<String>,
    closed_neighborhood: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BfsExpectations {
    undirected_from_a: Vec<DistanceEntry>,
    directed_from_a: Vec<DistanceEntry>,
    directed_from_b: Vec<DistanceEntry>,
}

#[derive(Debug, Deserialize)]
struct DistanceEntry {
    id: String,
    distance: JsonDistance,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum JsonDistance {
    Finite(u32),
    Tag(String),
}

impl JsonDistance {
    fn to_distance(&self, unreachable_tag: &str) -> Distance {
        match self {
            JsonDistance::Finite(h) => Distance::Finite(*h),
            JsonDistance::Tag(tag) if tag == unreachable_tag => Distance::Unreachable,
            JsonDistance::Tag(other) => panic!("unexpected distance tag: {other}"),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditStepExpectations {
    nodes: Vec<String>,
    edges: Vec<String>,
    node_a: NodeQueryExpectation,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveBExpectations {
    nodes: Vec<String>,
    edges: Vec<String>,
    node_a: NodeQueryExpectation,
}

fn docs_examples_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples")
}

fn check_node_queries(graph: &Graph, ext_id: &str, expected: &NodeQueryExpectation) {
    let view = graph.read();
    let node = view.node_by_id(ext_id).unwrap_or_else(|| panic!("missing node {ext_id}"));

    let connected: Vec<String> = view
        .connected_edges(node)
        .unwrap()
        .into_iter()
        .map(|e| view.edge_external_id(e).unwrap().to_owned())
        .collect();
    assert_eq!(connected, expected.connected_edges, "connected_edges({ext_id})");

    assert_eq!(view.degree(node, true).unwrap(), expected.degree, "degree({ext_id})");
    assert_eq!(
        view.degree(node, false).unwrap(),
        expected.degree_without_loops,
        "degree({ext_id}, false)"
    );
    assert_eq!(view.indegree(node, true).unwrap(), expected.indegree, "indegree({ext_id})");
    assert_eq!(
        view.indegree(node, false).unwrap(),
        expected.indegree_without_loops,
        "indegree({ext_id}, false)"
    );
    assert_eq!(view.outdegree(node, true).unwrap(), expected.outdegree, "outdegree({ext_id})");
    assert_eq!(
        view.outdegree(node, false).unwrap(),
        expected.outdegree_without_loops,
        "outdegree({ext_id}, false)"
    );

    let open: Vec<String> = view
        .neighborhood(node)
        .unwrap()
        .into_iter()
        .map(|el| view.element_external_id(el).unwrap().to_owned())
        .collect();
    assert_eq!(open, expected.neighborhood, "neighborhood({ext_id})");

    let closed: Vec<String> = view
        .closed_neighborhood(node)
        .unwrap()
        .into_iter()
        .map(|el| view.element_external_id(el).unwrap().to_owned())
        .collect();
    assert_eq!(closed, expected.closed_neighborhood, "closed_neighborhood({ext_id})");
}

fn check_bfs(
    graph: &Graph,
    root_id: &str,
    directed: bool,
    expected: &[DistanceEntry],
    unreachable_tag: &str,
) {
    let view = graph.read();
    let root = view.node_by_id(root_id).unwrap();
    let bfs = view.bfs_distances(root, directed).unwrap();

    let actual_ordered: Vec<(String, Distance)> = bfs
        .iter()
        .map(|(n, d)| (view.node_external_id(n).unwrap().to_owned(), d))
        .collect();
    let expected_ordered: Vec<(String, Distance)> = expected
        .iter()
        .map(|entry| (entry.id.clone(), entry.distance.to_distance(unreachable_tag)))
        .collect();
    assert_eq!(actual_ordered, expected_ordered);

    for (ext_id, exp_dist) in &expected_ordered {
        let node = view.node_by_id(ext_id).unwrap();
        assert_eq!(bfs.distance_to(node).unwrap(), *exp_dist);
    }
}

#[test]
fn matches_cytoscape_reference_expectations() {
    let dir = docs_examples_dir();
    let network_json = fs::read_to_string(dir.join("network.json")).unwrap();
    let exp_json = fs::read_to_string(dir.join("reference-expectations.json")).unwrap();
    let expected: ReferenceExpectations = serde_json::from_str(&exp_json).unwrap();

    assert_eq!(expected.reference.library, "cytoscape");
    assert_eq!(expected.reference.version, "3.35.1");
    assert_eq!(expected.reference.unreachable_encoding, "unreachable");

    let mut graph = Graph::from_elements_json_str(&network_json).unwrap();

    // Verify initial ordered node/edge IDs.
    {
        let view = graph.read();
        let nodes: Vec<String> = view
            .nodes()
            .map(|n| view.node_external_id(n).unwrap().to_owned())
            .collect();
        let edges: Vec<String> = view
            .edges()
            .map(|e| view.edge_external_id(e).unwrap().to_owned())
            .collect();
        assert_eq!(nodes, expected.initial.nodes);
        assert_eq!(edges, expected.initial.edges);
    }

    // Verify per-node queries and BFS distances.
    for (node_id, node_exp) in &expected.initial.queries {
        check_node_queries(&graph, node_id, node_exp);
    }
    check_bfs(
        &graph,
        "a",
        false,
        &expected.initial.bfs.undirected_from_a,
        &expected.reference.unreachable_encoding,
    );
    check_bfs(
        &graph,
        "a",
        true,
        &expected.initial.bfs.directed_from_a,
        &expected.reference.unreachable_encoding,
    );
    check_bfs(
        &graph,
        "b",
        true,
        &expected.initial.bfs.directed_from_b,
        &expected.reference.unreachable_encoding,
    );

    // Edit 1: remove loop e0.
    let e0 = graph.read().edge_by_id("e0").unwrap();
    let mut batch = graph.batch();
    batch.remove_edge(e0);
    let change1 = graph.commit(batch).unwrap();
    assert!(change1.topology_changed);
    assert_eq!(change1.removed_edges, vec!["e0"]);

    {
        let view = graph.read();
        let nodes: Vec<String> = view
            .nodes()
            .map(|n| view.node_external_id(n).unwrap().to_owned())
            .collect();
        assert_eq!(nodes, expected.after_remove_e0.nodes);
        // Cytoscape.js swap-removes its global `cy.edges()` array (yielding ["e2", "e1"]),
        // whereas Rust preserves edge insertion order (["e1", "e2"]). Both contain the same
        // surviving edge set and match `a.connectedEdges()` order (["e1", "e2"]).
        let mut actual_edges: Vec<String> = view
            .edges()
            .map(|e| view.edge_external_id(e).unwrap().to_owned())
            .collect();
        assert_eq!(actual_edges, vec!["e1", "e2"]);
        actual_edges.sort();
        let mut expected_edges = expected.after_remove_e0.edges.clone();
        expected_edges.sort();
        assert_eq!(actual_edges, expected_edges);
    }
    check_node_queries(&graph, "a", &expected.after_remove_e0.node_a);

    // Edit 2: remove node b (cascades parallel edges e1 and e2).
    let b = graph.read().node_by_id("b").unwrap();
    let mut batch2 = graph.batch();
    batch2.remove_node(b);
    let change2 = graph.commit(batch2).unwrap();
    assert!(change2.topology_changed);
    assert_eq!(change2.removed_nodes, vec!["b"]);
    assert_eq!(change2.removed_edges, vec!["e1", "e2"]);

    {
        let view = graph.read();
        let nodes: Vec<String> = view
            .nodes()
            .map(|n| view.node_external_id(n).unwrap().to_owned())
            .collect();
        let edges: Vec<String> = view
            .edges()
            .map(|e| view.edge_external_id(e).unwrap().to_owned())
            .collect();
        assert_eq!(nodes, expected.after_remove_b.nodes);
        assert_eq!(edges, expected.after_remove_b.edges);
    }
    check_node_queries(&graph, "a", &expected.after_remove_b.node_a);
}
