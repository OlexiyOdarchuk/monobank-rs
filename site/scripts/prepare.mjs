// Runs before `astro dev` and `astro build`.
//
// 1. Copies the brand pictures from ../assets/brand, the only place they live, into
//    src/assets/brand, and writes the favicon from the courier. The copies are
//    git-ignored, so the artwork cannot drift from the original and nobody edits a copy
//    by mistake.
// 2. Packs skills/monobank into public/monobank-skill.zip (the "Use with AI" page links it).
// 3. Writes public/llms.txt, llms-full.txt and llms-small.txt from the English pages.
// The link-preview pictures (public/og-rust.png, public/og-go.png) are committed: they are
// rendered by hand with `npm run make-og`, because chats and social networks do not read SVG.
import { copyFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { themes } from '../../scripts/brand-bare.mjs';
import { sites } from '../theme/sites.mjs';
import { buildLlms } from './build-llms.mjs';
import { buildSkillZip } from './build-skill-zip.mjs';

const site = join(dirname(fileURLToPath(import.meta.url)), '..');
const brand = join(site, '..', 'assets', 'brand');
// Pictures the site uses, with no plate behind them: this SDK's courier (the header logo
// and the home page) and the shared passing picture, each with a black card for the
// light theme and a white card for the dark one. The other site's are not copied.
const used = [
  `${sites.current}-courier-bare-light.svg`,
  `${sites.current}-courier-bare-dark.svg`,
  'passing-air-bare-light.svg',
  'passing-air-bare-dark.svg',
];

const assets = join(site, 'src', 'assets', 'brand');
await mkdir(assets, { recursive: true });
for (const name of used) await copyFile(join(brand, name), join(assets, name));

// The favicon: the courier without its motion lines, cut to a square around the
// character and the card so that it reads at 16 px, with the card white when the
// browser is dark. The drawing is the bare file's, unchanged.
const favicon = (await readFile(join(brand, `${sites.current}-courier-bare.svg`), 'utf8'))
  .replace(/^(<svg[^>]*?)viewBox="[^"]*"/, '$1viewBox="90 -305 1080 1080"')
  .replace(/^(<svg[^>]*>)/, (head) => {
    const dark = Object.entries(themes.dark).map(([name, value]) => `--${name}:${value}`).join(';');
    return `${head}<style>@media (prefers-color-scheme: dark){svg{${dark}}}</style>`;
  });
if (!favicon.includes('viewBox="90 -305') || !favicon.includes('prefers-color-scheme')) {
  throw new Error(`${sites.current}-courier-bare.svg changed its root element; update the favicon in scripts/prepare.mjs`);
}
const pictures = join(site, 'public', 'pictures');
await mkdir(pictures, { recursive: true });
await writeFile(join(pictures, 'favicon.svg'), favicon);

const zipped = await buildSkillZip();
const llmsPages = await buildLlms();
console.log(`prepare: copied ${used.length} pictures and wrote the favicon, packed ${zipped} files of the skill, wrote llms.txt from ${llmsPages} pages`);
