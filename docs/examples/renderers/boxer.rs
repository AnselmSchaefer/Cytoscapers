//! Test adapter around the unified Cytoscapers/Boxer production rasterizer.
//! Only the benchmark supplies positions and timestamps. No layout or application UI runs here.
#![allow(dead_code)]
#[path = "../../../crates/cytoscapers/src/force_sim/adjacency.rs"]
mod adjacency;
mod force_sim {
    pub use super::adjacency::incidence;
}
#[path = "../../../crates/cytoscapers/src/compact/graph.rs"]
mod graph;
#[path = "../../../crates/cytoscapers/src/compact/hit.rs"]
mod hit;
#[path = "../../../crates/cytoscapers/src/compact/render.rs"]
mod render;

use graph::CompactGraph as Graph;
use render::CompactFrame as Frame;

use std::cell::RefCell;

#[derive(Default)]
struct State {
    x: Vec<f64>,
    y: Vec<f64>,
    src: Vec<u32>,
    dst: Vec<u32>,
    scene: Option<(Graph, Frame)>,
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

#[unsafe(no_mangle)]
pub fn allocate(n: usize, m: usize) {
    STATE.set(State {
        x: vec![0.; n],
        y: vec![0.; n],
        src: vec![0; m],
        dst: vec![0; m],
        scene: None,
    });
}

#[unsafe(no_mangle)]
pub fn column(i: usize) -> usize {
    STATE.with_borrow_mut(|s| match i {
        0 => s.x.as_mut_ptr() as usize,
        1 => s.y.as_mut_ptr() as usize,
        2 => s.src.as_mut_ptr() as usize,
        3 => s.dst.as_mut_ptr() as usize,
        _ => unreachable!(),
    })
}

#[unsafe(no_mangle)]
pub fn init(w: usize, h: usize, scale: f64) {
    STATE.with_borrow_mut(|s| {
        let coords = |v: &[f64]| v.iter().map(|p| p / scale).collect();
        let colors = (0..s.x.len())
            .map(|i| [0x1666ba, 0x22bb8c, 0xdc2378, 0xe9a323][i % 4])
            .collect();
        let g = Graph::new(
            coords(&s.x),
            coords(&s.y),
            colors,
            std::mem::take(&mut s.src),
            std::mem::take(&mut s.dst),
        );
        s.scene = Some((g, Frame::new(w, h)));
    });
}

#[unsafe(no_mangle)]
pub fn draw(step: usize, scale: f64, ox: f64, oy: f64) -> usize {
    STATE.with_borrow_mut(|s| {
        let (g, frame) = s.scene.as_mut().unwrap();
        if step > 0 {
            for i in 0..g.n {
                g.x[i] = (s.x[i] + ((7 * i + 3 * step) % 21) as f64 * 0.3 - 3.) / scale;
                g.y[i] = (s.y[i] + ((11 * i + 5 * step) % 17) as f64 * 0.3 - 2.4) / scale;
            }
            g.refresh_ends();
        }
        frame.draw(g, scale, ox, oy);
        frame.pix.as_ptr() as usize
    })
}
