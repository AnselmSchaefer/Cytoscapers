// Run from any directory. Keep downloaded dependencies out of the documentation tree.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { open } from '../../../../Boxer/scripts/bidi.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const dir = mkdtempSync(join(tmpdir(), 'sigma-comparison-'));
const read = file => readFileSync(join(here, file), 'utf8');
const lib = {
  sigma: ['graphology/dist/graphology.umd.min.js', 'sigma/dist/sigma.min.js'],
  boxer: [],
  cygl: ['cytoscape/dist/cytoscape.min.js'],
  cytoscape: ['cytoscape/dist/cytoscape.min.js'],
};
const sizes = process.argv.slice(2).map(Number);
const names = process.env.RENDERERS?.split(',') ?? Object.keys(lib);
try {
  for (const file of ['package.json', 'package-lock.json']) copyFileSync(join(here, file), join(dir, file));
  execFileSync('npm', ['ci', '--ignore-scripts', '--no-fund', '--no-audit'], { cwd: dir });
  execFileSync('rustc', ['--edition=2024', '--target=wasm32-unknown-unknown', '--crate-type=cdylib',
    '-O', '-Ctarget-feature=+simd128', '-Clto', '-Ccodegen-units=1', '-Cpanic=abort',
    'boxer.rs', '-o', join(dir, 'boxer.wasm')], { cwd: here });
  const wasm = readFileSync(join(dir, 'boxer.wasm')).toString('base64');
  const data = read('../../../../graph-explorer-Cytoscapejs/web/data.js').replaceAll('export function', 'function');
  const url = join(dir, 'test.html');
  for (const n of sizes.length ? sizes : [10000, 50000]) {
    if (!Number.isInteger(n) || n < 1000 || n > 1000000) throw Error('Expected 1000 to 1000000 nodes');
    for (const name of names) {
      const scripts = lib[name].map(path => `<script src="node_modules/${path}"></script>`).join('');
      writeFileSync(url, `<!doctype html><meta charset="utf-8"><style>body{margin:0}#view{width:814px;height:432px;position:relative}</style>
<div id="view"></div>${scripts}<script>${data}\n${read('bench.js')}
const wasm = "${name === 'boxer' ? wasm : ''}";</script>`);
      const page = await open(pathToFileURL(url).href, { 'layout.frame_rate': 0, 'webgl.sanitize-unmasked-renderer': false });
      try {
        const result = await page.evaluate(`Promise.race([
          trial('${name}',${n},${process.env.SYNC === '1'}),
          new Promise((_,fail)=>setTimeout(()=>fail(Error('Renderer timed out')),180000))
        ]).then(JSON.stringify).catch(e=>JSON.stringify({error:e.message,stack:e.stack}))`);
        const row = JSON.parse(result);
        if (row.error) throw Error(`${name} ${n} ${row.error}\n${row.stack}`);
        console.log(result);
      } finally { await page.close(); }
    }
  }
} finally { rmSync(dir, { recursive: true, force: true }); }
