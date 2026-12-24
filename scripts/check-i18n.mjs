// Checks the texts of the app: both languages have the same keys and the same {values}, and every
// key the code asks for exists. Run: node scripts/check-i18n.mjs [--unused]

import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';

const gui = fileURLToPath(new URL('../crates/ambar/gui/', import.meta.url));
const { tr } = await import(pathToFileURL(join(gui, 'tr.js')));
const { en } = await import(pathToFileURL(join(gui, 'en.js')));
const problems = [];

for (const k of Object.keys(tr)) if (!(k in en)) problems.push(`${k}: missing in en.js`);
for (const k of Object.keys(en)) if (!(k in tr)) problems.push(`${k}: missing in tr.js`);

const marks = (s) => [...new Set([...s.matchAll(/\{(\w+)\}|\[\[(\w+):/g)].map((m) => m[1] || '[[' + m[2]))].sort().join(' ');
for (const k of Object.keys(tr)) {
  if (!(k in en)) continue;
  if (marks(tr[k]) !== marks(en[k])) problems.push(`${k}: values differ (tr: ${marks(tr[k]) || 'none'}; en: ${marks(en[k]) || 'none'})`);
  if (tr[k].includes('|')) problems.push(`${k}: "|" is for English plurals only`);
  for (const m of (tr[k] + en[k]).matchAll(/\[\[(\w+):/g)) if (!(`term.${m[1]}` in tr)) problems.push(`${k}: no term.${m[1]}`);
}

// An object literal keeps the last of two equal keys without a word.
for (const f of ['tr.js', 'en.js']) {
  const seen = new Set();
  for (const m of readFileSync(join(gui, f), 'utf8').matchAll(/(?:^|[,{]\s*|\n\s*)(?:'([\w.-]+)'|([a-zA-Z_]\w*)): '/g)) {
    const k = m[1] || m[2];
    if (seen.has(k)) problems.push(`${k}: twice in ${f}`);
    seen.add(k);
  }
}

const used = new Set();
const prefixes = new Set();
for (const f of readdirSync(gui).filter((x) => x.endsWith('.js') && !['tr.js', 'en.js', 'i18n.js'].includes(x))) {
  const src = readFileSync(join(gui, f), 'utf8');
  // Every string that looks like a key and starts with a known first part, wherever it stands.
  const heads = new Set(Object.keys(en).map((k) => k.split('.')[0]));
  for (const m of src.matchAll(/'([a-z][\w]*(?:\.[\w-]+)+)'/g)) if (heads.has(m[1].split('.')[0]) && !/\.(js|css|svg)$/.test(m[1])) used.add(f + ' ' + m[1]);
  for (const m of src.matchAll(/\b(?:t|rich|template|has)\(\s*'([\w.-]+)'\s*([,)+])/g)) (m[2] === '+' ? prefixes : used).add(f + ' ' + m[1]);
  for (const m of src.matchAll(/'([a-z_][\w.]*\.)' \+/g)) prefixes.add(f + ' ' + m[1]);
  for (const m of src.matchAll(/\bt(?:erm)?\((?:[^()']|\([^()]*\))*\? '([\w.-]+)' : (?:[^()']*\? '([\w.-]+)' : )?'([\w.-]+)'/g)) for (const k of m.slice(1)) if (k) used.add(f + ' ' + k);
}
const PREFS = /^(split|steps|notify|files|ambar)\.(w|seen|hidden|submits|grid|sort|details|token|dir|theme|lang)\b/;
for (const u of used) {
  const [f, k] = u.split(' ');
  if (!(k in en) && !PREFS.test(k)) problems.push(`${k}: used in ${f}, defined nowhere`);
}
for (const u of prefixes) {
  const [f, p] = u.split(' ');
  if (!Object.keys(en).some((k) => k.startsWith(p)) && !/^(split|steps\.(hidden|seen))\./.test(p)) problems.push(`${p}…: used in ${f}, no such keys`);
}

if (process.argv.includes('--unused')) {
  const keys = new Set([...used].map((u) => u.split(' ')[1]));
  const pre = [...prefixes].map((u) => u.split(' ')[1]);
  for (const k of Object.keys(en)) if (!keys.has(k) && !pre.some((p) => k.startsWith(p))) console.log('unused:', k);
}
for (const p of problems) console.error(p);
console.log(problems.length ? `${problems.length} problems` : `${Object.keys(en).length} texts, both languages complete`);
process.exit(problems.length ? 1 : 0);
