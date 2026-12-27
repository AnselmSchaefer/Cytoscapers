// Verifies Cytoscape.js 3.35.1 stylesheet boundary cases (mapData clamping,
// halfway Math.round, missing/null/non-numeric fields, rule reordering, numeric
// attribute predicates, and geometry width mapping) and exports machine-readable
// expectations for `crates/cytoscapers/tests/stylesheet_conformance.rs`.
//
// Usage (from Cytoscapers root):
//   node docs/examples/style-boundaries.mjs [--write-expectations]
import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { compileFunction } from 'node:vm';

const defaultOut = new URL('style-boundaries-expectations.json', import.meta.url);
const writeMode = process.argv.includes('--write-expectations');

function loadReference() {
  const bundle = new URL('../../../graph-explorer-Cytoscapejs/web/vendor/cytoscape.min.js', import.meta.url);
  try {
    return createRequire(import.meta.url)('cytoscape');
  } catch (error) {
    if (error.code !== 'MODULE_NOT_FOUND') throw error;
  }
  const source = readFileSync(bundle, 'utf8');
  const mod = { exports: {} };
  compileFunction(source, ['module', 'exports'])(mod, mod.exports);
  return mod.exports;
}

const cytoscape = loadReference();
assert.equal(cytoscape.version, '3.35.1', 'Run with Cytoscape.js 3.35.1');

const elements = [
  { data: { id: 'lo_clamp', score: -0.5 }, position: { x: 0, y: 0 } },
  { data: { id: 'at_lo', score: 0.0 }, position: { x: 20, y: 0 } },
  { data: { id: 'quarter', score: 0.25 }, position: { x: 40, y: 0 }, classes: 'dim faded' },
  { data: { id: 'half', score: 0.5 }, position: { x: 60, y: 0 }, classes: 'faded dim' },
  { data: { id: 'at_hi', score: 1.0 }, position: { x: 80, y: 0 } },
  { data: { id: 'hi_clamp', score: 2.5 }, position: { x: 100, y: 0 } },
  { data: { id: 'missing' }, position: { x: 120, y: 0 } },
  { data: { id: 'null_val', score: null }, position: { x: 140, y: 0 } },
  { data: { id: 'non_numeric', score: 'abc' }, position: { x: 160, y: 0 } },
  { data: { id: 'e0', source: 'at_lo', target: 'at_hi', weight: 0.5 }, classes: 'faded' },
];

function parseRgb(str) {
  const m = str.match(/rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/);
  assert.ok(m, `unexpected colour format: ${str}`);
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function evaluate(style) {
  const cy = cytoscape({
    headless: true,
    styleEnabled: true,
    layout: { name: 'preset' },
    elements,
    style,
  });
  try {
    const nodes = {};
    for (const n of cy.nodes()) {
      nodes[n.id()] = {
        backgroundColorRgb: parseRgb(n.style('background-color')),
        opacity: Number(n.style('opacity')),
        width: Number.parseFloat(n.style('width')),
      };
    }
    const e0 = cy.$id('e0');
    const edges = {
      e0: {
        lineColorRgb: parseRgb(e0.style('line-color')),
        opacity: Number(e0.style('opacity')),
        width: Number.parseFloat(e0.style('width')),
      },
    };
    return { nodes, edges };
  } finally {
    cy.destroy();
  }
}

const normalOrder = evaluate([
  { selector: 'node', style: { 'background-color': '#999999', width: 8 } },
  { selector: 'node[score]', style: { 'background-color': 'mapData(score, 0, 1, #2b83ba, #d7191c)', width: 'mapData(score, 0, 1, 8, 24)' } },
  { selector: 'node[score < 0.3]', style: { opacity: 0.6 } },
  { selector: '.dim', style: { opacity: 0.15 } },
  { selector: '.faded', style: { opacity: 0.12 } },
  { selector: 'edge', style: { 'line-color': '#b4b4b4', width: 'mapData(weight, 0, 1, 1, 5)' } },
]);

const reversedOrder = evaluate([
  { selector: 'node', style: { 'background-color': '#999999', width: 8 } },
  { selector: 'node[score]', style: { 'background-color': 'mapData(score, 0, 1, #2b83ba, #d7191c)', width: 'mapData(score, 0, 1, 8, 24)' } },
  { selector: '.faded', style: { opacity: 0.12 } },
  { selector: '.dim', style: { opacity: 0.15 } },
  { selector: 'edge', style: { 'line-color': '#b4b4b4', width: 'mapData(weight, 0, 1, 1, 5)' } },
]);

assert.deepEqual(normalOrder.nodes.quarter.backgroundColorRgb, [86, 105, 147]);
assert.equal(normalOrder.nodes.quarter.opacity, 0.12);
assert.equal(reversedOrder.nodes.quarter.opacity, 0.15);
assert.equal(reversedOrder.nodes.half.opacity, 0.15);
assert.deepEqual(normalOrder.nodes.lo_clamp.backgroundColorRgb, normalOrder.nodes.at_lo.backgroundColorRgb);
assert.deepEqual(normalOrder.nodes.hi_clamp.backgroundColorRgb, normalOrder.nodes.at_hi.backgroundColorRgb);
assert.deepEqual(normalOrder.nodes.missing.backgroundColorRgb, [153, 153, 153]);
assert.deepEqual(normalOrder.nodes.null_val.backgroundColorRgb, [153, 153, 153]);
assert.deepEqual(normalOrder.nodes.non_numeric.backgroundColorRgb, [153, 153, 153]);
assert.equal(normalOrder.nodes.lo_clamp.opacity, 0.6);
assert.equal(normalOrder.nodes.at_hi.width, 24);
assert.equal(normalOrder.nodes.missing.width, 8);
// Note: Cytoscape.js `[score]` matches `score: null` (`!== undefined`) and resets failed
// continuous mappers (`null_val`, `non_numeric`) to its built-in default width (30),
// whereas Rust retains the previous matching rule's width (8).
assert.equal(normalOrder.nodes.null_val.width, 30);
assert.equal(normalOrder.nodes.non_numeric.width, 30);
assert.equal(normalOrder.edges.e0.opacity, 0.12);
assert.equal(normalOrder.edges.e0.width, 3);

const expectations = {
  reference: {
    library: 'cytoscape',
    version: cytoscape.version,
  },
  elements,
  normalOrder,
  reversedOrder,
};

const serialized = `${JSON.stringify(expectations, null, 2)}\n`;
if (writeMode) {
  writeFileSync(defaultOut, serialized);
} else if (existsSync(defaultOut)) {
  const stored = JSON.parse(readFileSync(defaultOut, 'utf8'));
  assert.deepEqual(expectations, stored, 'Style boundary output diverged from stored expectations');
}

console.log('Style boundaries passed. Clamping, rounding, missing/null/non-numeric fallbacks and rule precedence verified.');
