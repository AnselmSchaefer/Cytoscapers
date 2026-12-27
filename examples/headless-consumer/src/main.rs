//! Standalone consumer exercising only the public `cytoscapers` headless API.

use std::fs;
use std::path::PathBuf;

use cytoscapers::{Distance, EdgeSpec, Graph, GraphError, NodeSpec};

/// Computes node degrees using only public read-view APIs and writes them back
/// via an owned, revision-checked `NodePatch<u32>`.
fn refresh_degree_column(graph: &mut Graph) -> Result<(), GraphError> {
    let patch = {
        let view = graph.read();
        let mut scores = view.node_patch::<u32>("degree");
        for node in view.nodes() {
            let deg = u32::try_from(view.degree(node, true)?).expect("degree fits in u32");
            scores.set(node, deg)?;
        }
        scores.finish()?
    };
    let change = graph.apply_patch(patch)?;
    assert!(!change.topology_changed, "degree patch must not rebuild topology");
    assert!(change.data_changed);
    Ok(())
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/network.json")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let json = fs::read_to_string(fixture_path())?;
    let mut graph = Graph::from_elements_json_str(&json)?;

    refresh_degree_column(&mut graph)?;

    let view = graph.read();
    let a = view.node_by_id("a").expect("node a exists");
    let b = view.node_by_id("b").expect("node b exists");
    let c = view.node_by_id("c").expect("node c exists");

    let inc: Vec<&str> = view
        .connected_edges(a)?
        .into_iter()
        .map(|e| view.edge_external_id(e).unwrap())
        .collect();
    let closed_a: Vec<&str> = view
        .closed_neighborhood(a)?
        .into_iter()
        .map(|el| view.element_external_id(el).unwrap())
        .collect();
    let bfs_a = view.bfs_distances(a, false)?;
    let bfs_b_dir = view.bfs_distances(b, true)?;

    assert_eq!(inc, vec!["e0", "e1", "e2"]);
    assert_eq!(view.degree(a, true)?, 4);
    assert_eq!(view.degree(a, false)?, 2);
    assert_eq!(closed_a, vec!["a", "e0", "b", "e1", "e2"]);
    assert_eq!(bfs_a.distance_to(a)?, Distance::Finite(0));
    assert_eq!(bfs_a.distance_to(b)?, Distance::Finite(1));
    assert_eq!(bfs_a.distance_to(c)?, Distance::Unreachable);
    assert_eq!(bfs_b_dir.distance_to(a)?, Distance::Unreachable);

    let deg_col = view.u32_column("degree").expect("degree column written");
    assert_eq!(deg_col.get(view.node_row(a)?), Some(&4));
    assert_eq!(deg_col.get(view.node_row(b)?), Some(&2));
    assert_eq!(deg_col.get(view.node_row(c)?), Some(&0));

    println!(
        "Headless consumer passed. Node a has {} incident edges, degree {} and {} closed-neighbourhood elements.",
        inc.len(),
        view.degree(a, true)?,
        closed_a.len()
    );

    // Demonstrate atomic batch rejection followed by clean recovery.
    let rev_before = graph.revision();
    let mut invalid = graph.batch();
    invalid
        .add_node(NodeSpec::new("d"))
        .add_edge(EdgeSpec::new("bad", "a", "does_not_exist"));
    let err = graph.commit(invalid).unwrap_err();
    assert!(matches!(err, GraphError::MissingEndpoint { .. }));
    assert_eq!(graph.revision(), rev_before);
    assert!(graph.read().node_by_id("d").is_none());

    let mut recovery = graph.batch();
    recovery
        .add_node(NodeSpec::new("d").with_position(60.0, 60.0))
        .add_edge(EdgeSpec::new("e3", "b", "d"));
    let change = graph.commit(recovery)?;
    assert!(change.topology_changed);
    assert_eq!(graph.node_count(), 4);
    assert_eq!(graph.edge_count(), 4);

    println!("Atomic failure + recovery passed at revision {}.", graph.revision());
    Ok(())
}
