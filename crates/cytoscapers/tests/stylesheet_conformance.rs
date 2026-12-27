//! M3 stylesheet conformance, boundary comparison against Cytoscape.js 3.35.1,
//! rule reordering, diagnostics, dependency/cache counters, geometry invalidation,
//! and incremental-vs-full pixel equivalence.

#![cfg(feature = "json")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use cytoscapers::{Graph, Scene, Stylesheet};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoundaryExpectations {
    elements: serde_json::Value,
    normal_order: EvalResult,
    reversed_order: EvalResult,
}

#[derive(Debug, Deserialize)]
struct EvalResult {
    nodes: BTreeMap<String, ExpectedNodeStyle>,
    edges: BTreeMap<String, ExpectedEdgeStyle>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpectedNodeStyle {
    background_color_rgb: [u32; 3],
    opacity: f64,
    width: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpectedEdgeStyle {
    line_color_rgb: [u32; 3],
    opacity: f64,
    width: f64,
}

fn unpack_rgb(rgb: u32) -> [u32; 3] {
    [(rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff]
}

#[test]
fn matches_cytoscape_style_boundaries_and_reordered_rules() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples/style-boundaries-expectations.json");
    let raw = fs::read_to_string(path).unwrap();
    let exp: BoundaryExpectations = serde_json::from_str(&raw).unwrap();

    let graph = Graph::from_elements_json_value(&exp.elements).unwrap();

    let normal_sheet = Stylesheet::parse(
        r#"
        node { background-color: #999999; width: 8; }
        node[score] {
          background-color: mapData(score, 0, 1, #2b83ba, #d7191c);
          width: mapData(score, 0, 1, 8, 24);
        }
        node[score < 0.3] { opacity: 0.6; }
        .dim { opacity: 0.15; }
        .faded { opacity: 0.12; }
        edge { line-color: #b4b4b4; width: mapData(weight, 0, 1, 1, 5); }
        "#,
    )
    .unwrap();

    let reversed_sheet = Stylesheet::parse(
        r#"
        node { background-color: #999999; width: 8; }
        node[score] {
          background-color: mapData(score, 0, 1, #2b83ba, #d7191c);
          width: mapData(score, 0, 1, 8, 24);
        }
        .faded { opacity: 0.12; }
        .dim { opacity: 0.15; }
        edge { line-color: #b4b4b4; width: mapData(weight, 0, 1, 1, 5); }
        "#,
    )
    .unwrap();

    let view = graph.read();
    for (sheet, expected) in [
        (&normal_sheet, &exp.normal_order),
        (&reversed_sheet, &exp.reversed_order),
    ] {
        for (id, want) in &expected.nodes {
            let node = view.node_by_id(id).unwrap();
            let got = sheet.resolve_node(view, node).unwrap();
            assert_eq!(
                unpack_rgb(got.background_color),
                want.background_color_rgb,
                "background-color mismatch for node {id}"
            );
            // Documented intentional divergences on `null` / non-numeric values:
            // 1. JS coerces `null < 0.3` to `0 < 0.3` (`true`, giving 0.6 in Cytoscape.js);
            //    Rust keeps missing, `null` and `0` distinct so `null` does not match `[score < 0.3]`.
            // 2. Cytoscape.js resets failed continuous mappers to built-in `width: 30`;
            //    Rust retains the prior matching rule's width (`8`).
            let expected_opacity = if id == "null_val" && (want.opacity - 0.6).abs() < 1e-9 {
                1.0
            } else {
                want.opacity
            };
            assert!(
                (got.opacity - expected_opacity).abs() < 1e-9,
                "opacity mismatch for node {id}: got {}, want {}",
                got.opacity,
                expected_opacity
            );
            let expected_width = if id == "non_numeric" || id == "null_val" {
                8.0
            } else {
                want.width
            };
            assert!(
                (got.width - expected_width).abs() < 1e-9,
                "width mismatch for node {id}: got {}, want {}",
                got.width,
                expected_width
            );
        }
        for (id, want) in &expected.edges {
            let edge = view.edge_by_id(id).unwrap();
            let got = sheet.resolve_edge(view, edge).unwrap();
            assert_eq!(unpack_rgb(got.line_color), want.line_color_rgb);
            assert!((got.opacity - want.opacity).abs() < 1e-9);
            assert!((got.width - want.width).abs() < 1e-9);
        }
    }
}

#[test]
fn worked_example_filter_causes_zero_extra_edge_draws_and_reordered_winner_changes() {
    let fixture = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/network.json"),
    )
    .unwrap();
    let mut graph = Graph::from_elements_json_str(&fixture).unwrap();
    let a = graph.read().node_by_id("a").unwrap();
    let c = graph.read().node_by_id("c").unwrap();

    let mut scene = Scene::new(320, 200, 1.0);
    scene.fit(&graph);
    let _ = scene.render(&graph);
    assert_eq!(scene.stats().edge_layer_draws, 1);

    // Filter `score < 0.3` dims `a` with ZERO extra edge draws after warm-up!
    assert_eq!(scene.filter(&graph, 0.3), 1);
    let inc = scene.render(&graph).to_vec();
    assert_eq!(scene.stats().edge_layer_draws, 1, "filter must not redraw edge layer");
    assert_eq!(scene.stats().edge_cache_hits, 1);
    assert_eq!(scene.style().node_opacity(graph.read().node_row(a).unwrap()), Some(0.15));
    assert_eq!(inc, scene.render_full(&graph).to_vec());

    // Highlight `c` adds `.faded` to `a` (which also has `.dim`); default rule order -> 0.12 wins!
    scene.highlight(&graph, c).unwrap();
    let _ = scene.render(&graph);
    assert_eq!(scene.style().node_opacity(graph.read().node_row(a).unwrap()), Some(0.12));
    assert_eq!(scene.style().node_opacity(graph.read().node_row(c).unwrap()), Some(1.0));

    // Reorder `.faded` BEFORE `node.dim` -> now `0.15` wins without any hard-coded precedence!
    let reordered = Stylesheet::parse(
        r#"
        node { width: 8; height: 8; background-color: mapData(score, 0, 1, #2b83ba, #d7191c); }
        edge { width: 1; line-color: #b4b4b4; }
        .faded { opacity: 0.12; }
        node.dim { opacity: 0.15; }
        "#,
    )
    .unwrap();
    scene.set_stylesheet(reordered);
    let _ = scene.render(&graph);
    assert_eq!(
        scene.style().node_opacity(graph.read().node_row(a).unwrap()),
        Some(0.15),
        "reordering .dim after .faded must make .dim win"
    );

    // Paint-only class edit on graph (`add_class(a, "dim")` when only node paint depends on it)
    // coalesces cleanly via notify_change without rebuilding HitGrid.
    let grids_before = scene.hit_grid_builds();
    let mut b = graph.batch();
    b.add_class(a, "dim");
    let ch = graph.commit(b).unwrap();
    scene.notify_change(&graph, &ch);
    let _ = scene.render(&graph);
    assert_eq!(scene.hit_grid_builds(), grids_before);
}

#[test]
fn geometry_change_invalidates_picking_and_edges_and_multicolor_edges_match_full_redraw() {
    let fixture = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/network.json"),
    )
    .unwrap();
    let mut graph = Graph::from_elements_json_str(&fixture).unwrap();
    let a = graph.read().node_by_id("a").unwrap();
    let e1 = graph.read().edge_by_id("e1").unwrap();

    let sheet = Stylesheet::parse(
        r#"
        node { width: 8; background-color: #2b83ba; }
        node.big { width: 32; }
        edge { width: 1; line-color: #b4b4b4; }
        edge.accent { line-color: #d7191c; opacity: 0.5; width: 2; }
        "#,
    )
    .unwrap();
    assert!(sheet.dependencies().class_affects_node_geometry("big"));
    assert!(!sheet.dependencies().class_affects_edges("big"));
    assert!(sheet.dependencies().class_affects_edges("accent"));

    let mut scene = Scene::with_stylesheet(300, 200, 1.0, sheet);
    scene.viewport_mut().set_camera(1.0, 100.0, 100.0);
    let _ = scene.render(&graph);

    // At width=8 (radius=4) + 2px margin = 6px, offset (12, 0) from `a` at (100, 100) misses.
    assert_eq!(scene.pick_css(&graph, 112.0, 100.0), None);
    let grids_before = scene.hit_grid_builds();
    let edges_before = scene.stats().edge_layer_draws;

    // Add `.big` (width: 32 -> radius: 16) to `a` -> invalidates geometry, picking AND edges!
    let mut b = graph.batch();
    b.add_class(a, "big");
    let ch = graph.commit(b).unwrap();
    scene.notify_change(&graph, &ch);
    let inc_big = scene.render(&graph).to_vec();
    assert_eq!(scene.stats().edge_layer_draws, edges_before + 1);
    assert_eq!(inc_big, scene.render_full(&graph).to_vec());

    // Picking at (112, 100) now hits `a` AND rebuilt the hit grid!
    assert_eq!(scene.pick_css(&graph, 112.0, 100.0), Some(a));
    assert_eq!(scene.hit_grid_builds(), grids_before + 1);

    // Multi-colour translucent edge path: `e1` turns red @ 0.5 opacity while `e0`/`e2` stay grey.
    let mut b2 = graph.batch();
    b2.add_class(e1, "accent");
    let ch2 = graph.commit(b2).unwrap();
    scene.notify_change(&graph, &ch2);
    let inc_multi = scene.render(&graph).to_vec();
    assert_eq!(inc_multi, scene.render_full(&graph).to_vec());
}

#[test]
fn unsupported_stylesheet_syntax_returns_line_column_diagnostics() {
    let cases = [
        ("node > edge { opacity: 0.5; }", "combinator"),
        ("node:selected { opacity: 0.5; }", "pseudo-class"),
        ("node { unknown-prop: 12; }", "unsupported style property"),
        ("node { background-color: notacolor; }", "colour expression"),
        ("node { opacity: mapData(score, 0, 1); }", "5 arguments"),
        ("node { opacity: 0.5;", "unterminated"),
        ("/* unclosed comment", "unterminated block comment"),
    ];
    for (css, expected_substr) in cases {
        let err = Stylesheet::parse(css).unwrap_err();
        assert!(err.line >= 1 && err.column >= 1);
        assert!(
            err.message.contains(expected_substr),
            "expected '{expected_substr}' in diagnostic '{}'",
            err.message
        );
    }
}
