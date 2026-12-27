// Runs the time-boxed M3 WebGL2 feasibility experiment in headless Firefox
// (with Mesa WebGL2) at 10k and 50k nodes and records results + Tenon host gaps.
//
// Usage (from Cytoscapers root):
//   node examples/webgl2-experiment/run.mjs [--out docs/examples/baselines/webgl2-experiment.json]
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { extname, join, resolve } from "node:path";
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(import.meta.url), "../../..");
const webDir = resolve(root, "examples/webgl2-experiment/web");
const bidiMod = await import(resolve(root, "../graph-explorer-rust/scripts/bidi.mjs"));

const args = process.argv.slice(2);
const outPath = args.includes("--out")
  ? resolve(root, args[args.indexOf("--out") + 1])
  : resolve(root, "docs/examples/baselines/webgl2-experiment.json");

execFileSync(
  "cargo",
  ["build", "--release", "-p", "webgl2-experiment", "--target", "wasm32-unknown-unknown"],
  { cwd: root, stdio: "inherit" }
);
const wasmFile = resolve(root, "target/wasm32-unknown-unknown/release/webgl2_experiment.wasm");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
};
const server = createServer((req, res) => {
  const path = (req.url || "/").split("?")[0];
  let file;
  if (path === "/" || path === "/index.html") file = join(webDir, "index.html");
  else if (path === "/webgl2.js") file = join(webDir, "webgl2.js");
  else if (path === "/webgl2_experiment.wasm") file = wasmFile;
  else {
    res.writeHead(404);
    res.end("not found");
    return;
  }
  res.writeHead(200, { "content-type": MIME[extname(file)] || "application/octet-stream" });
  res.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const baseUrl = `http://127.0.0.1:${server.address().port}/`;

async function runSize(nodes) {
  const page = await bidiMod.open(`${baseUrl}?nodes=${nodes}`, {
    "layout.frame_rate": 0,
    "webgl.sanitize-unmasked-renderer": false,
  });
  try {
    await page.until(`Boolean(window.__webgl2Report || window.__webgl2Error)`, 60_000);
    const err = await page.evaluate("window.__webgl2Error || null");
    if (err) throw new Error(`WebGL2 experiment failed (${nodes} nodes): ${err}`);
    const report = JSON.parse(await page.evaluate("JSON.stringify(window.__webgl2Report)"));

    assert.equal(report.graphBytesUploadedDuringCameraSweep, 0, "camera sweep must upload 0 graph bytes");
    assert.ok(report.cameraSweepDistinctHashes >= 2, "camera sweep must visibly update pixels");
    assert.equal(report.bulkPositionUploadCalls, 1, "bulk move must use 1 position texture upload");
    assert.equal(report.bulkEdgeBytesDuringMove, 0, "bulk move must upload 0 edge bytes");
    assert.equal(report.bulkMoveChangedPixels, true, "bulk move must visibly change pixels");
    assert.equal(report.contextRecoveryPassed, true, "WebGL2 context loss + restore must succeed");
    assert.equal(report.cpuFallbackPassed, true, "unrecoverable context loss must fall back to CPU Scene");
    return report;
  } finally {
    await page.close();
  }
}

try {
  const r10k = await runSize(10_000);
  const r50k = await runSize(50_000);
  const summary = {
    kind: "m3-webgl2-feasibility-experiment",
    recordedAt: new Date().toISOString(),
    results: { "10k": r10k, "50k": r50k },
  };
  writeFileSync(outPath, `${JSON.stringify(summary, null, 2)}\n`);
  console.log(
    `WebGL2 experiment passed on ${r10k.glRenderer}:\n` +
      `  10k: camera sweep ${r10k.cameraSweepMedianMs} ms (0 B uploaded), bulk move ${r10k.bulkMoveMs} ms (1 upload, 0 edge B), recovery=${r10k.contextRecoveryPassed}, cpuFallback=${r10k.cpuFallbackPassed}\n` +
      `  50k: camera sweep ${r50k.cameraSweepMedianMs} ms (0 B uploaded), bulk move ${r50k.bulkMoveMs} ms (1 upload, 0 edge B), recovery=${r50k.contextRecoveryPassed}, cpuFallback=${r50k.cpuFallbackPassed}`
  );
} finally {
  server.close();
}
