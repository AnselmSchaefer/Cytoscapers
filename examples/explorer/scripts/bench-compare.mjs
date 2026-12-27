// Runs 5 alternating fresh benchmark runs per configuration comparing the unmodified
// pre-extraction sibling Rust explorer (../graph-explorer-rust) against the rebuilt
// Cytoscapers M2 explorer (examples/explorer) on the exact same machine and Firefox build.
//
// Usage (from Cytoscapers root):
//   node examples/explorer/scripts/bench-compare.mjs [--runs 5] [--out docs/examples/baselines/m2-explorer-comparison.json]
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { extname, join, resolve } from "node:path";
import { readFileSync, writeFileSync } from "node:fs";
import { cpus, platform, release } from "node:os";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(import.meta.url), "../../../..");
const m2WebDir = join(root, "examples/explorer/web");
const origRoot = resolve(root, "../graph-explorer-rust");
const origWebDir = join(origRoot, "web");
const bidiMod = await import(join(origRoot, "scripts/bidi.mjs"));

const args = process.argv.slice(2);
const arg = (name, dflt) => (args.includes(name) ? args[args.indexOf(name) + 1] : dflt);
const runsCount = Number(arg("--runs", 5));
const outPath = resolve(root, arg("--out", "docs/examples/baselines/m2-explorer-comparison.json"));

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
};

function serveDir(webDir) {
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
  return new Promise((r) => server.listen(0, "127.0.0.1", () => r({ server, url: `http://127.0.0.1:${server.address().port}/` })));
}

const median = (a) => {
  const s = [...a].sort((x, y) => x - y);
  return s[Math.floor(s.length / 2)];
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function runSingle(label, webDir, nodesSlider) {
  const { server, url } = await serveDir(webDir);
  const page = await bidiMod.open(url, { "layout.frame_rate": 0 });
  try {
    const { evaluate, until, perform } = page;
    const data = () => evaluate(`JSON.stringify(document.getElementById("plot").dataset)`).then(JSON.parse);
    const num = async (k) => +(await data())[k];
    await until(`document.getElementById("plot")?.dataset.ready === "1"`, 300_000);
    if (nodesSlider !== 5) {
      await evaluate(`(() => { const el = document.getElementById("nodes"); el.value = "${nodesSlider}"; el.dispatchEvent(new Event("change", { bubbles: true })); })()`);
      await sleep(100);
      await until(`document.getElementById("plot").dataset.ready === "1"`, 300_000);
    }
    await sleep(300);
    const d0 = await data();
    const n = nodesSlider * 10_000;
    const out = { label, nodes: n, load: { genMs: +d0.genMs, loadMs: +d0.loadMs, firstRenderMs: +d0.renderMs } };

    async function step(fn, wantAction = true) {
      const before = await data();
      await fn();
      if (wantAction) await until(`+document.getElementById("plot").dataset.actions > ${+before.actions || 0}`, 120_000);
      await until(`+document.getElementById("plot").dataset.renders > ${+before.renders || 0}`, 120_000);
      await sleep(40);
      return data();
    }
    const pointer = (moves) => perform([{ type: "pointer", id: "mouse", parameters: { pointerType: "mouse" }, actions: moves }]);
    const moveTo = (x, y) => pointer([{ type: "pointerMove", x: Math.round(x), y: Math.round(y), duration: 0 }]);
    const plotRect = JSON.parse(await evaluate(`JSON.stringify(document.getElementById("plot").getBoundingClientRect())`));
    const empty = [plotRect.left + 4, plotRect.top + 4];

    const filter = { action: [], render: [], dimmed: [] };
    for (const v of [20, 40, 60, 80, 30, 0]) {
      const d = await step(() => evaluate(`(() => { const el = document.getElementById("filter"); el.value = "${v}"; el.dispatchEvent(new Event("input", { bubbles: true })); })()`));
      filter.action.push(+d.actionMs); filter.render.push(+d.renderMs); filter.dimmed.push(+d.dimmed);
    }
    out.filter = { actionMs: median(filter.action), renderMs: median(filter.render), dimmed: filter.dimmed };

    const hits = [];
    let hovered = -1;
    for (let k = 0; k < 5; k++) {
      await moveTo(...empty); await sleep(60);
      const d = await data();
      await moveTo(+d.probeX, +d.probeY);
      await until(`document.getElementById("plot").dataset.hovered !== "-1"`, 120_000);
      hits.push(await num("hitMs"));
      hovered = +(await data()).hovered;
    }
    out.hover = { hitMs: median(hits), hovered };

    await moveTo(...empty); await sleep(100);
    await evaluate(`document.getElementById("highlight").click()`);
    const hl = { action: [], render: [], unfaded: [] };
    for (let k = 0; k < 3; k++) {
      const d0p = await data();
      const d = await step(() => moveTo(+d0p.probeX, +d0p.probeY));
      hl.action.push(+d.actionMs); hl.render.push(+d.renderMs); hl.unfaded.push(+d.unfaded);
      await step(() => moveTo(...empty));
    }
    await evaluate(`document.getElementById("highlight").click()`);
    out.highlight = { actionMs: median(hl.action), renderMs: median(hl.render), unfaded: hl.unfaded[0] };

    const hop = { action: [], render: [] };
    let reached = 0, maxHops = 0;
    for (let k = 0; k < 3; k++) {
      const dp = await data();
      const d = await step(() => pointer([
        { type: "pointerMove", x: Math.round(+dp.probeX), y: Math.round(+dp.probeY), duration: 0 },
        { type: "pointerDown", button: 0 }, { type: "pointerUp", button: 0 },
      ]));
      hop.action.push(+d.actionMs); hop.render.push(+d.renderMs);
      reached = +d.reached; maxHops = +d.maxHops;
      await step(() => evaluate(`document.getElementById("reset").click()`));
    }
    out.hops = { actionMs: median(hop.action), renderMs: median(hop.render), reached, maxHops };

    await moveTo(...empty); await sleep(60);
    const zoom = [];
    for (const dy of [-240, -240, 240, 240]) {
      const d = await step(() => perform([{ type: "wheel", id: "wheel", actions: [{ type: "scroll", x: Math.round(plotRect.left + 480), y: Math.round(plotRect.top + 300), deltaX: 0, deltaY: dy }] }]), false);
      zoom.push(+d.renderMs);
    }
    await evaluate(`document.getElementById("fit").click()`);
    out.zoom = { renderMs: median(zoom) };

    await evaluate(`document.getElementById("animate").click()`);
    await sleep(n >= 50_000 ? 4000 : 2500);
    out.animate = { fps: await num("fps") };
    await evaluate(`document.getElementById("animate").click()`);
    return out;
  } finally {
    await page.close();
    server.close();
  }
}

function summarize(samples) {
  const stat = (fn) => {
    const vals = samples.map(fn);
    const sorted = [...vals].sort((a, b) => a - b);
    return {
      median: Number(median(vals).toFixed(3)),
      min: Number(sorted[0].toFixed(3)),
      max: Number(sorted[sorted.length - 1].toFixed(3)),
      samples: vals.map((v) => Number(v.toFixed(3))),
    };
  };
  return {
    buildMs: stat((s) => s.load.loadMs),
    firstRenderMs: stat((s) => s.load.firstRenderMs),
    filterActionMs: stat((s) => s.filter.actionMs),
    filterRenderMs: stat((s) => s.filter.renderMs),
    hoverHitMs: stat((s) => s.hover.hitMs),
    highlightActionMs: stat((s) => s.highlight.actionMs),
    highlightRenderMs: stat((s) => s.highlight.renderMs),
    hopsActionMs: stat((s) => s.hops.actionMs),
    hopsRenderMs: stat((s) => s.hops.renderMs),
    zoomRenderMs: stat((s) => s.zoom.renderMs),
    animateFps: stat((s) => s.animate.fps),
  };
}

const results = {};
for (const [sizeKey, slider] of [["10k", 1], ["50k", 5]]) {
  const preRuns = [];
  const m2Runs = [];
  for (let r = 0; r < runsCount; r++) {
    const order = r % 2 === 0 ? ["pre", "m2"] : ["m2", "pre"];
    for (const which of order) {
      console.error(`[${sizeKey} run ${r + 1}/${runsCount}] ${which}...`);
      if (which === "pre") preRuns.push(await runSingle("pre-extraction-rust", origWebDir, slider));
      else m2Runs.push(await runSingle("cytoscapers-m2", m2WebDir, slider));
    }
  }
  // Verify exact semantic equality between pre-extraction and M2 on every run.
  for (let r = 0; r < runsCount; r++) {
    assert.deepEqual(m2Runs[r].filter.dimmed, preRuns[r].filter.dimmed, `${sizeKey} dimmed mismatch`);
    assert.equal(m2Runs[r].hover.hovered, preRuns[r].hover.hovered, `${sizeKey} hovered mismatch`);
    assert.equal(m2Runs[r].highlight.unfaded, preRuns[r].highlight.unfaded, `${sizeKey} unfaded mismatch`);
    assert.equal(m2Runs[r].hops.reached, preRuns[r].hops.reached, `${sizeKey} reached mismatch`);
    assert.equal(m2Runs[r].hops.maxHops, preRuns[r].hops.maxHops, `${sizeKey} maxHops mismatch`);
  }
  results[sizeKey] = {
    preExtraction: summarize(preRuns),
    m2Extracted: summarize(m2Runs),
    semantics: {
      dimmed: m2Runs[0].filter.dimmed,
      hovered: m2Runs[0].hover.hovered,
      unfaded: m2Runs[0].highlight.unfaded,
      reached: m2Runs[0].hops.reached,
      maxHops: m2Runs[0].hops.maxHops,
    },
  };
}

const report = {
  kind: "m2-explorer-before-after-comparison",
  recordedAt: new Date().toISOString(),
  runsPerConfig: runsCount,
  alternatingOrder: true,
  machine: {
    os: `${platform()} ${release()}`,
    cpuModel: cpus()[0]?.model ?? "unknown",
    logicalCpus: cpus().length,
  },
  versions: {
    node: process.version,
    rustc: execFileSync("rustc", ["--version"], { encoding: "utf8" }).trim(),
  },
  results,
};

writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
console.log(`Wrote 5-run M2 comparison to ${outPath}`);
for (const sizeKey of ["10k", "50k"]) {
  const { preExtraction: pre, m2Extracted: m2 } = results[sizeKey];
  console.log(`\n=== ${sizeKey} (median [min..max] across ${runsCount} alternating runs) ===`);
  for (const metric of Object.keys(pre)) {
    const a = pre[metric], b = m2[metric];
    console.log(
      `${metric.padEnd(20)} pre=${String(a.median).padStart(7)} [${a.min}..${a.max}]  m2=${String(b.median).padStart(7)} [${b.min}..${b.max}]`
    );
  }
}
