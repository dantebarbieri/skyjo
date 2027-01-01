// Updates e2e/known-problems.json from what the layout tests found (frontend/test-found, or the
// `found-*` artifacts of a CI run). Takes problems off the list that are gone, and only with --add
// puts new ones on it.
//
//   pnpm known-problems [--add] [directory...]
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { ROOT } from './host.mjs';

const { values: options, positionals } = parseArgs({ options: { add: { type: 'boolean' } }, allowPositionals: true });
const file = join(ROOT, 'frontend/e2e/known-problems.json');
const known = JSON.parse(readFileSync(file, 'utf8'));
const places = (text = '') => Object.fromEntries(text.split('; ').filter(Boolean).map((part) => [part.split(' ')[0], part.split(' ').slice(1)]));
const order = (a, b) => parseInt(a) - parseInt(b) || a.localeCompare(b);
let [added, removed] = [0, 0];

for (const directory of positionals.length ? positionals : [join(ROOT, 'frontend/test-found')]) {
  for (const name of readdirSync(directory, { recursive: true }).filter((entry) => entry.endsWith('.json'))) {
    const { state, engine, measured, found } = JSON.parse(readFileSync(join(directory, name), 'utf8'));
    const page = (known[state] ??= {});
    for (const problem of new Set([...Object.keys(page), ...Object.keys(found)])) {
      const at = places(page[problem]);
      const before = at[engine] ?? [];
      const kept = before.filter((place) => !measured.includes(place) || found[problem]?.includes(place));
      const fresh = options.add ? (found[problem] ?? []).filter((place) => !before.includes(place)) : [];
      removed += before.length - kept.length;
      added += fresh.length;
      at[engine] = [...kept, ...fresh].sort(order);
      page[problem] = Object.keys(at).sort().filter((key) => at[key].length).map((key) => [key, ...at[key]].join(' ')).join('; ');
      if (!page[problem]) delete page[problem];
    }
  }
}
const sorted = (object) => Object.fromEntries(Object.entries(object).sort(([a], [b]) => (a < b ? -1 : 1)));
const pages = Object.entries(sorted(known)).filter(([, page]) => Object.keys(page).length).map(([state, page]) => [state, sorted(page)]);
writeFileSync(file, `${JSON.stringify(Object.fromEntries(pages), null, 2)}\n`);
console.log(`${added} added, ${removed} removed, ${pages.reduce((sum, [, page]) => sum + Object.keys(page).length, 0)} problems on ${pages.length} pages are left`);
