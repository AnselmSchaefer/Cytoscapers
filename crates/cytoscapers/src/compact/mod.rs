//! Zero-overhead 10M-capable columnar graph, spatial edge grid, and SIMD128 CPU rasterizer.
//!
//! Designed to power high-scale interactive graph consoles (such as Boxer) inside 32-bit Wasm
//! (`~907 MiB` for 10M nodes / 12.5M edges, `6 ms` zoomed frames) while bridging cleanly to
//! [`crate::Graph`] for algorithms, compiled stylesheets, and exchange formats.

mod graph;
mod hit;
mod render;

pub use graph::{CompactGraph, CompactPick, CompactShape, FADED, HIDDEN, NODE_RADIUS, PINNED};
pub use hit::CompactGrid;
pub use render::CompactFrame;
