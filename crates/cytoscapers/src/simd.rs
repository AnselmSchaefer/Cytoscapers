//! Isolated numeric kernels with portable scalar implementations and optional
//! `wasm32` SIMD128 specializations verified bit-for-bit against scalar output.
//!
//! Per the Rust optimization policy (`docs/architecture.md#rust-api-and-build-policy`),
//! unsafe SIMD intrinsics stay confined to this private module with explicit
//! bounds and tail handling, and every kernel is tested on empty, odd, and even
//! slice lengths.

/// Adds `delta` into 4-channel sub-pixel accumulator `dst` (`[r, g, b, weight]`).
#[inline(always)]
pub(crate) fn splat_add_weighted_4(dst: &mut [f32; 4], delta: [f32; 4]) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        use core::arch::wasm32::{f32x4_add, v128_load, v128_store};
        // SAFETY: `dst` and `delta` are 16-byte `[f32; 4]` arrays valid for unaligned v128 load/store.
        unsafe {
            let a = v128_load(dst.as_ptr() as *const _);
            let b = v128_load(delta.as_ptr() as *const _);
            v128_store(dst.as_mut_ptr() as *mut _, f32x4_add(a, b));
        }
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    {
        splat_add_weighted_4_scalar(dst, delta);
    }
}

#[cfg(any(test, not(all(target_arch = "wasm32", target_feature = "simd128"))))]
#[inline(always)]
pub(crate) fn splat_add_weighted_4_scalar(dst: &mut [f32; 4], delta: [f32; 4]) {
    dst[0] += delta[0];
    dst[1] += delta[1];
    dst[2] += delta[2];
    dst[3] += delta[3];
}

/// Projects `x` and `y` model coordinates into pixel coordinates `v * k + offset`.
///
/// Processes `min(x.len(), y.len(), out_x.len(), out_y.len())` elements, handling
/// empty and odd lengths identically in scalar and `wasm32` SIMD128 builds.
pub(crate) fn project_xy_slice(
    x: &[f64],
    y: &[f64],
    k: f64,
    ox: f64,
    oy: f64,
    out_x: &mut [f64],
    out_y: &mut [f64],
) {
    let n = x.len().min(y.len()).min(out_x.len()).min(out_y.len());
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        use core::arch::wasm32::{f64x2_add, f64x2_mul, f64x2_splat, v128_load, v128_store};
        let vk = f64x2_splat(k);
        let vox = f64x2_splat(ox);
        let voy = f64x2_splat(oy);
        let mut i = 0usize;
        while i + 2 <= n {
            // SAFETY: `i + 2 <= n` guarantees 2 `f64` values (16 bytes) are in bounds in all 4 slices.
            unsafe {
                let vx = v128_load(x.as_ptr().add(i) as *const _);
                let vy = v128_load(y.as_ptr().add(i) as *const _);
                let px = f64x2_add(f64x2_mul(vx, vk), vox);
                let py = f64x2_add(f64x2_mul(vy, vk), voy);
                v128_store(out_x.as_mut_ptr().add(i) as *mut _, px);
                v128_store(out_y.as_mut_ptr().add(i) as *mut _, py);
            }
            i += 2;
        }
        if i < n {
            out_x[i] = x[i] * k + ox;
            out_y[i] = y[i] * k + oy;
        }
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    {
        project_xy_slice_scalar(&x[..n], &y[..n], k, ox, oy, &mut out_x[..n], &mut out_y[..n]);
    }
}

#[cfg(any(test, not(all(target_arch = "wasm32", target_feature = "simd128"))))]
pub(crate) fn project_xy_slice_scalar(
    x: &[f64],
    y: &[f64],
    k: f64,
    ox: f64,
    oy: f64,
    out_x: &mut [f64],
    out_y: &mut [f64],
) {
    let n = x.len().min(y.len()).min(out_x.len()).min(out_y.len());
    for i in 0..n {
        out_x[i] = x[i] * k + ox;
        out_y[i] = y[i] * k + oy;
    }
}

/// Computes `(min_x, max_x, min_y, max_y)` over positioned nodes, returning `None`
/// when zero nodes have positions.
pub(crate) fn bounds_min_max(x: &[f64], y: &[f64], has_pos: &[bool]) -> Option<(f64, f64, f64, f64)> {
    let n = x.len().min(y.len()).min(has_pos.len());
    if n == 0 {
        return None;
    }
    let mut x0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y0 = f64::INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    let mut any = false;

    // Fast path when every node is positioned (standard columnar graphs).
    if has_pos[..n].iter().all(|&p| p) {
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            use core::arch::wasm32::{
                f64x2_extract_lane, f64x2_max, f64x2_min, f64x2_splat, v128_load,
            };
            let mut vx0 = f64x2_splat(f64::INFINITY);
            let mut vx1 = f64x2_splat(f64::NEG_INFINITY);
            let mut vy0 = f64x2_splat(f64::INFINITY);
            let mut vy1 = f64x2_splat(f64::NEG_INFINITY);
            let mut i = 0usize;
            while i + 2 <= n {
                // SAFETY: `i + 2 <= n` guarantees 2 `f64` values are in bounds in `x` and `y`.
                unsafe {
                    let vx = v128_load(x.as_ptr().add(i) as *const _);
                    let vy = v128_load(y.as_ptr().add(i) as *const _);
                    vx0 = f64x2_min(vx0, vx);
                    vx1 = f64x2_max(vx1, vx);
                    vy0 = f64x2_min(vy0, vy);
                    vy1 = f64x2_max(vy1, vy);
                }
                i += 2;
            }
            x0 = f64x2_extract_lane::<0>(vx0).min(f64x2_extract_lane::<1>(vx0));
            x1 = f64x2_extract_lane::<0>(vx1).max(f64x2_extract_lane::<1>(vx1));
            y0 = f64x2_extract_lane::<0>(vy0).min(f64x2_extract_lane::<1>(vy0));
            y1 = f64x2_extract_lane::<0>(vy1).max(f64x2_extract_lane::<1>(vy1));
            if i < n {
                x0 = x0.min(x[i]);
                x1 = x1.max(x[i]);
                y0 = y0.min(y[i]);
                y1 = y1.max(y[i]);
            }
            return Some((x0, x1, y0, y1));
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
        {
            for i in 0..n {
                x0 = x0.min(x[i]);
                x1 = x1.max(x[i]);
                y0 = y0.min(y[i]);
                y1 = y1.max(y[i]);
            }
            return Some((x0, x1, y0, y1));
        }
    }

    for i in 0..n {
        if !has_pos[i] {
            continue;
        }
        x0 = x0.min(x[i]);
        x1 = x1.max(x[i]);
        y0 = y0.min(y[i]);
        y1 = y1.max(y[i]);
        any = true;
    }
    any.then_some((x0, x1, y0, y1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernels_match_scalar_for_empty_odd_and_even_lengths() {
        for &len in &[0usize, 1, 2, 7, 16, 1001] {
            let x: Vec<f64> = (0..len).map(|i| (i as f64) * 1.25 - 40.0).collect();
            let y: Vec<f64> = (0..len).map(|i| (i as f64) * -0.75 + 12.5).collect();
            let has_pos = vec![true; len];
            let mut ox_simd = vec![0.0; len];
            let mut oy_simd = vec![0.0; len];
            let mut ox_scalar = vec![0.0; len];
            let mut oy_scalar = vec![0.0; len];

            project_xy_slice(&x, &y, 2.5, 13.0, -7.5, &mut ox_simd, &mut oy_simd);
            project_xy_slice_scalar(&x, &y, 2.5, 13.0, -7.5, &mut ox_scalar, &mut oy_scalar);
            assert_eq!(ox_simd, ox_scalar);
            assert_eq!(oy_simd, oy_scalar);

            let b = bounds_min_max(&x, &y, &has_pos);
            if len == 0 {
                assert_eq!(b, None);
            } else {
                let (x0, x1, y0, y1) = b.unwrap();
                assert_eq!(x0, x[0]);
                assert_eq!(x1, x[len - 1]);
                assert_eq!(y0, y[len - 1]);
                assert_eq!(y1, y[0]);
            }
        }

        let mut a = [1.5f32, 2.5, 3.5, 0.25];
        let mut b = a;
        splat_add_weighted_4(&mut a, [0.5, 1.0, 2.0, 0.75]);
        splat_add_weighted_4_scalar(&mut b, [0.5, 1.0, 2.0, 0.75]);
        assert_eq!(a, b);
    }
}
