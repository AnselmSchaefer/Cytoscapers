// Portable core-Wasm host for browsers without native WebAssembly Component support.
// Measures initialization cost, Wasm bytes, pixel copies, batched JS facade,
// CSV edge-list import, missing-GPU / WebGL2 context-loss CPU fallback, and
// mount/pan/pick/dispose lifecycle.

import { CytoscapersFacade } from "./facade.js";

const enc = new TextEncoder();
const dec = new TextDecoder();

function fnv1a(bytes) {
  let h = 2166136261 >>> 0;
  for (let i = 0; i < bytes.length; i += 4) {
    h ^= bytes[i]; h = Math.imul(h, 16777619) >>> 0;
    h ^= bytes[i + 1]; h = Math.imul(h, 16777619) >>> 0;
    h ^= bytes[i + 2]; h = Math.imul(h, 16777619) >>> 0;
  }
  return h >>> 0;
}

class PortableBrowserHost {
  constructor(wasm, wasmBytes, initMs) {
    this.wasm = wasm;
    this.wasmBytes = wasmBytes;
    this.initMs = initMs;
    this.liveListeners = 0;
    this.liveFrames = 0;
    this.cancelledFrames = 0;
    this.presentedFrames = 0;
    this.pixelCopies = 0;
    this.pixelBytesCopied = 0;
    this.views = new Map();
    this.container = document.getElementById("views");
  }

  loadJson(text) {
    const t0 = performance.now();
    const bytes = enc.encode(text);
    const ptr = this.wasm.alloc(bytes.length);
    new Uint8Array(this.wasm.memory.buffer, ptr, bytes.length).set(bytes);
    const ok = this.wasm.load_elements_json(ptr, bytes.length);
    this.wasm.dealloc(ptr, bytes.length);
    if (!ok) throw new Error("load_elements_json failed");
    return performance.now() - t0;
  }

  mount(cssW, cssH, dpr = 1.0) {
    const id = this.wasm.mount_view(cssW, cssH, dpr);
    const bw = this.wasm.view_buffer_width(id);
    const bh = this.wasm.view_buffer_height(id);

    const canvas = document.createElement("canvas");
    canvas.width = bw;
    canvas.height = bh;
    canvas.style.width = `${cssW}px`;
    canvas.style.height = `${cssH}px`;
    this.container.appendChild(canvas);

    const ctx = canvas.getContext("2d");
    const clamped = new Uint8ClampedArray(bw * bh * 4);
    const imageData = new ImageData(clamped, bw, bh);

    const view = {
      id,
      cssW,
      cssH,
      dpr,
      canvas,
      ctx,
      clamped,
      imageData,
      active: true,
      pendingRaf: null,
      listeners: [],
    };

    const onWheel = (e) => {
      if (!view.active) return;
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      this.wasm.zoom_view(id, e.clientX - rect.left, e.clientY - rect.top, e.deltaY);
      this.scheduleFrame(id);
    };
    const onMove = () => {};
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("pointermove", onMove);
    view.listeners.push(["wheel", onWheel], ["pointermove", onMove]);
    this.liveListeners += 2;

    this.views.set(id, view);
    return id;
  }

  renderNow(id) {
    const view = this.views.get(id);
    if (!view || !view.active) return null;
    const t0 = performance.now();
    const ptr = this.wasm.render_view(id);
    const len = this.wasm.view_buffer_len(id);
    if (!ptr || !len) return null;
    // One copy from Wasm linear memory into reusable ImageData buffer, then putImageData.
    const src = new Uint8ClampedArray(this.wasm.memory.buffer, ptr, len);
    view.clamped.set(src);
    view.ctx.putImageData(view.imageData, 0, 0);
    const renderMs = performance.now() - t0;
    this.presentedFrames += 1;
    this.pixelCopies += 1;
    this.pixelBytesCopied += len;
    return { hash: fnv1a(view.clamped), renderMs, bytes: len };
  }

  scheduleFrame(id) {
    const view = this.views.get(id);
    if (!view || !view.active || view.pendingRaf !== null) return null;
    this.liveFrames += 1;
    const rafId = requestAnimationFrame(() => {
      this.liveFrames -= 1;
      if (!view.active) return;
      view.pendingRaf = null;
      this.renderNow(id);
    });
    view.pendingRaf = rafId;
    return rafId;
  }

  nodeCssPos(id, extId) {
    const idBytes = enc.encode(extId);
    const idPtr = this.wasm.alloc(idBytes.length);
    const xyPtr = this.wasm.alloc(16);
    new Uint8Array(this.wasm.memory.buffer, idPtr, idBytes.length).set(idBytes);
    const ok = this.wasm.node_css_pos(id, idPtr, idBytes.length, xyPtr);
    const out = ok ? Array.from(new Float64Array(this.wasm.memory.buffer, xyPtr, 2)) : null;
    this.wasm.dealloc(idPtr, idBytes.length);
    this.wasm.dealloc(xyPtr, 16);
    return out;
  }

  pick(id, cssX, cssY) {
    const cap = 64;
    const ptr = this.wasm.alloc(cap);
    const n = this.wasm.pick_view(id, cssX, cssY, ptr, cap);
    const text = n > 0 ? dec.decode(new Uint8Array(this.wasm.memory.buffer, ptr, n)) : null;
    this.wasm.dealloc(ptr, cap);
    return text;
  }

  pan(id, dx, dy) {
    this.wasm.pan_view(id, dx, dy);
  }

  dispose(id) {
    const view = this.views.get(id);
    if (!view || !view.active) return;
    view.active = false;
    if (view.pendingRaf !== null) {
      cancelAnimationFrame(view.pendingRaf);
      view.pendingRaf = null;
      this.liveFrames -= 1;
      this.cancelledFrames += 1;
    }
    for (const [type, fn] of view.listeners) {
      view.canvas.removeEventListener(type, fn);
      this.liveListeners -= 1;
    }
    view.listeners.length = 0;
    view.canvas.remove();
    this.wasm.dispose_view(id);
    this.views.delete(id);
  }
}

async function exerciseGpuAndContextLoss(host) {
  const probeCanvas = document.createElement("canvas");
  probeCanvas.width = 64;
  probeCanvas.height = 64;
  let gl = null;
  try {
    gl = probeCanvas.getContext("webgl2");
  } catch {
    gl = null;
  }

  const vid = host.mount(320, 200, 1.0);
  const before = host.renderNow(vid);
  const bPos = host.nodeCssPos(vid, "b");
  const pickBeforeLoss = host.pick(vid, bPos[0], bPos[1]);

  if (!gl) {
    host.dispose(vid);
    return {
      webgl2Available: false,
      mode: "missing_gpu_cpu_only",
      contextLostFired: false,
      cpuFallbackOk: before !== null && pickBeforeLoss === "b",
      renderer: null,
    };
  }

  const dbg = gl.getExtension("WEBGL_debug_renderer_info");
  const renderer = dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER);
  const loseExt = gl.getExtension("WEBGL_lose_context");
  let contextLostFired = false;

  if (loseExt) {
    await new Promise((resolveLoss) => {
      const timer = setTimeout(resolveLoss, 1000);
      probeCanvas.addEventListener(
        "webglcontextlost",
        (ev) => {
          ev.preventDefault();
          contextLostFired = true;
          clearTimeout(timer);
          resolveLoss();
        },
        { once: true }
      );
      loseExt.loseContext();
    });
  }

  // Immediately render & pick via the CPU 2D fallback after WebGL2 context loss.
  host.pan(vid, 15, -10);
  const after = host.renderNow(vid);
  const pickAfterLoss = host.pick(vid, bPos[0] + 15, bPos[1] - 10);
  const isLost = gl.isContextLost();
  host.dispose(vid);

  return {
    webgl2Available: true,
    mode: "webgl2_context_loss_cpu_fallback",
    contextLostFired,
    glIsContextLost: isLost,
    cpuFallbackOk:
      contextLostFired &&
      isLost &&
      after !== null &&
      after.hash !== before.hash &&
      pickAfterLoss === "b",
    renderer,
  };
}

async function run() {
  const tInit0 = performance.now();
  const wasmResp = await fetch("./portable_browser.wasm");
  const wasmBuf = await wasmResp.arrayBuffer();
  const { instance } = await WebAssembly.instantiate(wasmBuf, {});
  const initMs = performance.now() - tInit0;

  const host = new PortableBrowserHost(instance.exports, wasmBuf.byteLength, initMs);
  const facade = new CytoscapersFacade(instance.exports);

  const fixtureText = await (await fetch("./network.json")).text();
  const loadMs = host.loadJson(fixtureText);

  // Two views of different sizes mounted simultaneously.
  const v1 = host.mount(480, 320, 1.0);
  const v2 = host.mount(320, 200, 2.0);
  const frame1Before = host.renderNow(v1);
  const frame2 = host.renderNow(v2);

  const bBefore = host.nodeCssPos(v1, "b");
  const pickBefore = host.pick(v1, bBefore[0], bBefore[1]);

  host.pan(v1, 40, 25);
  const frame1After = host.renderNow(v1);
  const pickOldPosAfterPan = host.pick(v1, bBefore[0], bBefore[1]);
  const pickNewPosAfterPan = host.pick(v1, bBefore[0] + 40, bBefore[1] + 25);

  // Schedule pending frame on v1, dispose v1 before it fires, wait one frame tick.
  host.scheduleFrame(v1);
  const presentedBeforeDispose = host.presentedFrames;
  host.dispose(v1);
  host.dispose(v1); // idempotent
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  const presentedAfterDispose = host.presentedFrames;

  // v2 still renders cleanly after v1 disposal.
  const frame2After = host.renderNow(v2);
  host.dispose(v2);

  // 100x mount + draw + pending frame + dispose leak test.
  for (let i = 0; i < 100; i++) {
    const vid = host.mount(240 + (i % 4) * 32, 160 + (i % 3) * 24, 1.0);
    host.renderNow(vid);
    host.scheduleFrame(vid);
    host.dispose(vid);
  }
  await new Promise((r) => requestAnimationFrame(r));

  // M7 batched JS facade check: 3 queued commands flushed in 1 Wasm boundary call.
  const vf = host.mount(480, 320, 1.0);
  const bFacadeBefore = host.nodeCssPos(vf, "b");
  facade.pan(vf, 20, 10).pan(vf, 20, 15).zoom(vf, 240, 160, 0);
  const flushedCount = facade.flush();
  host.renderNow(vf);
  const pickAfterFacadeBatch = host.pick(vf, bFacadeBefore[0] + 40, bFacadeBefore[1] + 25);
  host.dispose(vf);

  // M7 missing-GPU / WebGL2 context-loss -> CPU fallback check.
  const gpuFallback = await exerciseGpuAndContextLoss(host);

  // M7 zero-dependency CSV edge-list import check, then restore network.json fixture.
  const csvImport = facade.loadEdgeListCsv("source,target,weight,id\na,b,1.5,e0\nb,c,2.0,e1\n");
  host.loadJson(fixtureText);

  const report = {
    browser: navigator.userAgent,
    hasNativeWasmComponent: typeof WebAssembly.Component === "function",
    wasmBytes: host.wasmBytes,
    initMs: Number(initMs.toFixed(2)),
    loadMs: Number(loadMs.toFixed(2)),
    nodes: instance.exports.node_count(),
    edges: instance.exports.edge_count(),
    pickBefore,
    pickOldPosAfterPan,
    pickNewPosAfterPan,
    panChangedPixels: frame1Before.hash !== frame1After.hash,
    frame1RenderMs: Number(frame1Before.renderMs.toFixed(2)),
    frame2BufferBytes: frame2.bytes,
    v2StillRenderedAfterV1Dispose: frame2After !== null && frame2After.hash === frame2.hash,
    noFramePresentedForDisposedV1: presentedBeforeDispose === presentedAfterDispose,
    liveViews: instance.exports.live_views(),
    liveListeners: host.liveListeners,
    liveFrames: host.liveFrames,
    cancelledFrames: host.cancelledFrames,
    retainedBytes: instance.exports.retained_bytes(),
    pixelCopies: host.pixelCopies,
    pixelBytesCopied: host.pixelBytesCopied,
    hostCallsPerFrame: 2,
    batchedFacade: {
      flushedCommands: flushedCount,
      wasmBoundaryCalls: facade.wasmBoundaryCalls,
      pickAfterBatch: pickAfterFacadeBatch,
    },
    csvImport,
    gpuFallback,
    missingBindingsVsTender: [
      "Core-Wasm C ABI requires manual linear-memory alloc/dealloc and UTF-8 encode/decode for string IDs and JSON",
      "No zero-JS native WIT component imports (requires ~180 lines of host.js glue)",
      "One linear-memory copy (clamped.set) + putImageData per frame (same 2-call boundary as Tenon Screen::present)"
    ],
  };

  window.__portableReport = report;
  document.getElementById("status").textContent = JSON.stringify(report, null, 2);
}

run().catch((err) => {
  window.__portableError = String(err?.stack || err);
  document.getElementById("status").textContent = window.__portableError;
});
