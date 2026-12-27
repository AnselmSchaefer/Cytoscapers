//! Typed error definitions for graph construction, queries, I/O, and atomic edits.

use core::fmt;

use crate::id::{GraphId, Revision};

/// Which endpoint of an edge failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndpointRole {
    /// Edge source node (`data.source`).
    Source,
    /// Edge target node (`data.target`).
    Target,
}

impl fmt::Display for EndpointRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EndpointRole::Source => f.write_str("source"),
            EndpointRole::Target => f.write_str("target"),
        }
    }
}

/// Errors returned by [`crate::Graph`] operations without panicking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    /// A handle belongs to a different [`crate::Graph`] instance.
    ForeignHandle {
        /// Graph being queried or edited.
        expected: GraphId,
        /// Graph that originally minted the handle.
        actual: GraphId,
    },
    /// A handle refers to a permanently deleted or unallocated element slot.
    StaleHandle {
        /// Element kind (`"node"` or `"edge"`).
        kind: &'static str,
        /// Internal slot index.
        slot: u32,
        /// Generation carried by the caller's handle.
        generation: u32,
    },
    /// A handle refers to a reversibly detached element currently held in undo history.
    DetachedHandle {
        /// Element kind (`"node"` or `"edge"`).
        kind: &'static str,
        /// Internal slot index.
        slot: u32,
        /// Generation carried by the caller's handle.
        generation: u32,
    },
    /// A reversible-removal batch key was foreign, already restored, or discarded.
    InvalidBatchKey {
        /// Diagnostic detail.
        message: String,
    },
    /// Detaching the requested elements would exceed the graph's bounded undo history budget.
    HistoryBudgetExceeded {
        /// Bytes needed for the new detached batch.
        required_bytes: usize,
        /// Remaining available bytes under the configured history limit.
        available_bytes: usize,
    },
    /// A batch or patch targeted an outdated graph revision.
    RevisionMismatch {
        /// Current revision of the graph.
        current: Revision,
        /// Revision expected by the caller.
        expected: Revision,
    },
    /// External IDs must be unique across all nodes and edges in a graph.
    DuplicateId {
        /// The colliding external string ID.
        id: String,
    },
    /// An imported or added element omitted a valid string `id`.
    MissingId {
        /// Context describing where the ID was expected.
        context: String,
    },
    /// An edge referenced a source or target node that does not exist (or was removed in the same batch).
    MissingEndpoint {
        /// External ID of the edge.
        edge_id: String,
        /// Whether `source` or `target` was missing.
        role: EndpointRole,
        /// Missing node external ID (or formatted handle).
        endpoint: String,
    },
    /// Compound parent nodes (`data.parent`) are not yet supported in M1.
    UnsupportedCompoundParent {
        /// External ID of the child node.
        node_id: String,
        /// External ID of the declared parent.
        parent: String,
    },
    /// A position coordinate was `NaN` or infinite.
    NonFinitePosition {
        /// External ID (or index) of the node.
        node: String,
    },
    /// A columnar input had mismatched lengths or an out-of-bounds endpoint index.
    InvalidColumnInput {
        /// Diagnostic detail.
        message: String,
    },
    /// An imported JSON element was malformed.
    InvalidElement {
        /// Diagnostic detail.
        message: String,
    },
    /// A typed column operation conflicted with an existing column type or value.
    TypeMismatch {
        /// Property column name.
        column: String,
        /// Diagnostic detail.
        message: String,
    },
    /// An edit batch contained an invalid operation (e.g., removing the same element twice or mutating an element removed in the same batch).
    InvalidEdit {
        /// Diagnostic detail.
        message: String,
    },
    /// Failed to parse JSON text.
    JsonParse {
        /// Parser error message.
        message: String,
    },
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphError::ForeignHandle { expected, actual } => {
                write!(f, "handle belongs to graph {actual}, expected {expected}")
            }
            GraphError::StaleHandle {
                kind,
                slot,
                generation,
            } => {
                write!(f, "stale {kind} handle (slot {slot}, generation {generation})")
            }
            GraphError::DetachedHandle {
                kind,
                slot,
                generation,
            } => {
                write!(
                    f,
                    "detached {kind} handle (slot {slot}, generation {generation})"
                )
            }
            GraphError::InvalidBatchKey { message } => {
                write!(f, "invalid detached batch key: {message}")
            }
            GraphError::HistoryBudgetExceeded {
                required_bytes,
                available_bytes,
            } => write!(
                f,
                "detached history budget exceeded: batch requires {required_bytes} B, only {available_bytes} B available"
            ),
            GraphError::RevisionMismatch { current, expected } => {
                write!(
                    f,
                    "graph revision mismatch: expected {expected}, current is {current}"
                )
            }
            GraphError::DuplicateId { id } => write!(f, "duplicate element id '{id}'"),
            GraphError::MissingId { context } => write!(f, "missing element id in {context}"),
            GraphError::MissingEndpoint {
                edge_id,
                role,
                endpoint,
            } => write!(
                f,
                "edge '{edge_id}' references missing {role} node '{endpoint}'"
            ),
            GraphError::UnsupportedCompoundParent { node_id, parent } => write!(
                f,
                "node '{node_id}' declares unsupported compound parent '{parent}'"
            ),
            GraphError::NonFinitePosition { node } => {
                write!(f, "node '{node}' has non-finite position coordinates")
            }
            GraphError::InvalidColumnInput { message } => {
                write!(f, "invalid columnar input: {message}")
            }
            GraphError::InvalidElement { message } => write!(f, "invalid element: {message}"),
            GraphError::TypeMismatch { column, message } => {
                write!(f, "type mismatch for column '{column}': {message}")
            }
            GraphError::InvalidEdit { message } => write!(f, "invalid edit batch: {message}"),
            GraphError::JsonParse { message } => write!(f, "JSON parse error: {message}"),
        }
    }
}

impl std::error::Error for GraphError {}
