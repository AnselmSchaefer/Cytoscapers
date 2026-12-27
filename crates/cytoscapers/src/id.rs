//! Strongly typed graph, revision, node, edge, and element identities.

use core::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_GRAPH_ID: AtomicU64 = AtomicU64::new(1);

/// Unique runtime identifier for a [`crate::Graph`] instance.
///
/// Embedded in every [`NodeId`] and [`EdgeId`] so a handle from one graph cannot
/// accidentally resolve against another graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GraphId(u64);

impl GraphId {
    pub(crate) fn next() -> Self {
        Self(NEXT_GRAPH_ID.fetch_add(1, Ordering::Relaxed))
    }

    /// Returns the numeric identifier value.
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for GraphId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "graph#{}", self.0)
    }
}

/// Monotonically increasing revision number for a [`crate::Graph`].
///
/// Every committed batch or patch increments the revision by one. Failed batches
/// leave the revision unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Revision(u64);

impl Revision {
    /// Initial revision of a freshly created graph (`0`).
    pub const INITIAL: Self = Self(0);

    /// Returns the numeric revision counter.
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }

    #[inline]
    pub(crate) const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "r{}", self.0)
    }
}

/// Opaque generational handle identifying a node within a specific [`crate::Graph`].
///
/// `NodeId` and [`EdgeId`] are distinct types: swapping them fails to compile.
/// Permanent deletion retires the handle's generation so a reused slot cannot
/// resolve an old handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId {
    pub(crate) graph_id: GraphId,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

impl NodeId {
    #[inline]
    pub(crate) const fn new(graph_id: GraphId, slot: u32, generation: u32) -> Self {
        Self {
            graph_id,
            slot,
            generation,
        }
    }

    /// Returns the owning graph's identity.
    #[inline]
    pub const fn graph_id(self) -> GraphId {
        self.graph_id
    }

    /// Returns the internal slot index (for diagnostics only; never a dense row).
    #[inline]
    pub const fn slot(self) -> u32 {
        self.slot
    }

    /// Returns the generation counter associated with this handle.
    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node({}:{}@{})", self.graph_id.0, self.slot, self.generation)
    }
}

/// Opaque generational handle identifying an edge within a specific [`crate::Graph`].
///
/// `EdgeId` and [`NodeId`] are distinct types: swapping them fails to compile.
/// Permanent deletion retires the handle's generation so a reused slot cannot
/// resolve an old handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EdgeId {
    pub(crate) graph_id: GraphId,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

impl EdgeId {
    #[inline]
    pub(crate) const fn new(graph_id: GraphId, slot: u32, generation: u32) -> Self {
        Self {
            graph_id,
            slot,
            generation,
        }
    }

    /// Returns the owning graph's identity.
    #[inline]
    pub const fn graph_id(self) -> GraphId {
        self.graph_id
    }

    /// Returns the internal slot index (for diagnostics only; never a dense row).
    #[inline]
    pub const fn slot(self) -> u32 {
        self.slot
    }

    /// Returns the generation counter associated with this handle.
    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }
}

impl fmt::Display for EdgeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "edge({}:{}@{})", self.graph_id.0, self.slot, self.generation)
    }
}

/// Either a [`NodeId`] or an [`EdgeId`], used in ordered mixed collections such as neighbourhoods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElementId {
    /// A node handle.
    Node(NodeId),
    /// An edge handle.
    Edge(EdgeId),
}

impl ElementId {
    /// Returns the owning graph's identity.
    #[inline]
    pub const fn graph_id(self) -> GraphId {
        match self {
            ElementId::Node(id) => id.graph_id,
            ElementId::Edge(id) => id.graph_id,
        }
    }

    /// Returns `Some(NodeId)` if this element is a node.
    #[inline]
    pub const fn as_node(self) -> Option<NodeId> {
        match self {
            ElementId::Node(id) => Some(id),
            ElementId::Edge(_) => None,
        }
    }

    /// Returns `Some(EdgeId)` if this element is an edge.
    #[inline]
    pub const fn as_edge(self) -> Option<EdgeId> {
        match self {
            ElementId::Edge(id) => Some(id),
            ElementId::Node(_) => None,
        }
    }
}

impl From<NodeId> for ElementId {
    #[inline]
    fn from(id: NodeId) -> Self {
        ElementId::Node(id)
    }
}

impl From<EdgeId> for ElementId {
    #[inline]
    fn from(id: EdgeId) -> Self {
        ElementId::Edge(id)
    }
}

impl fmt::Display for ElementId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElementId::Node(id) => id.fmt(f),
            ElementId::Edge(id) => id.fmt(f),
        }
    }
}
