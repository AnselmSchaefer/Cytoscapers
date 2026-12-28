//! Unified high-scale engine tests verifying `ForceSim` (serial + parallel feature),
//! `wire` (`BXG1`/`BXL1`), `compact` (origin-shifted `f32` ends, `CompactGrid`,
//! `CompactFrame`, `Graph <-> CompactGraph` bridge), and typed `i64` columnar input.

use cytoscapers::compact::{CompactFrame, CompactGraph, CompactGrid, CompactPick};
use cytoscapers::{ColumnarInput, ForceSim, Graph, WeightPolicy, dijkstra, incidence, wire};

#[test]
fn force_sim_and_incidence_converge_and_preserve_pins() {
    let src = [0u32, 1, 2, 3, 0];
    let dst = [1u32, 2, 3, 0, 2];
    let (off, inc) = incidence(4, &src, &dst);
    assert_eq!(off.len(), 5);
    assert_eq!(inc.len(), 10);

    let mut sim = ForceSim::force(4, &src, &dst, None);
    sim.pinned[0] = true;
    let p0 = (sim.x[0], sim.y[0]);
    while !sim.settled() {
        sim.step();
    }
    assert_eq!((sim.x[0], sim.y[0]), p0, "pinned node must stay fixed");
    assert!(sim.x.iter().chain(&sim.y).all(|v| v.is_finite()));
}

#[test]
fn wire_bxg1_and_bxl1_round_trip_and_enforce_10m_limits() {
    // BXL1 pack + decode round-trip
    let req = wire::pack_layout_request(3, &[0, 1], &[1, 2]);
    let (n, src, dst) = wire::decode_layout_request(&req).unwrap();
    assert_eq!((n, src, dst), (3, vec![0, 1], vec![1, 2]));

    // 10M limit accepted at boundary, 10M+1 rejected
    assert!(wire::unpack_layout_endpoints(wire::MAX_LAYOUT_NODES, &[]).is_some());
    assert!(wire::unpack_layout_endpoints(wire::MAX_LAYOUT_NODES + 1, &[]).is_none());

    // f32 raw pair stream round-trip
    let mut raw_pos = Vec::new();
    wire::encode_f32_pairs_raw(&[1.25, -42.5], &[3.5, 99.0], &mut raw_pos);
    let (x, y) = wire::decode_f32_pairs_stream(0, 2, |off, len| raw_pos[off..off + len].to_vec());
    assert_eq!((x, y), (vec![1.25, -42.5], vec![3.5, 99.0]));

    // BXG1 frame layout check
    let frame = wire::encode_bxg1_frame(
        b"{}",
        [10i64, 20].into_iter(),
        &[0u16, 1],
        &[100i64],
        &[0u16],
        &[0u32, 1],
        &raw_pos,
    );
    assert_eq!(&frame[..4], wire::BINARY_GRAPH_MAGIC);
    let meta_len = u32::from_le_bytes(frame[4..8].try_into().unwrap()) as usize;
    assert_eq!(meta_len, 2);
    assert_eq!(frame.len(), 8 + 2 + 2 * 10 + 18 + 2 * 8);
}

#[test]
fn compact_engine_origin_shifted_f32_precision_and_graph_bridge() {
    // Huge UTM-like world offset (1e7) where naive f32 would lose sub-pixel precision!
    let base_x = 10_000_000.0_f64;
    let base_y = -25_000_000.0_f64;
    let g = CompactGraph::new(
        vec![base_x + 0.0, base_x + 12.25, base_x + 24.5],
        vec![base_y + 0.0, base_y + 0.75, base_y + 1.5],
        vec![0x1666ba, 0x22bb8c, 0xdc2378],
        vec![0, 1],
        vec![1, 2],
    );

    let [x0, y0, x1, y1] = g.edge_ends(0);
    assert!((x0 - base_x).abs() < 1e-6);
    assert!((y0 - base_y).abs() < 1e-6);
    assert!((x1 - (base_x + 12.25)).abs() < 1e-6);
    assert!((y1 - (base_y + 0.75)).abs() < 1e-6);

    // Spatial grid + indexed draw + pick
    let grid = CompactGrid::with_links(&g);
    let mut frame = CompactFrame::new(200, 120);
    let ox = 100.0 - base_x;
    let oy = 60.0 - base_y;
    frame.draw_with_grid(&g, Some(&grid), 1.0, ox, oy);
    assert_eq!(grid.find(&g.x, &g.y, base_x + 12.25, base_y + 0.75, 1.0), 1);

    // Bridge to full cytoscapers::Graph and run Dijkstra shortest paths!
    let full = g.to_graph().unwrap();
    let view = full.read();
    let n0 = view.node_at_row(0).unwrap();
    let n2 = view.node_at_row(2).unwrap();
    let res = dijkstra(view, n0, false, &WeightPolicy::Unit).unwrap();
    assert_eq!(res.distance_to(view, n2).unwrap().finite(), Some(2.0));

    // Round-trip back via CompactGraph::from_graph_read
    let mut back = CompactGraph::from_graph_read(view, vec![0x1666ba, 0x22bb8c, 0xdc2378]);
    back.select(Some(CompactPick::Node(1)));
    assert_eq!(back.selected, Some(CompactPick::Node(1)));
}

#[test]
fn columnar_i64_column_round_trips_without_string_ids() {
    let input = ColumnarInput::new(vec![0.0, 10.0, 20.0], vec![0.0, 0.0, 0.0], vec![0, 1], vec![1, 2])
        .with_node_i64_column("db_id", vec![101, 205, 999]);
    let g = Graph::from_columns(input).unwrap();
    let view = g.read();
    let col = view.i64_column("db_id").unwrap();
    assert_eq!(col.values(), &[101, 205, 999]);
    assert_eq!(col.values().binary_search(&205), Ok(1));
}
