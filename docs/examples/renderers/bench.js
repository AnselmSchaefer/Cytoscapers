// The same seeded graph and screen-space motion for all three renderers.
const W = 814, H = 432, SCALE = 0.35;
const colors = ['#1666ba', '#22bb8c', '#dc2378', '#e9a323'];
const view = document.querySelector('#view');
const raf = () => new Promise(resolve => requestAnimationFrame(resolve));
const check = (ok, message) => { if (!ok) throw Error(message); };
const dx = (i, t) => (7 * i + 3 * t) % 21 * 0.3 - 3;
const dy = (i, t) => (11 * i + 5 * t) % 17 * 0.3 - 2.4;

function fit(g) {
  let left = Infinity, right = -Infinity, top = Infinity, bottom = -Infinity;
  for (let i = 0; i < g.n; i++) {
    left = Math.min(left, g.x[i]); right = Math.max(right, g.x[i]);
    top = Math.min(top, g.y[i]); bottom = Math.max(bottom, g.y[i]);
  }
  const k = Math.min((W - 96) / (right - left), (H - 72) / (bottom - top));
  for (let i = 0; i < g.n; i++) {
    g.x[i] = (g.x[i] - (left + right) / 2) * k;
    g.y[i] = (g.y[i] - (top + bottom) / 2) * k;
  }
}

function glReader(gl) {
  check(gl.drawingBufferWidth === W && gl.drawingBufferHeight === H, 'WebGL dimensions');
  const pixel = new Uint8Array(4);
  return {
    gpu: gl.getParameter(gl.getExtension('WEBGL_debug_renderer_info')?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER),
    read(full) {
      const data = full ? new Uint8Array(W * H * 4) : pixel;
      gl.readPixels(0, 0, full ? W : 1, full ? H : 1, gl.RGBA, gl.UNSIGNED_BYTE, data);
      check(!gl.isContextLost() && gl.getError() === gl.NO_ERROR, 'WebGL frame failed');
      return data;
    },
  };
}

function sigmaView(g) {
  const graph = new graphology.MultiDirectedGraph();
  for (let i = 0; i < g.n; i++) {
    graph.addNode(i, {x: g.x[i], y: -g.y[i], size: 4 * SCALE, color: colors[i % 4]});
  }
  for (let e = 0; e < g.src.length; e++) {
    graph.addEdgeWithKey(e, g.src[e], g.dst[e], {size: SCALE, color: '#b4b4b4'});
  }
  check(graph.order === g.n && graph.size === g.src.length, 'Graphology counts');
  const renderer = new Sigma(graph, view, {settings: {
    autoRescale: false, renderLabels: false, renderEdgeLabels: false, hideEdgesOnMove: false,
    zoomToSizeRatioFunction: ratio => ratio, minNodeSize: 0, minEdgeThickness: 0, antialiasEdges: true,
  }});
  const gl = renderer.getWebGLContext();
  return {
    ...glReader(gl),
    async draw(t, px, py, zoom) {
      const done = new Promise(resolve => renderer.once('afterRender', resolve));
      renderer.getCamera().setState({x: 0.5 - px / W, y: 0.5 + py / W, ratio: 1 / zoom});
      if (t) graph.updateEachNodeAttributes((id, a) => {
        a.x = g.x[id] + dx(+id, t);
        a.y = -g.y[id] - dy(+id, t);
        return a;
      }, {attributes: ['x', 'y']});
      await done;
    },
    probe() { return renderer.graphToViewport(graph.getNodeAttributes(0)); },
    dispose() { renderer.kill(); },
  };
}

function cyView(g, webgl = false) {
  const nodes = Array.from(g.x, (x, i) => ({
    data: {id: String(i), color: colors[i % 4]}, position: {x, y: g.y[i]},
  }));
  const edges = Array.from(g.src, (s, i) => ({data: {id: 'e' + i, source: String(s), target: String(g.dst[i])}}));
  const cy = cytoscape({
    container: view, elements: {nodes, edges}, layout: {name: 'preset', fit: false},
    pixelRatio: 1, webgl, hideEdgesOnViewport: false, textureOnViewport: false,
    style: [
      {selector: 'node', style: {width: 8 * SCALE, height: 8 * SCALE, 'background-color': 'data(color)'}},
      {selector: 'edge', style: {width: SCALE, 'line-color': '#b4b4b4', 'curve-style': 'haystack', 'haystack-radius': 0}},
    ],
  });
  const collection = cy.nodes();
  check(collection.length === g.n && cy.edges().length === g.src.length, 'Cytoscape counts');
  const layer = view.querySelector(webgl ? 'canvas[data-id$="-webgl"]' : 'canvas[data-id$="-node"]');
  const ctx = layer.getContext(webgl ? 'webgl2' : '2d');
  // Cytoscape 3.35.1 emits "render" on its Canvas path only. Observe the
  // end of the actual renderer call on both paths without forcing a redraw.
  const renderer = cy.renderer();
  const render = renderer.render;
  let completed;
  renderer.render = function (...args) {
    const result = render.apply(this, args);
    if (!args[0]?.forcedContext && completed) {
      completed();
      completed = undefined;
    }
    return result;
  };
  return {
    async draw(t, px, py, zoom) {
      const done = new Promise(resolve => { completed = resolve; });
      cy.batch(() => {
        if (cy.zoom() !== zoom) cy.zoom(zoom);
        if (!t) cy.pan({x: W / 2 + px, y: H / 2 + py});
        if (t) collection.positions((node, i) => ({x: g.x[i] + dx(i, t), y: g.y[i] + dy(i, t)}));
      });
      await done;
    },
    probe() { return collection[0].renderedPosition(); },
    ...(webgl ? glReader(ctx) : {
      read(full) { return ctx.getImageData(0, 0, full ? W : 1, full ? H : 1).data; },
    }),
    dispose() { cy.destroy(); },
  };
}

async function boxerView(g) {
  const e = (await WebAssembly.instantiate(Uint8Array.fromBase64(wasm))).instance.exports;
  e.allocate(g.n, g.src.length);
  for (const [i, values] of [g.x, g.y, g.src, g.dst].entries()) {
    new values.constructor(e.memory.buffer, e.column(i), values.length).set(values);
  }
  e.init(W, H, SCALE);
  const canvas = document.createElement('canvas');
  canvas.width = W; canvas.height = H; view.append(canvas);
  const ctx = canvas.getContext('2d');
  let image;
  return {
    async draw(t, px, py, zoom) {
      await raf();
      const p = e.draw(t, SCALE * zoom, W / 2 + px, H / 2 + py);
      if (!image || image.data.buffer !== e.memory.buffer || image.data.byteOffset !== p) {
        image = new ImageData(new Uint8ClampedArray(e.memory.buffer, p, W * H * 4), W, H);
      }
      ctx.putImageData(image, 0, 0);
    },
    read(full) { return ctx.getImageData(0, 0, full ? W : 1, full ? H : 1).data; },
    dispose() { canvas.remove(); },
  };
}

async function trial(name, n, sync) {
  check(devicePixelRatio === 1, 'Expected one device pixel per CSS pixel');
  const g = generate(n);
  fit(g);
  const v = await ({sigma: sigmaView, cytoscape: cyView, cygl: g => cyView(g, true), boxer: boxerView})[name](g);
  const row = {name, n, sync, edges: g.src.length, gpu: v.gpu, browser: navigator.userAgent};
  try {
    await raf(); await raf();
    for (const mode of ['pan', 'zoom', 'move']) {
      const cost = [], warm = 3, frames = name.startsWith('cy') ? (n >= 50000 ? 7 : 11) : 31;
      const hashes = [];
      for (let i = 1; i <= warm + frames; i++) {
        const t = mode === 'move' ? i : 0;
        const px = mode === 'pan' ? (i * 7) % 81 - 40 : 0;
        const py = mode === 'pan' ? (i * 5) % 61 - 30 : 0;
        const zoom = mode !== 'zoom' ? 1 : i <= warm ? 1 + i * 0.2
          : 2 ** (1 - Math.cos(2 * Math.PI * (i - warm - 1) / (frames - 1)));
        const start = performance.now();
        await v.draw(t, px, py, zoom);
        if (sync) v.read(false); // Optional readback includes queued GPU work.
        const elapsed = performance.now() - start;
        if (i > warm) cost.push(elapsed);
        if (i <= 2 || i === warm + frames) {
          const point = v.probe?.();
          const x = W / 2 + px + g.x[0] * zoom + (t ? dx(0, t) : 0);
          const y = H / 2 + py + g.y[0] * zoom + (t ? dy(0, t) : 0);
          if (point) check(Math.hypot(point.x - x, point.y - y) < 0.1, JSON.stringify({mode, point, x, y}));
          const bytes = v.read(true);
          let ink = 0, hash = 7;
          for (let j = 0; j < bytes.length; j += 4) {
            if (bytes[j + 3] && bytes[j] < 250) ink++;
            hash = Math.imul(hash ^ bytes[j] ^ (bytes[j + 3] << 8), 16777619);
          }
          check(ink > 500, 'Blank frame ' + ink);
          hashes.push(hash);
        }
      }
      check(new Set(hashes).size === 3, 'Unchanging ' + mode + ' frame');
      const sorted = cost.toSorted((a, b) => a - b);
      row[mode] = {median: sorted[frames >> 1], p95: sorted[Math.ceil(frames * .95) - 1], cost, hashes};
    }
    return row;
  } finally { v.dispose(); }
}
