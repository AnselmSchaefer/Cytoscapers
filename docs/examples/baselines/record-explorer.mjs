// Records the unmodified sibling explorers' benchmark baselines (10k and 50k for both
// Cytoscape.js and Rust, plus 1M Rust-only stress case) into a machine-readable JSON file
// separate from reference semantic expectations.
//
// Usage (from Cytoscapers root):
//   node docs/examples/baselines/record-explorer.mjs [--out docs/examples/baselines/explorer-baseline.json]
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, homedir, platform, release, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const args = process.argv.slice(2);
const outPath = args.includes('--out')
  ? resolve(args[args.indexOf('--out') + 1])
  : resolve(root, 'docs/examples/baselines/explorer-baseline.json');

const jsRoot = resolve(root, '../graph-explorer-Cytoscapejs');
const rustRoot = resolve(root, '../graph-explorer-rust');
if (!existsSync(jsRoot) || !existsSync(rustRoot)) {
  throw new Error('Sibling checkouts ../graph-explorer-Cytoscapejs and ../graph-explorer-rust are required.');
}

const v4 = join(homedir(), 'Projects/firefox-components-v4/obj-opt/dist/bin/firefox');
const firefoxBin = process.env.FIREFOX ?? (existsSync(v4) ? v4 : 'firefox');

const runCmd = (cmd, cmdArgs, cwd = root) =>
  execFileSync(cmd, cmdArgs, { cwd, encoding: 'utf8' }).trim();

const sha256 = file => createHash('sha256').update(readFileSync(file)).digest('hex');

const firefoxVersion = runCmd(firefoxBin, ['--version']);
const rustcVersion = runCmd('rustc', ['--version']);
const nodeVersion = process.version;

const tmp = mkdtempSync(join(tmpdir(), 'cytoscapers-explorer-baseline-'));
try {
  const runBench = (projectRoot, label, sliderValue) => {
    const jsonFile = join(tmp, `${label}-${sliderValue}.json`);
    console.error(`Running ${label} (--nodes ${sliderValue} => ${(sliderValue * 10_000).toLocaleString('en')} nodes)...`);
    execFileSync(
      'node',
      [join(projectRoot, 'scripts/bench.mjs'), '--nodes', String(sliderValue), '--json', jsonFile],
      { cwd: projectRoot, stdio: 'inherit' },
    );
    return JSON.parse(readFileSync(jsonFile, 'utf8'));
  };

  const results = {
    cytoscape_10k: runBench(jsRoot, 'cytoscape', 1),
    rust_10k: runBench(rustRoot, 'rust', 1),
    cytoscape_50k: runBench(jsRoot, 'cytoscape', 5),
    rust_50k: runBench(rustRoot, 'rust', 5),
    rust_1m_stress: runBench(rustRoot, 'rust', 100),
  };

  const report = {
    kind: 'unmodified-explorer-baseline',
    recordedAt: new Date().toISOString(),
    machine: {
      os: `${platform()} ${release()}`,
      cpuModel: cpus()[0]?.model ?? 'unknown',
      logicalCpus: cpus().length,
    },
    versions: {
      node: nodeVersion,
      rustc: rustcVersion,
      firefox: firefoxVersion,
      cytoscapeJs: '3.35.1',
    },
    browserFlags: {
      binary: firefoxBin,
      args: ['--no-remote', '--headless'],
      prefs: {
        'javascript.options.wasm_components': true,
        'javascript.options.experimental.wasm_esm_integration': true,
        'layout.frame_rate': 0,
      },
    },
    workload: {
      generator: 'clustered spanning tree + n/4 extra links (xorshift32)',
      seed: 7,
      viewportCssPx: { width: 958, height: 598 },
      labels: 'none',
      warmup: '500 ms post-load settle; per-step 50-200 ms settle',
      samples: {
        filterSteps: [20, 40, 60, 80, 30, 0],
        hoverProbes: 5,
        highlightProbes: 3,
        hopProbes: 3,
        wheelZoomDeltas: [-240, -240, 240, 240],
        animateWindowMs: { '10k': 4000, '50k': 8000, '1M': 8000 },
        summaryStatistic: 'median per operation (except animate fps over last 30 frames)',
      },
    },
    sourceChecksums: {
      'graph-explorer-Cytoscapejs/web/data.js': sha256(join(jsRoot, 'web/data.js')),
      'graph-explorer-Cytoscapejs/web/app.js': sha256(join(jsRoot, 'web/app.js')),
      'graph-explorer-Cytoscapejs/scripts/bench.mjs': sha256(join(jsRoot, 'scripts/bench.mjs')),
      'graph-explorer-rust/src/graph.rs': sha256(join(rustRoot, 'src/graph.rs')),
      'graph-explorer-rust/src/render.rs': sha256(join(rustRoot, 'src/render.rs')),
      'graph-explorer-rust/web/graph.wasm': sha256(join(rustRoot, 'web/graph.wasm')),
      'graph-explorer-rust/scripts/bench.mjs': sha256(join(rustRoot, 'scripts/bench.mjs')),
    },
    results,
  };

  writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  console.error(`Wrote explorer baseline to ${outPath}`);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
