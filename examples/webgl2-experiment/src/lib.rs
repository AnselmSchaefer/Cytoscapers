//! Time-boxed M3 WebGL2 feasibility adapter sharing `cytoscapers::{Graph, Scene}`
//! for both retained GPU geometry uploads (indexed position texture + static edge
//! index pairs) and seamless CPU fallback on unrecoverable context loss.

use std::cell::RefCell;

use cytoscapers::{ColumnarInput, Graph, Scene};

const TEX_WIDTH: usize = 1024;

struct ExperimentState {
    graph: Graph,
    scene: Scene,
    base_x: Vec<f64>,
    base_y: Vec<f64>,
    work_x: Vec<f64>,
    work_y: Vec<f64>,
    /// Packed `RG32F` texture data (`TEX_WIDTH * tex_height * 2` f32s).
    pos_tex_rg32f: Vec<f32>,
    tex_height: usize,
    /// Packed `RGBA8` per-node colours (`n * 4` bytes).
    node_colors_rgba8: Vec<u8>,
    /// Static edge endpoint node-index pairs (`m * 2` f32s for WebGL2 vertex attribute).
    edge_indices_f32: Vec<f32>,
}

impl Default for ExperimentState {
    fn default() -> Self {
        Self {
            graph: Graph::new(),
            scene: Scene::new(814, 432, 1.0),
            base_x: Vec::new(),
            base_y: Vec::new(),
            work_x: Vec::new(),
            work_y: Vec::new(),
            pos_tex_rg32f: Vec::new(),
            tex_height: 1,
            node_colors_rgba8: Vec::new(),
            edge_indices_f32: Vec::new(),
        }
    }
}

thread_local! {
    static STATE: RefCell<ExperimentState> = RefCell::new(ExperimentState::default());
}

struct Rand(u32);
impl Rand {
    fn next(&mut self) -> f64 {
        let mut s = self.0;
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        self.0 = s;
        s as f64 / 4_294_967_296.0
    }
    fn normal(&mut self) -> f64 {
        let a = self.next();
        let b = self.next();
        let c = self.next();
        let d = self.next();
        (a + b + c + d - 2.0) * 1.732_050_807_568_877_2
    }
}

fn generate_seeded(n: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<u32>, Vec<u32>) {
    let mut r = Rand(7);
    let k = 4usize.max(((n as f64).sqrt() / 4.0).floor() as usize);
    let side = 40.0 * (n as f64).sqrt();
    let cols = (k as f64 * 1.6).sqrt().ceil();
    let rows = (k as f64 / cols).ceil();
    let (mut cx, mut cy) = (vec![0.0; k], vec![0.0; k]);
    for c in 0..k {
        cx[c] = ((c as f64 % cols) + 0.5 + (r.next() - 0.5) * 0.6) * side * 1.6 / cols;
        cy[c] = ((c as f64 / cols).floor() + 0.5 + (r.next() - 0.5) * 0.6) * side / rows;
    }
    let spread = side / (k as f64).sqrt() / 4.0;
    let (mut x, mut y, mut score) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    let mut cluster = vec![0u32; n];
    let mut members: Vec<Vec<u32>> = vec![Vec::new(); k];
    let (mut src, mut dst) = (Vec::with_capacity(n + n / 4), Vec::with_capacity(n + n / 4));
    for i in 0..n {
        let c = if i < k {
            i
        } else {
            (r.next() * k as f64).floor() as usize
        };
        cluster[i] = c as u32;
        x[i] = cx[c] + r.normal() * spread;
        y[i] = cy[c] + r.normal() * spread;
        score[i] = r.next();
        if i > 0 {
            let own = &members[c];
            let j = if !own.is_empty() && r.next() < 0.95 {
                own[(r.next() * own.len() as f64).floor() as usize]
            } else {
                (r.next() * i as f64).floor() as u32
            };
            src.push(i as u32);
            dst.push(j);
        }
        members[c].push(i as u32);
    }
    for _ in 0..n / 4 {
        let a = (r.next() * n as f64).floor() as usize;
        let own = &members[cluster[a] as usize];
        let b = if r.next() < 0.9 {
            own[(r.next() * own.len() as f64).floor() as usize]
        } else {
            (r.next() * n as f64).floor() as u32
        };
        if a as u32 != b {
            src.push(a as u32);
            dst.push(b);
        }
    }
    (x, y, score, src, dst)
}

fn pack_positions_rg32f(x: &[f64], y: &[f64], out: &mut Vec<f32>) -> usize {
    let n = x.len();
    let tex_height = n.div_ceil(TEX_WIDTH).max(1);
    let total = TEX_WIDTH * tex_height * 2;
    out.clear();
    out.resize(total, 0.0);
    for i in 0..n {
        out[i * 2] = x[i] as f32;
        out[i * 2 + 1] = y[i] as f32;
    }
    tex_height
}

#[unsafe(no_mangle)]
pub extern "C" fn init_scene(n: u32, css_w: u32, css_h: u32) -> u32 {
    let n = n as usize;
    let (x, y, score, src, dst) = generate_seeded(n);
    let base_x = x.clone();
    let base_y = y.clone();
    let work_x = x.clone();
    let work_y = y.clone();
    let graph = Graph::from_columns(
        ColumnarInput::new(x, y, src, dst).with_node_f64_column("score", score),
    )
    .expect("seeded graph is valid");

    let mut scene = Scene::new(css_w, css_h, 1.0);
    scene.fit(&graph);

    let view = graph.read();
    let mut pos_tex_rg32f = Vec::new();
    let tex_height = pack_positions_rg32f(view.x_slice(), view.y_slice(), &mut pos_tex_rg32f);

    let mut node_colors_rgba8 = Vec::with_capacity(n * 4);
    for i in 0..n {
        let rgb = scene.style().node_color_rgb(i).unwrap_or(0x999999);
        let a = (scene.style().node_opacity(i).unwrap_or(1.0) * 255.0).round() as u8;
        node_colors_rgba8.push(((rgb >> 16) & 0xff) as u8);
        node_colors_rgba8.push(((rgb >> 8) & 0xff) as u8);
        node_colors_rgba8.push((rgb & 0xff) as u8);
        node_colors_rgba8.push(a);
    }

    let sources = view.sources();
    let targets = view.targets();
    let mut edge_indices_f32 = Vec::with_capacity(sources.len() * 2);
    for (&s, &t) in sources.iter().zip(targets) {
        edge_indices_f32.push(s as f32);
        edge_indices_f32.push(t as f32);
    }
    let m = sources.len() as u32;

    STATE.with_borrow_mut(|st| {
        st.graph = graph;
        st.scene = scene;
        st.base_x = base_x;
        st.base_y = base_y;
        st.work_x = work_x;
        st.work_y = work_y;
        st.pos_tex_rg32f = pos_tex_rg32f;
        st.tex_height = tex_height;
        st.node_colors_rgba8 = node_colors_rgba8;
        st.edge_indices_f32 = edge_indices_f32;
    });
    m
}

/// Displaces all nodes deterministically in Rust (`Graph::set_all_positions`) and
/// repacks the single `RG32F` position texture buffer in place.
#[unsafe(no_mangle)]
pub extern "C" fn bulk_move_nodes(step: u32) {
    let f = step as usize;
    STATE.with_borrow_mut(|st| {
        let n = st.base_x.len();
        for i in 0..n {
            st.work_x[i] = st.base_x[i] + (((i * 7 + f * 3) % 21) as f64 - 10.0) * 2.5;
            st.work_y[i] = st.base_y[i] + (((i * 11 + f * 5) % 17) as f64 - 8.0) * 2.5;
        }
        let _ = st.graph.set_all_positions(&st.work_x, &st.work_y);
        st.tex_height = pack_positions_rg32f(&st.work_x, &st.work_y, &mut st.pos_tex_rg32f);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn pan_camera(dx_css: f64, dy_css: f64) {
    STATE.with_borrow_mut(|st| st.scene.pan_by(dx_css, dy_css));
}

#[unsafe(no_mangle)]
pub extern "C" fn zoom_camera(px_css: f64, py_css: f64, delta_y: f64) {
    STATE.with_borrow_mut(|st| st.scene.zoom_at_css(px_css, py_css, delta_y));
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_zoom() -> f64 {
    STATE.with_borrow(|st| st.scene.viewport().zoom())
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_pan_x() -> f64 {
    STATE.with_borrow(|st| st.scene.viewport().pan().0)
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_pan_y() -> f64 {
    STATE.with_borrow(|st| st.scene.viewport().pan().1)
}

#[unsafe(no_mangle)]
pub extern "C" fn node_count() -> u32 {
    STATE.with_borrow(|st| st.graph.node_count() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn edge_count() -> u32 {
    STATE.with_borrow(|st| st.graph.edge_count() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn tex_width() -> u32 {
    TEX_WIDTH as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn tex_height() -> u32 {
    STATE.with_borrow(|st| st.tex_height as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn pos_tex_ptr() -> *const f32 {
    STATE.with_borrow(|st| st.pos_tex_rg32f.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn pos_tex_len() -> usize {
    STATE.with_borrow(|st| st.pos_tex_rg32f.len())
}

#[unsafe(no_mangle)]
pub extern "C" fn colors_ptr() -> *const u8 {
    STATE.with_borrow(|st| st.node_colors_rgba8.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn colors_len() -> usize {
    STATE.with_borrow(|st| st.node_colors_rgba8.len())
}

#[unsafe(no_mangle)]
pub extern "C" fn edge_indices_ptr() -> *const f32 {
    STATE.with_borrow(|st| st.edge_indices_f32.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn edge_indices_len() -> usize {
    STATE.with_borrow(|st| st.edge_indices_f32.len())
}

/// CPU fallback rendering using the exact same `Graph` + `Scene` + `Viewport`.
#[unsafe(no_mangle)]
pub extern "C" fn render_cpu_fallback() -> *const u8 {
    STATE.with_borrow_mut(|st| {
        let graph = &st.graph;
        st.scene.render(graph).as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn cpu_fallback_len() -> usize {
    STATE.with_borrow(|st| st.scene.rgba_bytes().len())
}
