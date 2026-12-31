// Every table of the built pages sits in its box (theme/tables.mjs): a bare one makes the
// whole page scroll sideways on a phone.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const pages = readdirSync('dist', { recursive: true }).filter((file) => file.endsWith('.html'));
let count = 0;
for (const file of pages) {
  const html = readFileSync(join('dist', file), 'utf8');
  const all = html.match(/<table\b/g)?.length ?? 0;
  const boxed = html.match(/<div\b[^>]*\bclass="mono-table"[^>]*>\s*<table\b/g)?.length ?? 0;
  assert.equal(boxed, all, `${file}: a table outside its box`);
  count += all;
}
assert(count > 0, 'No tables found: has the markup changed?');
console.log(`Tables checked: ${count}, each in a box of its own.`);
