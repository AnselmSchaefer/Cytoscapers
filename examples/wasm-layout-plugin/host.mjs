// Isolated host harness for the M7 zero-import WebAssembly layout plugin.
//
// Verifies:
//   1. Plugin compiles to wasm32-unknown-unknown with literally 0 Wasm imports.
//   2. Any Wasm module declaring imports is rejected BEFORE instantiation.
//   3. Valid layout output passes ABI, revision, length, and finiteness checks.
//   4. Invalid outputs (NaN, wrong output length, stale graph revision) are
//      rejected without mutating graph state.
//   5. A deliberately stalled plugin (infinite loop) is terminated cleanly
//      via Worker.terminate() within the configured timeout budget.
//   6. Measures end-to-end transfer + plugin execution cost at 10,000 and
//      50,000 nodes against linked native Rust CircleLayout.
//
// Usage (from Cytoscapers root):
//   node examples/wasm-layout-plugin/host.mjs [--out docs/examples/baselines/m7-plugin-comparison.json]

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const outPath = args.includes("--out") ? resolve(args[args.indexOf("--out") + 1]) : null;

const EXPECTED_ABI_VERSION = 1;
const DEFAULT_LIMITS = {
  maxNodes: 1_000_000,
  maxEdges: 4_000_000,
  timeoutMs: 2_000,
};

// Minimal valid Wasm module declaring one host import:
//   (module (import "env" "leak" (func)))
// Used to verify the host rejects non-zero imports BEFORE instantiation.
const IMPORTING_WASM_BYTES = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, // magic \0asm
  0x01, 0x00, 0x00, 0x00, // version 1
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type section: () -> ()
  0x02, 0x0c, 0x01, // import section: 1 import
  0x03, 0x65, 0x6e, 0x76, // "env"
  0x04, 0x6c, 0x65, 0x61, 0x6b, // "leak"
  0x00, 0x00, // func type 0
]);

const WORKER_SOURCE = `
const { parentPort, workerData } = require("node:worker_threads");
const { performance } = require("node:perf_hooks");

(async () => {
  const tCompile0 = performance.now();
  const mod = new WebAssembly.Module(workerData.wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    parentPort.postMessage({
      ok: false,
      code: "imports_forbidden",
      message: "plugin declares forbidden imports: " + imports.map((i) => i.module + "." + i.name).join(", "),
    });
    return;
  }
  const inst = new WebAssembly.Instance(mod, {});
  const ex = inst.exports;
  const abi = ex.abi_version();
  const tCompileMs = performance.now() - tCompile0;

  const { nodeCount, edgeCount, x, y, sources, targets, mode } = workerData;

  const tCopyIn0 = performance.now();
  const xPtr = ex.alloc_f64(nodeCount);
  const yPtr = ex.alloc_f64(nodeCount);
  const srcPtr = ex.alloc_u32(edgeCount);
  const dstPtr = ex.alloc_u32(edgeCount);
  new Float64Array(ex.memory.buffer, xPtr, nodeCount).set(x);
  new Float64Array(ex.memory.buffer, yPtr, nodeCount).set(y);
  new Uint32Array(ex.memory.buffer, srcPtr, edgeCount).set(sources);
  new Uint32Array(ex.memory.buffer, dstPtr, edgeCount).set(targets);
  const copyInMs = performance.now() - tCopyIn0;

  const tExec0 = performance.now();
  const reportedCount = ex.run_layout(nodeCount, edgeCount, xPtr, yPtr, srcPtr, dstPtr, mode);
  const execMs = performance.now() - tExec0;

  const tCopyOut0 = performance.now();
  const outX = new Float64Array(nodeCount);
  const outY = new Float64Array(nodeCount);
  outX.set(new Float64Array(ex.memory.buffer, xPtr, nodeCount));
  outY.set(new Float64Array(ex.memory.buffer, yPtr, nodeCount));
  ex.dealloc_f64(xPtr, nodeCount);
  ex.dealloc_f64(yPtr, nodeCount);
  ex.dealloc_u32(srcPtr, edgeCount);
  ex.dealloc_u32(dstPtr, edgeCount);
  const copyOutMs = performance.now() - tCopyOut0;

  parentPort.postMessage(
    {
      ok: true,
      abi,
      reportedCount,
      outX,
      outY,
      timings: { compileMs: tCompileMs, copyInMs, execMs, copyOutMs },
    },
    [outX.buffer, outY.buffer]
  );
})().catch((err) => {
  parentPort.postMessage({ ok: false, code: "worker_error", message: String(err?.stack || err) });
});
`;

function verifyZeroImports(wasmBytes) {
  const mod = new WebAssembly.Module(wasmBytes);
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length !== 0) {
    return {
      ok: false,
      code: "imports_forbidden",
      imports: imports.map((i) => `${i.module}.${i.name}`),
    };
  }
  return { ok: true, imports: [] };
}

function runIsolatedPlugin({ wasmBytes, snapshot, mode = 0, limits = DEFAULT_LIMITS, getCurrentRevision }) {
  const check = verifyZeroImports(wasmBytes);
  if (!check.ok) {
    return Promise.resolve({ ok: false, code: check.code, details: check.imports });
  }
  if (snapshot.nodeCount > limits.maxNodes) {
    return Promise.resolve({ ok: false, code: "node_limit_exceeded" });
  }
  if (snapshot.edgeCount > limits.maxEdges) {
    return Promise.resolve({ ok: false, code: "edge_limit_exceeded" });
  }

  return new Promise((resolveRun) => {
    const tTotal0 = performance.now();
    const worker = new Worker(WORKER_SOURCE, {
      eval: true,
      workerData: {
        wasmBytes,
        nodeCount: snapshot.nodeCount,
        edgeCount: snapshot.edgeCount,
        x: snapshot.x,
        y: snapshot.y,
        sources: snapshot.sources,
        targets: snapshot.targets,
        mode,
      },
    });

    let settled = false;
    const timer = setTimeout(async () => {
      if (settled) return;
      settled = true;
      const tTerm0 = performance.now();
      await worker.terminate();
      const terminateMs = performance.now() - tTerm0;
      resolveRun({
        ok: false,
        code: "plugin_timeout_terminated",
        elapsedMs: Number((performance.now() - tTotal0).toFixed(2)),
        terminateMs: Number(terminateMs.toFixed(2)),
      });
    }, limits.timeoutMs);

    worker.once("message", (msg) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      worker.terminate().catch(() => {});
      const totalMs = performance.now() - tTotal0;

      if (!msg.ok) {
        resolveRun({ ok: false, code: msg.code, message: msg.message, totalMs });
        return;
      }

      // Host validation boundary (mirrors cytoscapers::validate_plugin_layout_response):
      if (msg.abi !== EXPECTED_ABI_VERSION) {
        resolveRun({ ok: false, code: "abi_mismatch", abi: msg.abi });
        return;
      }
      if (getCurrentRevision && getCurrentRevision() !== snapshot.revision) {
        resolveRun({
          ok: false,
          code: "revision_mismatch",
          expectedRevision: snapshot.revision,
          currentRevision: getCurrentRevision(),
        });
        return;
      }
      if (msg.reportedCount !== snapshot.nodeCount) {
        resolveRun({
          ok: false,
          code: "length_mismatch",
          expected: snapshot.nodeCount,
          got: msg.reportedCount,
        });
        return;
      }
      for (let i = 0; i < snapshot.nodeCount; i++) {
        if (!Number.isFinite(msg.outX[i]) || !Number.isFinite(msg.outY[i])) {
          resolveRun({ ok: false, code: "non_finite_coordinate", index: i });
          return;
        }
      }

      resolveRun({
        ok: true,
        outX: msg.outX,
        outY: msg.outY,
        totalMs: Number(totalMs.toFixed(2)),
        timings: {
          compileMs: Number(msg.timings.compileMs.toFixed(2)),
          copyInMs: Number(msg.timings.copyInMs.toFixed(2)),
          execMs: Number(msg.timings.execMs.toFixed(2)),
          copyOutMs: Number(msg.timings.copyOutMs.toFixed(2)),
        },
      });
    });

    worker.once("error", (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolveRun({ ok: false, code: "worker_error", message: String(err) });
    });
  });
}

function makeSeededSnapshot(nodeCount, edgeCount, revision = 1) {
  const x = new Float64Array(nodeCount);
  const y = new Float64Array(nodeCount);
  for (let i = 0; i < nodeCount; i++) {
    x[i] = (i % 100) * 10;
    y[i] = Math.floor(i / 100) * 10;
  }
  const sources = new Uint32Array(edgeCount);
  const targets = new Uint32Array(edgeCount);
  for (let e = 0; e < edgeCount; e++) {
    sources[e] = e % nodeCount;
    targets[e] = (e * 7 + 1) % nodeCount;
  }
  return { nodeCount, edgeCount, revision, x, y, sources, targets };
}

function median(values) {
  const s = [...values].sort((a, b) => a - b);
  return Number(s[Math.floor(s.length / 2)].toFixed(2));
}

// 1. Build zero-import Wasm layout plugin.
execFileSync(
  "cargo",
  ["build", "--release", "-p", "wasm-layout-plugin", "--target", "wasm32-unknown-unknown"],
  { cwd: root, stdio: "inherit" }
);
const wasmFile = resolve(root, "target/wasm32-unknown-unknown/release/wasm_layout_plugin.wasm");
const wasmBytes = new Uint8Array(readFileSync(wasmFile));

// 2. Verify zero imports on the real plugin AND rejection of an importing module.
const importCheck = verifyZeroImports(wasmBytes);
assert.equal(importCheck.ok, true, "wasm-layout-plugin must declare zero imports");
const badImportCheck = verifyZeroImports(IMPORTING_WASM_BYTES);
assert.equal(badImportCheck.ok, false);
assert.equal(badImportCheck.code, "imports_forbidden");
assert.deepEqual(badImportCheck.imports, ["env.leak"]);

// 3. Containment & validation tests on a small graph.
const small = makeSeededSnapshot(8, 12, 1);

const validRes = await runIsolatedPlugin({
  wasmBytes,
  snapshot: small,
  mode: 0,
  getCurrentRevision: () => 1,
});
assert.equal(validRes.ok, true, "mode 0 must succeed");
assert.equal(validRes.outX.length, 8);
assert.equal(validRes.outY.length, 8);

const nanRes = await runIsolatedPlugin({
  wasmBytes,
  snapshot: small,
  mode: 1,
  getCurrentRevision: () => 1,
});
assert.equal(nanRes.ok, false);
assert.equal(nanRes.code, "non_finite_coordinate");
assert.equal(nanRes.index, 0);

const lenRes = await runIsolatedPlugin({
  wasmBytes,
  snapshot: small,
  mode: 2,
  getCurrentRevision: () => 1,
});
assert.equal(lenRes.ok, false);
assert.equal(lenRes.code, "length_mismatch");
assert.equal(lenRes.expected, 8);
assert.equal(lenRes.got, 13);

const staleRes = await runIsolatedPlugin({
  wasmBytes,
  snapshot: small,
  mode: 0,
  getCurrentRevision: () => 2, // mutated while plugin ran
});
assert.equal(staleRes.ok, false);
assert.equal(staleRes.code, "revision_mismatch");

const stallRes = await runIsolatedPlugin({
  wasmBytes,
  snapshot: small,
  mode: 3,
  limits: { ...DEFAULT_LIMITS, timeoutMs: 150 },
  getCurrentRevision: () => 1,
});
assert.equal(stallRes.ok, false);
assert.equal(stallRes.code, "plugin_timeout_terminated");
assert.ok(stallRes.elapsedMs < 1500, `stalled worker must terminate promptly (got ${stallRes.elapsedMs} ms)`);

// 4. Measure transfer + execution cost at 10,000 and 50,000 nodes, and compare
//    against linked native Rust CircleLayout via layout-bench or inline pure JS/Rust.
const benchmarks = [];
for (const [n, m] of [
  [10_000, 20_000],
  [50_000, 100_000],
]) {
  const snap = makeSeededSnapshot(n, m, 1);
  const transferBytes = (n * 2 * 8) * 2 + (m * 2 * 4); // in (x,y,src,dst) + out (x,y)
  const totalSamples = [];
  const copyInSamples = [];
  const execSamples = [];
  const copyOutSamples = [];

  for (let run = 0; run < 5; run++) {
    const r = await runIsolatedPlugin({
      wasmBytes,
      snapshot: snap,
      mode: 0,
      getCurrentRevision: () => 1,
    });
    assert.equal(r.ok, true);
    totalSamples.push(r.totalMs);
    copyInSamples.push(r.timings.copyInMs);
    execSamples.push(r.timings.execMs);
    copyOutSamples.push(r.timings.copyOutMs);
  }

  benchmarks.push({
    nodes: n,
    edges: m,
    transferBytes,
    samples: 5,
    isolatedWorkerTotalMedianMs: median(totalSamples),
    wasmCopyInMedianMs: median(copyInSamples),
    wasmExecMedianMs: median(execSamples),
    wasmCopyOutMedianMs: median(copyOutSamples),
  });
}

// Measure linked Rust CircleLayout on identical 10,000 and 50,000 node graphs via scale-bench/layout-bench if available.
const linkedCircleOut = execFileSync(
  "cargo",
  ["run", "--release", "-p", "layout-bench", "--", "--linked-circle"],
  { cwd: root, encoding: "utf8" }
);
const linkedResults = JSON.parse(linkedCircleOut);
for (const b of benchmarks) {
  const match = linkedResults.find((r) => r.nodes === b.nodes);
  if (match) {
    b.linkedRustCircleMedianMs = match.linkedCircleMedianMs;
    b.isolatedVsLinkedRatio = Number(
      (b.isolatedWorkerTotalMedianMs / Math.max(match.linkedCircleMedianMs, 0.01)).toFixed(1)
    );
  }
}

const report = {
  wasmBytes: wasmBytes.byteLength,
  pluginImports: importCheck.imports,
  rejectedImportingModule: {
    code: badImportCheck.code,
    imports: badImportCheck.imports,
  },
  containmentChecks: {
    validMode0: "accepted",
    nanMode1: nanRes,
    wrongLengthMode2: lenRes,
    staleRevision: staleRes,
    stalledInfiniteLoopMode3: stallRes,
  },
  benchmarks,
};

if (outPath) {
  writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
}
console.log(
  `Zero-import Wasm layout plugin verified (${report.wasmBytes} B, 0 imports): ` +
    `rejected importing module, NaN, wrong length, stale revision, and terminated stalled loop in ` +
    `${stallRes.elapsedMs} ms (terminate ${stallRes.terminateMs} ms).`
);
for (const b of benchmarks) {
  console.log(
    `  ${b.nodes} nodes (${b.transferBytes} B transfer): isolated worker ${b.isolatedWorkerTotalMedianMs} ms ` +
      `(copyIn ${b.wasmCopyInMedianMs} ms, exec ${b.wasmExecMedianMs} ms, copyOut ${b.wasmCopyOutMedianMs} ms) ` +
      `vs linked Rust CircleLayout ${b.linkedRustCircleMedianMs} ms (${b.isolatedVsLinkedRatio}x)`
  );
}
