// Runs before `astro dev` and `astro build`.
//
// 1. Copies the brand pictures from ../assets/brand, the only place they live, into
//    the folders the site reads them from. The copies are git-ignored, so the artwork
//    cannot drift from the original and nobody edits a copy by mistake.
// 2. Packs skills/monobank into public/monobank-skill.zip (the "Use with AI" page links it).
// 3. Writes public/llms.txt, llms-full.txt and llms-small.txt from the English pages.
// The link-preview pictures (public/og-rust.png, public/og-go.png) are committed: they are
// rendered by hand with `npm run make-og`, because chats and social networks do not read SVG.
import { copyFile, mkdir, readdir } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { sites } from '../theme/sites.mjs';
import { buildLlms } from './build-llms.mjs';
import { buildSkillZip } from './build-skill-zip.mjs';

const site = join(dirname(fileURLToPath(import.meta.url)), '..');
const brand = join(site, '..', 'assets', 'brand');
// Pictures the site uses: this SDK's courier (logo and favicon), its character with the
// card (home page) and the shared passing picture. The other site's are not copied.
const used = [
  `${sites.current}-courier.svg`,
  sites.current === 'rust' ? 'ferris-holds-card.svg' : 'gopher-holds-card.svg',
  'passing-air.svg',
];

for (const target of [join(site, 'public', 'pictures'), join(site, 'src', 'assets', 'brand')]) {
  await mkdir(target, { recursive: true });
  for (const name of used) await copyFile(join(brand, name), join(target, name));
}

const zipped = await buildSkillZip();
const llmsPages = await buildLlms();
const left = (await readdir(brand)).filter((n) => n.endsWith('.svg') && !used.includes(n));
console.log(`prepare: copied ${used.length} pictures, packed ${zipped} files of the skill, wrote llms.txt from ${llmsPages} pages (pictures not used here: ${left.join(', ')})`);
