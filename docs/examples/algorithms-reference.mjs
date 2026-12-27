// Verifies Cytoscape.js 3.35.1 reference outputs for weighted Dijkstra,
// PageRank, Brandes betweenness centrality and non-compound CoSE on a tiny
// hand-checkable fixture, and exports `algorithms-expectations.json` for
// `crates/cytoscapers/tests/m5_algorithms_and_layouts.rs`.
//
// Usage (from Cytoscapers root):
//   node docs/examples/algorithms-reference.mjs [--write-expectations]
import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { compileFunction } from 'node:vm';

const defaultOut = new URL('algorithms-expectations.json', import.meta.url);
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

// Hand-checkable 6-node weighted multigraph:
// - a -> b via e1 (weight 5) and e2 (weight 2) [parallel edges with distinct weights]
// - a -> a via e0 (weight 1) [self-loop]
// - b -> c via e3 (weight 3)
// - a -> d via e4 (weight 4)
// - d -> c via e5 (weight 1) [gives two shortest paths a->b->c (5) and a->d->c (5)!]
// - c -> e via e6 (weight 2) [e is a dangling sink]
// - f is isolated (unreachable from a)
const elements = [
  { data: { id: 'a' }, position: { x: 10, y: 20 } },
  { data: { id: 'b' }, position: { x: 110, y: 20 } },
  { data: { id: 'c' }, position: { x: 210, y: 60 } },
  { data: { id: 'd' }, position: { x: 110, y: 110 } },
  { data: { id: 'e' }, position: { x: 310, y: 60 } },
  { data: { id: 'f' }, position: { x: 40, y: 200 } },
  { data: { id: 'e0', source: 'a', target: 'a', weight: 1.0 } },
  { data: { id: 'e1', source: 'a', target: 'b', weight: 5.0 } },
  { data: { id: 'e2', source: 'a', target: 'b', weight: 2.0 } },
  { data: { id: 'e3', source: 'b', target: 'c', weight: 3.0 } },
  { data: { id: 'e4', source: 'a', target: 'd', weight: 4.0 } },
  { data: { id: 'e5', source: 'd', target: 'c', weight: 1.0 } },
  { data: { id: 'e6', source: 'c', target: 'e', weight: 2.0 } },
];

const nodeIds = ['a', 'b', 'c', 'd', 'e', 'f'];

function runReference() {
  const cy = cytoscape({
    headless: true,
    styleEnabled: false,
    layout: { name: 'preset' },
    elements,
  });

  try {
    const weightFn = (edge) => edge.data('weight');

    // 1. Weighted Dijkstra (directed and undirected from `a`)
    const dijDir = cy.elements().dijkstra({ root: '#a', weight: weightFn, directed: true });
    const dijUndir = cy.elements().dijkstra({ root: '#e', weight: weightFn, directed: false });

    const packDij = (res) => {
      const dist = {};
      const path = {};
      for (const id of nodeIds) {
        const d = res.distanceTo(cy.getElementById(id));
        dist[id] = Number.isFinite(d) ? d : 'unreachable';
        path[id] = Number.isFinite(d)
          ? res.pathTo(cy.getElementById(id)).map((el) => el.id())
          : null;
      }
      return { dist, path };
    };

    // 2. PageRank (unweighted and weighted, default damping=0.85, precision=1e-6, iterations=200)
    const prUnweighted = cy.elements().pageRank({ dampingFactor: 0.85, precision: 1e-6, iterations: 200 });
    const prWeighted = cy.elements().pageRank({
      dampingFactor: 0.85,
      precision: 1e-6,
      iterations: 200,
      weight: weightFn,
    });
    const packPr = (res) => {
      const out = {};
      for (const id of nodeIds) out[id] = res.rank(cy.getElementById(id));
      return out;
    };

    // 3. Brandes Betweenness Centrality (undirected unweighted, directed unweighted, directed weighted)
    const bcUndir = cy.elements().betweennessCentrality({ directed: false });
    const bcDir = cy.elements().betweennessCentrality({ directed: true });
    const bcDirW = cy.elements().betweennessCentrality({ directed: true, weight: weightFn });
    const packBc = (res) => {
      const raw = {};
      const normalized = {};
      for (const id of nodeIds) {
        const el = cy.getElementById(id);
        raw[id] = res.betweenness(el);
        normalized[id] = res.betweennessNormalized(el);
      }
      return { raw, normalized };
    };

    // 4. Non-compound CoSE (deterministic, randomize: false, 50 iterations)
    const coseCy = cytoscape({
      headless: true,
      styleEnabled: false,
      layout: { name: 'preset' },
      elements: structuredClone(elements),
    });
    const cosePos = {};
    try {
      const layout = coseCy.layout({
        name: 'cose',
        animate: false,
        randomize: false,
        numIter: 50,
        boundingBox: { x1: 0, y1: 0, w: 600, h: 400 },
        nodeRepulsion: () => 2048,
        nodeOverlap: 4,
        idealEdgeLength: () => 32,
        edgeElasticity: () => 32,
        gravity: 1,
        initialTemp: 1000,
        coolingFactor: 0.99,
        minTemp: 1.0,
        componentSpacing: 40,
        nodeDimensionsIncludeLabels: false,
      });
      layout.run();
      for (const id of nodeIds) {
        const p = coseCy.getElementById(id).position();
        cosePos[id] = { x: p.x, y: p.y };
      }
    } finally {
      coseCy.destroy();
    }

    return {
      cytoscapeVersion: cytoscape.version,
      elements,
      dijkstraDirectedFromA: packDij(dijDir),
      dijkstraUndirectedFromE: packDij(dijUndir),
      pageRankUnweighted: packPr(prUnweighted),
      pageRankWeighted: packPr(prWeighted),
      betweennessUndirected: packBc(bcUndir),
      betweennessDirected: packBc(bcDir),
      betweennessDirectedWeighted: packBc(bcDirW),
      cose50: cosePos,
    };
  } finally {
    cy.destroy();
  }
}

const actual = runReference();
const serialized = JSON.stringify(actual, null, 2) + '\n';

if (writeMode) {
  writeFileSync(defaultOut, serialized);
  console.log(`Wrote ${defaultOut.pathname}`);
} else if (existsSync(defaultOut)) {
  const expected = JSON.parse(readFileSync(defaultOut, 'utf8'));
  assert.deepEqual(actual, expected, 'Cytoscape.js 3.35.1 algorithm expectations drifted');
  console.log('Algorithm reference expectations passed (Dijkstra, PageRank, Brandes betweenness, CoSE).');
} else {
  process.stdout.write(serialized);
}
