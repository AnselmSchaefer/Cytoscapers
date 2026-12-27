//! Minimal zero-import external WebAssembly layout plugin prototype (M7).
//!
//! Compiles to `wasm32-unknown-unknown` with **zero WebAssembly imports**
//! (`WebAssembly.Module.imports(module).length === 0`) and communicates solely
//! through flat linear-memory numeric buffers (`x`, `y`, `sources`, `targets`).
//!
//! Modes exposed by [`run_layout`] let the host harness verify both normal
//! deterministic execution and failure containment:
//! - `0`: valid deterministic circle layout
//! - `1`: deliberately returns `NaN` in `x[0]` (must be rejected by host)
//! - `2`: deliberately returns a mismatched output length (must be rejected)
//! - `3`: enters an infinite loop (must be terminated by host timeout)

/// Plugin ABI version matching `cytoscapers::LINKED_EXTENSION_ABI_VERSION`.
pub const PLUGIN_ABI_VERSION: u32 = 1;

#[unsafe(no_mangle)]
pub extern "C" fn abi_version() -> u32 {
    PLUGIN_ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_f64(len: usize) -> *mut f64 {
    let mut buf = Vec::<f64>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr
}

/// # Safety
/// `ptr` must have been allocated by [`alloc_f64`] with capacity `len`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc_f64(ptr: *mut f64, len: usize) {
    if !ptr.is_null() {
        drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc_u32(len: usize) -> *mut u32 {
    let mut buf = Vec::<u32>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr
}

/// # Safety
/// `ptr` must have been allocated by [`alloc_u32`] with capacity `len`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc_u32(ptr: *mut u32, len: usize) {
    if !ptr.is_null() {
        drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
    }
}

/// Executes the plugin layout in-place on `(x_ptr, y_ptr)` given topology
/// slices `(src_ptr, dst_ptr)`. Returns the written node count on success, or
/// a negative error code.
///
/// # Safety
/// `x_ptr` and `y_ptr` must be valid for `node_count` writable `f64` elements,
/// and `src_ptr`/`dst_ptr` must be valid for `edge_count` readable `u32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn run_layout(
    node_count: u32,
    edge_count: u32,
    x_ptr: *mut f64,
    y_ptr: *mut f64,
    src_ptr: *const u32,
    dst_ptr: *const u32,
    mode: u32,
) -> i32 {
    let n = node_count as usize;
    let m = edge_count as usize;

    if mode == 3 {
        // Deliberately stalled plugin for host termination verification.
        loop {
            core::hint::spin_loop();
        }
    }

    if n == 0 {
        return 0;
    }

    let x = unsafe { core::slice::from_raw_parts_mut(x_ptr, n) };
    let y = unsafe { core::slice::from_raw_parts_mut(y_ptr, n) };
    let src = if m > 0 {
        unsafe { core::slice::from_raw_parts(src_ptr, m) }
    } else {
        &[]
    };
    let dst = if m > 0 {
        unsafe { core::slice::from_raw_parts(dst_ptr, m) }
    } else {
        &[]
    };

    // Touch edge arrays once so edge transfer & bounds checking are genuinely exercised.
    let mut valid_edges = 0u64;
    for i in 0..m {
        if (src[i] as usize) < n && (dst[i] as usize) < n {
            valid_edges += 1;
        }
    }
    let radius = 200.0 + (valid_edges.min(1000) as f64) * 0.01;
    let step = core::f64::consts::TAU / (n as f64);

    for i in 0..n {
        let angle = step * (i as f64);
        x[i] = radius * angle.cos();
        y[i] = radius * angle.sin();
    }

    match mode {
        0 => node_count as i32,
        1 => {
            // Deliberate invalid non-finite coordinate.
            x[0] = f64::NAN;
            node_count as i32
        }
        2 => {
            // Deliberate mismatched output count.
            (node_count.saturating_add(5)) as i32
        }
        _ => -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_modes_behave_as_specified() {
        assert_eq!(abi_version(), 1);
        let mut x = vec![0.0; 4];
        let mut y = vec![0.0; 4];
        let src = vec![0u32, 1, 2];
        let dst = vec![1u32, 2, 3];

        let ok = unsafe {
            run_layout(
                4,
                3,
                x.as_mut_ptr(),
                y.as_mut_ptr(),
                src.as_ptr(),
                dst.as_ptr(),
                0,
            )
        };
        assert_eq!(ok, 4);
        assert!(x.iter().all(|v| v.is_finite()));
        assert!(y.iter().all(|v| v.is_finite()));

        let nan_code = unsafe {
            run_layout(
                4,
                3,
                x.as_mut_ptr(),
                y.as_mut_ptr(),
                src.as_ptr(),
                dst.as_ptr(),
                1,
            )
        };
        assert_eq!(nan_code, 4);
        assert!(x[0].is_nan());

        let bad_len = unsafe {
            run_layout(
                4,
                3,
                x.as_mut_ptr(),
                y.as_mut_ptr(),
                src.as_ptr(),
                dst.as_ptr(),
                2,
            )
        };
        assert_eq!(bad_len, 9);
    }
}
