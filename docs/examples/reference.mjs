// Run from the project root with node docs/examples/reference.mjs.
// Options:
//   --write-expectations [path]  Write machine-readable expectations JSON (default: docs/examples/reference-expectations.json)
//   --check-expectations [path]  Compare runtime results against an expectations JSON file
//   --print-expectations         Print machine-readable expectations JSON to stdout
import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { compileFunction } from 'node:vm';

const defaultExpectationsUrl = new URL('reference-expectations.json', import.meta.url);

function parseArgs(argv) {
  const opts = { writePath: null, checkPath: null, print: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--write-expectations') {
      const next = argv[i + 1];
      if (next && !next.startsWith('--')) {
        opts.writePath = resolve(next);
        i++;
      } else {
        opts.writePath = defaultExpectationsUrl;
      }
    } else if (arg === '--check-expectations') {
      const next = argv[i + 1];
      if (next && !next.startsWith('--')) {
        opts.checkPath = resolve(next);
        i++;
      } else {
        opts.checkPath = defaultExpectationsUrl;
      }
    } else if (arg === '--print-expectations') {
      opts.print = true;
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }
  return opts;
}

function loadReference() {
  const bundle = new URL('../../../graph-explorer-Cytoscapejs/web/vendor/cytoscape.min.js', import.meta.url);
  try {
    return createRequire(import.meta.url)('cytoscape');
  } catch (error) {
    if (error.code !== 'MODULE_NOT_FOUND') throw error;
  }
  // The sibling project declares type=module but ships a browser UMD bundle.
  const source = readFileSync(bundle, 'utf8');
  const mod = { exports: {} };
  compileFunction(source, ['module', 'exports'])(mod, mod.exports);
  return mod.exports;
}

function encodeDistance(d) {
  return Number.isFinite(d) ? d : 'unreachable';
}

const opts = parseArgs(process.argv.slice(2));
const cytoscape = loadReference();
assert.equal(cytoscape.version, '3.35.1', 'Run with Cytoscape.js 3.35.1');
const elements = JSON.parse(readFileSync(new URL('network.json', import.meta.url), 'utf8'));
const cy = cytoscape({
  headless: true,
  styleEnabled: true,
  layout: { name: 'preset' },
  elements,
  style: [
    { selector: 'node', style: { 'background-color': 'mapData(score, 0, 1, #2b83ba, #d7191c)' } },
    { selector: '.dim', style: { opacity: 0.15 } },
    { selector: '.faded', style: { opacity: 0.12 } },
  ],
});

try {
  const ids = collection => Array.from(collection, element => element.id());
  const nodeSummary = node => ({
    connectedEdges: ids(node.connectedEdges()),
    degree: node.degree(),
    degreeWithoutLoops: node.degree(false),
    indegree: node.indegree(),
    indegreeWithoutLoops: node.indegree(false),
    outdegree: node.outdegree(),
    outdegreeWithoutLoops: node.outdegree(false),
    neighborhood: ids(node.neighborhood()),
    closedNeighborhood: ids(node.closedNeighborhood()),
  });
  const bfsSummary = (root, directed) => {
    const search = cy.elements().dijkstra({ root, directed });
    return Array.from(cy.nodes(), node => ({
      id: node.id(),
      distance: encodeDistance(search.distanceTo(node)),
    }));
  };

  const a = cy.$id('a'), b = cy.$id('b'), c = cy.$id('c');
  assert.deepEqual(ids(a.connectedEdges()), ['e0', 'e1', 'e2']);
  assert.deepEqual([a.degree(), a.degree(false), a.indegree(), a.outdegree()], [4, 2, 1, 3]);
  assert.deepEqual(ids(a.neighborhood()), ['a', 'e0', 'b', 'e1', 'e2']);
  assert.deepEqual(ids(a.closedNeighborhood()), ['a', 'e0', 'b', 'e1', 'e2']);
  assert.deepEqual(ids(b.closedNeighborhood()), ['a', 'e1', 'e2', 'b']);
  assert.deepEqual(ids(c.closedNeighborhood()), ['c']);
  const hops = cy.elements().dijkstra({ root: a });
  assert.deepEqual([a, b, c].map(n => hops.distanceTo(n)), [0, 1, Infinity]);
  assert.equal(cy.elements().dijkstra({ root: b, directed: true }).distanceTo(a), Infinity);

  const initial = {
    nodes: ids(cy.nodes()),
    edges: ids(cy.edges()),
    queries: {
      a: nodeSummary(a),
      b: nodeSummary(b),
      c: nodeSummary(c),
    },
    bfs: {
      undirectedFromA: bfsSummary(a, false),
      directedFromA: bfsSummary(a, true),
      directedFromB: bfsSummary(b, true),
    },
  };

  if (!opts.print) {
    console.log('Queries passed. Node a has 3 incident edges, degree 4 and 5 closed-neighbourhood elements.');
  }

  const initialNodeABackgroundColor = a.style('background-color');
  assert.equal(initialNodeABackgroundColor, 'rgba(86, 105, 147, 1)');
  const dimmed = cy.nodes('[score < 0.3]').addClass('dim');
  assert.deepEqual(ids(dimmed), ['a']);
  const nodeAOpacityAfterDim = Number(a.style('opacity'));
  assert.equal(nodeAOpacityAfterDim, 0.15);
  cy.batch(() => {
    cy.elements().addClass('faded');
    c.closedNeighborhood().removeClass('faded');
  });
  const nodeAOpacityAfterFaded = Number(a.style('opacity'));
  const nodeCOpacityAfterFaded = Number(c.style('opacity'));
  assert.equal(nodeAOpacityAfterFaded, 0.12);
  assert.equal(nodeCOpacityAfterFaded, 1);
  cy.elements().removeClass('faded');
  const nodeAOpacityAfterUnfade = Number(a.style('opacity'));
  assert.equal(nodeAOpacityAfterUnfade, 0.15);

  const styles = {
    initialNodeABackgroundColor,
    dimmedScoreLt03: ids(dimmed),
    nodeAOpacityAfterDim,
    nodeAOpacityAfterFaded,
    nodeCOpacityAfterFaded,
    nodeAOpacityAfterUnfade,
  };

  if (!opts.print) {
    console.log('Styles passed. Node a changes opacity from 0.15 to 0.12 and back to 0.15.');
  }

  cy.$id('e0').remove();
  assert.equal(a.degree(), 2);
  assert.deepEqual(ids(a.closedNeighborhood()), ['b', 'e1', 'e2', 'a']);
  const afterRemoveE0 = {
    nodes: ids(cy.nodes()),
    edges: ids(cy.edges()),
    nodeA: nodeSummary(a),
  };

  const removed = b.remove();
  assert.equal(b.removed(), true);
  assert.deepEqual(ids(removed), ['e2', 'e1', 'b']);
  assert.equal(cy.edges().length, 0);
  assert.deepEqual(ids(a.closedNeighborhood()), ['a']);
  const afterRemoveB = {
    removedOrder: ids(removed),
    nodes: ids(cy.nodes()),
    edges: ids(cy.edges()),
    nodeA: nodeSummary(a),
  };

  if (!opts.print) {
    console.log('Edits passed. Removing the loop and then node b leaves node a isolated.');
  }

  removed.restore();
  assert.equal(b.removed(), false);
  assert.equal(cy.$id('b')[0], b[0]);
  assert.deepEqual(ids(cy.nodes()), ['a', 'c', 'b']);
  assert.deepEqual(ids(a.connectedEdges()), ['e2', 'e1']);
  assert.deepEqual(ids(a.closedNeighborhood()), ['b', 'e2', 'e1', 'a']);
  assert.equal(a.degree(), 2);
  const afterRestoreB = {
    nodes: ids(cy.nodes()),
    edges: ids(cy.edges()),
    nodeA: nodeSummary(a),
  };

  if (!opts.print) {
    console.log('Restore passed. The same b returns with incident edges e2, e1 in that order.');
  }

  const expectations = {
    reference: {
      library: 'cytoscape',
      version: cytoscape.version,
      fixture: 'network.json',
      unreachableEncoding: 'unreachable',
    },
    initial,
    styles,
    afterRemoveE0,
    afterRemoveB,
    afterRestoreB,
  };

  const serialized = `${JSON.stringify(expectations, null, 2)}\n`;
  if (opts.writePath) {
    writeFileSync(opts.writePath, serialized);
  }
  if (opts.print) {
    process.stdout.write(serialized);
  }
  const checkTarget = opts.checkPath ?? (existsSync(defaultExpectationsUrl) ? defaultExpectationsUrl : null);
  if (checkTarget && !opts.writePath) {
    const expected = JSON.parse(readFileSync(checkTarget, 'utf8'));
    assert.deepEqual(expectations, expected, 'Reference output diverged from stored expectations');
  }
} finally {
  cy.destroy();
}
