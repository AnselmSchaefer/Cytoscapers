// Builds the portable core-Wasm CPU scene adapter and runs an automated smoke
// check in headless Chromium (a second browser host without native Wasm
// Component support).
//
// Usage (from Cytoscapers root):
//   node examples/portable-browser/smoke.mjs [--out docs/examples/baselines/portable-browser-chromium.json]
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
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
if (!existsSync(CHROMIUM)) {
  throw new Error(`Chromium binary not found at ${CHROMIUM} (set CHROMIUM=/path/to/chromium)`);
}

// 1. Build core Wasm release module (wasm32-unknown-unknown).
execFileSync(
  "cargo",
  ["build", "--release", "-p", "portable-browser", "--target", "wasm32-unknown-unknown"],
  { cwd: root, stdio: "inherit" }
);
const wasmFile = resolve(root, "target/wasm32-unknown-unknown/release/portable_browser.wasm");
const fixtureFile = resolve(root, "docs/examples/network.json");

// 2. Serve web/, wasm, and fixture on an ephemeral localhost port.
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
  res.writeHead(200, { "content-type": MIME[extname(file)] || "application/octet-stream" });
  res.end(readFileSync(file));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/`;

// 3. Launch headless Chromium and drive via CDP.
const profile = mkdtempSync(join(tmpdir(), "cytoscapers-chromium-"));
const chrome = spawn(
  CHROMIUM,
  [
    "--headless=new",
    "--no-sandbox",
    "--disable-gpu",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    "about:blank",
  ],
  { env: { ...process.env, TMPDIR: "/tmp" }, stdio: ["ignore", "pipe", "pipe"] }
);

try {
  const wsUrl = await new Promise((res, rej) => {
    createInterface({ input: chrome.stderr }).on("line", (line) => {
      const m = line.match(/DevTools listening on (ws:\/\/\S+)/);
      if (m) res(m[1]);
    });
    chrome.once("exit", (code) => rej(new Error(`Chromium exited early (${code})`)));
    setTimeout(() => rej(new Error("Chromium startup timeout")), 30_000).unref();
  });

  const baseHttp = wsUrl.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*$/, "");
  const targets = await (await fetch(`${baseHttp}/json/list`)).json();
  const pageTarget = targets.find((t) => t.type === "page");
  if (!pageTarget?.webSocketDebuggerUrl) throw new Error("No Chromium page target found");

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
      if (msg.error) rej(new Error(msg.error.message));
      else res(msg.result);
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
  const deadline = Date.now() + 20_000;
  while (true) {
    const err = await evaluate("window.__portableError || null");
    if (err) throw new Error(`Page error: ${err}`);
    const done = await evaluate("Boolean(window.__portableReport)");
    if (done) break;
    if (Date.now() > deadline) throw new Error("Timed out waiting for __portableReport");
    await new Promise((r) => setTimeout(r, 40));
  }

  const report = JSON.parse(await evaluate("JSON.stringify(window.__portableReport)"));
  assert.equal(report.hasNativeWasmComponent, false, "Second host must lack WebAssembly.Component");
  assert.equal(report.nodes, 3);
  assert.equal(report.edges, 3);
  assert.equal(report.pickBefore, "b");
  assert.equal(report.pickOldPosAfterPan, null);
  assert.equal(report.pickNewPosAfterPan, "b");
  assert.equal(report.panChangedPixels, true);
  assert.equal(report.v2StillRenderedAfterV1Dispose, true);
  assert.equal(report.noFramePresentedForDisposedV1, true);
  assert.equal(report.liveViews, 0);
  assert.equal(report.liveListeners, 0);
  assert.equal(report.liveFrames, 0);
  assert.equal(report.cancelledFrames, 101);
  assert.equal(report.retainedBytes, 0);

  if (outPath) {
    writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  }
  console.log(
    `Portable Chromium host passed: ${report.wasmBytes} B wasm, init ${report.initMs} ms, ` +
      `pick before/after pan = ${report.pickBefore}/${report.pickNewPosAfterPan}, ` +
      `101 cancelled frames, 0 live views/listeners/retained bytes.`
  );
  ws.close();
} finally {
  const exited = new Promise((r) => chrome.once("exit", r));
  chrome.kill("SIGTERM");
  await Promise.race([exited, new Promise((r) => setTimeout(r, 2000))]);
  server.close();
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
}
