// Check the guide's relative Markdown links. Sibling repositories are optional.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const files = [
  'README.md', 'AGENTS.md', 'CONTRIBUTING.md',
  ...readdirSync(resolve(root, 'docs'), { recursive: true })
    .filter(name => name.endsWith('.md')).map(name => 'docs/' + name),
];
const siblings = new Set(['Boxer', 'graph-explorer-rust', 'graph-explorer-Cytoscapejs', 'native-wasm-dom', 'tender']);
const skipped = new Set();
const read = file => readFileSync(file, 'utf8').replace(/^```[^\n]*\n[^]*?^```[ \t]*$/gm, '');
const slug = title => title.trim().toLowerCase().replace(/[^\p{L}\p{N}_ -]/gu, '').replaceAll(' ', '-');
let checked = 0;
for (const name of files) {
  const file = resolve(root, name);
  for (const [, href] of read(file).matchAll(/\[[^\]\n]*\]\(([^)\n]+)\)/g)) {
    if (/^[a-z]+:/i.test(href)) continue;
    const [path, fragment] = decodeURIComponent(href).split('#');
    const target = path ? resolve(dirname(file), path) : file;
    const [first, project] = relative(root, target).split(sep);
    if (first === '..' && siblings.has(project) && !existsSync(resolve(root, '..', project))) {
      skipped.add(project);
      continue;
    }
    if (!existsSync(target) || (fragment && target.endsWith('.md') &&
        !Array.from(read(target).matchAll(/^#+ (.+)$/gm), m => slug(m[1])).includes(fragment))) {
      console.error(`${name} has a broken link to ${href}`);
      process.exitCode = 1;
    }
    checked++;
  }
}
console.log(`Checked ${checked} links in ${files.length} Markdown files.`);
if (skipped.size) console.log('Skipped unavailable siblings:', ...skipped);
