//! Linked layout contract with bounded iteration, progress, cancellation,
//! revision checks, built-in layouts (Circle, Grid, BreadthFirst, exact and
//! Barnes–Hut CoSE, and Boxer-style Force), and objective layout quality metrics.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::edit::ChangeRecord;
use crate::error::GraphError;
use crate::graph::{Graph, GraphRead};
use crate::id::{GraphId, NodeId, Revision};

static NEXT_LAYOUT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Minimal owned snapshot captured from [`GraphRead`] for an incremental layout job.
#[derive(Debug, Clone)]
pub struct LayoutSnapshot {
    /// Owning graph identity.
    pub graph_id: GraphId,
    /// Graph revision at snapshot time (checked before applying output).
    pub revision: Revision,
    /// Ordered durable node handles matching dense row indices `0..nodes.len()`.
    pub nodes: Vec<NodeId>,
    /// Edge source dense row indices (`0..nodes.len()`).
    pub src: Vec<u32>,
    /// Edge target dense row indices (`0..nodes.len()`).
    pub dst: Vec<u32>,
    /// Initial X coordinates (or `0.0` if unset).
    pub x: Vec<f64>,
    /// Initial Y coordinates (or `0.0` if unset).
    pub y: Vec<f64>,
    /// Whether each node had an explicit starting position.
    pub has_position: Vec<bool>,
    /// Observable insertion order mapped to dense row indices.
    pub observable_order: Vec<usize>,
}

impl LayoutSnapshot {
    /// Captures a minimal owned layout snapshot from `view`.
    pub fn from_graph(view: GraphRead<'_>) -> Self {
        let n = view.node_count();
        let nodes: Vec<NodeId> = (0..n)
            .map(|r| view.node_at_row(r).expect("dense row in bounds"))
            .collect();
        let observable_order: Vec<usize> = view
            .nodes()
            .filter_map(|id| view.node_row(id).ok())
            .collect();
        Self {
            graph_id: view.graph_id(),
            revision: view.revision(),
            nodes,
            src: view.sources().to_vec(),
            dst: view.targets().to_vec(),
            x: view.x_slice().to_vec(),
            y: view.y_slice().to_vec(),
            has_position: view.has_position_slice().to_vec(),
            observable_order,
        }
    }

    /// Number of nodes in this snapshot.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

/// Progress snapshot reported after a bounded layout step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutProgress {
    /// Completed steps so far.
    pub step: u32,
    /// Configured maximum step count.
    pub max_steps: u32,
    /// Normalized progress in `0.0..=1.0`.
    pub fraction: f64,
    /// True once the solver has converged or finished.
    pub settled: bool,
}

/// Owned layout output tagged with graph identity, starting revision, and request ID.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutOutput {
    /// Target graph identity.
    pub graph_id: GraphId,
    /// Exact graph revision the layout was computed from.
    pub revision: Revision,
    /// Monotonic job request identifier assigned by [`LayoutRunner`] (or `0` standalone).
    pub request_id: u64,
    /// Durable node handles in output order.
    pub nodes: Vec<NodeId>,
    /// Computed finite X coordinates.
    pub x: Vec<f64>,
    /// Computed finite Y coordinates.
    pub y: Vec<f64>,
}

impl LayoutOutput {
    /// Validates output lengths, duplicate handles, and finite coordinates.
    pub fn validate(&self) -> Result<(), GraphError> {
        if self.nodes.len() != self.x.len() || self.nodes.len() != self.y.len() {
            return Err(GraphError::InvalidColumnInput {
                message: format!(
                    "layout output length mismatch: nodes={}, x={}, y={}",
                    self.nodes.len(),
                    self.x.len(),
                    self.y.len()
                ),
            });
        }
        let mut seen = HashSet::with_capacity(self.nodes.len());
        for (i, &node) in self.nodes.iter().enumerate() {
            if !seen.insert(node) {
                return Err(GraphError::InvalidEdit {
                    message: format!("duplicate node handle {node} in layout output"),
                });
            }
            if !self.x[i].is_finite() || !self.y[i].is_finite() {
                return Err(GraphError::NonFinitePosition {
                    node: node.to_string(),
                });
            }
        }
        Ok(())
    }
}

/// Result of executing a bounded number of steps on a [`LayoutJob`].
#[derive(Debug, Clone)]
pub enum LayoutStatus {
    /// Job made progress and has more steps remaining.
    InProgress(LayoutProgress),
    /// Job finished and produced a validated [`LayoutOutput`].
    Completed(LayoutOutput),
    /// Job was cancelled and its working buffers were released.
    Cancelled,
}

/// Cooperative, bounded-step layout job contract.
///
/// Uses dynamic dispatch at most once per step/frame via [`LayoutRunner`] while
/// keeping inner per-node/per-edge loops flat and monomorphized.
pub trait LayoutJob {
    /// Human-readable algorithm name (e.g. `"circle"`, `"cose-exact"`, `"force"`).
    fn name(&self) -> &'static str;
    /// Advances the layout by at most `max_steps` iterations.
    fn step_budget(&mut self, max_steps: u32) -> LayoutStatus;
    /// Current preview coordinates in snapshot row order (safe to render without mutating the graph).
    fn preview_positions(&self) -> (&[f64], &[f64]);
    /// Cancels the job and releases internal scratch buffers immediately.
    fn cancel(&mut self);
    /// Returns `true` if the job was cancelled.
    fn is_cancelled(&self) -> bool;
    /// Returns current step/fraction progress.
    fn progress(&self) -> LayoutProgress;
}

/// Manages one active [`LayoutJob`] with request IDs, cancellation, and explicit
/// revision-checked acceptance so stale or cancelled outputs never overwrite edits.
pub struct LayoutRunner {
    active_request_id: Option<u64>,
    active_job: Option<Box<dyn LayoutJob>>,
    pending_output: Option<LayoutOutput>,
}

impl Default for LayoutRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutRunner {
    /// Creates an idle layout runner.
    pub fn new() -> Self {
        Self {
            active_request_id: None,
            active_job: None,
            pending_output: None,
        }
    }

    /// Starts a new layout job, cancelling and discarding any previously active or pending job.
    /// Returns the newly assigned monotonic `request_id`.
    pub fn start(&mut self, job: impl LayoutJob + 'static) -> u64 {
        self.cancel();
        let req_id = NEXT_LAYOUT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        self.active_request_id = Some(req_id);
        self.active_job = Some(Box::new(job));
        self.pending_output = None;
        req_id
    }

    /// Cancels the active job (releasing its buffers) and drops any unaccepted output.
    pub fn cancel(&mut self) {
        if let Some(mut job) = self.active_job.take() {
            job.cancel();
        }
        self.active_request_id = None;
        self.pending_output = None;
    }

    /// Active request ID, if any job is running or awaiting acceptance.
    #[inline]
    pub const fn active_request_id(&self) -> Option<u64> {
        self.active_request_id
    }

    /// Returns `true` if a job is currently stepping.
    #[inline]
    pub fn is_running(&self) -> bool {
        self.active_job.is_some()
    }

    /// Returns `true` if a finished output is waiting for explicit acceptance.
    #[inline]
    pub fn has_pending_output(&self) -> bool {
        self.pending_output.is_some()
    }

    /// Borrows live preview positions from the running job (or completed unaccepted output)
    /// without mutating the live [`Graph`].
    pub fn preview_positions(&self) -> Option<(&[f64], &[f64])> {
        if let Some(ref job) = self.active_job {
            return Some(job.preview_positions());
        }
        if let Some(ref out) = self.pending_output {
            return Some((&out.x, &out.y));
        }
        None
    }

    /// Advances the active job by up to `max_steps` iterations.
    ///
    /// Completed outputs are held in `pending_output` until explicitly accepted
    /// via [`Self::accept_into`] so late results never silently mutate the graph.
    pub fn step_budget(&mut self, max_steps: u32) -> Option<LayoutStatus> {
        let req_id = self.active_request_id?;
        let job = self.active_job.as_mut()?;
        match job.step_budget(max_steps) {
            LayoutStatus::InProgress(p) => Some(LayoutStatus::InProgress(p)),
            LayoutStatus::Completed(mut out) => {
                out.request_id = req_id;
                self.active_job = None;
                self.pending_output = Some(out.clone());
                Some(LayoutStatus::Completed(out))
            }
            LayoutStatus::Cancelled => {
                self.active_job = None;
                self.active_request_id = None;
                self.pending_output = None;
                Some(LayoutStatus::Cancelled)
            }
        }
    }

    /// Explicitly accepts and applies the pending completed output into `graph`
    /// only if `request_id` still matches the active job AND `graph` is still at
    /// the exact `(graph_id, revision)` captured when the job started.
    ///
    /// Returns `Ok(None)` if no output is pending or `request_id` was superseded/cancelled.
    /// Returns `Err(GraphError::RevisionMismatch)` if the graph was edited (even detach+restore).
    pub fn accept_into(
        &mut self,
        graph: &mut Graph,
        request_id: u64,
    ) -> Result<Option<ChangeRecord>, GraphError> {
        if self.active_request_id != Some(request_id) {
            return Ok(None);
        }
        let Some(output) = self.pending_output.take() else {
            return Ok(None);
        };
        self.active_request_id = None;
        let change = graph.apply_layout(&output)?;
        Ok(Some(change))
    }
}

impl Graph {
    /// Applies a validated [`LayoutOutput`] atomically to `self`, rejecting
    /// foreign graphs, stale revisions (including after detach+restore),
    /// mismatched lengths, duplicate handles, or non-finite coordinates without
    /// rebuilding CSR topology.
    pub fn apply_layout(&mut self, output: &LayoutOutput) -> Result<ChangeRecord, GraphError> {
        if output.graph_id != self.id() {
            return Err(GraphError::ForeignHandle {
                expected: self.id(),
                actual: output.graph_id,
            });
        }
        if output.revision != self.revision() {
            return Err(GraphError::RevisionMismatch {
                current: self.revision(),
                expected: output.revision,
            });
        }
        output.validate()?;
        if output.nodes.len() != self.node_count() {
            return Err(GraphError::InvalidColumnInput {
                message: format!(
                    "layout output has {} nodes, graph has {}",
                    output.nodes.len(),
                    self.node_count()
                ),
            });
        }
        let mut batch = self.batch();
        for (i, &node) in output.nodes.iter().enumerate() {
            batch.set_position(node, output.x[i], output.y[i]);
        }
        self.commit(batch)
    }
}

// =========================================================================
// 1. Circle Layout
// =========================================================================

/// Options for [`CircleLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CircleOptions {
    /// Circle radius in model units (`<= 0` auto-sizes from node count).
    pub radius: f64,
    /// Center coordinate `(cx, cy)`.
    pub center: (f64, f64),
    /// Starting angle in radians (default `-PI/2`, 12 o'clock).
    pub start_angle: f64,
    /// Walk clockwise around the circle (default `true`).
    pub clockwise: bool,
    /// Nodes placed per `step_budget(1)` call (`0` = all in 1 step).
    pub nodes_per_step: usize,
}

impl Default for CircleOptions {
    fn default() -> Self {
        Self {
            radius: 0.0,
            center: (0.0, 0.0),
            start_angle: -core::f64::consts::FRAC_PI_2,
            clockwise: true,
            nodes_per_step: 0,
        }
    }
}

/// Deterministic circular placement layout in observable node order.
#[derive(Debug, Clone)]
pub struct CircleLayout {
    snap: LayoutSnapshot,
    opts: CircleOptions,
    x: Vec<f64>,
    y: Vec<f64>,
    cursor: usize,
    step: u32,
    max_steps: u32,
    cancelled: bool,
    settled: bool,
}

impl CircleLayout {
    /// Creates a new circular layout job from `view`.
    pub fn new(view: GraphRead<'_>, opts: CircleOptions) -> Self {
        let snap = LayoutSnapshot::from_graph(view);
        let n = snap.node_count();
        let x = snap.x.clone();
        let y = snap.y.clone();
        let per_step = if opts.nodes_per_step == 0 {
            n.max(1)
        } else {
            opts.nodes_per_step
        };
        let max_steps = n.div_ceil(per_step).max(1) as u32;
        Self {
            snap,
            opts,
            x,
            y,
            cursor: 0,
            step: 0,
            max_steps,
            cancelled: false,
            settled: n == 0,
        }
    }
}

impl LayoutJob for CircleLayout {
    fn name(&self) -> &'static str {
        "circle"
    }

    fn step_budget(&mut self, max_steps: u32) -> LayoutStatus {
        if self.cancelled {
            return LayoutStatus::Cancelled;
        }
        let n = self.snap.node_count();
        if n == 0 {
            self.settled = true;
            return LayoutStatus::Completed(LayoutOutput {
                graph_id: self.snap.graph_id,
                revision: self.snap.revision,
                request_id: 0,
                nodes: Vec::new(),
                x: Vec::new(),
                y: Vec::new(),
            });
        }
        let radius = if self.opts.radius > 0.0 {
            self.opts.radius
        } else {
            (n as f64 * 24.0 / core::f64::consts::TAU).max(40.0)
        };
        let dir = if self.opts.clockwise { 1.0 } else { -1.0 };
        let per_step = if self.opts.nodes_per_step == 0 {
            n
        } else {
            self.opts.nodes_per_step
        };
        let steps = max_steps.max(1);
        for _ in 0..steps {
            if self.cursor >= n {
                break;
            }
            let end = (self.cursor + per_step).min(n);
            for idx in self.cursor..end {
                let row = self.snap.observable_order[idx];
                let angle =
                    self.opts.start_angle + dir * core::f64::consts::TAU * (idx as f64 / n as f64);
                self.x[row] = self.opts.center.0 + radius * angle.cos();
                self.y[row] = self.opts.center.1 + radius * angle.sin();
            }
            self.cursor = end;
            self.step += 1;
        }
        if self.cursor >= n {
            self.settled = true;
            LayoutStatus::Completed(LayoutOutput {
                graph_id: self.snap.graph_id,
                revision: self.snap.revision,
                request_id: 0,
                nodes: self.snap.nodes.clone(),
                x: self.x.clone(),
                y: self.y.clone(),
            })
        } else {
            LayoutStatus::InProgress(self.progress())
        }
    }

    fn preview_positions(&self) -> (&[f64], &[f64]) {
        (&self.x, &self.y)
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.x = Vec::new();
        self.y = Vec::new();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn progress(&self) -> LayoutProgress {
        LayoutProgress {
            step: self.step,
            max_steps: self.max_steps,
            fraction: if self.settled {
                1.0
            } else {
                (self.step as f64 / self.max_steps.max(1) as f64).min(1.0)
            },
            settled: self.settled,
        }
    }
}

// =========================================================================
// 2. Grid Layout
// =========================================================================

/// Options for [`GridLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridOptions {
    /// Explicit column count (`None` = `ceil(sqrt(n))`).
    pub cols: Option<usize>,
    /// Horizontal cell spacing in model units (default `48.0`).
    pub spacing_x: f64,
    /// Vertical cell spacing in model units (default `48.0`).
    pub spacing_y: f64,
    /// Top-left origin `(x0, y0)`.
    pub origin: (f64, f64),
}

impl Default for GridOptions {
    fn default() -> Self {
        Self {
            cols: None,
            spacing_x: 48.0,
            spacing_y: 48.0,
            origin: (0.0, 0.0),
        }
    }
}

/// Deterministic row-major grid placement in observable node order.
#[derive(Debug, Clone)]
pub struct GridLayout {
    snap: LayoutSnapshot,
    opts: GridOptions,
    x: Vec<f64>,
    y: Vec<f64>,
    cancelled: bool,
    settled: bool,
}

impl GridLayout {
    /// Creates a new grid layout job from `view`.
    pub fn new(view: GraphRead<'_>, opts: GridOptions) -> Self {
        let snap = LayoutSnapshot::from_graph(view);
        let x = snap.x.clone();
        let y = snap.y.clone();
        Self {
            snap,
            opts,
            x,
            y,
            cancelled: false,
            settled: false,
        }
    }
}

impl LayoutJob for GridLayout {
    fn name(&self) -> &'static str {
        "grid"
    }

    fn step_budget(&mut self, _max_steps: u32) -> LayoutStatus {
        if self.cancelled {
            return LayoutStatus::Cancelled;
        }
        let n = self.snap.node_count();
        let cols = self
            .opts
            .cols
            .unwrap_or_else(|| (n as f64).sqrt().ceil() as usize)
            .max(1);
        for (idx, &row) in self.snap.observable_order.iter().enumerate() {
            let c = idx % cols;
            let r = idx / cols;
            self.x[row] = self.opts.origin.0 + c as f64 * self.opts.spacing_x;
            self.y[row] = self.opts.origin.1 + r as f64 * self.opts.spacing_y;
        }
        self.settled = true;
        LayoutStatus::Completed(LayoutOutput {
            graph_id: self.snap.graph_id,
            revision: self.snap.revision,
            request_id: 0,
            nodes: self.snap.nodes.clone(),
            x: self.x.clone(),
            y: self.y.clone(),
        })
    }

    fn preview_positions(&self) -> (&[f64], &[f64]) {
        (&self.x, &self.y)
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.x = Vec::new();
        self.y = Vec::new();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn progress(&self) -> LayoutProgress {
        LayoutProgress {
            step: u32::from(self.settled),
            max_steps: 1,
            fraction: if self.settled { 1.0 } else { 0.0 },
            settled: self.settled,
        }
    }
}

// =========================================================================
// 3. Breadth-First Layout
// =========================================================================

/// Options for [`BreadthFirstLayout`].
#[derive(Debug, Clone, PartialEq)]
pub struct BreadthFirstOptions {
    /// Optional explicit root nodes; remaining unvisited components start at their first observable node.
    pub roots: Vec<NodeId>,
    /// Whether traversal respects edge direction (default `false`).
    pub directed: bool,
    /// Vertical distance between BFS depth levels (default `64.0`).
    pub level_spacing: f64,
    /// Horizontal distance between sibling nodes on the same level (default `56.0`).
    pub node_spacing: f64,
    /// Top-center origin `(x, y)`.
    pub origin: (f64, f64),
}

impl Default for BreadthFirstOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            directed: false,
            level_spacing: 64.0,
            node_spacing: 56.0,
            origin: (0.0, 0.0),
        }
    }
}

/// Deterministic breadth-first tree/level layout.
#[derive(Debug, Clone)]
pub struct BreadthFirstLayout {
    snap: LayoutSnapshot,
    opts: BreadthFirstOptions,
    x: Vec<f64>,
    y: Vec<f64>,
    cancelled: bool,
    settled: bool,
}

impl BreadthFirstLayout {
    /// Creates a new breadth-first layout job from `view`.
    pub fn new(view: GraphRead<'_>, opts: BreadthFirstOptions) -> Self {
        let snap = LayoutSnapshot::from_graph(view);
        let x = snap.x.clone();
        let y = snap.y.clone();
        Self {
            snap,
            opts,
            x,
            y,
            cancelled: false,
            settled: false,
        }
    }
}

impl LayoutJob for BreadthFirstLayout {
    fn name(&self) -> &'static str {
        "breadthfirst"
    }

    fn step_budget(&mut self, _max_steps: u32) -> LayoutStatus {
        if self.cancelled {
            return LayoutStatus::Cancelled;
        }
        let n = self.snap.node_count();
        if n == 0 {
            self.settled = true;
            return LayoutStatus::Completed(LayoutOutput {
                graph_id: self.snap.graph_id,
                revision: self.snap.revision,
                request_id: 0,
                nodes: Vec::new(),
                x: Vec::new(),
                y: Vec::new(),
            });
        }
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (&s, &t) in self.snap.src.iter().zip(&self.snap.dst) {
            let (s, t) = (s as usize, t as usize);
            if s == t {
                continue;
            }
            adj[s].push(t);
            if !self.opts.directed {
                adj[t].push(s);
            }
        }

        let mut depth = vec![u32::MAX; n];
        let mut levels: Vec<Vec<usize>> = Vec::new();
        let mut queue: Vec<usize> = Vec::with_capacity(n);

        let mut seed_rows: Vec<usize> = Vec::new();
        for &r_id in &self.opts.roots {
            if let Some(row) = self.snap.nodes.iter().position(|&h| h == r_id) {
                seed_rows.push(row);
            }
        }
        for &row in &self.snap.observable_order {
            seed_rows.push(row);
        }

        for start in seed_rows {
            if depth[start] != u32::MAX {
                continue;
            }
            let base_level = levels.len();
            depth[start] = base_level as u32;
            queue.clear();
            queue.push(start);
            let mut head = 0usize;
            while head < queue.len() {
                let u = queue[head];
                head += 1;
                let lv = depth[u] as usize;
                if levels.len() <= lv {
                    levels.resize_with(lv + 1, Vec::new);
                }
                levels[lv].push(u);
                for &v in &adj[u] {
                    if depth[v] == u32::MAX {
                        depth[v] = (lv + 1) as u32;
                        queue.push(v);
                    }
                }
            }
        }

        for (lv, rows) in levels.iter().enumerate() {
            let half = (rows.len().saturating_sub(1) as f64) * 0.5;
            for (i, &row) in rows.iter().enumerate() {
                self.x[row] = self.opts.origin.0 + (i as f64 - half) * self.opts.node_spacing;
                self.y[row] = self.opts.origin.1 + lv as f64 * self.opts.level_spacing;
            }
        }

        self.settled = true;
        LayoutStatus::Completed(LayoutOutput {
            graph_id: self.snap.graph_id,
            revision: self.snap.revision,
            request_id: 0,
            nodes: self.snap.nodes.clone(),
            x: self.x.clone(),
            y: self.y.clone(),
        })
    }

    fn preview_positions(&self) -> (&[f64], &[f64]) {
        (&self.x, &self.y)
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.x = Vec::new();
        self.y = Vec::new();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn progress(&self) -> LayoutProgress {
        LayoutProgress {
            step: u32::from(self.settled),
            max_steps: 1,
            fraction: if self.settled { 1.0 } else { 0.0 },
            settled: self.settled,
        }
    }
}

// =========================================================================
// 4. Deterministic Non-Compound CoSE (Exact + Barnes–Hut)
// =========================================================================

/// Repulsion strategy for [`CoseLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoseMode {
    /// Exact `O(n²)` pairwise repulsion matching Cytoscape.js 3.35.1 non-compound `cose`
    /// bit-for-bit on small fixtures (`n <= max_exact_nodes`).
    Exact {
        /// Maximum node count permitted for exact O(n²) repulsion (default `500`).
        max_exact_nodes: usize,
    },
    /// Quadtree Barnes–Hut repulsion (`O(n log n)`) with opening parameter `theta` (e.g. `0.8`).
    BarnesHut {
        /// Barnes–Hut opening criterion (`size / distance < theta`).
        theta: f64,
    },
}

impl Default for CoseMode {
    fn default() -> Self {
        Self::BarnesHut { theta: 0.8 }
    }
}

/// Options for deterministic non-compound [`CoseLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoseOptions {
    /// Maximum iterations (default `200`).
    pub num_iter: u32,
    /// Bounding width used by gravity and component packing (default `600.0`).
    pub client_w: f64,
    /// Bounding height used by gravity and component packing (default `400.0`).
    pub client_h: f64,
    /// Assumed node box width/height in model units (default `30.0`, matching Cytoscape.js).
    pub node_size: f64,
    /// Pairwise node repulsion constant (default `2048.0`).
    pub node_repulsion: f64,
    /// Extra overlap repulsion factor (default `4.0`).
    pub node_overlap: f64,
    /// Ideal edge length (default `32.0`).
    pub ideal_edge_length: f64,
    /// Edge elasticity denominator (default `32.0`).
    pub edge_elasticity: f64,
    /// Gravity pull toward centre (default `1.0`).
    pub gravity: f64,
    /// Initial cooling temperature (default `1000.0`).
    pub initial_temp: f64,
    /// Multiplicative cooling factor per step (default `0.99`).
    pub cooling: f64,
    /// Stop early when `temperature < min_temp` (default `1.0`).
    pub min_temp: f64,
    /// Gap between packed disconnected components (default `40.0`).
    pub component_spacing: f64,
    /// Exact vs. Barnes–Hut repulsion mode.
    pub mode: CoseMode,
    /// Deterministic PRNG seed used only when a node lacks an initial position.
    pub seed: u64,
}

impl Default for CoseOptions {
    fn default() -> Self {
        Self {
            num_iter: 200,
            client_w: 600.0,
            client_h: 400.0,
            node_size: 30.0,
            node_repulsion: 2048.0,
            node_overlap: 4.0,
            ideal_edge_length: 32.0,
            edge_elasticity: 32.0,
            gravity: 1.0,
            initial_temp: 1000.0,
            cooling: 0.99,
            min_temp: 1.0,
            component_spacing: 40.0,
            mode: CoseMode::BarnesHut { theta: 0.8 },
            seed: 42,
        }
    }
}

/// Deterministic non-compound CoSE layout supporting both exact Cytoscape.js
/// reference parity on small fixtures and Barnes–Hut acceleration on larger graphs.
pub struct CoseLayout {
    snap: LayoutSnapshot,
    opts: CoseOptions,
    px: Vec<f64>,
    py: Vec<f64>,
    ox: Vec<f64>,
    oy: Vec<f64>,
    min_x: Vec<f64>,
    max_x: Vec<f64>,
    min_y: Vec<f64>,
    max_y: Vec<f64>,
    cmpt: Vec<u32>,
    quad: CoseQuad,
    stack: Vec<u32>,
    temperature: f64,
    step: u32,
    cancelled: bool,
    settled: bool,
}

impl CoseLayout {
    /// Creates a new non-compound CoSE job. Rejects `CoseMode::Exact` if `node_count > max_exact_nodes`.
    pub fn new(view: GraphRead<'_>, opts: CoseOptions) -> Result<Self, GraphError> {
        let snap = LayoutSnapshot::from_graph(view);
        let n = snap.node_count();
        if let CoseMode::Exact { max_exact_nodes } = opts.mode
            && n > max_exact_nodes
        {
            return Err(GraphError::InvalidEdit {
                message: format!(
                    "CoseMode::Exact is bounded to <= {max_exact_nodes} nodes (got {n}); use CoseMode::BarnesHut or ForceLayout"
                ),
            });
        }
        let mut px = snap.x.clone();
        let mut py = snap.y.clone();
        let mut rng = opts.seed ^ 0x9e37_79b9_7f4a_7c15;
        for i in 0..n {
            if !snap.has_position[i] {
                px[i] = next_unit_f64(&mut rng) * opts.client_w;
                py[i] = next_unit_f64(&mut rng) * opts.client_h;
            }
        }
        let w = opts.node_size;
        let h = opts.node_size;
        let mut min_x = vec![0.0; n];
        let mut max_x = vec![0.0; n];
        let mut min_y = vec![0.0; n];
        let mut max_y = vec![0.0; n];
        for i in 0..n {
            min_x[i] = px[i] - w * 0.5;
            max_x[i] = px[i] + w * 0.5;
            min_y[i] = py[i] - h * 0.5;
            max_y[i] = py[i] + h * 0.5;
        }
        let cmpt = connected_components(n, &snap.src, &snap.dst);
        Ok(Self {
            snap,
            opts,
            px,
            py,
            ox: vec![0.0; n],
            oy: vec![0.0; n],
            min_x,
            max_x,
            min_y,
            max_y,
            cmpt,
            quad: CoseQuad::new(),
            stack: Vec::new(),
            temperature: opts.initial_temp,
            step: 0,
            cancelled: false,
            settled: n == 0,
        })
    }

    #[inline]
    fn overlap(&self, a: usize, b: usize, dx: f64, dy: f64) -> f64 {
        let ox = if dx > 0.0 {
            self.max_x[a] - self.min_x[b]
        } else {
            self.max_x[b] - self.min_x[a]
        };
        let oy = if dy > 0.0 {
            self.max_y[a] - self.min_y[b]
        } else {
            self.max_y[b] - self.min_y[a]
        };
        if ox >= 0.0 && oy >= 0.0 {
            (ox * ox + oy * oy).sqrt()
        } else {
            0.0
        }
    }

    #[inline]
    fn pair_force(&self, a: usize, b: usize) -> (f64, f64) {
        let mut dx = self.px[b] - self.px[a];
        let mut dy = self.py[b] - self.py[a];
        if dx == 0.0 && dy == 0.0 {
            dx = 0.5;
            dy = 0.5;
        }
        let overlap = self.overlap(a, b, dx, dy);
        if overlap > 0.0 {
            let force = self.opts.node_overlap * overlap;
            let dist = (dx * dx + dy * dy).sqrt();
            (force * dx / dist, force * dy / dist)
        } else {
            let s = self.opts.node_size;
            let (x1, y1) = cose_clip(self.px[a], self.py[a], s, s, dx, dy);
            let (x2, y2) = cose_clip(self.px[b], self.py[b], s, s, -dx, -dy);
            let ddx = x2 - x1;
            let ddy = y2 - y1;
            let dsq = (ddx * ddx + ddy * ddy).max(1e-6);
            let dist = dsq.sqrt();
            let force = (self.opts.node_repulsion + self.opts.node_repulsion) / dsq;
            (force * ddx / dist, force * ddy / dist)
        }
    }

    fn step_once(&mut self) {
        let n = self.px.len();
        match self.opts.mode {
            CoseMode::Exact { .. } => {
                for a in 0..n {
                    for b in a + 1..n {
                        if self.cmpt[a] != self.cmpt[b] {
                            continue;
                        }
                        let (fx, fy) = self.pair_force(a, b);
                        self.ox[a] -= fx;
                        self.oy[a] -= fy;
                        self.ox[b] += fx;
                        self.oy[b] += fy;
                    }
                }
            }
            CoseMode::BarnesHut { theta } => {
                let theta2 = theta * theta;
                self.quad.build(&self.px, &self.py);
                let w = self.opts.node_size;
                let rep2 = self.opts.node_repulsion + self.opts.node_repulsion;
                for a in 0..n {
                    let (ax, ay) = (self.px[a], self.py[a]);
                    let (mut fx, mut fy) = (0.0, 0.0);
                    self.stack.clear();
                    self.stack.push(0);
                    while let Some(c_u32) = self.stack.pop() {
                        let c = c_u32 as usize;
                        if self.quad.count[c] == 0 {
                            continue;
                        }
                        let dx = self.quad.mx[c] - ax;
                        let dy = self.quad.my[c] - ay;
                        let d2 = dx * dx + dy * dy;
                        let size = 2.0 * self.quad.half[c];
                        if self.quad.child[c] != 0 && size * size < theta2 * d2 {
                            let d = d2.sqrt();
                            let dc = (d - w).max(w * 0.5);
                            let f = self.quad.count[c] as f64 * rep2 / (dc * dc);
                            fx -= f * dx / d;
                            fy -= f * dy / d;
                        } else if self.quad.child[c] != 0 {
                            for k in 0..4 {
                                self.stack.push(self.quad.child[c] + k);
                            }
                        } else {
                            let lo = self.quad.lo[c] as usize;
                            let hi = self.quad.hi[c] as usize;
                            for idx in lo..hi {
                                let b = self.quad.order[idx] as usize;
                                if b == a || self.cmpt[a] != self.cmpt[b] {
                                    continue;
                                }
                                let (pfx, pfy) = self.pair_force(a, b);
                                fx -= pfx;
                                fy -= pfy;
                            }
                        }
                    }
                    self.ox[a] += fx;
                    self.oy[a] += fy;
                }
            }
        }

        // Edge springs
        let sz = self.opts.node_size;
        for (&s_u32, &t_u32) in self.snap.src.iter().zip(&self.snap.dst) {
            let (s, t) = (s_u32 as usize, t_u32 as usize);
            let dx = self.px[t] - self.px[s];
            let dy = self.py[t] - self.py[s];
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            let (x1, y1) = cose_clip(self.px[s], self.py[s], sz, sz, dx, dy);
            let (x2, y2) = cose_clip(self.px[t], self.py[t], sz, sz, -dx, -dy);
            let lx = x2 - x1;
            let ly = y2 - y1;
            let l = (lx * lx + ly * ly).sqrt();
            let d = self.opts.ideal_edge_length - l;
            let force = d * d / self.opts.edge_elasticity;
            let (fx, fy) = if l != 0.0 {
                (force * lx / l, force * ly / l)
            } else {
                (0.0, 0.0)
            };
            self.ox[s] += fx;
            self.oy[s] += fy;
            self.ox[t] -= fx;
            self.oy[t] -= fy;
        }

        // Gravity (matching Cytoscape.js 3.35.1 cose.mjs)
        if self.opts.gravity != 0.0 {
            let cx = self.opts.client_h * 0.5;
            let cy = self.opts.client_w * 0.5;
            for i in 0..n {
                let dx = cx - self.px[i];
                let dy = cy - self.py[i];
                let d = (dx * dx + dy * dy).sqrt();
                if d > 1.0 {
                    self.ox[i] += self.opts.gravity * dx / d;
                    self.oy[i] += self.opts.gravity * dy / d;
                }
            }
        }

        // Integrate clamped by temperature
        let temp = self.temperature;
        for i in 0..n {
            let (fx, fy) = (self.ox[i], self.oy[i]);
            let f = (fx * fx + fy * fy).sqrt();
            let (mx, my) = if f > temp {
                (temp * fx / f, temp * fy / f)
            } else {
                (fx, fy)
            };
            self.px[i] += mx;
            self.py[i] += my;
            self.ox[i] = 0.0;
            self.oy[i] = 0.0;
            self.min_x[i] = self.px[i] - sz;
            self.max_x[i] = self.px[i] + sz;
            self.min_y[i] = self.py[i] - sz;
            self.max_y[i] = self.py[i] + sz;
        }

        self.temperature *= self.opts.cooling;
        self.step += 1;
    }

    fn separate_components(&mut self) {
        let ncmpt = self.cmpt.iter().map(|&c| c as usize + 1).max().unwrap_or(0);
        if ncmpt <= 1 {
            return;
        }
        struct Comp {
            nodes: Vec<usize>,
            x1: f64,
            x2: f64,
            y1: f64,
            y2: f64,
            w: f64,
            h: f64,
        }
        let mut cs: Vec<Comp> = (0..ncmpt)
            .map(|_| Comp {
                nodes: Vec::new(),
                x1: f64::INFINITY,
                x2: f64::NEG_INFINITY,
                y1: f64::INFINITY,
                y2: f64::NEG_INFINITY,
                w: 0.0,
                h: 0.0,
            })
            .collect();
        for (i, &cid) in self.cmpt.iter().enumerate() {
            cs[cid as usize].nodes.push(i);
        }
        let half = self.opts.node_size * 0.5;
        let mut total_a = 0.0;
        for c in &mut cs {
            for &i in &c.nodes {
                c.x1 = c.x1.min(self.px[i] - half);
                c.x2 = c.x2.max(self.px[i] + half);
                c.y1 = c.y1.min(self.py[i] - half);
                c.y2 = c.y2.max(self.py[i] + half);
            }
            c.w = (c.x2 - c.x1).max(1.0);
            c.h = (c.y2 - c.y1).max(1.0);
            total_a += c.w * c.h;
        }
        cs.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
        let (mut x, mut y, mut used_w, mut row_h) = (0.0, 0.0, 0.0, 0.0f64);
        let max_row_w = total_a.sqrt() * self.opts.client_w / self.opts.client_h.max(1.0);
        for c in &cs {
            for &i in &c.nodes {
                self.px[i] += x - c.x1;
                self.py[i] += y - c.y1;
            }
            x += c.w + self.opts.component_spacing;
            used_w += c.w + self.opts.component_spacing;
            row_h = row_h.max(c.h);
            if used_w > max_row_w {
                y += row_h + self.opts.component_spacing;
                x = 0.0;
                used_w = 0.0;
                row_h = 0.0;
            }
        }
    }
}

impl LayoutJob for CoseLayout {
    fn name(&self) -> &'static str {
        match self.opts.mode {
            CoseMode::Exact { .. } => "cose-exact",
            CoseMode::BarnesHut { .. } => "cose-barnes-hut",
        }
    }

    fn step_budget(&mut self, max_steps: u32) -> LayoutStatus {
        if self.cancelled {
            return LayoutStatus::Cancelled;
        }
        let steps = max_steps.max(1);
        for _ in 0..steps {
            if self.settled || self.step >= self.opts.num_iter || self.temperature < self.opts.min_temp {
                break;
            }
            self.step_once();
        }
        if !self.settled && (self.step >= self.opts.num_iter || self.temperature < self.opts.min_temp) {
            self.separate_components();
            self.settled = true;
        }
        if self.settled {
            LayoutStatus::Completed(LayoutOutput {
                graph_id: self.snap.graph_id,
                revision: self.snap.revision,
                request_id: 0,
                nodes: self.snap.nodes.clone(),
                x: self.px.clone(),
                y: self.py.clone(),
            })
        } else {
            LayoutStatus::InProgress(self.progress())
        }
    }

    fn preview_positions(&self) -> (&[f64], &[f64]) {
        (&self.px, &self.py)
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.px = Vec::new();
        self.py = Vec::new();
        self.ox = Vec::new();
        self.oy = Vec::new();
        self.min_x = Vec::new();
        self.max_x = Vec::new();
        self.min_y = Vec::new();
        self.max_y = Vec::new();
        self.stack = Vec::new();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn progress(&self) -> LayoutProgress {
        LayoutProgress {
            step: self.step,
            max_steps: self.opts.num_iter,
            fraction: if self.settled {
                1.0
            } else {
                (self.step as f64 / self.opts.num_iter.max(1) as f64).min(1.0)
            },
            settled: self.settled,
        }
    }
}

#[inline]
fn cose_clip(x: f64, y: f64, w: f64, h: f64, dx: f64, dy: f64) -> (f64, f64) {
    let hh = if h != 0.0 { h } else { 1.0 };
    let ww = if w != 0.0 { w } else { 1.0 };
    if dx == 0.0 {
        return (x, y + hh * 0.5);
    }
    let dir_slope = dy / dx;
    let node_slope = hh / ww;
    if dx > 0.0 && -node_slope <= dir_slope && dir_slope <= node_slope {
        return (x + ww * 0.5, y + ww * dy * 0.5 / dx);
    }
    if dx < 0.0 && -node_slope <= dir_slope && dir_slope <= node_slope {
        return (x - ww * 0.5, y - ww * dy * 0.5 / dx);
    }
    if dy > 0.0 {
        return (x + hh * dx * 0.5 / dy, y + hh * 0.5);
    }
    (x - hh * dx * 0.5 / dy, y - hh * 0.5)
}

struct CoseQuad {
    cx: Vec<f64>,
    cy: Vec<f64>,
    half: Vec<f64>,
    mx: Vec<f64>,
    my: Vec<f64>,
    count: Vec<u32>,
    child: Vec<u32>,
    lo: Vec<u32>,
    hi: Vec<u32>,
    order: Vec<u32>,
    scratch: Vec<u32>,
}

impl CoseQuad {
    fn new() -> Self {
        Self {
            cx: Vec::new(),
            cy: Vec::new(),
            half: Vec::new(),
            mx: Vec::new(),
            my: Vec::new(),
            count: Vec::new(),
            child: Vec::new(),
            lo: Vec::new(),
            hi: Vec::new(),
            order: Vec::new(),
            scratch: Vec::new(),
        }
    }

    fn build(&mut self, px: &[f64], py: &[f64]) {
        const LEAF: usize = 8;
        let n = px.len();
        self.cx.clear();
        self.cy.clear();
        self.half.clear();
        self.mx.clear();
        self.my.clear();
        self.count.clear();
        self.child.clear();
        self.lo.clear();
        self.hi.clear();
        self.order.clear();
        self.order.extend(0..n as u32);
        self.scratch.resize(n, 0);
        if n == 0 {
            return;
        }
        let (mut x0, mut x1, mut y0, mut y1) =
            (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for i in 0..n {
            x0 = x0.min(px[i]);
            x1 = x1.max(px[i]);
            y0 = y0.min(py[i]);
            y1 = y1.max(py[i]);
        }
        let half = ((x1 - x0).max(y1 - y0) * 0.5).max(1.0) * 1.0001;
        self.push_cell((x0 + x1) * 0.5, (y0 + y1) * 0.5, half, 0, n as u32);
        let mut c = 0;
        while c < self.cx.len() {
            let (lo, hi) = (self.lo[c] as usize, self.hi[c] as usize);
            if hi > lo {
                let (mut sx, mut sy) = (0.0, 0.0);
                for &i in &self.order[lo..hi] {
                    sx += px[i as usize];
                    sy += py[i as usize];
                }
                let k = (hi - lo) as f64;
                self.mx[c] = sx / k;
                self.my[c] = sy / k;
                if hi - lo > LEAF && self.half[c] > 1e-3 {
                    let (ccx, ccy, h) = (self.cx[c], self.cy[c], self.half[c] * 0.5);
                    let mut bounds = [0usize; 5];
                    let mut w = lo;
                    for q in 0..4 {
                        bounds[q] = w;
                        for &i in &self.order[lo..hi] {
                            let qi = usize::from(px[i as usize] >= ccx)
                                + 2 * usize::from(py[i as usize] >= ccy);
                            if qi == q {
                                self.scratch[w] = i;
                                w += 1;
                            }
                        }
                    }
                    bounds[4] = hi;
                    self.order[lo..hi].copy_from_slice(&self.scratch[lo..hi]);
                    let first = self.cx.len() as u32;
                    self.child[c] = first;
                    for q in 0..4 {
                        let qx = if q & 1 == 1 { ccx + h } else { ccx - h };
                        let qy = if q & 2 == 2 { ccy + h } else { ccy - h };
                        self.push_cell(qx, qy, h, bounds[q] as u32, bounds[q + 1] as u32);
                    }
                }
            }
            c += 1;
        }
    }

    fn push_cell(&mut self, cx: f64, cy: f64, half: f64, lo: u32, hi: u32) {
        self.cx.push(cx);
        self.cy.push(cy);
        self.half.push(half);
        self.mx.push(0.0);
        self.my.push(0.0);
        self.count.push(hi - lo);
        self.child.push(0);
        self.lo.push(lo);
        self.hi.push(hi);
    }
}

// =========================================================================
// 5. Force Layout (Boxer-style radial BFS start + Barnes–Hut + springs)
// =========================================================================

/// Options for Boxer-style [`ForceLayout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForceOptions {
    /// Maximum cooling steps (`0` = automatic: 300 / 150 / 100 by graph size).
    pub max_steps: u32,
    /// Barnes–Hut opening parameter `theta` (default `0.9`).
    pub theta: f64,
    /// Use existing node positions with gentle cooling (`alpha = 0.3`) instead of radial BFS start.
    pub warm_start: bool,
}

impl Default for ForceOptions {
    fn default() -> Self {
        Self {
            max_steps: 0,
            theta: 0.9,
            warm_start: false,
        }
    }
}

/// Boxer-style force-directed layout: radial BFS-tree start per component,
/// degree-weighted springs, Barnes–Hut quadtree repulsion, weak gravity,
/// cooling `alpha`, and optional pinned nodes.
pub struct ForceLayout {
    snap: LayoutSnapshot,
    x: Vec<f64>,
    y: Vec<f64>,
    vx: Vec<f64>,
    vy: Vec<f64>,
    pinned: Vec<bool>,
    adj_off: Vec<u32>,
    adj_to: Vec<u32>,
    adj_w: Vec<f64>,
    distance: f64,
    charge: f64,
    theta: f64,
    alpha: f64,
    decay: f64,
    step: u32,
    max_steps: u32,
    quad: CoseQuad,
    stack: Vec<u32>,
    cancelled: bool,
    settled: bool,
}

impl ForceLayout {
    /// Creates a new Boxer-style force layout job from `view`.
    pub fn new(view: GraphRead<'_>, opts: ForceOptions) -> Self {
        let snap = LayoutSnapshot::from_graph(view);
        let n = snap.node_count();
        let scale: f64 = if n <= 100 {
            2.2
        } else if n <= 1_000 {
            1.5
        } else {
            1.0
        };
        let charge = 30.0 * scale * scale;
        let gravity = 0.1;

        let mut deg = vec![0u32; n];
        for (&s, &t) in snap.src.iter().zip(&snap.dst) {
            if s != t {
                deg[s as usize] += 1;
                deg[t as usize] += 1;
            }
        }
        let mut adj_off = vec![0u32; n + 1];
        for i in 0..n {
            adj_off[i + 1] = adj_off[i] + deg[i];
        }
        let total = adj_off[n] as usize;
        let mut adj_to = vec![0u32; total];
        let mut adj_w = vec![0.0f64; total];
        let mut cur = adj_off.clone();
        for (&s, &t) in snap.src.iter().zip(&snap.dst) {
            if s == t {
                continue;
            }
            let a = deg[s as usize].max(1) as f64;
            let b = deg[t as usize].max(1) as f64;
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

        let (x, y) = if opts.warm_start && snap.has_position.iter().all(|&p| p) {
            (snap.x.clone(), snap.y.clone())
        } else {
            radial_bfs_start(n, &adj_off, &adj_to, (charge / gravity).sqrt())
        };
        let max_steps = if opts.max_steps > 0 {
            opts.max_steps
        } else if n > 30_000 {
            100
        } else if n > 5_000 {
            150
        } else {
            300
        };
        let alpha_min = 0.001f64;
        let decay = 1.0 - alpha_min.powf(1.0 / max_steps.max(1) as f64);

        Self {
            snap,
            x,
            y,
            vx: vec![0.0; n],
            vy: vec![0.0; n],
            pinned: vec![false; n],
            adj_off,
            adj_to,
            adj_w,
            distance: 30.0 * scale,
            charge,
            theta: opts.theta.max(0.2),
            alpha: if opts.warm_start { 0.3 } else { 1.0 },
            decay,
            step: 0,
            max_steps,
            quad: CoseQuad::new(),
            stack: Vec::new(),
            cancelled: false,
            settled: n == 0,
        }
    }

    /// Pins a node at `(x, y)` so subsequent force steps keep it fixed.
    pub fn pin_node(&mut self, node: NodeId, x: f64, y: f64) {
        if let Some(row) = self.snap.nodes.iter().position(|&h| h == node) {
            self.pinned[row] = true;
            self.x[row] = x;
            self.y[row] = y;
            self.vx[row] = 0.0;
            self.vy[row] = 0.0;
        }
    }

    fn step_once(&mut self) {
        const GRAVITY: f64 = 0.1;
        const FRICTION: f64 = 0.6;
        let n = self.x.len();
        self.alpha += (0.0 - self.alpha) * self.decay;

        // 1. Predicted positions for spring pull (Boxer/d3-force).
        let mut pred_x = Vec::with_capacity(n);
        let mut pred_y = Vec::with_capacity(n);
        for i in 0..n {
            pred_x.push(self.x[i] + self.vx[i]);
            pred_y.push(self.y[i] + self.vy[i]);
        }
        let mut sx = vec![0.0f64; n];
        let mut sy = vec![0.0f64; n];
        for u in 0..n {
            let (ux, uy) = (pred_x[u], pred_y[u]);
            let (mut fx, mut fy) = (0.0, 0.0);
            for k in self.adj_off[u] as usize..self.adj_off[u + 1] as usize {
                let v = self.adj_to[k] as usize;
                let mut dx = pred_x[v] - ux;
                let mut dy = pred_y[v] - uy;
                let d2 = dx * dx + dy * dy;
                if d2 < 1e-12 {
                    let angle = (u.wrapping_mul(31) ^ v) as f64 * 2.399_963_229_728_653;
                    dx = 1e-3 * angle.cos();
                    dy = 1e-3 * angle.sin();
                }
                let d = (dx * dx + dy * dy).sqrt().max(1e-6);
                let l = (d - self.distance) / d * self.alpha * self.adj_w[k];
                fx += dx * l;
                fy += dy * l;
            }
            sx[u] = fx;
            sy[u] = fy;
        }

        // 2. Barnes–Hut quadtree repulsion.
        self.quad.build(&self.x, &self.y);
        let theta2 = self.theta * self.theta;
        let force_scale = -self.charge * self.alpha;
        let grav = self.alpha * GRAVITY;
        for a in 0..n {
            if self.pinned[a] {
                self.vx[a] = 0.0;
                self.vy[a] = 0.0;
                continue;
            }
            let (ax, ay) = (self.x[a], self.y[a]);
            let (mut rx, mut ry) = (0.0, 0.0);
            self.stack.clear();
            self.stack.push(0);
            while let Some(c_u32) = self.stack.pop() {
                let c = c_u32 as usize;
                if self.quad.count[c] == 0 {
                    continue;
                }
                let dx = self.quad.mx[c] - ax;
                let dy = self.quad.my[c] - ay;
                let d2 = dx * dx + dy * dy;
                let size = 2.0 * self.quad.half[c];
                if self.quad.child[c] != 0 && size * size < theta2 * d2 {
                    let inv = self.quad.count[c] as f64 / d2.max(1.0);
                    rx += dx * inv;
                    ry += dy * inv;
                } else if self.quad.child[c] != 0 {
                    for k in 0..4 {
                        self.stack.push(self.quad.child[c] + k);
                    }
                } else {
                    let lo = self.quad.lo[c] as usize;
                    let hi = self.quad.hi[c] as usize;
                    for idx in lo..hi {
                        let b = self.quad.order[idx] as usize;
                        if b == a {
                            continue;
                        }
                        let mut bdx = self.x[b] - ax;
                        let mut bdy = self.y[b] - ay;
                        let mut bd2 = bdx * bdx + bdy * bdy;
                        if bd2 < 1e-6 {
                            let angle = (a.wrapping_mul(17) ^ b) as f64 * 2.399_963_229_728_653;
                            bdx = 1e-2 * angle.cos();
                            bdy = 1e-2 * angle.sin();
                            bd2 = 1e-4;
                        }
                        let inv = 1.0 / bd2.max(1.0);
                        rx += bdx * inv;
                        ry += bdy * inv;
                    }
                }
            }
            self.vx[a] = (self.vx[a] + sx[a] + rx * force_scale - ax * grav) * FRICTION;
            self.vy[a] = (self.vy[a] + sy[a] + ry * force_scale - ay * grav) * FRICTION;
        }
        for i in 0..n {
            if !self.pinned[i] {
                self.x[i] += self.vx[i];
                self.y[i] += self.vy[i];
            }
        }
        self.step += 1;
    }
}

impl LayoutJob for ForceLayout {
    fn name(&self) -> &'static str {
        "force"
    }

    fn step_budget(&mut self, max_steps: u32) -> LayoutStatus {
        if self.cancelled {
            return LayoutStatus::Cancelled;
        }
        let steps = max_steps.max(1);
        for _ in 0..steps {
            if self.settled || self.step >= self.max_steps || self.alpha < 0.001 {
                break;
            }
            self.step_once();
        }
        if self.step >= self.max_steps || self.alpha < 0.001 {
            self.settled = true;
        }
        if self.settled {
            LayoutStatus::Completed(LayoutOutput {
                graph_id: self.snap.graph_id,
                revision: self.snap.revision,
                request_id: 0,
                nodes: self.snap.nodes.clone(),
                x: self.x.clone(),
                y: self.y.clone(),
            })
        } else {
            LayoutStatus::InProgress(self.progress())
        }
    }

    fn preview_positions(&self) -> (&[f64], &[f64]) {
        (&self.x, &self.y)
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.x = Vec::new();
        self.y = Vec::new();
        self.vx = Vec::new();
        self.vy = Vec::new();
        self.stack = Vec::new();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn progress(&self) -> LayoutProgress {
        LayoutProgress {
            step: self.step,
            max_steps: self.max_steps,
            fraction: if self.settled {
                1.0
            } else {
                (self.step as f64 / self.max_steps.max(1) as f64).min(1.0)
            },
            settled: self.settled,
        }
    }
}

/// Boxer-style radial BFS tree initialization per connected component.
fn radial_bfs_start(n: usize, adj_off: &[u32], adj_to: &[u32], spacing: f64) -> (Vec<f64>, Vec<f64>) {
    const GOLDEN: f64 = 2.399_963_229_728_653;
    let mut x = vec![0.0f64; n];
    let mut y = vec![0.0f64; n];
    let mut visited = vec![false; n];
    let mut comp_idx = 0usize;
    let mut queue = Vec::new();

    for start in 0..n {
        if visited[start] {
            continue;
        }
        // Gather component and pick highest-degree node as hub.
        queue.clear();
        queue.push(start);
        visited[start] = true;
        let mut head = 0usize;
        let mut hub = start;
        let mut hub_deg = adj_off[start + 1] - adj_off[start];
        while head < queue.len() {
            let u = queue[head];
            head += 1;
            let d = adj_off[u + 1] - adj_off[u];
            if d > hub_deg {
                hub = u;
                hub_deg = d;
            }
            for k in adj_off[u] as usize..adj_off[u + 1] as usize {
                let v = adj_to[k] as usize;
                if !visited[v] {
                    visited[v] = true;
                    queue.push(v);
                }
            }
        }
        let comp_angle = comp_idx as f64 * GOLDEN;
        let comp_r = if comp_idx == 0 {
            0.0
        } else {
            spacing * (comp_idx as f64).sqrt() * 2.5
        };
        let cx = comp_r * comp_angle.cos();
        let cy = comp_r * comp_angle.sin();
        comp_idx += 1;

        if queue.len() == 1 {
            x[hub] = cx;
            y[hub] = cy;
            continue;
        }

        // BFS from hub to assign radial rings by hop distance.
        let mut depth = vec![u32::MAX; n];
        let mut bfs = Vec::with_capacity(queue.len());
        depth[hub] = 0;
        bfs.push(hub);
        let mut h = 0usize;
        let mut max_d = 0u32;
        while h < bfs.len() {
            let u = bfs[h];
            h += 1;
            let du = depth[u];
            max_d = max_d.max(du);
            for k in adj_off[u] as usize..adj_off[u + 1] as usize {
                let v = adj_to[k] as usize;
                if depth[v] == u32::MAX {
                    depth[v] = du + 1;
                    bfs.push(v);
                }
            }
        }
        let mut ring_counts = vec![0usize; max_d as usize + 1];
        for &u in &bfs {
            ring_counts[depth[u] as usize] += 1;
        }
        let mut ring_seen = vec![0usize; max_d as usize + 1];
        for &u in &bfs {
            let d = depth[u] as usize;
            if d == 0 {
                x[u] = cx;
                y[u] = cy;
            } else {
                let idx = ring_seen[d];
                ring_seen[d] += 1;
                let count = ring_counts[d].max(1);
                let angle = core::f64::consts::TAU * (idx as f64 / count as f64) + d as f64 * 0.37;
                let r = spacing * d as f64 * 0.85;
                x[u] = cx + r * angle.cos();
                y[u] = cy + r * angle.sin();
            }
        }
    }
    (x, y)
}

// =========================================================================
// Layout Quality Metrics
// =========================================================================

/// Objective layout quality measurements for comparing layouts across sizes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutQualityMetrics {
    /// Number of distinct node pairs whose centres are closer than `node_diameter`.
    pub overlap_pairs: usize,
    /// Minimum non-loop edge length.
    pub edge_length_min: f64,
    /// Mean non-loop edge length.
    pub edge_length_mean: f64,
    /// Median non-loop edge length.
    pub edge_length_median: f64,
    /// 95th-percentile non-loop edge length.
    pub edge_length_p95: f64,
    /// Maximum non-loop edge length.
    pub edge_length_max: f64,
    /// Ratio of mean edge length to mean distance between deterministic random node pairs
    /// (lower means linked neighbours cluster tightly relative to graph diameter).
    pub edge_to_random_pair_ratio: f64,
    /// Root-mean-square displacement relative to `prev_pos` (stability measure).
    pub rms_displacement: Option<f64>,
}

/// Evaluates overlap count, edge length distribution, neighbour proximity ratio,
/// and stability for candidate positions `(x, y)` on `view`.
pub fn measure_layout_quality(
    view: GraphRead<'_>,
    x: &[f64],
    y: &[f64],
    node_diameter: f64,
    prev_pos: Option<(&[f64], &[f64])>,
) -> LayoutQualityMetrics {
    let n = view.node_count();
    let src = view.sources();
    let dst = view.targets();

    // 1. Edge length distribution (non-loop edges).
    let mut lengths: Vec<f64> = Vec::with_capacity(src.len());
    for (&s, &t) in src.iter().zip(dst) {
        if s == t {
            continue;
        }
        let (s, t) = (s as usize, t as usize);
        let dx = x[t] - x[s];
        let dy = y[t] - y[s];
        lengths.push((dx * dx + dy * dy).sqrt());
    }
    lengths.sort_by(f64::total_cmp);
    let (edge_length_min, edge_length_mean, edge_length_median, edge_length_p95, edge_length_max) =
        if lengths.is_empty() {
            (0.0, 0.0, 0.0, 0.0, 0.0)
        } else {
            let sum: f64 = lengths.iter().sum();
            let mean = sum / lengths.len() as f64;
            let med = lengths[lengths.len() / 2];
            let p95 = lengths[((lengths.len() - 1) * 95) / 100];
            (lengths[0], mean, med, p95, *lengths.last().unwrap())
        };

    // 2. Overlap count (spatial hash for large graphs, exact pair scan for n <= 500).
    let d2_min = node_diameter * node_diameter;
    let overlap_pairs = if n <= 500 {
        let mut count = 0usize;
        for i in 0..n {
            for j in i + 1..n {
                let dx = x[j] - x[i];
                let dy = y[j] - y[i];
                if dx * dx + dy * dy < d2_min {
                    count += 1;
                }
            }
        }
        count
    } else {
        let cell = node_diameter.max(1.0);
        let mut buckets: std::collections::HashMap<(i64, i64), Vec<usize>> =
            std::collections::HashMap::with_capacity(n);
        for i in 0..n {
            let cx = (x[i] / cell).floor() as i64;
            let cy = (y[i] / cell).floor() as i64;
            buckets.entry((cx, cy)).or_default().push(i);
        }
        let mut count = 0usize;
        for (&(cx, cy), nodes) in &buckets {
            for dx_c in 0..=1i64 {
                for dy_c in -1..=1i64 {
                    if dx_c == 0 && dy_c < 0 {
                        continue;
                    }
                    let Some(other) = buckets.get(&(cx + dx_c, cy + dy_c)) else {
                        continue;
                    };
                    let same_cell = dx_c == 0 && dy_c == 0;
                    for (idx_a, &a) in nodes.iter().enumerate() {
                        let start_b = if same_cell { idx_a + 1 } else { 0 };
                        for &b in &other[start_b..] {
                            let dx = x[b] - x[a];
                            let dy = y[b] - y[a];
                            if dx * dx + dy * dy < d2_min {
                                count += 1;
                            }
                        }
                    }
                }
            }
        }
        count
    };

    // 3. Mean distance between deterministic sampled random node pairs.
    let mut rng = 0x517c_c1b7_2722_0a95u64;
    let samples = 512usize.min(n * n);
    let mut rand_sum = 0.0f64;
    let mut rand_count = 0usize;
    if n >= 2 {
        for _ in 0..samples {
            let a = (splitmix64(&mut rng) as usize) % n;
            let b = (splitmix64(&mut rng) as usize) % n;
            if a == b {
                continue;
            }
            let dx = x[b] - x[a];
            let dy = y[b] - y[a];
            rand_sum += (dx * dx + dy * dy).sqrt();
            rand_count += 1;
        }
    }
    let rand_mean = if rand_count > 0 {
        rand_sum / rand_count as f64
    } else {
        0.0
    };
    let edge_to_random_pair_ratio = if rand_mean > 1e-9 {
        edge_length_mean / rand_mean
    } else {
        0.0
    };

    // 4. Stability (RMS displacement).
    let rms_displacement = prev_pos.map(|(px, py)| {
        if n == 0 {
            return 0.0;
        }
        let sum_sq: f64 = (0..n)
            .map(|i| {
                let dx = x[i] - px[i];
                let dy = y[i] - py[i];
                dx * dx + dy * dy
            })
            .sum();
        (sum_sq / n as f64).sqrt()
    });

    LayoutQualityMetrics {
        overlap_pairs,
        edge_length_min,
        edge_length_mean,
        edge_length_median,
        edge_length_p95,
        edge_length_max,
        edge_to_random_pair_ratio,
        rms_displacement,
    }
}

fn connected_components(n: usize, src: &[u32], dst: &[u32]) -> Vec<u32> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (&s, &t) in src.iter().zip(dst) {
        let (s, t) = (s as usize, t as usize);
        if s != t {
            adj[s].push(t);
            adj[t].push(s);
        }
    }
    let mut comp = vec![u32::MAX; n];
    let mut next = 0u32;
    let mut stack = Vec::new();
    for s in 0..n {
        if comp[s] != u32::MAX {
            continue;
        }
        comp[s] = next;
        stack.push(s);
        while let Some(v) = stack.pop() {
            for &w in &adj[v] {
                if comp[w] == u32::MAX {
                    comp[w] = next;
                    stack.push(w);
                }
            }
        }
        next += 1;
    }
    comp
}

#[inline]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[inline]
fn next_unit_f64(state: &mut u64) -> f64 {
    (splitmix64(state) >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
}
