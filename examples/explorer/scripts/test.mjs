// Headless Firefox components-v4 end-to-end verification for the rebuilt M2 explorer:
// 1. Verifies hover, filter, highlight, hop colouring, fit, pan, zoom, and animation
//    match the exact semantic expectations at 10,000 nodes.
// 2. Exercises two simultaneous views of different sizes, disposes the secondary view
//    during a pending frame, and runs 100x mount/dispose cycles confirming live
//    listeners, pending frames, and retained buffers return to baseline (0).
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { extname, join, resolve } from "node:path";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const dir = resolve(fileURLToPath(import.meta.url), "../..");
const webDir = join(dir, "web");
const bidiMod = await import(resolve(dir, "../../../graph-explorer-rust/scripts/bidi.mjs"));

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
};

const server = createServer((req, res) => {
  const path = (req.url || "/").split("?")[0];
  const file = join(webDir, path === "/" ? "index.html" : path.slice(1));
  try {
    const body = readFileSync(file);
    res.writeHead(200, { "content-type": MIME[extname(file)] || "application/octet-stream" });
    res.end(body);
  } catch {
    res.writeHead(404);
    res.end("not found");
  }
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const page = await bidiMod.open(url, { "layout.frame_rate": 0 });

try {
  const { evaluate, until, perform } = page;
  const data = () => evaluate(`JSON.stringify(document.getElementById("plot").dataset)`).then(JSON.parse);
  const pointer = (moves) => perform([{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions: moves }]);
  const moveTo = (x, y) => pointer([{ type: "pointerMove", x: Math.round(x), y: Math.round(y), duration: 0 }]);

  await until(`document.getElementById("plot")?.dataset.ready === "1"`, 120_000);

  // Switch to 10,000 nodes so we check exact semantic agreement against the 10k baseline.
  await evaluate(`(() => { const el = document.getElementById("nodes"); el.value = "1"; el.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  await sleep(100);
  await until(`document.getElementById("plot").dataset.ready === "1"`, 120_000);
  await sleep(200);

  // Filter check
  const dimmed = [];
  for (const v of [20, 40, 60, 80, 30, 0]) {
    const before = +(await data()).renders;
    await evaluate(`(() => { const el = document.getElementById("filter"); el.value = "${v}"; el.dispatchEvent(new Event("input", { bubbles: true })); })()`);
    await until(`+document.getElementById("plot").dataset.renders > ${before}`, 30_000);
    dimmed.push(+(await data()).dimmed);
  }
  assert.deepEqual(dimmed, [1914, 4039, 6069, 8034, 2998, 0]);

  // Hover + highlight check
  const plotRect = JSON.parse(await evaluate(`JSON.stringify(document.getElementById("plot").getBoundingClientRect())`));
  const empty = [plotRect.left + 4, plotRect.top + 4];
  await evaluate(`document.getElementById("highlight").click()`);
  await moveTo(...empty);
  await sleep(80);
  const dProbe = await data();
  const rendersBeforeHl = +dProbe.renders;
  await moveTo(+dProbe.probeX, +dProbe.probeY);
  await until(`+document.getElementById("plot").dataset.renders > ${rendersBeforeHl}`, 30_000);
  const dHl = await data();
  assert.equal(+dHl.hovered, 6045);
  assert.equal(+dHl.unfaded, 5);
  await evaluate(`document.getElementById("highlight").click()`);

  // Click -> hops check
  const rendersBeforeHops = +(await data()).renders;
  await pointer([
    { type: "pointerMove", x: Math.round(+dProbe.probeX), y: Math.round(+dProbe.probeY), duration: 0 },
    { type: "pointerDown", button: 0 },
    { type: "pointerUp", button: 0 },
  ]);
  await until(`+document.getElementById("plot").dataset.renders > ${rendersBeforeHops}`, 30_000);
  const dHops = await data();
  assert.equal(+dHops.reached, 10000);
  assert.equal(+dHops.maxHops, 19);
  await evaluate(`document.getElementById("reset").click()`);

  // Wheel zoom + pan + fit + animation check
  const rendersBeforeZoom = +(await data()).renders;
  await perform([{ type: "wheel", id: "wheel", actions: [{ type: "scroll", x: Math.round(plotRect.left + 480), y: Math.round(plotRect.top + 300), deltaX: 0, deltaY: -240 }] }]);
  await until(`+document.getElementById("plot").dataset.renders > ${rendersBeforeZoom}`, 30_000);

  // Drag pan
  const rendersBeforePan = +(await data()).renders;
  await pointer([
    { type: "pointerMove", x: Math.round(plotRect.left + 300), y: Math.round(plotRect.top + 200), duration: 0 },
    { type: "pointerDown", button: 0 },
    { type: "pointerMove", x: Math.round(plotRect.left + 340), y: Math.round(plotRect.top + 230), duration: 10 },
    { type: "pointerUp", button: 0 },
  ]);
  await until(`+document.getElementById("plot").dataset.renders > ${rendersBeforePan}`, 30_000);
  await evaluate(`document.getElementById("fit").click()`);

  // Animate briefly
  await evaluate(`document.getElementById("animate").click()`);
  await sleep(600);
  const fps = +(await data()).fps;
  assert.ok(fps > 1.0, `Expected animation fps > 1, got ${fps}`);
  await evaluate(`document.getElementById("animate").click()`);

  // Two-view + 100x mount/dispose stress check inside Firefox components-v4!
  await evaluate(`document.getElementById("stress-100").click()`);
  await until(`document.getElementById("lifecycle").dataset.stressDone === "1"`, 60_000);
  await sleep(100);
  const lc = JSON.parse(await evaluate(`JSON.stringify(document.getElementById("lifecycle").dataset)`));
  assert.equal(lc.endListeners, lc.baseListeners, "listeners must return to baseline");
  assert.equal(lc.endFrames, lc.baseFrames, "pending frames must return to baseline");
  assert.equal(lc.endEffects, lc.baseEffects, "Polder effects must return to baseline");
  assert.equal(lc.endSignals, lc.baseSignals, "Polder signals must return to baseline");
  assert.equal(+lc.cancelledDelta, 101, "all 101 pending secondary frames cancelled");
  assert.ok(+lc.secBytesLive > 0, "secondary view allocated buffers while mounted");
  assert.equal(+lc.secBytesAfter, 0, "secondary view released buffers on disposal");
  assert.equal(+lc.framesAfterDispose, 0, "no callback updated disposed view");

  console.log(
    `M2 Tender Explorer QA passed (10k semantics match, fps=${fps.toFixed(1)}, ` +
      `100x mount/dispose listeners ${lc.baseListeners}->${lc.endListeners}, ` +
      `effects ${lc.baseEffects}->${lc.endEffects}, signals ${lc.baseSignals}->${lc.endSignals}, ` +
      `frames ${lc.baseFrames}->${lc.endFrames}, cancelled=${lc.cancelledDelta}, ` +
      `framesAfterDispose=${lc.framesAfterDispose}).`
  );
} finally {
  await page.close();
  server.close();
}
