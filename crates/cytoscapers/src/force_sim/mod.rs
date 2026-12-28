//! Force-directed layout (d3-force: springs along edges, Barnes–Hut repulsion, weak gravity to the
//! centre, and cooling `alpha`). Small graphs run step by step in the browser so they animate as
//! they settle; large graphs run the exact same simulation in parallel on the server.
//!
//! How it works:
//!
//! - **Repulsion** is leaf-batched Barnes–Hut over a quadtree built from Morton codes: nodes are
//!   sorted along a Z-curve, cells are stored in preorder with a `next` skip index, and each leaf
//!   of up to 8 spatially adjacent nodes walks the tree together using 8-wide `f32` SIMD.
//! - **The start** is already roughly right: each connected component begins as a radial tree with
//!   the spacing the forces will settle at, so cooling only has to refine it.

#[path = "adjacency.rs"]
mod adjacency;
pub use adjacency::incidence;

/// How strongly nodes repel, in units of spacing squared.
const CHARGE: f64 = 30.0;
const GRAVITY: f64 = 0.1;
/// Velocity kept per step.
const FRICTION: f64 = 0.6;
const ALPHA_MIN: f64 = 0.001;
/// Barnes-Hut opening parameter: accept a cell when `size / distance < THETA`.
const THETA: f32 = 0.9;
const INV_THETA: f32 = 1.0 / THETA;
/// 8 f32 lanes = 1 AVX2 YMM register (or 2 Wasm SIMD128 registers), keeping `px, py, fx, fy` in registers.
const LEAF: usize = 8;
/// The golden angle: successive multiples never line up.
const GOLDEN: f64 = 2.399_963_229_728_653;

/// Interleaved position and velocity (16 bytes) updated together during integration.
#[derive(Clone, Copy, Default)]
struct Body {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
}

/// A quadtree cell in preorder (28 bytes in f32 so the tree fits in cache).
#[derive(Clone, Copy)]
struct Cell {
    /// Centre of mass, number of nodes, and cell side length.
    x: f32,
    y: f32,
    mass: f32,
    size: f32,
    /// The cell after this one's subtree.
    next: u32,
    /// The nodes of a leaf, as a range of the Morton order; empty for inner cells.
    lo: u32,
    hi: u32,
}

/// A batch of up to `LEAF` Morton-adjacent nodes walked through the quadtree together.
#[derive(Clone, Copy)]
struct LeafBatch {
    lo: u32,
    hi: u32,
    cx: f32,
    cy: f32,
    radius: f32,
}

#[derive(Default)]
pub struct ForceSim {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    body: Vec<Body>,
    /// x+vx and y+vy for spring endpoints. A random gather touches only half
    /// as many bytes as Body and does not repeat the adds for every neighbour.
    predicted: Vec<(f32, f32)>,
    /// Symmetric CSR directed half-edges for lock-free parallel `pull_links`.
    adj_off: Vec<u32>,
    adj_to: Vec<u32>,
    adj_w: Vec<f32>,
    distance: f32,
    charge: f32,
    alpha: f64,
    decay: f64,
    /// A node held by the pointer, which keeps the rest warm.
    held: Option<usize>,
    /// Nodes that stay where they are put.
    pub pinned: Vec<bool>,
    cells: Vec<Cell>,
    leaves: Vec<LeafBatch>,
    /// (Morton code, node), sorted; and SoA positions in that order for SIMD leaf repulsion.
    order: Vec<(u32, u32)>,
    spare: Vec<(u32, u32)>,
    sorted_x: Vec<f32>,
    sorted_y: Vec<f32>,
    forces: Vec<(f32, f32)>,
    springs: Vec<(f32, f32)>,
    rank: Vec<u32>,
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    subtrees: Vec<(Vec<Cell>, Vec<LeafBatch>)>,
}

impl ForceSim {
    /// `src[e] -> dst[e]` are the edges. With `start`, nodes begin there and only settle gently
    /// (after adding nodes to a graph on screen).
    pub fn new(n: usize, src: &[u32], dst: &[u32], start: Option<(Vec<f64>, Vec<f64>)>) -> ForceSim {
        Self::force(n, src, dst, start)
    }

    /// Original radial start and full cooling schedule, even for large graphs.
    /// Endpoint columns must have equal length and indices in `0..n`.
    pub fn force(n: usize, src: &[u32], dst: &[u32], start: Option<(Vec<f64>, Vec<f64>)>) -> ForceSim {
        // Small graphs get more room, for captions.
        let scale: f64 = if n <= 100 { 2.2 } else if n <= 1_000 { 1.5 } else { 1.0 };
        let charge = CHARGE * scale * scale;
        let (off, inc) = incidence(n, src, dst);
        let gentle = start.is_some();
        let (x, y) = start.unwrap_or_else(|| radial(n, src, dst, &off, &inc, (charge / GRAVITY).sqrt()));
        let degree = |i: u32| (off[i as usize + 1] - off[i as usize]).max(1) as f32;
        let mut adj_off = vec![0u32; n + 1];
        for (&s, &t) in src.iter().zip(dst) {
            if s != t {
                adj_off[s as usize + 1] += 1;
                adj_off[t as usize + 1] += 1;
            }
        }
        for i in 0..n {
            adj_off[i + 1] += adj_off[i];
        }
        let total_adj = adj_off[n] as usize;
        let mut adj_to = vec![0u32; total_adj];
        let mut adj_w = vec![0.0f32; total_adj];
        let mut cur = adj_off.clone();
        for (&s, &t) in src.iter().zip(dst) {
            if s == t {
                continue;
            }
            let (a, b) = (degree(s), degree(t));
            let strength = 1.0 / a.min(b);
            let bias = a / (a + b);
            let ps = cur[s as usize] as usize;
            cur[s as usize] += 1;
            adj_to[ps] = t;
            adj_w[ps] = strength * (1.0 - bias);
            let pt = cur[t as usize] as usize;
            cur[t as usize] += 1;
            adj_to[pt] = s;
            adj_w[pt] = strength * bias;
        }
        let body: Vec<Body> = x.iter().zip(&y).map(|(&x, &y)| Body { x: x as f32, y: y as f32, vx: 0.0, vy: 0.0 }).collect();
        let steps = if n > 30_000 { 100.0 } else if n > 5_000 { 150.0 } else { 300.0 };
        ForceSim {
            x,
            y,
            predicted: body.iter().map(|b| (b.x, b.y)).collect(),
            body,
            adj_off,
            adj_to,
            adj_w,
            distance: (30.0 * scale) as f32,
            charge: charge as f32,
            alpha: if gentle { 0.3 } else { 1.0 },
            decay: 1.0 - ALPHA_MIN.powf(1.0 / steps),
            held: None,
            pinned: vec![false; n],
            cells: Vec::new(),
            leaves: Vec::new(),
            order: Vec::new(),
            spare: Vec::new(),
            sorted_x: Vec::new(),
            sorted_y: Vec::new(),
            forces: Vec::new(),
            springs: vec![(0., 0.); n],
            rank: vec![0; n],
            #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
            subtrees: (0..16).map(|_| (Vec::new(), Vec::new())).collect(),
        }
    }

    pub fn settled(&self) -> bool {
        self.x.is_empty() || self.alpha < ALPHA_MIN && self.held.is_none()
    }

    /// Pin the dragged node. Only the force layout reheats its neighbours.
    pub fn hold(&mut self, node: usize, x: f64, y: f64) {
        if !self.body.is_empty() {
            self.held = Some(node);
            self.predicted[node] = (x as f32, y as f32);
            self.alpha = self.alpha.max(0.3);
            self.body[node].x = x as f32;
            self.body[node].y = y as f32;
            self.body[node].vx = 0.0;
            self.body[node].vy = 0.0;
        }
        self.pinned[node] = true;
        (self.x[node], self.y[node]) = (x, y);
    }

    pub fn release(&mut self) {
        self.held = None;
    }

    /// One step. Does nothing once settled.
    pub fn step(&mut self) {
        if self.settled() {
            return;
        }
        self.alpha += (if self.held.is_some() { 0.2 } else { 0.0 } - self.alpha) * self.decay;
        self.pull_links();
        self.repel();
        let a = (self.alpha * GRAVITY) as f32;
        let force = -self.charge * self.alpha as f32;
        let friction = FRICTION as f32;
        let (rank, forces, springs, pins) = (&self.rank, &self.forces, &self.springs, &self.pinned);
        // Preserve the force addition order. Gather through the inverse Morton permutation
        // so each worker writes contiguous, disjoint slices of all three output columns.
        let integrate = |base: usize, bodies: &mut [Body], predicted: &mut [(f32, f32)], x: &mut [f64], y: &mut [f64]| {
            for (j, b) in bodies.iter_mut().enumerate() {
                let i = base + j;
                if pins[i] {
                    b.vx = 0.0;
                    b.vy = 0.0;
                    predicted[j] = (b.x, b.y);
                    continue;
                }
                let (fx, fy) = forces[rank[i] as usize];
                b.vx += springs[i].0;
                b.vy += springs[i].1;
                b.vx += fx * force;
                b.vy += fy * force;
                b.vx = (b.vx - b.x * a) * friction;
                b.vy = (b.vy - b.y * a) * friction;
                b.x += b.vx;
                b.y += b.vy;
                predicted[j] = (b.x + b.vx, b.y + b.vy);
                x[j] = b.x as f64;
                y[j] = b.y as f64;
            }
        };
        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        if self.body.len() >= 100_000 {
            let workers = std::thread::available_parallelism().map_or(1, |t| t.get()).min(8);
            let len = self.body.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let ranges = self.body.chunks_mut(len).zip(self.predicted.chunks_mut(len))
                    .zip(self.x.chunks_mut(len)).zip(self.y.chunks_mut(len));
                for (i, (((b, p), x), y)) in ranges.enumerate() {
                    scope.spawn(move || integrate(i * len, b, p, x, y));
                }
            });
            return;
        }
        integrate(0, &mut self.body, &mut self.predicted, &mut self.x, &mut self.y);
    }

    fn pull_links(&mut self) {
        let n = self.body.len();
        if self.adj_to.is_empty() || n == 0 {
            return;
        }
        let alpha = self.alpha as f32;
        let dist = self.distance;
        let predicted = &self.predicted;
        let adj_off = &self.adj_off;
        let adj_to = &self.adj_to;
        let adj_w = &self.adj_w;

        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        let threads = if n >= 4_096 {
            std::thread::available_parallelism().map_or(1, |t| t.get())
        } else {
            1
        };
        #[cfg(not(all(feature = "parallel", not(target_arch = "wasm32"))))]
        let threads = 1usize;

        if threads > 1 {
            // Hubs can make equal node ranges wildly unequal in cost. Split by
            // cumulative half-edge count plus one unit per node for empty rows.
            std::thread::scope(|scope| {
                let mut rest = self.springs.as_mut_slice();
                let mut base = 0;
                for t in 1..=threads {
                    let target = (n + adj_to.len()) * t / threads;
                    let mut lo = base;
                    let mut hi = n;
                    while lo < hi {
                        let mid = (lo + hi) / 2;
                        if mid + (adj_off[mid] as usize) < target {
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                    let (out, tail) = rest.split_at_mut(lo - base);
                    rest = tail;
                    scope.spawn(move || pull_links_range(predicted, adj_off, adj_to, adj_w, alpha, dist, base, out));
                    base = lo;
                }
            });
        } else {
            pull_links_range(predicted, adj_off, adj_to, adj_w, alpha, dist, 0, &mut self.springs);
        }
    }

    fn repel(&mut self) {
        self.build_tree();
        let n = self.order.len();
        if n == 0 {
            return;
        }
        self.forces.resize(n, (0.0, 0.0));
        let cells = &self.cells;
        let sx = &self.sorted_x;
        let sy = &self.sorted_y;
        let leaves = &self.leaves;
        let forces = &mut self.forces;

        #[cfg(target_arch = "x86_64")]
        let use_avx2 = std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma");

        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        let threads = if n >= 4_096 {
            std::thread::available_parallelism().map_or(1, |t| t.get())
        } else {
            1
        };
        #[cfg(not(all(feature = "parallel", not(target_arch = "wasm32"))))]
        let threads = 1usize;

        let mut invert = || {
            for (p, &(_, idx)) in self.order.iter().enumerate() {
                self.rank[idx as usize] = p as u32;
            }
        };
        if threads > 1 {
            // Dynamic work-stealing over fine-grained disjoint leaf/force chunks (zero unsafe, deterministic).
            let chunks = (threads * 8).min(leaves.len().max(1));
            let mut ranges: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(chunks);
            let mut l_start = 0;
            let mut n_start = 0;
            for t in 0..chunks {
                let target_n = if t + 1 == chunks { n } else { (t + 1) * n / chunks };
                let mut l_end = l_start;
                while l_end < leaves.len() && (leaves[l_end].hi as usize) < target_n {
                    l_end += 1;
                }
                if l_end < leaves.len() && t + 1 < chunks {
                    l_end += 1;
                }
                if t + 1 == chunks {
                    l_end = leaves.len();
                }
                let n_end = if l_end == leaves.len() {
                    n
                } else if l_end > l_start {
                    leaves[l_end - 1].hi as usize
                } else {
                    n_start
                };
                if l_end > l_start {
                    ranges.push((l_start, l_end, n_start, n_end));
                }
                l_start = l_end;
                n_start = n_end;
            }
            let mut slice_rest = forces.as_mut_slice();
            let mut work: Vec<std::sync::Mutex<Option<(&[LeafBatch], usize, &mut [(f32, f32)])>>> =
                Vec::with_capacity(ranges.len());
            let mut offset = 0;
            for (l_start, l_end, n_start, n_end) in ranges {
                let len = n_end - n_start;
                let (head, tail) = slice_rest.split_at_mut(len);
                work.push(std::sync::Mutex::new(Some((&leaves[l_start..l_end], offset, head))));
                offset += len;
                slice_rest = tail;
            }
            let next_job = std::sync::atomic::AtomicUsize::new(0);
            let work_ref = &work;
            let next_ref = &next_job;
            std::thread::scope(|scope| {
                for _ in 0..threads.min(work_ref.len()) {
                    scope.spawn(move || {
                        loop {
                            let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if idx >= work_ref.len() {
                                break;
                            }
                            let Some((leaf_chunk, base, out)) = work_ref[idx].lock().unwrap().take() else {
                                continue;
                            };
                            #[cfg(target_arch = "x86_64")]
                            if use_avx2 {
                                // SAFETY: guarded by runtime `is_x86_feature_detected!("avx2" & "fma")`.
                                unsafe { repel_leaves_avx2(cells, sx, sy, leaf_chunk, base, out) };
                                continue;
                            }
                            for leaf in leaf_chunk {
                                repel_leaf_core(cells, sx, sy, *leaf, base, out);
                            }
                        }
                    });
                }
                // Independent of the force output. Use the waiting thread.
                invert();
            });
        } else {
            invert();
            #[cfg(target_arch = "x86_64")]
            if use_avx2 {
                // SAFETY: guarded by runtime `is_x86_feature_detected!("avx2" & "fma")`.
                unsafe { repel_leaves_avx2(cells, sx, sy, leaves, 0, forces) };
            } else {
                for leaf in leaves {
                    repel_leaf_core(cells, sx, sy, *leaf, 0, forces);
                }
            }
            #[cfg(not(target_arch = "x86_64"))]
            for leaf in leaves {
                repel_leaf_core(cells, sx, sy, *leaf, 0, forces);
            }
        }
    }

    fn build_tree(&mut self) {
        let n = self.body.len();
        if n == 0 {
            self.order.clear();
            self.cells.clear();
            self.leaves.clear();
            return;
        }
        let bounds = |slice: &[Body]| {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for b in slice {
                x0 = x0.min(b.x);
                y0 = y0.min(b.y);
                x1 = x1.max(b.x);
                y1 = y1.max(b.y);
            }
            (x0, y0, x1, y1)
        };
        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        let workers = if n >= 100_000 {
            std::thread::available_parallelism().map_or(1, |t| t.get()).min(8)
        } else {
            1
        };
        #[cfg(not(all(feature = "parallel", not(target_arch = "wasm32"))))]
        let workers = 1;
        let chunk = n.div_ceil(workers);
        let (x0, y0, x1, y1) = if workers > 1 {
            std::thread::scope(|scope| {
                let jobs: Vec<_> = self.body.chunks(chunk).map(|slice| scope.spawn(move || bounds(slice))).collect();
                jobs.into_iter().map(|job| job.join().unwrap()).reduce(|a, b| {
                    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
                }).unwrap()
            })
        } else {
            bounds(&self.body)
        };
        let size = (x1 - x0).max(y1 - y0).max(1e-6);
        let k = 65_535.0 / size;
        let body = &self.body;
        let codes = |base: usize, order: &mut [(u32, u32)]| {
            for (i, slot) in order.iter_mut().enumerate() {
                let b = body[base + i];
                let gx = ((b.x - x0) * k).clamp(0.0, 65_535.0) as u32;
                let gy = ((b.y - y0) * k).clamp(0.0, 65_535.0) as u32;
                *slot = (spread(gx) | spread(gy) << 1, (base + i) as u32);
            }
        };
        self.order.resize(n, (0, 0));
        if workers > 1 {
            std::thread::scope(|scope| {
                for (i, part) in self.order.chunks_mut(chunk).enumerate() {
                    scope.spawn(move || codes(i * chunk, part));
                }
            });
        } else {
            codes(0, &mut self.order);
        }

        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        if n >= 16_384 && std::thread::available_parallelism().map_or(1, |t| t.get()) > 1 {
            // 1-pass 4-bit MSD partition into 16 level-2 subtrees, then sort + gather + build in parallel.
            self.spare.resize(n, (0, 0));
            let mut off = [0usize; 17];
            for &(code, _) in &self.order {
                off[(code >> 28) as usize + 1] += 1;
            }
            for i in 0..16 {
                off[i + 1] += off[i];
            }
            let mut cur = off;
            for &v in &self.order {
                let b = (v.0 >> 28) as usize;
                self.spare[cur[b]] = v;
                cur[b] += 1;
            }
            std::mem::swap(&mut self.order, &mut self.spare);

            self.sorted_x.resize(n, 0.0);
            self.sorted_y.resize(n, 0.0);
            let body = &self.body;
            let mut ord_rest = self.order.as_mut_slice();
            let mut tmp_rest = self.spare.as_mut_slice();
            let mut sx_rest = self.sorted_x.as_mut_slice();
            let mut sy_rest = self.sorted_y.as_mut_slice();
            let mut buckets = Vec::with_capacity(16);
            for b in 0..16 {
                let len = off[b + 1] - off[b];
                let (ord_b, ord_t) = ord_rest.split_at_mut(len);
                let (tmp_b, tmp_t) = tmp_rest.split_at_mut(len);
                let (sx_b, sx_t) = sx_rest.split_at_mut(len);
                let (sy_b, sy_t) = sy_rest.split_at_mut(len);
                ord_rest = ord_t;
                tmp_rest = tmp_t;
                sx_rest = sx_t;
                sy_rest = sy_t;
                buckets.push((off[b], off[b + 1], ord_b, tmp_b, sx_b, sy_b));
            }

            std::thread::scope(|scope| {
                for ((lo, hi, ord_b, tmp_b, sx_b, sy_b), (cells, leaves)) in buckets.into_iter().zip(&mut self.subtrees) {
                    cells.clear();
                    leaves.clear();
                    if lo == hi { continue; }
                    scope.spawn(move || {
                        radix_sort_28(ord_b, tmp_b);
                        for (j, &(_, idx)) in ord_b.iter().enumerate() {
                            let b = body[idx as usize];
                            sx_b[j] = b.x;
                            sy_b[j] = b.y;
                        }
                        build_local(ord_b, sx_b, sy_b, lo, cells, leaves, 0, hi - lo, 2, size * 0.25);
                    });
                }
            });

            self.cells.clear();
            self.leaves.clear();
            self.cells.push(Cell { x: 0.0, y: 0.0, mass: n as f32, size, next: 0, lo: 0, hi: 0 });
            let (mut rx, mut ry) = (0.0f64, 0.0f64);
            for q0 in 0..4 {
                let q0_len = off[q0 * 4 + 4] - off[q0 * 4];
                if q0_len == 0 {
                    continue;
                }
                let me1 = self.cells.len();
                self.cells.push(Cell { x: 0.0, y: 0.0, mass: q0_len as f32, size: size * 0.5, next: 0, lo: 0, hi: 0 });
                let (mut x1, mut y1) = (0.0f64, 0.0f64);
                for q1 in 0..4 {
                    let (ref sub_cells, ref sub_leaves) = self.subtrees[q0 * 4 + q1];
                    if sub_cells.is_empty() {
                        continue;
                    }
                    let base = self.cells.len() as u32;
                    let root_c = sub_cells[0];
                    x1 += root_c.x as f64 * root_c.mass as f64;
                    y1 += root_c.y as f64 * root_c.mass as f64;
                    self.cells.extend(sub_cells.iter().map(|c| Cell { next: c.next + base, ..*c }));
                    self.leaves.extend_from_slice(sub_leaves);
                }
                self.cells[me1].x = (x1 / q0_len as f64) as f32;
                self.cells[me1].y = (y1 / q0_len as f64) as f32;
                self.cells[me1].next = self.cells.len() as u32;
                rx += x1;
                ry += y1;
            }
            self.cells[0].x = (rx / n as f64) as f32;
            self.cells[0].y = (ry / n as f64) as f32;
            self.cells[0].next = self.cells.len() as u32;
            return;
        }

        radix_sort(&mut self.order, &mut self.spare);
        self.sorted_x.clear();
        self.sorted_y.clear();
        self.sorted_x.reserve(n);
        self.sorted_y.reserve(n);
        for &(_, i) in &self.order {
            let b = self.body[i as usize];
            self.sorted_x.push(b.x);
            self.sorted_y.push(b.y);
        }
        self.cells.clear();
        self.leaves.clear();
        build_local(&self.order, &self.sorted_x, &self.sorted_y, 0, &mut self.cells, &mut self.leaves, 0, n, 0, size);
    }
}

fn pull_links_range(
    predicted: &[(f32, f32)],
    adj_off: &[u32],
    adj_to: &[u32],
    adj_w: &[f32],
    alpha: f32,
    dist: f32,
    base: usize,
    out: &mut [(f32, f32)],
) {
    for (off_i, slot) in out.iter_mut().enumerate() {
        let i = base + off_i;
        let (xi, yi) = predicted[i];
        let (mut dvx, mut dvy) = (0.0f32, 0.0f32);
        let start = adj_off[i] as usize;
        let end = adj_off[i + 1] as usize;
        for e in start..end {
            let j = adj_to[e] as usize;
            let (xj, yj) = predicted[j];
            let mut dx = xj - xi;
            let dy = yj - yi;
            if dx == 0.0 && dy == 0.0 {
                dx = if j > i { 1e-6 * (e as f32 + 1.0) } else { -1e-6 * (e as f32 + 1.0) };
            }
            let len = (dx * dx + dy * dy).sqrt();
            let k = (len - dist) / len * alpha * adj_w[e];
            dvx += dx * k;
            dvy += dy * k;
        }
        *slot = (dvx, dvy);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn repel_leaves_avx2(
    cells: &[Cell],
    sx: &[f32],
    sy: &[f32],
    leaves: &[LeafBatch],
    out_base: usize,
    out: &mut [(f32, f32)],
) {
    use std::arch::x86_64::*;
    let one = _mm256_set1_ps(1.0);
    let total_cells = cells.len();
    for leaf in leaves {
        let lo = leaf.lo as usize;
        let hi = leaf.hi as usize;
        let k = hi - lo;
        let lx = leaf.cx;
        let ly = leaf.cy;
        let lr = leaf.radius;
        let mut px_arr = [lx; LEAF];
        let mut py_arr = [ly; LEAF];
        px_arr[..k].copy_from_slice(&sx[lo..hi]);
        py_arr[..k].copy_from_slice(&sy[lo..hi]);

        // SAFETY: `px_arr` and `py_arr` are `[f32; 8]`, matching 256-bit unaligned loads.
        let (px, py) = unsafe { (_mm256_loadu_ps(px_arr.as_ptr()), _mm256_loadu_ps(py_arr.as_ptr())) };
        let mut fx = _mm256_setzero_ps();
        let mut fy = _mm256_setzero_ps();

        let mut at = 0usize;
        while at < total_cells {
            // SAFETY: `at < total_cells == cells.len()`.
            let c = unsafe { *cells.get_unchecked(at) };
            let dcx = c.x - lx;
            let dcy = c.y - ly;
            let d2c = dcx * dcx + dcy * dcy;
            let need = c.size * INV_THETA + lr;
            if d2c > need * need {
                let cx = _mm256_set1_ps(c.x);
                let cy = _mm256_set1_ps(c.y);
                let cm = _mm256_set1_ps(c.mass);
                let dx = _mm256_sub_ps(cx, px);
                let dy = _mm256_sub_ps(cy, py);
                let d2 = _mm256_fmadd_ps(dx, dx, _mm256_mul_ps(dy, dy));
                // 12-bit hardware reciprocal (~0.02% accuracy, 5x faster than vdivps).
                let w = _mm256_mul_ps(cm, _mm256_rcp_ps(d2));
                fx = _mm256_fmadd_ps(dx, w, fx);
                fy = _mm256_fmadd_ps(dy, w, fy);
                at = c.next as usize;
            } else if c.hi > c.lo {
                let qlo = c.lo as usize;
                let qhi = c.hi as usize;
                if qlo >= hi || qhi <= lo {
                    for q in qlo..qhi {
                        // SAFETY: leaf bounds `c.lo..c.hi` are in `0..sx.len()`.
                        let (qx, qy) = unsafe { (*sx.get_unchecked(q), *sy.get_unchecked(q)) };
                        let dx = _mm256_sub_ps(_mm256_set1_ps(qx), px);
                        let dy = _mm256_sub_ps(_mm256_set1_ps(qy), py);
                        let d2 = _mm256_fmadd_ps(dx, dx, _mm256_mul_ps(dy, dy));
                        if _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_LT_OQ>(d2, one)) == 0 {
                            let inv = _mm256_rcp_ps(d2);
                            fx = _mm256_fmadd_ps(dx, inv, fx);
                            fy = _mm256_fmadd_ps(dy, inv, fy);
                        } else {
                            let mut fx_s = [0.0f32; LEAF];
                            let mut fy_s = [0.0f32; LEAF];
                            for j in 0..k {
                                let mut dxs = qx - px_arr[j];
                                let dys = qy - py_arr[j];
                                if dxs == 0.0 && dys == 0.0 {
                                    dxs = if q > lo + j { 1e-3 } else { -1e-3 };
                                }
                                let d2s = dxs * dxs + dys * dys;
                                let w = 1.0 / if d2s < 1.0 { d2s.sqrt() } else { d2s };
                                fx_s[j] = dxs * w;
                                fy_s[j] = dys * w;
                            }
                            // SAFETY: `fx_s` and `fy_s` are `[f32; 8]`.
                            unsafe {
                                fx = _mm256_add_ps(fx, _mm256_loadu_ps(fx_s.as_ptr()));
                                fy = _mm256_add_ps(fy, _mm256_loadu_ps(fy_s.as_ptr()));
                            }
                        }
                    }
                } else {
                    let mut fx_s = [0.0f32; LEAF];
                    let mut fy_s = [0.0f32; LEAF];
                    for q in qlo..qhi {
                        // SAFETY: leaf bounds `c.lo..c.hi` are in `0..sx.len()`.
                        let (qx, qy) = unsafe { (*sx.get_unchecked(q), *sy.get_unchecked(q)) };
                        for j in 0..k {
                            let p = lo + j;
                            if q == p {
                                continue;
                            }
                            let mut dxs = qx - px_arr[j];
                            let dys = qy - py_arr[j];
                            if dxs == 0.0 && dys == 0.0 {
                                dxs = if q > p { 1e-3 } else { -1e-3 };
                            }
                            let d2s = dxs * dxs + dys * dys;
                            let w = 1.0 / if d2s < 1.0 { d2s.sqrt() } else { d2s };
                            fx_s[j] += dxs * w;
                            fy_s[j] += dys * w;
                        }
                    }
                    // SAFETY: `fx_s` and `fy_s` are `[f32; 8]`.
                    unsafe {
                        fx = _mm256_add_ps(fx, _mm256_loadu_ps(fx_s.as_ptr()));
                        fy = _mm256_add_ps(fy, _mm256_loadu_ps(fy_s.as_ptr()));
                    }
                }
                at = c.next as usize;
            } else {
                at += 1;
            }
        }
        let mut fx_arr = [0.0f32; LEAF];
        let mut fy_arr = [0.0f32; LEAF];
        // SAFETY: `fx_arr` and `fy_arr` are `[f32; 8]`.
        unsafe {
            _mm256_storeu_ps(fx_arr.as_mut_ptr(), fx);
            _mm256_storeu_ps(fy_arr.as_mut_ptr(), fy);
        }
        let dst = &mut out[lo - out_base..hi - out_base];
        for j in 0..k {
            dst[j] = (fx_arr[j], fy_arr[j]);
        }
    }
}

/// Evaluates Barnes-Hut repulsion for a batch of up to `LEAF` Morton-adjacent nodes in one tree walk.
/// Unused lanes (`k..LEAF`) are padded with the leaf center so the fixed `0..LEAF` loop compiles to
/// branchless register-resident SIMD (one AVX2 YMM register per array).
#[inline(always)]
fn repel_leaf_core(cells: &[Cell], sx: &[f32], sy: &[f32], leaf: LeafBatch, out_base: usize, out: &mut [(f32, f32)]) {
    let lo = leaf.lo as usize;
    let hi = leaf.hi as usize;
    let k = hi - lo;
    let lx = leaf.cx;
    let ly = leaf.cy;
    let lr = leaf.radius;
    let mut px = [lx; LEAF];
    let mut py = [ly; LEAF];
    let mut fx = [0.0f32; LEAF];
    let mut fy = [0.0f32; LEAF];
    px[..k].copy_from_slice(&sx[lo..hi]);
    py[..k].copy_from_slice(&sy[lo..hi]);

    let mut at = 0usize;
    let total_cells = cells.len();
    while at < total_cells {
        let c = cells[at];
        let dx = c.x - lx;
        let dy = c.y - ly;
        let d2 = dx * dx + dy * dy;
        let need = c.size * INV_THETA + lr;
        if d2 > need * need {
            let cx = c.x;
            let cy = c.y;
            let cm = c.mass;
            for j in 0..LEAF {
                let dx = cx - px[j];
                let dy = cy - py[j];
                let d2 = dx * dx + dy * dy;
                let w = cm / d2;
                fx[j] += dx * w;
                fy[j] += dy * w;
            }
            at = c.next as usize;
        } else if c.hi > c.lo {
            let qlo = c.lo as usize;
            let qhi = c.hi as usize;
            if qlo >= hi || qhi <= lo {
                for (&qx, &qy) in sx[qlo..qhi].iter().zip(&sy[qlo..qhi]) {
                    for j in 0..k {
                        let mut dx = qx - px[j];
                        let dy = qy - py[j];
                        if dx == 0.0 && dy == 0.0 {
                            dx = if qlo > lo + j { 1e-3 } else { -1e-3 };
                        }
                        let d2 = dx * dx + dy * dy;
                        let w = 1.0 / if d2 < 1.0 { d2.sqrt() } else { d2 };
                        fx[j] += dx * w;
                        fy[j] += dy * w;
                    }
                }
            } else {
                for (q_off, (&qx, &qy)) in sx[qlo..qhi].iter().zip(&sy[qlo..qhi]).enumerate() {
                    let q = qlo + q_off;
                    for j in 0..k {
                        let p = lo + j;
                        if q == p {
                            continue;
                        }
                        let mut dx = qx - px[j];
                        let dy = qy - py[j];
                        if dx == 0.0 && dy == 0.0 {
                            dx = if q > p { 1e-3 } else { -1e-3 };
                        }
                        let d2 = dx * dx + dy * dy;
                        let w = 1.0 / if d2 < 1.0 { d2.sqrt() } else { d2 };
                        fx[j] += dx * w;
                        fy[j] += dy * w;
                    }
                }
            }
            at = c.next as usize;
        } else {
            at += 1;
        }
    }
    let dst = &mut out[lo - out_base..hi - out_base];
    for j in 0..k {
        dst[j] = (fx[j], fy[j]);
    }
}

/// Appends the cell for local slice `lo..hi` (at global offset `global_base`) and its subtree.
#[allow(clippy::too_many_arguments)]
fn build_local(
    order: &[(u32, u32)],
    sx: &[f32],
    sy: &[f32],
    global_base: usize,
    cells: &mut Vec<Cell>,
    leaves: &mut Vec<LeafBatch>,
    lo: usize,
    hi: usize,
    level: u32,
    size: f32,
) {
    let me = cells.len();
    let mass = (hi - lo) as f32;
    cells.push(Cell { x: 0.0, y: 0.0, mass, size, next: 0, lo: 0, hi: 0 });
    let (mut x, mut y) = (0.0f64, 0.0f64);
    if hi - lo <= LEAF || level == 16 {
        for (&px, &py) in sx[lo..hi].iter().zip(&sy[lo..hi]) {
            x += px as f64;
            y += py as f64;
        }
        (cells[me].lo, cells[me].hi) = ((global_base + lo) as u32, (global_base + hi) as u32);
        let mut c_lo = lo;
        while c_lo < hi {
            let c_hi = (c_lo + LEAF).min(hi);
            let (mut bx0, mut bx1, mut by0, mut by1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
            for (&px, &py) in sx[c_lo..c_hi].iter().zip(&sy[c_lo..c_hi]) {
                bx0 = bx0.min(px);
                bx1 = bx1.max(px);
                by0 = by0.min(py);
                by1 = by1.max(py);
            }
            let cx = 0.5 * (bx0 + bx1);
            let cy = 0.5 * (by0 + by1);
            let radius = 0.5 * (bx1 - bx0).hypot(by1 - by0);
            leaves.push(LeafBatch { lo: (global_base + c_lo) as u32, hi: (global_base + c_hi) as u32, cx, cy, radius });
            c_lo = c_hi;
        }
    } else {
        let shift = 30 - 2 * level;
        let mut from = lo;
        for quadrant in 0..4 {
            let to = from + order[from..hi].partition_point(|&(code, _)| (code >> shift) & 3 <= quadrant);
            if to > from {
                let child = cells.len();
                build_local(order, sx, sy, global_base, cells, leaves, from, to, level + 1, size * 0.5);
                let cm = cells[child].mass as f64;
                x += cells[child].x as f64 * cm;
                y += cells[child].y as f64 * cm;
            }
            from = to;
        }
    }
    (cells[me].x, cells[me].y) = ((x / mass as f64) as f32, (y / mass as f64) as f32);
    cells[me].next = cells.len() as u32;
}

/// Puts a zero bit between the low 16 bits.
fn spread(v: u32) -> u32 {
    let v = (v | v << 8) & 0x00ff_00ff;
    let v = (v | v << 4) & 0x0f0f_0f0f;
    let v = (v | v << 2) & 0x3333_3333;
    (v | v << 1) & 0x5555_5555
}

/// Sorts low 28 bits of Morton code in 3 cache-resident passes (10 + 9 + 9 bits) in place.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn radix_sort_28(a: &mut [(u32, u32)], b: &mut [(u32, u32)]) {
    let pass = |src: &[(u32, u32)], dst: &mut [(u32, u32)], shift: u32, mask: u32, buckets: usize| {
        let mut at = [0u32; 1025];
        for &(code, _) in src {
            at[((code >> shift) & mask) as usize + 1] += 1;
        }
        for i in 0..buckets {
            at[i + 1] += at[i];
        }
        for &v in src {
            let slot = &mut at[((v.0 >> shift) & mask) as usize];
            dst[*slot as usize] = v;
            *slot += 1;
        }
    };
    pass(a, b, 0, 0x3ff, 1024);
    pass(b, a, 10, 0x1ff, 512);
    pass(a, b, 19, 0x1ff, 512);
    a.copy_from_slice(b);
}

/// By code, 3-pass radix sort (11 + 11 + 10 bits, stable, linear).
fn radix_sort(a: &mut Vec<(u32, u32)>, b: &mut Vec<(u32, u32)>) {
    b.resize(a.len(), (0, 0));
    for (shift, mask, buckets) in [(0u32, 0x7ffu32, 2048usize), (11, 0x7ff, 2048), (22, 0x3ff, 1024)] {
        let mut at = [0u32; 2049];
        for &(code, _) in a.iter() {
            at[((code >> shift) & mask) as usize + 1] += 1;
        }
        for i in 0..buckets {
            at[i + 1] += at[i];
        }
        for &v in a.iter() {
            let slot = &mut at[((v.0 >> shift) & mask) as usize];
            b[*slot as usize] = v;
            *slot += 1;
        }
        std::mem::swap(a, b);
    }
}

/// Starting positions. Each component is a breadth-first tree around its best connected node, a
/// child's subtree in a wedge of its parent's proportional to its size, with ring radii that give
/// every node about `spacing`² / π of area. The largest component is in the middle, the others
/// spiral around it.
fn radial(n: usize, src: &[u32], dst: &[u32], off: &[u32], inc: &[u32], spacing: f64) -> (Vec<f64>, Vec<f64>) {
    let (mut x, mut y) = (vec![0.0; n], vec![0.0; n]);
    let range = |i: u32| off[i as usize] as usize..off[i as usize + 1] as usize;
    let mut by_degree: Vec<u32> = (0..n as u32).collect();
    by_degree.sort_by_key(|&i| std::cmp::Reverse(range(i).len()));

    // Breadth-first over every component: visit order, parent and depth.
    let mut order: Vec<u32> = Vec::with_capacity(n);
    let mut parent = vec![u32::MAX; n];
    let mut depth = vec![u32::MAX; n];
    let mut components = Vec::new();
    for root in by_degree {
        if depth[root as usize] != u32::MAX {
            continue;
        }
        let from = order.len();
        depth[root as usize] = 0;
        order.push(root);
        let mut head = from;
        while head < order.len() {
            let v = order[head];
            head += 1;
            for &e in &inc[range(v)] {
                let (s, t) = (src[e as usize], dst[e as usize]);
                let o = if s == v { t } else { s };
                if depth[o as usize] == u32::MAX {
                    depth[o as usize] = depth[v as usize] + 1;
                    parent[o as usize] = v;
                    order.push(o);
                }
            }
        }
        components.push(from..order.len());
    }
    components.sort_by_key(|c| std::cmp::Reverse(c.len()));

    let mut size = vec![1.0f64; n];
    for &v in order.iter().rev() {
        if parent[v as usize] != u32::MAX {
            size[parent[v as usize] as usize] += size[v as usize];
        }
    }
    // The wedge of each node: where the next child starts, and radians per descendant.
    let mut wedge = vec![(0.0f64, 0.0f64); n];
    let mut placed = 0.0f64;
    for (k, c) in components.into_iter().enumerate() {
        let count = c.len() as f64;
        let away = if k == 0 { 0.0 } else { spacing * (placed.sqrt() + count.sqrt()) };
        let (cx, cy) = (away * (k as f64 * GOLDEN).cos(), away * (k as f64 * GOLDEN).sin());
        placed += count;
        let nodes = &order[c];
        let mut ring = 0;
        while ring < nodes.len() {
            // All nodes of one depth.
            let d = depth[nodes[ring] as usize];
            let end = ring + nodes[ring..].partition_point(|&v| depth[v as usize] == d);
            let r = if d == 0 { 0.0 } else { spacing * ((ring + end) as f64 / 2.0 + 0.5).sqrt() };
            for &v in &nodes[ring..end] {
                let v = v as usize;
                let (start, width) = match parent[v] {
                    u32::MAX => (0.0, std::f64::consts::TAU),
                    p => {
                        let (next, per) = wedge[p as usize];
                        wedge[p as usize].0 = next + per * size[v];
                        (next, per * size[v])
                    }
                };
                wedge[v] = (start, width / (size[v] - 1.0).max(1.0));
                let angle = start + width / 2.0;
                (x[v], y[v]) = (cx + r * angle.cos(), cy + r * angle.sin());
            }
            ring = end;
        }
    }
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(sim: &mut ForceSim) -> usize {
        (1..1_000).find(|_| { sim.step(); sim.settled() }).expect("settles")
    }

    /// `count` rings of `len` nodes.
    fn rings(count: u32, len: u32) -> (usize, Vec<u32>, Vec<u32>) {
        let edges = (0..count).flat_map(|c| (0..len).map(move |i| (c * len + i, c * len + (i + 1) % len)));
        let (src, dst) = edges.unzip();
        ((count * len) as usize, src, dst)
    }

    #[test]
    fn linked_nodes_end_up_near_each_other_and_none_overlap() {
        let (n, src, dst) = rings(12, 10);
        let mut sim = ForceSim::new(n, &src, &dst, None);
        settle(&mut sim);
        let d = |a: usize, b: usize| (sim.x[a] - sim.x[b]).hypot(sim.y[a] - sim.y[b]);
        let linked = src.iter().zip(&dst).map(|(&s, &t)| d(s as usize, t as usize)).sum::<f64>() / src.len() as f64;
        let pairs = || (0..n).flat_map(|a| (0..a).map(move |b| (a, b)));
        let any = pairs().map(|(a, b)| d(a, b)).sum::<f64>() / pairs().count() as f64;
        assert!(linked * 3.0 < any, "linked {linked}, any two {any}");
        assert!(pairs().all(|(a, b)| d(a, b) > 8.0), "overlap");
    }

    #[test]
    fn barnes_hut_is_close_to_the_exact_forces() {
        let (n, src, dst) = rings(60, 15);
        let mut sim = ForceSim::new(n, &src, &dst, None);
        sim.repel();
        let (mut off, mut total) = (0.0, 0.0);
        for i in 0..n {
            let (mut fx, mut fy) = (0.0, 0.0);
            for j in (0..n).filter(|&j| j != i) {
                let (dx, dy) = (sim.x[j] - sim.x[i], sim.y[j] - sim.y[i]);
                let d2 = dx * dx + dy * dy;
                let w = -(sim.charge as f64) / if d2 < 1.0 { d2.sqrt() } else { d2 };
                fx += dx * w;
                fy += dy * w;
            }
            let (rx, ry) = sim.forces[sim.rank[i] as usize];
            off += (fx + (rx * sim.charge) as f64).hypot(fy + (ry * sim.charge) as f64);
            total += fx.hypot(fy);
        }
        assert!(off / total < 0.05, "relative error {}", off / total);
    }

    #[test]
    fn odd_graphs_settle() {
        for (n, src, dst) in [(0, vec![], vec![]), (1, vec![0], vec![0]), (3, vec![0, 0, 1], vec![1, 1, 0]), (500, vec![], vec![])] {
            let mut sim = ForceSim::new(n, &src, &dst, None);
            (0..400).for_each(|_| sim.step());
            assert!(sim.settled(), "{n} nodes");
            assert!(sim.x.iter().chain(&sim.y).all(|v| v.is_finite()), "{n} nodes");
        }
        // Every node on the same spot.
        let mut sim = ForceSim::new(50, &[], &[], Some((vec![0.0; 50], vec![0.0; 50])));
        settle(&mut sim);
        let far = sim.x.iter().zip(&sim.y).map(|(x, y)| x.hypot(*y)).fold(0.0, f64::max);
        assert!(far.is_finite() && far > 20.0, "{far}");
    }

    #[test]
    fn a_held_node_stays_under_the_pointer() {
        let (n, src, dst) = rings(1, 5);
        let mut sim = ForceSim::new(n, &src, &dst, None);
        settle(&mut sim);
        let before = sim.x[1];
        sim.hold(2, 500.0, 40.0);
        (0..100).for_each(|_| sim.step());
        assert_eq!((sim.x[2], sim.y[2]), (500.0, 40.0));
        // Part of the way: the pull to the centre holds the rest back.
        assert!(sim.x[1] > before + 150.0, "its neighbour follows: {before} -> {}", sim.x[1]);
        sim.release();
        settle(&mut sim);
        assert_eq!((sim.x[2], sim.y[2]), (500.0, 40.0), "it stays where it was dropped");
    }

    #[test]
    fn large_graph_uses_force_simulation() {
        let mut sim = ForceSim::new(50_000, &[0], &[1], None);
        assert!(!sim.settled());
        sim.hold(0, 11., 23.);
        sim.step();
        sim.release();
        assert!(sim.pinned[0] && sim.x[0] == 11. && sim.y[0] == 23.);
    }

    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    #[test]
    fn parallel_steps_preserve_pins_and_the_force_order() {
        let n = 100_003;
        let src: Vec<_> = (1..n as u32).collect();
        let dst: Vec<_> = src.iter().map(|&i| i / 32).collect();
        let mut sim = ForceSim::force(n, &src, &dst, None);
        sim.hold(1, 11.25, 23.75);
        sim.release();
        for _ in 0..3 {
            let before = sim.body.clone();
            sim.step();
            let mut springs = vec![(0., 0.); n];
            let predicted: Vec<_> = before.iter().map(|b| (b.x + b.vx, b.y + b.vy)).collect();
            pull_links_range(&predicted, &sim.adj_off, &sim.adj_to, &sim.adj_w, sim.alpha as f32, sim.distance, 0, &mut springs);
            assert_eq!(sim.springs, springs);
            for (p, &(_, node)) in sim.order.iter().enumerate() {
                let i = node as usize;
                assert_eq!(sim.rank[i] as usize, p);
                if sim.pinned[i] {
                    assert_eq!((sim.x[i], sim.y[i]), (11.25, 23.75));
                    continue;
                }
                let b = before[i];
                let a = (sim.alpha * GRAVITY) as f32;
                let f = -sim.charge * sim.alpha as f32;
                let vx = b.vx + springs[i].0 + sim.forces[p].0 * f;
                let vy = b.vy + springs[i].1 + sim.forces[p].1 * f;
                assert_eq!(sim.x[i], (b.x + (vx - b.x * a) * FRICTION as f32) as f64);
                assert_eq!(sim.y[i], (b.y + (vy - b.y * a) * FRICTION as f32) as f64);
            }
        }
    }

    /// `N=100000 cargo test --release --lib layout_time -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn layout_time() {
        let n: u32 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
        let (n, src, dst) = rings(n / 20, 20);
        let t = std::time::Instant::now();
        let mut sim = ForceSim::new(n, &src, &dst, None);
        println!("start: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
        let t = std::time::Instant::now();
        if sim.settled() {
            println!("placed in one pass, no force steps");
            return;
        }
        let steps = settle(&mut sim);
        println!("{steps} steps, {:.1} ms each", t.elapsed().as_secs_f64() * 1e3 / steps as f64);
    }
}
