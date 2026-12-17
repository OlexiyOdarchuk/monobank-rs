// Pastes the approved picture, assets/brand/passing-air-bare.svg, into the hub pages between
// the `<!-- art: ... -->` and `<!-- /art -->` markers. Run it after that SVG changes:
//
//     node scripts/inline-art.mjs        (from edge/)
//
// The picture is inlined, not linked, so the page shows it without a second request.
// test/hub.test.mjs fails while a page holds an old copy.
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const edge = join(dirname(fileURLToPath(import.meta.url)), '..');
const svg = readFileSync(join(edge, '..', 'assets', 'brand', 'passing-air-bare.svg'), 'utf8').trim();
const block = /(<!-- art: [^\n]*-->\n)[\s\S]*?(<!-- \/art -->)/;

for (const page of ['hub/index.html', 'hub/en/index.html']) {
  const path = join(edge, page);
  const html = readFileSync(path, 'utf8');
  if (!block.test(html)) throw new Error(`${page}: the art markers are missing`);
  writeFileSync(path, html.replace(block, (_, open, close) => `${open}${svg}\n${close}`));
  console.log(`pasted the picture into ${page}`);
}
