//! Native Firefox `components-v4` application host built on consolidated Tenon
//! `wasm:js/*` bindings, providing explicit listener removal, per-view frame
//! cancellation, and live resource counters for `cytoscapers::ViewHost`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hint::black_box;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use cytoscapers::{ViewHost, ViewId};
use polder_runtime::{DomElement, DomHost, DomInput, DomText};

use crate::exports::cytoscapers_explorer::app::app_callbacks::{
    Guest as CallbacksGuest, GuestEventListener, GuestFrameCallback, GuestMouseListener,
    GuestWheelListener,
};
use crate::wasm::js::{
    callbacks::{EventListener, FrameCallback, MouseListener, WheelListener},
    cast, console,
    global::{
        CanvasRenderingContext2d, DomRect, Element, Event, HtmlDocument, HtmlInputElement,
        ImageData, MouseEvent, Uint8ClampedArray, WheelEvent, cancel_animation_frame, document,
        performance, request_animation_frame,
    },
};

pub const BOOT_LABEL: &str =
    "Cytoscapers M2 · Tender (Polder + consolidated Tenon) · native Wasm component";

static LIVE_LISTENERS: AtomicU64 = AtomicU64::new(0);
static LIVE_FRAMES: AtomicU64 = AtomicU64::new(0);
static CANCELLED_FRAMES: AtomicU64 = AtomicU64::new(0);

pub fn live_listeners() -> u64 {
    LIVE_LISTENERS.load(Ordering::Relaxed)
}

pub fn live_frames() -> u64 {
    LIVE_FRAMES.load(Ordering::Relaxed)
}

pub fn cancelled_frames() -> u64 {
    CANCELLED_FRAMES.load(Ordering::Relaxed)
}

pub fn log(msg: &str) {
    console::log(msg);
}

pub fn now() -> f64 {
    performance().now()
}

// ---------- Guest callback resources (hoisted by Tenon hoist-callbacks.mjs) ----------

pub struct EventCb(RefCell<Box<dyn FnMut(&Event)>>);

impl GuestEventListener for EventCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&Event)>> =
            unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &Event) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

pub struct MouseCb(RefCell<Box<dyn FnMut(&MouseEvent)>>);

impl GuestMouseListener for MouseCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&MouseEvent)>> =
            unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &MouseEvent) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

pub struct WheelCb(RefCell<Box<dyn FnMut(&WheelEvent)>>);

impl GuestWheelListener for WheelCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&WheelEvent)>> =
            unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &WheelEvent) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

pub struct FrameCb(RefCell<Box<dyn FnMut(f64)>>);

impl GuestFrameCallback for FrameCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(f64)>> =
            unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, time: f64) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(time);
        }
    }
}

impl CallbacksGuest for crate::Component {
    type EventListener = EventCb;
    type MouseListener = MouseCb;
    type WheelListener = WheelCb;
    type FrameCallback = FrameCb;
}

fn make_event_listener(f: impl FnMut(&Event) + 'static) -> EventListener {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&Event)>)) as usize as u64;
    EventListener::new(ptr)
}

fn make_mouse_listener(f: impl FnMut(&MouseEvent) + 'static) -> MouseListener {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&MouseEvent)>)) as usize as u64;
    MouseListener::new(ptr)
}

fn make_wheel_listener(f: impl FnMut(&WheelEvent) + 'static) -> WheelListener {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&WheelEvent)>)) as usize as u64;
    WheelListener::new(ptr)
}

fn make_frame_callback(f: impl FnMut(f64) + 'static) -> FrameCallback {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(f64)>)) as usize as u64;
    FrameCallback::new(ptr)
}

/// Owned DOM listener guard that detaches via Tenon `removeEventListener`.
pub enum ListenerGuard {
    Event {
        target: El,
        kind: &'static str,
        cb: EventListener,
        detached: bool,
    },
    Mouse {
        target: El,
        kind: &'static str,
        cb: MouseListener,
        detached: bool,
    },
    Wheel {
        target: El,
        cb: WheelListener,
        detached: bool,
    },
}

impl ListenerGuard {
    pub fn detach(&mut self) {
        match self {
            ListenerGuard::Event {
                target,
                kind,
                cb,
                detached,
            } if !*detached => {
                target.0.remove_event_listener(kind, cb);
                *detached = true;
                LIVE_LISTENERS.fetch_sub(1, Ordering::Relaxed);
            }
            ListenerGuard::Mouse {
                target,
                kind,
                cb,
                detached,
            } if !*detached => {
                target.0.remove_mouse_listener(kind, cb);
                *detached = true;
                LIVE_LISTENERS.fetch_sub(1, Ordering::Relaxed);
            }
            ListenerGuard::Wheel {
                target,
                cb,
                detached,
            } if !*detached => {
                target.0.remove_wheel_listener("wheel", cb);
                *detached = true;
                LIVE_LISTENERS.fetch_sub(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

impl Drop for ListenerGuard {
    fn drop(&mut self) {
        self.detach();
    }
}

pub fn attach_event(el: &El, kind: &'static str, f: impl FnMut(&Event) + 'static) -> ListenerGuard {
    let cb = make_event_listener(f);
    el.0.add_event_listener(kind, &cb);
    LIVE_LISTENERS.fetch_add(1, Ordering::Relaxed);
    ListenerGuard::Event {
        target: el.clone(),
        kind,
        cb,
        detached: false,
    }
}

pub fn attach_mouse(
    el: &El,
    kind: &'static str,
    f: impl FnMut(&MouseEvent) + 'static,
) -> ListenerGuard {
    let cb = make_mouse_listener(f);
    el.0.add_mouse_listener(kind, &cb);
    LIVE_LISTENERS.fetch_add(1, Ordering::Relaxed);
    ListenerGuard::Mouse {
        target: el.clone(),
        kind,
        cb,
        detached: false,
    }
}

pub fn attach_wheel(el: &El, f: impl FnMut(&WheelEvent) + 'static) -> ListenerGuard {
    let cb = make_wheel_listener(f);
    el.0.add_wheel_listener("wheel", &cb);
    LIVE_LISTENERS.fetch_add(1, Ordering::Relaxed);
    ListenerGuard::Wheel {
        target: el.clone(),
        cb,
        detached: false,
    }
}

/// Per-view frame dispatch table keyed by `ViewId` so multiple views schedule and
/// cancel animation frames independently without global single-callback state.
type FrameDispatchFn = Box<dyn FnMut(f64)>;

thread_local! {
    static FRAME_HANDLERS: RefCell<HashMap<ViewId, (FrameCallback, Rc<RefCell<FrameDispatchFn>>)>> =
        RefCell::new(HashMap::new());
}

pub fn register_view_frame_handler(view_id: ViewId, f: impl FnMut(f64) + 'static) {
    let handler: Rc<RefCell<FrameDispatchFn>> = Rc::new(RefCell::new(Box::new(f)));
    let handler_ref = Rc::clone(&handler);
    let cb = make_frame_callback(move |time| {
        LIVE_FRAMES.fetch_sub(1, Ordering::Relaxed);
        if let Ok(mut cb_fn) = handler_ref.try_borrow_mut() {
            cb_fn(time);
        }
    });
    FRAME_HANDLERS.with_borrow_mut(|map| {
        map.insert(view_id, (cb, handler));
    });
}

pub fn unregister_view_frame_handler(view_id: ViewId) {
    FRAME_HANDLERS.with_borrow_mut(|map| {
        map.remove(&view_id);
    });
}

pub fn rect(el: &El) -> DomRect {
    el.0.get_bounding_client_rect()
}

/// Reusable 2D canvas presenter: one typed-array copy + `putImageData` per frame.
pub struct Screen {
    ctx: CanvasRenderingContext2d,
    clamped: Uint8ClampedArray,
    image: ImageData,
    width: u32,
    height: u32,
}

impl Screen {
    pub fn new(canvas: &El, w: u32, h: u32) -> Screen {
        let ctx = cast::to_canvas(&canvas.0)
            .get_context("2d")
            .expect("2d context");
        let clamped = Uint8ClampedArray::new(w * h * 4);
        let image = ImageData::new(&clamped, w, h);
        Screen {
            ctx,
            clamped,
            image,
            width: w,
            height: h,
        }
    }

    pub fn present(&mut self, w: u32, h: u32, rgba: &[u8]) {
        if w != self.width || h != self.height {
            self.clamped = Uint8ClampedArray::new(w * h * 4);
            self.image = ImageData::new(&self.clamped, w, h);
            self.width = w;
            self.height = h;
        }
        self.clamped.copy_from(rgba);
        self.ctx.put_image_data(&self.image, 0.0, 0.0);
    }
}

/// Application-owned `cytoscapers::ViewHost` backed by consolidated Tenon bindings.
pub struct TenderCanvasHost {
    canvas: El,
    screen: Screen,
    attach_fn: Option<Box<dyn FnOnce(&El, ViewId) -> Vec<ListenerGuard>>>,
    view_id: Option<ViewId>,
    last_present_ms: f64,
}

impl TenderCanvasHost {
    pub fn new(
        canvas: El,
        w: u32,
        h: u32,
        attach_fn: impl FnOnce(&El, ViewId) -> Vec<ListenerGuard> + 'static,
    ) -> Self {
        let screen = Screen::new(&canvas, w, h);
        Self {
            canvas,
            screen,
            attach_fn: Some(Box::new(attach_fn)),
            view_id: None,
            last_present_ms: 0.0,
        }
    }

    pub fn last_present_ms(&self) -> f64 {
        self.last_present_ms
    }
}

impl ViewHost for TenderCanvasHost {
    type ListenerHandle = ListenerGuard;
    type FrameHandle = u32;

    fn now_ms(&self) -> f64 {
        now()
    }

    fn present_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) {
        let t = now();
        self.screen.present(width, height, rgba);
        self.last_present_ms = now() - t;
    }

    fn schedule_frame(&mut self, view_id: ViewId) -> Self::FrameHandle {
        FRAME_HANDLERS.with_borrow(|map| {
            let Some((cb, _)) = map.get(&view_id) else {
                return 0;
            };
            LIVE_FRAMES.fetch_add(1, Ordering::Relaxed);
            request_animation_frame(cb)
        })
    }

    fn cancel_frame(&mut self, handle: Self::FrameHandle) {
        if handle != 0 {
            cancel_animation_frame(handle);
            LIVE_FRAMES.fetch_sub(1, Ordering::Relaxed);
            CANCELLED_FRAMES.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn attach_listeners(&mut self, view_id: ViewId) -> Vec<Self::ListenerHandle> {
        self.view_id = Some(view_id);
        match self.attach_fn.take() {
            Some(f) => f(&self.canvas, view_id),
            None => Vec::new(),
        }
    }

    fn detach_listener(&mut self, mut handle: Self::ListenerHandle) {
        handle.detach();
    }
}

impl Drop for TenderCanvasHost {
    fn drop(&mut self) {
        if let Some(id) = self.view_id.take() {
            unregister_view_frame_handler(id);
        }
    }
}

// ---------- Polder DomHost ----------

#[derive(Clone)]
pub struct El(pub Rc<Element>);

impl DomElement for El {
    fn set_attr(&self, name: &str, value: &str) {
        self.0.set_attribute(name, value);
    }
    fn set_class(&self, class: &str) {
        self.0.set_attribute("class", class);
    }
    fn set_text(&self, text: &str) {
        self.0.set_text_content(text);
    }
    fn append_child(&self, child: &Self) {
        self.0.append(&child.0);
    }
    fn remove(&self) {
        self.0.remove();
    }
}

impl DomText for El {
    fn set_text(&self, text: &str) {
        self.0.set_text_content(text);
    }
}

pub struct InputEl(HtmlInputElement);

impl DomInput for InputEl {
    fn value(&self) -> String {
        self.0.value()
    }
    fn set_value(&self, value: &str) {
        self.0.set_value(value);
    }
    fn checked(&self) -> bool {
        self.0.checked()
    }
    fn set_checked(&self, checked: bool) {
        self.0.set_checked(checked);
    }
    fn listen_input(&self, mut f: Box<dyn FnMut() + 'static>) {
        let cb = make_event_listener(move |_| f());
        self.0.add_event_listener("input", &cb);
        std::mem::forget(cb);
    }
    fn listen_change(&self, mut f: Box<dyn FnMut() + 'static>) {
        let cb = make_event_listener(move |_| f());
        self.0.add_event_listener("change", &cb);
        std::mem::forget(cb);
    }
}

pub struct BrowserDom {
    doc: HtmlDocument,
}

impl BrowserDom {
    pub fn new() -> Self {
        // Retain paired getters so release LTO never strips them from `wasm:js/global`.
        black_box(Element::text_content as fn(&_) -> _);
        black_box(Element::class_name as fn(&_) -> _);
        black_box(HtmlInputElement::value as fn(&_) -> _);
        black_box(HtmlInputElement::checked as fn(&_) -> _);
        Self { doc: document() }
    }

    pub fn mount_body(&self, root: &El) {
        self.doc.body().expect("document.body").append(&root.0);
    }
}

impl DomHost for BrowserDom {
    type Element = El;
    type Input = InputEl;
    type Text = El;

    fn create_element(&self, tag: &str) -> El {
        El(Rc::new(self.doc.create_element(tag)))
    }
    fn cast_input(&self, el: &El) -> Option<Rc<InputEl>> {
        Some(Rc::new(InputEl(cast::to_input(&el.0))))
    }
    fn wrap_text(&self, el: &El) -> Rc<El> {
        Rc::new(el.clone())
    }
    fn listen_click(&self, el: &El, mut f: Box<dyn FnMut() + 'static>) {
        let cb = make_event_listener(move |_| f());
        el.0.add_event_listener("click", &cb);
        std::mem::forget(cb);
    }
}

pub fn input_value(el: &El) -> String {
    cast::to_input(&el.0).value()
}

pub fn set_rich(dom: &BrowserDom, el: &El, parts: &[(&str, bool)]) {
    el.0.replace_children();
    for &(text, bold) in parts {
        let run = dom.create_element(if bold { "b" } else { "span" });
        run.0.set_text_content(text);
        el.0.append(&run.0);
    }
}
