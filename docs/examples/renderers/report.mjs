// Merge timing samples across fresh profiles. Keep synchronized runs separate.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const groups = new Map();
const modes = ['pan', 'zoom', 'move'];
const edges = new Map();
for (const file of process.argv.length > 2 ? process.argv.slice(2) : [0]) {
  for (const line of readFileSync(file, 'utf8').trim().split('\n')) {
    const row = JSON.parse(line);
    if (!edges.has(row.n)) edges.set(row.n, row.edges);
    assert.equal(row.edges, edges.get(row.n), 'Graph counts disagree');
    const key = [row.n, row.name, row.sync].join('/');
    if (!groups.has(key)) groups.set(key, {
      nodes: row.n, links: row.edges, renderer: row.name, readback: row.sync,
      runs: 0, pan: [], zoom: [], move: [],
    });
    const output = groups.get(key);
    output.runs++;
    for (const mode of modes) {
      const {cost, hashes} = row[mode];
      assert.equal(new Set(hashes).size, 3, 'Unchanging pixels');
      assert.ok(cost.length > 0 && cost.every(t => Number.isFinite(t) && t >= 0));
      output[mode].push(...cost);
    }
  }
}

function summary(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const mid = sorted.length / 2;
  const median = (sorted[Math.floor(mid)] + sorted[Math.ceil(mid) - 1]) / 2;
  return median + ' / ' + sorted[Math.ceil(sorted.length * 0.95) - 1];
}

console.log('Frame times in ms, median / p95');
console.table(Array.from(groups.values(), row => ({
  ...row, frames: row.pan.length, ...Object.fromEntries(modes.map(mode => [mode, summary(row[mode])])),
})));
