//! Headless Rust graph core for Cytoscapers.
//!
//! `cytoscapers` provides a pure-Rust, browser-independent graph engine with:
//!
//! - **Three distinct identities**: external string IDs (unique across nodes and
//!   edges), typed generational handles ([`NodeId`], [`EdgeId`]), and internal
//!   dense row indices exposed only through borrowed [`GraphRead`] views.
//! - **Columnar storage + arbitrary data**: contiguous `x`, `y`, endpoint, and
//!   typed scalar property slices alongside full JSON-compatible [`Value`] maps
//!   that keep missing keys, `null`, and `0` distinct.
//! - **Cytoscape.js-compatible topology queries**: CSR incident edges (each
//!   self-loop stored once), degree/indegree/outdegree with explicit loop
//!   handling, ordered open/closed neighbourhoods, and unit-weight undirected or
//!   directed BFS with explicit [`Distance::Unreachable`].
//! - **Atomic edits**: [`EditBatch`] and [`NodePatch`] validate every operation
//!   before mutating state, track topology/position/data/class changes
//!   separately, compact deleted dense rows, and retire slot generations on
//!   permanent deletion.
//!
//! # Type-safe handles
//!
//! [`NodeId`] and [`EdgeId`] are distinct types; swapping them is rejected at
//! compile time:
//!
//! ```compile_fail
//! use cytoscapers::{EdgeSpec, Graph, NodeSpec};
//!
//! let mut graph = Graph::new();
//! let mut batch = graph.batch();
//! batch
//!     .add_node(NodeSpec::new("a"))
//!     .add_edge(EdgeSpec::new("e0", "a", "a"));
//! graph.commit(batch).unwrap();
//!
//! let view = graph.read();
//! let edge = view.edge_by_id("e0").unwrap();
//! // Does not compile: `degree` expects a `NodeId`, not an `EdgeId`.
//! let _ = view.degree(edge, true);
//! ```

mod algorithms;
mod columns;
pub mod compact;
mod csv;
mod edit;
mod error;
mod events;
mod extension;
mod force_sim;
mod geometry;
mod graph;
mod history;
mod hit;
mod id;
mod interaction;
#[cfg(feature = "json")]
mod io;
mod layout;
mod query;
mod render;
mod scene;
mod simd;
mod storage;
mod style;
mod stylesheet;
mod text;
mod topology;
mod value;
mod view;
mod viewport;
pub mod wire;

pub use algorithms::{
    BetweennessOptions, BetweennessResult, DijkstraResult, PageRankOptions, PageRankResult,
    WeightPolicy, WeightedDistance, betweenness_centrality, dijkstra, page_rank,
};
pub use columns::ColumnarInput;
pub use edit::{
    ChangeRecord, EdgeSpec, EditBatch, EndpointRef, NodePatch, NodePatchBuilder, NodeSpec,
};
pub use error::{EndpointRole, GraphError};
pub use events::{EventBatch, EventDispatcher, GraphEvent, SubscriptionGuard};
pub use extension::{
    GraphExtension, LINKED_EXTENSION_ABI_VERSION, PluginLayoutRequest, PluginLayoutResponse,
    PluginLimits, validate_plugin_layout_response,
};
pub use force_sim::{ForceSim, incidence};
pub use geometry::{
    ArrowShape, CurveStyle, DrawLayer, EdgeCurve, EdgeGeometry, NodeGeometry, NodeShape,
    arrow_vertices,
};
pub use graph::{Graph, GraphRead};
pub use history::{DEFAULT_HISTORY_BUDGET_BYTES, DetachOutcome, DetachedBatchKey};
pub use hit::HitGrid;
pub use id::{EdgeId, ElementId, GraphId, NodeId, Revision};
pub use interaction::{
    EditorController, InspectorSnapshot, KeyCommand, OverlayPrimitive, PointerCapture,
};
pub use layout::{
    BreadthFirstLayout, BreadthFirstOptions, CircleLayout, CircleOptions, CoseLayout, CoseMode,
    CoseOptions, ForceLayout, ForceOptions, GridLayout, GridOptions, LayoutJob, LayoutOutput,
    LayoutProgress, LayoutQualityMetrics, LayoutRunner, LayoutSnapshot, LayoutStatus,
    measure_layout_quality,
};
pub use query::{BfsResult, Distance};
pub use render::{CpuRasterizer, RenderStats};
pub use scene::{AdaptiveDetailConfig, FrameDetailStats, QualityProfile, Scene, ZoomPreviewStats};
pub use storage::ScalarColumnType;
pub use style::{CLASS_DIM, CLASS_FADED, CLASS_HOPS, ExplorerStyleState, map_color_rgb};
pub use stylesheet::{
    DEFAULT_EDGE_COLOR, DEFAULT_EDGE_WIDTH, DEFAULT_FONT_SIZE, DEFAULT_NODE_COLOR,
    DEFAULT_NODE_SIZE, DEFAULT_TEXT_COLOR, ResolvedEdgeStyle, ResolvedNodeStyle, StyleDependencies,
    StyleError, StyleStats, Stylesheet,
};
pub use text::{
    LabelCandidate, PlacedLabel, TextCacheStats, TextMetricCache, TextMetrics, measure_uncached,
    place_labels,
};
pub use value::{TypedColumnRef, Value};
pub use view::{EventOutcome, MountedView, ViewEvent, ViewHost, ViewId};
pub use viewport::Viewport;
