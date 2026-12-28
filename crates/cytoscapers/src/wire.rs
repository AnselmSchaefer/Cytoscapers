//! Shared zero-dependency binary columnar wire codec (`BXG1` / `BXL1`).
//!
//! Avoids Base64 expansion (~33% overhead) and multi-hundred-megabyte JSON string
//! allocation spikes when transferring large graphs (1M–10M nodes) between a
//! Rust server (such as Boxer's `relate` backend) and a 32-bit Wasm browser app.

/// Magic header for compact binary graph responses (`BXG1` + `u32` JSON meta len + meta + packed columns).
pub const BINARY_GRAPH_MAGIC: &[u8; 4] = b"BXG1";

/// Magic header for raw binary layout requests (`BXL1` + `u32` node count + `(u32, u32)` LE edge pairs).
pub const BINARY_LAYOUT_MAGIC: &[u8; 4] = b"BXL1";

/// Bounded chunk size (4 MiB) when streaming binary columns across a host/Wasm boundary.
pub const STREAM_CHUNK: usize = 4 * 1024 * 1024;

/// Maximum node count accepted by the binary layout boundary (`10,000,000`).
pub const MAX_LAYOUT_NODES: usize = 10_000_000;

/// Maximum edge count accepted by the binary layout boundary (`40,000,000`).
pub const MAX_LAYOUT_EDGES: usize = 40_000_000;

/// Appends `x.len()` packed little-endian `(f32, f32)` coordinate pairs to `out`.
pub fn encode_f32_pairs_raw(x: &[f64], y: &[f64], out: &mut Vec<u8>) {
    let n = x.len().min(y.len());
    out.reserve(n * 8);
    for (&px, &py) in x[..n].iter().zip(&y[..n]) {
        out.extend_from_slice(&(px as f32).to_le_bytes());
        out.extend_from_slice(&(py as f32).to_le_bytes());
    }
}

/// Streams `byte_len` bytes starting at `*offset` in `align`-aligned chunks capped at [`STREAM_CHUNK`].
pub fn stream_chunks(
    offset: &mut usize,
    byte_len: usize,
    align: usize,
    read_slice: &mut impl FnMut(usize, usize) -> Vec<u8>,
    mut on_chunk: impl FnMut(&[u8]),
) {
    let align = align.max(1);
    let chunk_cap = (STREAM_CHUNK / align).max(1) * align;
    let mut rem = byte_len;
    while rem > 0 {
        let take = rem.min(chunk_cap);
        let bytes = read_slice(*offset, take);
        on_chunk(&bytes);
        *offset += take;
        rem -= take;
    }
}

/// Streams `count` packed `(f32, f32)` little-endian coordinate pairs in bounded chunks into `(Vec<f64>, Vec<f64>)`.
pub fn decode_f32_pairs_stream(
    start_offset: usize,
    count: usize,
    mut read_slice: impl FnMut(usize, usize) -> Vec<u8>,
) -> (Vec<f64>, Vec<f64>) {
    let mut off = start_offset;
    let (mut x, mut y) = (Vec::with_capacity(count), Vec::with_capacity(count));
    stream_chunks(&mut off, count * 8, 8, &mut read_slice, |chunk| {
        for b in chunk.chunks_exact(8) {
            x.push(f32::from_le_bytes(b[..4].try_into().unwrap()) as f64);
            y.push(f32::from_le_bytes(b[4..].try_into().unwrap()) as f64);
        }
    });
    (x, y)
}

/// Packs a `BXL1` binary layout request (`magic + u32 nodes + (src, dst)` LE pairs).
pub fn pack_layout_request(nodes: u32, src: &[u32], dst: &[u32]) -> Vec<u8> {
    let m = src.len().min(dst.len());
    let mut bytes = Vec::with_capacity(8 + m * 8);
    bytes.extend_from_slice(BINARY_LAYOUT_MAGIC);
    bytes.extend_from_slice(&nodes.to_le_bytes());
    for (&s, &t) in src[..m].iter().zip(&dst[..m]) {
        bytes.extend_from_slice(&s.to_le_bytes());
        bytes.extend_from_slice(&t.to_le_bytes());
    }
    bytes
}

/// Validates and unpacks raw little-endian `(u32, u32)` endpoint pairs against node/edge limits.
pub fn unpack_layout_endpoints(nodes: usize, bytes: &[u8]) -> Option<(Vec<u32>, Vec<u32>)> {
    if !(1..=MAX_LAYOUT_NODES).contains(&nodes) {
        return None;
    }
    if !bytes.len().is_multiple_of(8) || bytes.len() / 8 > MAX_LAYOUT_EDGES {
        return None;
    }
    let m = bytes.len() / 8;
    let mut src = Vec::with_capacity(m);
    let mut dst = Vec::with_capacity(m);
    for pair in bytes.chunks_exact(8) {
        let s = u32::from_le_bytes(pair[..4].try_into().unwrap());
        let t = u32::from_le_bytes(pair[4..].try_into().unwrap());
        if s as usize >= nodes || t as usize >= nodes {
            return None;
        }
        src.push(s);
        dst.push(t);
    }
    Some((src, dst))
}

/// Parses a complete `BXL1` binary layout request payload into `(node_count, src, dst)`.
pub fn decode_layout_request(raw: &[u8]) -> Option<(usize, Vec<u32>, Vec<u32>)> {
    if raw.len() < 8 || &raw[..4] != BINARY_LAYOUT_MAGIC {
        return None;
    }
    let nodes = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
    let (src, dst) = unpack_layout_endpoints(nodes, &raw[8..])?;
    Some((nodes, src, dst))
}

/// Encodes a complete `BXG1` binary graph response buffer from metadata JSON bytes and typed columns.
pub fn encode_bxg1_frame(
    meta_json: &[u8],
    node_ids: impl ExactSizeIterator<Item = i64>,
    node_labels: &[u16],
    rel_ids: &[i64],
    rel_type: &[u16],
    rel_ends: &[u32],
    positions_raw: &[u8],
) -> Vec<u8> {
    let n = node_ids.len();
    let m = rel_ids.len();
    let total = 8 + meta_json.len() + n * 10 + m * 18 + positions_raw.len();
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(BINARY_GRAPH_MAGIC);
    buf.extend_from_slice(&(meta_json.len() as u32).to_le_bytes());
    buf.extend_from_slice(meta_json);
    for id in node_ids {
        buf.extend_from_slice(&id.to_le_bytes());
    }
    for &label in node_labels {
        buf.extend_from_slice(&label.to_le_bytes());
    }
    for &rid in rel_ids {
        buf.extend_from_slice(&rid.to_le_bytes());
    }
    for &rt in rel_type {
        buf.extend_from_slice(&rt.to_le_bytes());
    }
    for &end in rel_ends {
        buf.extend_from_slice(&end.to_le_bytes());
    }
    buf.extend_from_slice(positions_raw);
    buf
}
