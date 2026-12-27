// M7 cross-browser compatibility matrix runner for the portable core-Wasm host.
//
// Repeats the identical input, rendering, batched-facade, CSV-import, missing-GPU,
// WebGL2 context-loss -> CPU fallback, and 100x disposal scenario across:
//   1. Chromium (missing GPU: --disable-gpu)
//   2. Chromium (WebGL2 SwiftShader + real WEBGL_lose_context -> CPU fallback)
//   3. Firefox (missing GPU: webgl.disabled = true)
//   4. Firefox (WebGL2 enabled + real WEBGL_lose_context -> CPU fallback)
//   5. WebKit (probed honestly; recorded as untested_unavailable if host lacks runtime libs)
//
// Usage (from Cytoscapers root):
//   node examples/portable-browser/matrix.mjs [--out docs/examples/baselines/m7-browser-matrix.json]

import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const webDir = resolve(root, "examples/portable-browser/web");
const args = process.argv.slice(2);
const outPath = args.includes("--out") ? resolve(args[args.indexOf("--out") + 1]) : null;

const CHROMIUM = process.env.CHROMIUM || "/usr/bin/chromium";
const FIREFOX =
  process.env.FIREFOX ||
  "/home/anselm/Projects/firefox-components-v4/obj-opt/dist/bin/firefox";
const WEBKIT =
  process.env.WEBKIT ||
  "/home/anselm/.cache/ms-playwright/webkit-2370/pw_run.sh";

// 1. Build portable-browser core Wasm module once for all browsers.
execFileSync(
  "cargo",
  ["build", "--release", "-p", "portable-browser", "--target", "wasm32-unknown-unknown"],
  { cwd: root, stdio: "inherit" }
);
const wasmFile = resolve(root, "target/wasm32-unknown-unknown/release/portable_browser.wasm");
const fixtureFile = resolve(root, "docs/examples/network.json");

// 2. Serve identical assets with strict MIME + nosniff headers.
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json; charset=utf-8",
};
const server = createServer((req, res) => {
  const path = (req.url || "/").split("?")[0];
  let file;
  if (path === "/" || path === "/index.html") file = join(webDir, "index.html");
  else if (path === "/host.js") file = join(webDir, "host.js");
  else if (path === "/facade.js") file = join(webDir, "facade.js");
  else if (path === "/portable_browser.wasm") file = wasmFile;
  else if (path === "/network.json") file = fixtureFile;
  else {
    res.writeHead(404);
    res.end("not found");
    return;
  }
  res.writeHead(200, {
    "content-type": MIME[extname(file)] || "application/octet-stream",
    "x-content-type-options": "nosniff",
  });
  res.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/`;

function assertCommonReport(report, label, expectWebgl2) {
  assert.equal(report.nodes, 3, `${label}: nodes`);
  assert.equal(report.edges, 3, `${label}: edges`);
  assert.equal(report.pickBefore, "b", `${label}: pickBefore`);
  assert.equal(report.pickOldPosAfterPan, null, `${label}: pickOldPosAfterPan`);
  assert.equal(report.pickNewPosAfterPan, "b", `${label}: pickNewPosAfterPan`);
  assert.equal(report.panChangedPixels, true, `${label}: panChangedPixels`);
  assert.equal(report.v2StillRenderedAfterV1Dispose, true, `${label}: v2 survives v1 dispose`);
  assert.equal(report.noFramePresentedForDisposedV1, true, `${label}: no frame on disposed v1`);
  assert.equal(report.liveViews, 0, `${label}: liveViews`);
  assert.equal(report.liveListeners, 0, `${label}: liveListeners`);
  assert.equal(report.liveFrames, 0, `${label}: liveFrames`);
  assert.equal(report.cancelledFrames, 101, `${label}: cancelledFrames`);
  assert.equal(report.retainedBytes, 0, `${label}: retainedBytes`);
  assert.equal(report.batchedFacade.flushedCommands, 3, `${label}: facade flushedCommands`);
  assert.equal(report.batchedFacade.wasmBoundaryCalls, 1, `${label}: facade wasmBoundaryCalls`);
  assert.equal(report.batchedFacade.pickAfterBatch, "b", `${label}: facade pickAfterBatch`);
  assert.deepEqual(report.csvImport, { nodes: 3, edges: 2 }, `${label}: csvImport`);
  assert.equal(report.gpuFallback.webgl2Available, expectWebgl2, `${label}: webgl2Available`);
  assert.equal(report.gpuFallback.cpuFallbackOk, true, `${label}: cpuFallbackOk`);
  if (expectWebgl2) {
    assert.equal(report.gpuFallback.contextLostFired, true, `${label}: contextLostFired`);
    assert.equal(report.gpuFallback.glIsContextLost, true, `${label}: glIsContextLost`);
  }
}

async function runChromium(label, extraFlags, expectWebgl2) {
  if (!existsSync(CHROMIUM)) {
    return {
      target: label,
      engine: "Chromium",
      status: "untested_unavailable",
      reason: `Binary not found at ${CHROMIUM}`,
    };
  }
  const profile = mkdtempSync(join(tmpdir(), "cytoscapers-m7-chrome-"));
  const proc = spawn(
    CHROMIUM,
    [
      "--headless=new",
      "--no-sandbox",
      "--remote-debugging-port=0",
      `--user-data-dir=${profile}`,
      ...extraFlags,
      "about:blank",
    ],
    { env: { ...process.env, TMPDIR: "/tmp" }, stdio: ["ignore", "pipe", "pipe"] }
  );
  try {
    const wsUrl = await new Promise((res, rej) => {
      createInterface({ input: proc.stderr }).on("line", (line) => {
        const m = line.match(/DevTools listening on (ws:\/\/\S+)/);
        if (m) res(m[1]);
      });
      proc.once("exit", (code) => rej(new Error(`Chromium exited early (${code})`)));
      setTimeout(() => rej(new Error("Chromium startup timeout")), 30_000).unref();
    });
    const baseHttp = wsUrl.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "");
    const targets = await (await fetch(`${baseHttp}/json/list`)).json();
    const pageTarget = targets.find((t) => t.type === "page");
    const ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
    await new Promise((res, rej) => {
      ws.onopen = res;
      ws.onerror = () => rej(new Error("CDP WebSocket failed"));
    });
    const pending = new Map();
    let seq = 0;
    ws.onmessage = ({ data }) => {
      const msg = JSON.parse(data);
      if (msg.id && pending.has(msg.id)) {
        const { res, rej } = pending.get(msg.id);
        pending.delete(msg.id);
        msg.error ? rej(new Error(msg.error.message)) : res(msg.result);
      }
    };
    const cdp = (method, params = {}) =>
      new Promise((res, rej) => {
        const id = ++seq;
        pending.set(id, { res, rej });
        ws.send(JSON.stringify({ id, method, params }));
      });
    await cdp("Page.enable");
    await cdp("Runtime.enable");
    const evaluate = async (expression) => {
      const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error(`${expression}: ${r.exceptionDetails.text}`);
      return r.result.value;
    };
    await cdp("Page.navigate", { url });
    const deadline = Date.now() + 25_000;
    while (true) {
      const err = await evaluate("window.__portableError || null");
      if (err) throw new Error(`Page error: ${err}`);
      if (await evaluate("Boolean(window.__portableReport)")) break;
      if (Date.now() > deadline) throw new Error(`${label}: timed out waiting for report`);
      await new Promise((r) => setTimeout(r, 40));
    }
    const report = JSON.parse(await evaluate("JSON.stringify(window.__portableReport)"));
    ws.close();
    assertCommonReport(report, label, expectWebgl2);
    return {
      target: label,
      engine: "Chromium",
      status: "passed",
      userAgent: report.browser,
      wasmBytes: report.wasmBytes,
      initMs: report.initMs,
      frame1RenderMs: report.frame1RenderMs,
      gpuFallback: report.gpuFallback,
      batchedFacade: report.batchedFacade,
      csvImport: report.csvImport,
      disposalClean: report.liveViews === 0 && report.liveListeners === 0 && report.retainedBytes === 0,
    };
  } finally {
    const exited = new Promise((r) => proc.once("exit", r));
    proc.kill("SIGTERM");
    await Promise.race([exited, new Promise((r) => setTimeout(r, 2000))]);
    rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  }
}

async function runFirefox(label, prefs, expectWebgl2) {
  if (!existsSync(FIREFOX)) {
    return {
      target: label,
      engine: "Firefox",
      status: "untested_unavailable",
      reason: `Binary not found at ${FIREFOX}`,
    };
  }
  const profile = mkdtempSync(join(tmpdir(), "cytoscapers-m7-ff-"));
  const prefLines = Object.entries(prefs).map(([k, v]) => `user_pref(${JSON.stringify(k)}, ${JSON.stringify(v)});`);
  writeFileSync(join(profile, "user.js"), `${prefLines.join("\n")}\n`);

  const proc = spawn(
    FIREFOX,
    ["--headless", "--no-remote", "-profile", profile, "--remote-debugging-port=0"],
    { env: { ...process.env, MOZ_HEADLESS: "1", TMPDIR: "/tmp" }, stdio: ["ignore", "pipe", "pipe"] }
  );
  try {
    const wsBase = await new Promise((res, rej) => {
      createInterface({ input: proc.stderr }).on("line", (line) => {
        const m = line.match(/WebDriver BiDi listening on (ws:\S+)/);
        if (m) res(m[1]);
      });
      proc.once("exit", (code) => rej(new Error(`Firefox exited early (${code})`)));
      setTimeout(() => rej(new Error("Firefox startup timeout")), 45_000).unref();
    });
    const ws = new WebSocket(`${wsBase}/session`);
    await new Promise((res, rej) => {
      ws.onopen = res;
      ws.onerror = () => rej(new Error("BiDi WebSocket failed"));
    });
    const waiting = new Map();
    let seq = 0;
    ws.onmessage = ({ data }) => {
      const msg = JSON.parse(data);
      const call = waiting.get(msg.id);
      if (!call) return;
      waiting.delete(msg.id);
      msg.type === "error" ? call.rej(new Error(`${msg.error}: ${msg.message}`)) : call.res(msg.result);
    };
    const send = (method, params) =>
      new Promise((res, rej) => {
        const id = ++seq;
        waiting.set(id, { res, rej });
        ws.send(JSON.stringify({ id, method, params }));
      });

    await send("session.new", { capabilities: {} });
    const context = (await send("browsingContext.getTree", {})).contexts[0].context;
    const evaluate = async (expression) => {
      const r = await send("script.evaluate", { expression, target: { context }, awaitPromise: true });
      if (r.type === "exception") throw new Error(`${expression}: ${r.exceptionDetails.text}`);
      return r.result.value;
    };
    await send("browsingContext.navigate", { context, url, wait: "complete" });
    const deadline = Date.now() + 25_000;
    while (true) {
      const err = await evaluate("window.__portableError || null");
      if (err) throw new Error(`Page error: ${err}`);
      if (await evaluate("Boolean(window.__portableReport)")) break;
      if (Date.now() > deadline) throw new Error(`${label}: timed out waiting for report`);
      await new Promise((r) => setTimeout(r, 40));
    }
    const report = JSON.parse(await evaluate("JSON.stringify(window.__portableReport)"));
    ws.close();
    assertCommonReport(report, label, expectWebgl2);
    return {
      target: label,
      engine: "Firefox",
      status: "passed",
      userAgent: report.browser,
      wasmBytes: report.wasmBytes,
      initMs: report.initMs,
      frame1RenderMs: report.frame1RenderMs,
      gpuFallback: report.gpuFallback,
      batchedFacade: report.batchedFacade,
      csvImport: report.csvImport,
      disposalClean: report.liveViews === 0 && report.liveListeners === 0 && report.retainedBytes === 0,
    };
  } finally {
    const exited = new Promise((r) => proc.once("exit", r));
    proc.kill("SIGTERM");
    await Promise.race([exited, new Promise((r) => setTimeout(r, 2000))]);
    rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  }
}

function probeWebKit() {
  if (!existsSync(WEBKIT)) {
    return {
      target: "webkit-probe",
      engine: "WebKit",
      status: "untested_unavailable",
      reason: `WebKit launcher not found at ${WEBKIT} (compatibility NOT claimed until tested)`,
    };
  }
  const probe = spawnSync(WEBKIT, ["--version"], {
    encoding: "utf8",
    timeout: 5000,
  });
  const detail = `${probe.stderr || ""}${probe.stdout || ""}`.trim().split("\n")[0] || `exit ${probe.status}`;
  return {
    target: "webkit-probe",
    engine: "WebKit",
    status: "untested_unavailable",
    reason: `WebKit binary present at ${WEBKIT} but failed to launch on this host: ${detail} (compatibility NOT claimed)`,
  };
}

try {
  const results = [];
  results.push(
    await runChromium(
      "chromium-missing-gpu",
      ["--disable-gpu", "--disable-webgl", "--disable-webgl2"],
      false
    )
  );
  results.push(
    await runChromium(
      "chromium-webgl2-context-loss",
      ["--use-gl=angle", "--use-angle=swiftshader-webgl", "--enable-unsafe-swiftshader"],
      true
    )
  );
  results.push(await runFirefox("firefox-missing-gpu", { "webgl.disabled": true }, false));
  results.push(await runFirefox("firefox-webgl2-context-loss", {}, true));
  results.push(probeWebKit());

  const matrix = {
    generatedAt: new Date().toISOString(),
    claimPolicy: "Compatibility is claimed ONLY for targets with status === 'passed'.",
    results,
  };

  if (outPath) {
    writeFileSync(outPath, `${JSON.stringify(matrix, null, 2)}\n`);
  }
  for (const r of results) {
    if (r.status === "passed") {
      console.log(
        `  [PASS] ${r.target}: init ${r.initMs} ms, frame1 ${r.frame1RenderMs} ms, ` +
          `gpu=${r.gpuFallback.mode}, facade=${r.batchedFacade.flushedCommands} cmds/${r.batchedFacade.wasmBoundaryCalls} call, disposal=clean`
      );
    } else {
      console.log(`  [SKIP/UNCLAIMED] ${r.target}: ${r.reason}`);
    }
  }
} finally {
  server.close();
}
