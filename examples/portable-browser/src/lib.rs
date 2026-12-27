//! Core-Wasm browser adapter for the `cytoscapers` CPU scene, targeting
//! standard browsers without native WebAssembly Component support (e.g. Chromium).

use std::cell::RefCell;
use std::collections::BTreeMap;

use cytoscapers::{Graph, Scene};

struct State {
    graph: Graph,
    next_view_id: u32,
    views: BTreeMap<u32, Scene>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            graph: Graph::new(),
            next_view_id: 1,
            views: BTreeMap::new(),
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr
}

/// # Safety
/// `ptr` must have been allocated by [`alloc`] with capacity `len`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
    }
}

/// Loads Cytoscape.js Elements JSON from Wasm linear memory. Returns `1` on success, `0` on error.
///
/// # Safety
/// `ptr..ptr+len` must be valid UTF-8 bytes inside Wasm linear memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_elements_json(ptr: *const u8, len: usize) -> i32 {
    let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
    let Ok(text) = core::str::from_utf8(slice) else {
        return 0;
    };
    let Ok(graph) = Graph::from_elements_json_str(text) else {
        return 0;
    };
    STATE.with_borrow_mut(|st| {
        st.graph = graph;
    });
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn node_count() -> u32 {
    STATE.with_borrow(|st| st.graph.node_count() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn edge_count() -> u32 {
    STATE.with_borrow(|st| st.graph.edge_count() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn mount_view(css_w: u32, css_h: u32, dpr: f64) -> u32 {
    STATE.with_borrow_mut(|st| {
        let id = st.next_view_id;
        st.next_view_id += 1;
        let mut scene = Scene::new(css_w, css_h, dpr);
        scene.fit(&st.graph);
        st.views.insert(id, scene);
        id
    })
}

/// Idempotently disposes a view and releases all retained buffers. Returns `1` if removed, `0` if already gone.
#[unsafe(no_mangle)]
pub extern "C" fn dispose_view(view_id: u32) -> i32 {
    STATE.with_borrow_mut(|st| match st.views.remove(&view_id) {
        Some(mut scene) => {
            scene.release_buffers();
            1
        }
        None => 0,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn fit_view(view_id: u32) -> i32 {
    STATE.with_borrow_mut(|st| {
        let graph = &st.graph;
        let Some(scene) = st.views.get_mut(&view_id) else {
            return 0;
        };
        scene.fit(graph);
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pan_view(view_id: u32, dx_css: f64, dy_css: f64) -> i32 {
    STATE.with_borrow_mut(|st| {
        let Some(scene) = st.views.get_mut(&view_id) else {
            return 0;
        };
        scene.pan_by(dx_css, dy_css);
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn zoom_view(view_id: u32, px_css: f64, py_css: f64, delta_y: f64) -> i32 {
    STATE.with_borrow_mut(|st| {
        let Some(scene) = st.views.get_mut(&view_id) else {
            return 0;
        };
        scene.zoom_at_css(px_css, py_css, delta_y);
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn render_view(view_id: u32) -> *const u8 {
    STATE.with_borrow_mut(|st| {
        let graph = &st.graph;
        let Some(scene) = st.views.get_mut(&view_id) else {
            return core::ptr::null();
        };
        scene.render(graph).as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn view_buffer_len(view_id: u32) -> usize {
    STATE.with_borrow(|st| st.views.get(&view_id).map_or(0, |s| s.rgba_bytes().len()))
}

#[unsafe(no_mangle)]
pub extern "C" fn view_buffer_width(view_id: u32) -> u32 {
    STATE.with_borrow(|st| st.views.get(&view_id).map_or(0, |s| s.buffer_width() as u32))
}

#[unsafe(no_mangle)]
pub extern "C" fn view_buffer_height(view_id: u32) -> u32 {
    STATE.with_borrow(|st| st.views.get(&view_id).map_or(0, |s| s.buffer_height() as u32))
}

/// Projects node `ext_id` to CSS `(x, y)` in `view_id`. Writes two `f64`s into `out_xy`. Returns `1` if found.
///
/// # Safety
/// `id_ptr..id_ptr+id_len` must be valid UTF-8 and `out_xy` must point to 2 writable `f64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn node_css_pos(
    view_id: u32,
    id_ptr: *const u8,
    id_len: usize,
    out_xy: *mut f64,
) -> i32 {
    let slice = unsafe { core::slice::from_raw_parts(id_ptr, id_len) };
    let Ok(ext_id) = core::str::from_utf8(slice) else {
        return 0;
    };
    STATE.with_borrow(|st| {
        let Some(scene) = st.views.get(&view_id) else {
            return 0;
        };
        let view = st.graph.read();
        let Some(node) = view.node_by_id(ext_id) else {
            return 0;
        };
        let Ok(Some((mx, my))) = view.node_position(node) else {
            return 0;
        };
        let (cx, cy) = scene.viewport().model_to_css(mx, my);
        unsafe {
            *out_xy = cx;
            *out_xy.add(1) = cy;
        }
        1
    })
}

/// Picks a node at canvas-local CSS `(css_x, css_y)`. Writes UTF-8 external ID into `out_ptr`
/// and returns its byte length, or `0` if empty / disposed.
///
/// # Safety
/// `out_ptr..out_ptr+out_cap` must be writable inside Wasm linear memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pick_view(
    view_id: u32,
    css_x: f64,
    css_y: f64,
    out_ptr: *mut u8,
    out_cap: usize,
) -> usize {
    STATE.with_borrow_mut(|st| {
        let graph = &st.graph;
        let Some(scene) = st.views.get_mut(&view_id) else {
            return 0;
        };
        let Some(node) = scene.pick_css(graph, css_x, css_y) else {
            return 0;
        };
        let view = graph.read();
        let Ok(ext_id) = view.node_external_id(node) else {
            return 0;
        };
        let bytes = ext_id.as_bytes();
        let n = bytes.len().min(out_cap);
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr, n);
        }
        n
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn live_views() -> u32 {
    STATE.with_borrow(|st| st.views.len() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn retained_bytes() -> usize {
    STATE.with_borrow(|st| st.views.values().map(Scene::retained_bytes).sum())
}

/// Loads a CSV edge list (`source,target[,weight[,id]]`) from Wasm linear memory.
/// Returns `1` on success, `0` on error.
///
/// # Safety
/// `ptr..ptr+len` must be valid UTF-8 bytes inside Wasm linear memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_edge_list_csv(ptr: *const u8, len: usize) -> i32 {
    let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
    let Ok(text) = core::str::from_utf8(slice) else {
        return 0;
    };
    let Ok(graph) = Graph::from_edge_list_csv(text) else {
        return 0;
    };
    STATE.with_borrow_mut(|st| {
        st.graph = graph;
    });
    1
}

/// Executes a newline-delimited batch of camera commands (`pan`, `zoom`, `fit`)
/// inside a single JS → Wasm boundary crossing. Returns applied command count,
/// or `-1` on invalid syntax or unknown view.
///
/// # Safety
/// `ptr..ptr+len` must be valid UTF-8 bytes inside Wasm linear memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn apply_command_batch(ptr: *const u8, len: usize) -> i32 {
    let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
    let Ok(text) = core::str::from_utf8(slice) else {
        return -1;
    };
    STATE.with_borrow_mut(|st| {
        let mut applied = 0i32;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                ["pan", vid, dx, dy] => {
                    let (Ok(vid), Ok(dx), Ok(dy)) =
                        (vid.parse::<u32>(), dx.parse::<f64>(), dy.parse::<f64>())
                    else {
                        return -1;
                    };
                    let Some(scene) = st.views.get_mut(&vid) else {
                        return -1;
                    };
                    scene.pan_by(dx, dy);
                    applied += 1;
                }
                ["zoom", vid, px, py, delta_y] => {
                    let (Ok(vid), Ok(px), Ok(py), Ok(delta_y)) = (
                        vid.parse::<u32>(),
                        px.parse::<f64>(),
                        py.parse::<f64>(),
                        delta_y.parse::<f64>(),
                    ) else {
                        return -1;
                    };
                    let Some(scene) = st.views.get_mut(&vid) else {
                        return -1;
                    };
                    scene.zoom_at_css(px, py, delta_y);
                    applied += 1;
                }
                ["fit", vid] => {
                    let Ok(vid) = vid.parse::<u32>() else {
                        return -1;
                    };
                    let graph = &st.graph;
                    let Some(scene) = st.views.get_mut(&vid) else {
                        return -1;
                    };
                    scene.fit(graph);
                    applied += 1;
                }
                _ => return -1,
            }
        }
        applied
    })
}
