//! Stabilized linked Rust extension contract (`LINKED_EXTENSION_ABI_VERSION = 1`)
//! and validated snapshot/result boundary for isolated external layout plugins.

use crate::edit::ChangeRecord;
use crate::error::GraphError;
use crate::graph::{Graph, GraphRead};
use crate::id::{GraphId, NodeId, Revision};
use crate::layout::LayoutOutput;

/// Current stable ABI version for linked Rust extensions and external layout plugins.
pub const LINKED_EXTENSION_ABI_VERSION: u32 = 1;

/// Small, batch-oriented trait for linked Rust extensions compiled directly
/// alongside `cytoscapers`.
///
/// Extensions read through [`GraphRead`] and publish validated changes via
/// [`Graph::apply_patch`], [`Graph::commit`], or [`Graph::apply_layout`].
/// Dispatch happens at most once per refresh/commit (zero per-element dynamic dispatch).
pub trait GraphExtension {
    /// Human-readable extension identifier (for diagnostics and registries).
    fn name(&self) -> &'static str;

    /// Extension contract version (defaults to [`LINKED_EXTENSION_ABI_VERSION`]).
    fn abi_version(&self) -> u32 {
        LINKED_EXTENSION_ABI_VERSION
    }

    /// Runs the extension against `graph`, returning `Ok(Some(change))` if the
    /// graph was updated, or `Ok(None)` if cached state was already up to date.
    fn apply(&mut self, graph: &mut Graph) -> Result<Option<ChangeRecord>, GraphError>;
}

/// Resource limits enforced before accepting output from an external layout plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginLimits {
    /// Maximum node count accepted from a plugin (default `1_000_000`).
    pub max_nodes: usize,
    /// Maximum edge count serialized into a plugin request (default `4_000_000`).
    pub max_edges: usize,
    /// Maximum execution time allowed before host termination (default `2_000 ms`).
    pub timeout_ms: u64,
}

impl Default for PluginLimits {
    fn default() -> Self {
        Self {
            max_nodes: 1_000_000,
            max_edges: 4_000_000,
            timeout_ms: 2_000,
        }
    }
}

/// Minimal versioned input arrays transferred to an isolated zero-import layout plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginLayoutRequest {
    /// Contract ABI version (`LINKED_EXTENSION_ABI_VERSION`).
    pub abi_version: u32,
    /// Owning graph identity.
    pub graph_id: GraphId,
    /// Exact graph revision when the snapshot was taken.
    pub revision: Revision,
    /// Durable node handles in row order (`0..node_count`).
    pub nodes: Vec<NodeId>,
    /// Edge source indices (`0..node_count`).
    pub sources: Vec<u32>,
    /// Edge target indices (`0..node_count`).
    pub targets: Vec<u32>,
    /// Initial X coordinates.
    pub x: Vec<f64>,
    /// Initial Y coordinates.
    pub y: Vec<f64>,
}

impl PluginLayoutRequest {
    /// Builds a validated plugin request from `view`, enforcing `limits`.
    pub fn from_graph(view: GraphRead<'_>, limits: &PluginLimits) -> Result<Self, GraphError> {
        let n = view.node_count();
        let m = view.edge_count();
        if n > limits.max_nodes {
            return Err(GraphError::InvalidEdit {
                message: format!("plugin node limit exceeded: {n} > {}", limits.max_nodes),
            });
        }
        if m > limits.max_edges {
            return Err(GraphError::InvalidEdit {
                message: format!("plugin edge limit exceeded: {m} > {}", limits.max_edges),
            });
        }
        let nodes = (0..n)
            .map(|r| view.node_at_row(r).expect("dense row in bounds"))
            .collect();
        Ok(Self {
            abi_version: LINKED_EXTENSION_ABI_VERSION,
            graph_id: view.graph_id(),
            revision: view.revision(),
            nodes,
            sources: view.sources().to_vec(),
            targets: view.targets().to_vec(),
            x: view.x_slice().to_vec(),
            y: view.y_slice().to_vec(),
        })
    }

    /// Total raw payload bytes serialized across the plugin boundary (`x + y + src + dst`).
    pub fn transfer_bytes(&self) -> usize {
        (self.x.len() + self.y.len()) * core::mem::size_of::<f64>()
            + (self.sources.len() + self.targets.len()) * core::mem::size_of::<u32>()
    }
}

/// Raw coordinate response returned by an untrusted/isolated layout plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginLayoutResponse {
    /// Contract ABI version reported by the plugin.
    pub abi_version: u32,
    /// Output X coordinates in request node order.
    pub x: Vec<f64>,
    /// Output Y coordinates in request node order.
    pub y: Vec<f64>,
}

/// Validates an untrusted [`PluginLayoutResponse`] against `request`, `view`,
/// and `limits`, converting it into a revision-checked [`LayoutOutput`].
///
/// Rejects ABI mismatches, graph/revision mismatches, length mismatches,
/// resource-limit violations, and non-finite (`NaN`/`Infinity`) coordinates.
pub fn validate_plugin_layout_response(
    view: GraphRead<'_>,
    request: &PluginLayoutRequest,
    response: &PluginLayoutResponse,
    limits: &PluginLimits,
) -> Result<LayoutOutput, GraphError> {
    if response.abi_version != LINKED_EXTENSION_ABI_VERSION {
        return Err(GraphError::InvalidEdit {
            message: format!(
                "unsupported plugin ABI version {} (expected {LINKED_EXTENSION_ABI_VERSION})",
                response.abi_version
            ),
        });
    }
    if view.graph_id() != request.graph_id {
        return Err(GraphError::ForeignHandle {
            expected: view.graph_id(),
            actual: request.graph_id,
        });
    }
    if view.revision() != request.revision {
        return Err(GraphError::RevisionMismatch {
            current: view.revision(),
            expected: request.revision,
        });
    }
    if response.x.len() > limits.max_nodes || response.y.len() > limits.max_nodes {
        return Err(GraphError::InvalidEdit {
            message: format!(
                "plugin output exceeds max_nodes ({}): x={}, y={}",
                limits.max_nodes,
                response.x.len(),
                response.y.len()
            ),
        });
    }
    if response.x.len() != request.nodes.len() || response.y.len() != request.nodes.len() {
        return Err(GraphError::InvalidColumnInput {
            message: format!(
                "plugin output length mismatch: expected {}, got x={}, y={}",
                request.nodes.len(),
                response.x.len(),
                response.y.len()
            ),
        });
    }
    let out = LayoutOutput {
        graph_id: request.graph_id,
        revision: request.revision,
        request_id: 0,
        nodes: request.nodes.clone(),
        x: response.x.clone(),
        y: response.y.clone(),
    };
    out.validate()?;
    Ok(out)
}
