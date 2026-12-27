// Time-boxed M3 WebGL2 feasibility experiment:
// - Indexed RG32F GPU position texture + static edge node-index buffer + instanced discs
// - Proves 0 graph bytes uploaded during camera sweep
// - Proves 1 single bulk position upload on all-node motion (0 edge buffer uploads)
// - Proves context-loss pause + restore recovery AND unrecoverable fallback to CPU Scene

const W = 814;
const H = 432;

const EDGE_VS = `#version 300 es
precision highp float;
in float a_node_idx;
uniform sampler2D u_pos_tex;
uniform int u_tex_width;
uniform vec2 u_viewport;
uniform float u_zoom;
uniform vec2 u_pan;
void main() {
  int idx = int(a_node_idx);
  vec2 model = texelFetch(u_pos_tex, ivec2(idx % u_tex_width, idx / u_tex_width), 0).xy;
  vec2 css = model * u_zoom + u_pan;
  vec2 ndc = vec2((css.x / u_viewport.x) * 2.0 - 1.0, 1.0 - (css.y / u_viewport.y) * 2.0);
  gl_Position = vec4(ndc, 0.0, 1.0);
}`;

const EDGE_FS = `#version 300 es
precision mediump float;
out vec4 outColor;
void main() {
  outColor = vec4(0.706, 0.706, 0.706, 0.65);
}`;

const NODE_VS = `#version 300 es
precision highp float;
in vec2 a_corner;
in vec4 a_color;
uniform sampler2D u_pos_tex;
uniform int u_tex_width;
uniform vec2 u_viewport;
uniform float u_zoom;
uniform vec2 u_pan;
uniform float u_radius_css;
out vec2 v_local;
out vec4 v_color;
void main() {
  int idx = gl_InstanceID;
  vec2 model = texelFetch(u_pos_tex, ivec2(idx % u_tex_width, idx / u_tex_width), 0).xy;
  vec2 center = model * u_zoom + u_pan;
  float r = max(u_radius_css, 1.0);
  vec2 css = center + a_corner * (r + 1.0);
  vec2 ndc = vec2((css.x / u_viewport.x) * 2.0 - 1.0, 1.0 - (css.y / u_viewport.y) * 2.0);
  gl_Position = vec4(ndc, 0.0, 1.0);
  v_local = a_corner * (r + 1.0);
  v_color = a_color;
}`;

const NODE_FS = `#version 300 es
precision highp float;
in vec2 v_local;
in vec4 v_color;
uniform float u_radius_css;
out vec4 outColor;
void main() {
  float r = max(u_radius_css, 1.0);
  float dist = length(v_local);
  float alpha = clamp(r + 0.5 - dist, 0.0, 1.0) * v_color.a;
  if (alpha <= 0.001) discard;
  outColor = vec4(v_color.rgb, alpha);
}`;

function compileProgram(gl, vsSrc, fsSrc) {
  const compile = (type, src) => {
    const sh = gl.createShader(type);
    gl.shaderSource(sh, src);
    gl.compileShader(sh);
    if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
      throw new Error(`Shader compile error: ${gl.getShaderInfoLog(sh)}`);
    }
    return sh;
  };
  const prog = gl.createProgram();
  const vs = compile(gl.VERTEX_SHADER, vsSrc);
  const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    throw new Error(`Program link error: ${gl.getProgramInfoLog(prog)}`);
  }
  return prog;
}

function hashRgba(bytes) {
  let h = 2166136261 >>> 0;
  let nonWhite = 0;
  for (let i = 0; i < bytes.length; i += 4) {
    const r = bytes[i], g = bytes[i + 1], b = bytes[i + 2];
    if (r !== 255 || g !== 255 || b !== 255) nonWhite++;
    h ^= r; h = Math.imul(h, 16777619) >>> 0;
    h ^= g; h = Math.imul(h, 16777619) >>> 0;
    h ^= b; h = Math.imul(h, 16777619) >>> 0;
  }
  return { hash: h >>> 0, nonWhite };
}

class RetainedWebGL2Scene {
  constructor(canvas, wasm) {
    this.canvas = canvas;
    this.wasm = wasm;
    this.gl = canvas.getContext("webgl2", { preserveDrawingBuffer: true, antialias: false });
    if (!this.gl) throw new Error("WebGL2 unavailable");
    this.contextLost = false;
    this.submissionsSkippedWhileLost = 0;
    this.uploadStats = {
      positionUploadCalls: 0,
      positionBytesUploaded: 0,
      edgeUploadCalls: 0,
      edgeBytesUploaded: 0,
      colorUploadCalls: 0,
      colorBytesUploaded: 0,
    };
    this.resources = null;
    this.initGpuResources();
  }

  initGpuResources() {
    const gl = this.gl;
    const wasm = this.wasm;

    const edgeProg = compileProgram(gl, EDGE_VS, EDGE_FS);
    const nodeProg = compileProgram(gl, NODE_VS, NODE_FS);

    // 1. Indexed RG32F position texture.
    const posTex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, posTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    const tw = wasm.tex_width();
    const th = wasm.tex_height();
    const posView = new Float32Array(wasm.memory.buffer, wasm.pos_tex_ptr(), wasm.pos_tex_len());
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RG32F, tw, th, 0, gl.RG, gl.FLOAT, posView);
    this.uploadStats.positionUploadCalls += 1;
    this.uploadStats.positionBytesUploaded += posView.byteLength;

    // 2. Static edge endpoint index VBO (uploaded once; never re-uploaded on pan/zoom/move!).
    const edgeVao = gl.createVertexArray();
    gl.bindVertexArray(edgeVao);
    const edgeBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, edgeBuf);
    const edgeView = new Float32Array(
      wasm.memory.buffer,
      wasm.edge_indices_ptr(),
      wasm.edge_indices_len()
    );
    gl.bufferData(gl.ARRAY_BUFFER, edgeView, gl.STATIC_DRAW);
    this.uploadStats.edgeUploadCalls += 1;
    this.uploadStats.edgeBytesUploaded += edgeView.byteLength;
    const edgeLoc = gl.getAttribLocation(edgeProg, "a_node_idx");
    gl.enableVertexAttribArray(edgeLoc);
    gl.vertexAttribPointer(edgeLoc, 1, gl.FLOAT, false, 0, 0);

    // 3. Instanced disc VAO (unit quad + per-instance RGBA8 colours).
    const nodeVao = gl.createVertexArray();
    gl.bindVertexArray(nodeVao);
    const quadBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quadBuf);
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]),
      gl.STATIC_DRAW
    );
    const cornerLoc = gl.getAttribLocation(nodeProg, "a_corner");
    gl.enableVertexAttribArray(cornerLoc);
    gl.vertexAttribPointer(cornerLoc, 2, gl.FLOAT, false, 0, 0);

    const colorBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, colorBuf);
    const colorView = new Uint8Array(wasm.memory.buffer, wasm.colors_ptr(), wasm.colors_len());
    gl.bufferData(gl.ARRAY_BUFFER, colorView, gl.STATIC_DRAW);
    this.uploadStats.colorUploadCalls += 1;
    this.uploadStats.colorBytesUploaded += colorView.byteLength;
    const colorLoc = gl.getAttribLocation(nodeProg, "a_color");
    gl.enableVertexAttribArray(colorLoc);
    gl.vertexAttribPointer(colorLoc, 4, gl.UNSIGNED_BYTE, true, 0, 0);
    gl.vertexAttribDivisor(colorLoc, 1);

    gl.bindVertexArray(null);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);

    this.resources = {
      edgeProg,
      nodeProg,
      posTex,
      edgeVao,
      edgeBuf,
      nodeVao,
      quadBuf,
      colorBuf,
      edgeUniforms: {
        posTex: gl.getUniformLocation(edgeProg, "u_pos_tex"),
        texWidth: gl.getUniformLocation(edgeProg, "u_tex_width"),
        viewport: gl.getUniformLocation(edgeProg, "u_viewport"),
        zoom: gl.getUniformLocation(edgeProg, "u_zoom"),
        pan: gl.getUniformLocation(edgeProg, "u_pan"),
      },
      nodeUniforms: {
        posTex: gl.getUniformLocation(nodeProg, "u_pos_tex"),
        texWidth: gl.getUniformLocation(nodeProg, "u_tex_width"),
        viewport: gl.getUniformLocation(nodeProg, "u_viewport"),
        zoom: gl.getUniformLocation(nodeProg, "u_zoom"),
        pan: gl.getUniformLocation(nodeProg, "u_pan"),
        radius: gl.getUniformLocation(nodeProg, "u_radius_css"),
      },
    };
  }

  uploadPositionsBulk() {
    if (this.contextLost || !this.resources) return;
    const gl = this.gl;
    const wasm = this.wasm;
    const tw = wasm.tex_width();
    const th = wasm.tex_height();
    const posView = new Float32Array(wasm.memory.buffer, wasm.pos_tex_ptr(), wasm.pos_tex_len());
    gl.bindTexture(gl.TEXTURE_2D, this.resources.posTex);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, tw, th, gl.RG, gl.FLOAT, posView);
    this.uploadStats.positionUploadCalls += 1;
    this.uploadStats.positionBytesUploaded += posView.byteLength;
  }

  draw() {
    if (this.contextLost || !this.resources) {
      this.submissionsSkippedWhileLost += 1;
      return false;
    }
    const gl = this.gl;
    const wasm = this.wasm;
    const r = this.resources;
    const zoom = wasm.camera_zoom();
    const panX = wasm.camera_pan_x();
    const panY = wasm.camera_pan_y();
    const tw = wasm.tex_width();

    gl.viewport(0, 0, W, H);
    gl.clearColor(1, 1, 1, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);

    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, r.posTex);

    // Draw call 1: straight edges via indexed lookup into position texture.
    gl.useProgram(r.edgeProg);
    gl.uniform1i(r.edgeUniforms.posTex, 0);
    gl.uniform1i(r.edgeUniforms.texWidth, tw);
    gl.uniform2f(r.edgeUniforms.viewport, W, H);
    gl.uniform1f(r.edgeUniforms.zoom, zoom);
    gl.uniform2f(r.edgeUniforms.pan, panX, panY);
    gl.bindVertexArray(r.edgeVao);
    gl.drawArrays(gl.LINES, 0, wasm.edge_count() * 2);

    // Draw call 2: instanced antialiased discs via indexed lookup into position texture.
    gl.useProgram(r.nodeProg);
    gl.uniform1i(r.nodeUniforms.posTex, 0);
    gl.uniform1i(r.nodeUniforms.texWidth, tw);
    gl.uniform2f(r.nodeUniforms.viewport, W, H);
    gl.uniform1f(r.nodeUniforms.zoom, zoom);
    gl.uniform2f(r.nodeUniforms.pan, panX, panY);
    gl.uniform1f(r.nodeUniforms.radius, 4.0 * zoom);
    gl.bindVertexArray(r.nodeVao);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, wasm.node_count());
    gl.bindVertexArray(null);
    return true;
  }

  readbackHash() {
    const px = new Uint8Array(W * H * 4);
    this.gl.readPixels(0, 0, W, H, this.gl.RGBA, this.gl.UNSIGNED_BYTE, px);
    return hashRgba(px);
  }

  discardResources() {
    this.resources = null;
  }
}

const median = (a) => {
  const s = [...a].sort((x, y) => x - y);
  return s[Math.floor(s.length / 2)];
};

async function run() {
  const params = new URLSearchParams(location.search);
  const nNodes = Number(params.get("nodes") || 10000);

  const resp = await fetch("./webgl2_experiment.wasm");
  const wasmBuf = await resp.arrayBuffer();
  const { instance } = await WebAssembly.instantiate(wasmBuf, {});
  const wasm = instance.exports;

  const edges = wasm.init_scene(nNodes, W, H);
  const stage = document.getElementById("stage");
  const canvas = document.createElement("canvas");
  canvas.width = W;
  canvas.height = H;
  stage.appendChild(canvas);

  const renderer = new RetainedWebGL2Scene(canvas, wasm);
  const debugExt = renderer.gl.getExtension("WEBGL_debug_renderer_info");
  const glRenderer = debugExt
    ? renderer.gl.getParameter(debugExt.UNMASKED_RENDERER_WEBGL)
    : renderer.gl.getParameter(renderer.gl.RENDERER);

  let restoredPromiseResolve = null;
  let lostEvents = 0;
  let restoredEvents = 0;
  canvas.addEventListener("webglcontextlost", (e) => {
    e.preventDefault();
    lostEvents += 1;
    renderer.contextLost = true;
    renderer.discardResources();
  });
  canvas.addEventListener("webglcontextrestored", () => {
    restoredEvents += 1;
    renderer.contextLost = false;
    renderer.initGpuResources();
    if (restoredPromiseResolve) {
      restoredPromiseResolve();
      restoredPromiseResolve = null;
    }
  });

  // 1. Initial frame.
  renderer.draw();
  const initialHash = renderer.readbackHash();

  // 2. Camera sweep (30 frames of pan + zoom) with ZERO graph bytes uploaded.
  const uploadsBeforeSweep = { ...renderer.uploadStats };
  const sweepTimes = [];
  const sweepHashes = new Set([initialHash.hash]);
  for (let i = 0; i < 30; i++) {
    const t0 = performance.now();
    wasm.pan_camera(i < 15 ? 2.5 : -2.5, i < 15 ? 1.5 : -1.5);
    wasm.zoom_camera(W * 0.5, H * 0.5, i < 15 ? -30 : 30);
    renderer.draw();
    // Synchronize on 1 pixel every frame to include GPU completion cleanly.
    const onePx = new Uint8Array(4);
    renderer.gl.readPixels(0, 0, 1, 1, renderer.gl.RGBA, renderer.gl.UNSIGNED_BYTE, onePx);
    sweepTimes.push(performance.now() - t0);
    if (i === 14 || i === 29) {
      sweepHashes.add(renderer.readbackHash().hash);
    }
  }
  const graphBytesDuringCameraSweep =
    (renderer.uploadStats.positionBytesUploaded - uploadsBeforeSweep.positionBytesUploaded) +
    (renderer.uploadStats.edgeBytesUploaded - uploadsBeforeSweep.edgeBytesUploaded) +
    (renderer.uploadStats.colorBytesUploaded - uploadsBeforeSweep.colorBytesUploaded);

  // 3. Single bulk position update: move all nodes in Rust, upload position texture ONCE (0 edge bytes!).
  const uploadsBeforeMove = { ...renderer.uploadStats };
  const hashBeforeMove = renderer.readbackHash();
  const tMove0 = performance.now();
  wasm.bulk_move_nodes(1);
  renderer.uploadPositionsBulk();
  renderer.draw();
  const onePxMove = new Uint8Array(4);
  renderer.gl.readPixels(0, 0, 1, 1, renderer.gl.RGBA, renderer.gl.UNSIGNED_BYTE, onePxMove);
  const bulkMoveMs = performance.now() - tMove0;
  const hashAfterMove = renderer.readbackHash();

  const bulkPositionUploadCalls =
    renderer.uploadStats.positionUploadCalls - uploadsBeforeMove.positionUploadCalls;
  const bulkEdgeBytesDuringMove =
    renderer.uploadStats.edgeBytesUploaded - uploadsBeforeMove.edgeBytesUploaded;

  // 4. Context loss + restoration recovery test.
  const loseExt = renderer.gl.getExtension("WEBGL_lose_context");
  let contextRecoveryPassed = false;
  let cpuFallbackPassed = false;
  let cpuFallbackNonWhite = 0;
  const cameraBeforeLoss = [wasm.camera_zoom(), wasm.camera_pan_x(), wasm.camera_pan_y()];

  if (loseExt) {
    const restored = new Promise((r) => {
      restoredPromiseResolve = r;
    });
    loseExt.loseContext();
    await new Promise((r) => setTimeout(r, 30));
    // Attempted draw while lost must skip submission harmlessly.
    const drewWhileLost = renderer.draw();
    loseExt.restoreContext();
    await Promise.race([restored, new Promise((r) => setTimeout(r, 2000))]);
    const drewAfterRestore = renderer.draw();
    const hashAfterRestore = renderer.readbackHash();
    contextRecoveryPassed =
      lostEvents >= 1 &&
      restoredEvents >= 1 &&
      !drewWhileLost &&
      drewAfterRestore &&
      hashAfterRestore.hash === hashAfterMove.hash &&
      hashAfterRestore.nonWhite > 0;

    // 5. Unrecoverable loss -> replace canvas and fall back to Cytoscapers CPU Scene!
    loseExt.loseContext();
    await new Promise((r) => setTimeout(r, 30));
    canvas.remove();
    const cpuCanvas = document.createElement("canvas");
    cpuCanvas.width = W;
    cpuCanvas.height = H;
    stage.appendChild(cpuCanvas);
    const ctx2d = cpuCanvas.getContext("2d");
    const ptr = wasm.render_cpu_fallback();
    const len = wasm.cpu_fallback_len();
    const clamped = new Uint8ClampedArray(len);
    clamped.set(new Uint8ClampedArray(wasm.memory.buffer, ptr, len));
    ctx2d.putImageData(new ImageData(clamped, W, H), 0, 0);
    const cpuHash = hashRgba(clamped);
    cpuFallbackNonWhite = cpuHash.nonWhite;
    const cameraAfterFallback = [wasm.camera_zoom(), wasm.camera_pan_x(), wasm.camera_pan_y()];
    cpuFallbackPassed =
      cpuHash.nonWhite > 0 &&
      cameraAfterFallback[0] === cameraBeforeLoss[0] &&
      cameraAfterFallback[1] === cameraBeforeLoss[1] &&
      cameraAfterFallback[2] === cameraBeforeLoss[2];
  }

  const report = {
    nodes: nNodes,
    edges,
    viewport: { width: W, height: H },
    glRenderer,
    wasmBytes: wasmBuf.byteLength,
    drawCallsPerFrame: 2,
    initialNonWhitePixels: initialHash.nonWhite,
    cameraSweepFrames: sweepTimes.length,
    cameraSweepMedianMs: Number(median(sweepTimes).toFixed(2)),
    cameraSweepDistinctHashes: sweepHashes.size,
    graphBytesUploadedDuringCameraSweep: graphBytesDuringCameraSweep,
    bulkMoveMs: Number(bulkMoveMs.toFixed(2)),
    bulkPositionUploadCalls,
    bulkEdgeBytesDuringMove,
    bulkMoveChangedPixels: hashBeforeMove.hash !== hashAfterMove.hash,
    submissionsSkippedWhileLost: renderer.submissionsSkippedWhileLost,
    contextRecoveryPassed,
    cpuFallbackPassed,
    cpuFallbackNonWhite,
    tenonHostGapsForWebGL2: [
      "HTMLCanvasElement.getContext currently typed for '2d' only in tenon/wit/deps/wasm-js/global.wit",
      "Missing WebGL2RenderingContext resource: createShader/shaderSource/compileShader/createProgram/attachShader/linkProgram",
      "Missing GPU buffer/VAO/texture resources: createBuffer/bufferData, createVertexArray/bindVertexArray/vertexAttribPointer/vertexAttribDivisor, createTexture/texImage2D/texSubImage2D",
      "Missing draw/state calls: uniform*, clearColor/clear, viewport, enable/blendFunc, drawArrays, drawArraysInstanced",
      "Missing WebGL context-loss event bindings: webglcontextlost / webglcontextrestored + getExtension"
    ],
  };

  window.__webgl2Report = report;
  document.getElementById("out").textContent = JSON.stringify(report, null, 2);
}

run().catch((err) => {
  window.__webgl2Error = `${err?.message || err}\n${err?.stack || ""}`;
  document.getElementById("out").textContent = window.__webgl2Error;
});
