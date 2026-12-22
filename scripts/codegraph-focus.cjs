// Bounded navigation for agents. Run via scripts/codegraph from the repository root.
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const names = [...new Set(process.argv.slice(2))];
if (!names.length || names.length > 3 || names.some((n) => !/^[A-Za-z_]\w*$/.test(n))) {
  console.error('Usage: ./scripts/codegraph focus NAME [NAME ...] (up to 3 bare identifiers)');
  process.exit(2);
}
function run(cmd, args) {
  return spawnSync(cmd, args, { encoding: 'utf8', timeout: 10000, maxBuffer: 2 ** 20 });
}
const root = fs.realpathSync('.');
const sources = new Map();
function read(file, line) {
  if (!sources.has(file)) {
    try {
      const p = fs.realpathSync(file);
      const stat = fs.statSync(p);
      if (!p.startsWith(root + path.sep) || !stat.isFile() || stat.size > 2 ** 21) return '';
      sources.set(file, fs.readFileSync(p, 'utf8').split(/\r?\n/));
    } catch {
      return '';
    }
  }
  return sources.get(file)[line - 1]?.trim() || '';
}
function lookup(name) {
  const out = run('./scripts/codegraph', ['callers', name, '--json', '--limit', '12']);
  if (out.status === 0) {
    try {
      return JSON.parse(out.stdout);
    } catch {
      /* try literal search */
    }
  }
  return {};
}
for (const name of names) {
  const graph = lookup(name);
  const matches = new RegExp('\\b' + name + '\\b');
  const files = new Map();
  let count = 0,
    skipped = 0;
  const limit = Math.floor(9 / names.length);
  function add(file, line, label) {
    if (!file || !Number.isInteger(line)) return;
    const text = read(file, line);
    if (!matches.test(text)) return;
    const rows = files.get(file) || new Map();
    if (rows.has(line)) return;
    if (count >= limit) {
      skipped++;
      return;
    }
    rows.set(line, line + label + ' ' + (text.length <= 120 ? text : text.slice(0, 117) + '…'));
    files.set(file, rows);
    count++;
  }
  for (const d of graph.targets || []) add(d.filePath, d.startLine, ' def');
  // Keep only live matches. An index can be stale after an edit.
  const definitions = count;
  for (const c of graph.callers || []) {
    for (const line of c.lines || []) add(c.filePath, line, ' ' + c.name);
  }
  // Text hits are candidates, not necessarily callers.
  const fallback = count === definitions || !definitions || graph.ambiguous;
  let note = '';
  if (fallback && count < limit) {
    const rg = run('rg', [
      '--no-config',
      '-n',
      '-w',
      '-F',
      '--no-heading',
      '--color',
      'never',
      '-M',
      '250',
      '-m',
      '5',
      '-g',
      '*.{dart,go,rs,swift,kt,ts,tsx,js,py,cpp,h}',
      '-g',
      '!*.{g,freezed,mocks}.dart',
      '-g',
      '!*_templ.go',
      '-g',
      '!**/node_modules/**',
      '--',
      name,
      '.',
    ]);
    if (rg.status !== 0 && rg.status !== 1) note = ' | rg incomplete';
    for (const line of (rg.stdout || '').split('\n')) {
      const m = line.match(/^\.\/(.+?):(\d+):/);
      if (m) add(m[1], Number(m[2]), '');
      if (count >= limit) break;
    }
  }
  console.log(
    name +
      (graph.ambiguous ? ' | ambiguous' : '') +
      (fallback ? ' | check text matches' : '') +
      (skipped || graph.truncated || count >= limit ? ' | capped' : '') +
      note,
  );
  for (const [file, rows] of files) console.log(file + '\n' + [...rows.values()].join('\n'));
  if (!count) console.log('No verified lines. Search source directly.');
}
