// Runs before `astro dev` and `astro build`.
//
// 1. Copies the brand pictures from ../assets/brand, the only place they live, into
//    the folders the site reads them from. The copies are git-ignored, so the artwork
//    cannot drift from the original and nobody edits a copy by mistake.
// 2. Packs skills/monobank into public/monobank-skill.zip (the "Use with AI" page links it).
// 3. Renders the social preview (og.png, 1200x630) from passing-rust.svg: crawlers of
//    social networks and chats do not read SVG.
import { copyFile, mkdir, readdir, readFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import sharp from 'sharp';
import { buildSkillZip } from './build-skill-zip.mjs';

const site = join(dirname(fileURLToPath(import.meta.url)), '..');
const brand = join(site, '..', 'assets', 'brand');
// Pictures the site uses. Others in assets/brand (the Go ones) belong to the Go site.
const used = [
  'rust-courier.svg',
  'ferris-holds-card.svg',
  'passing-rust.svg',
  'passing-air.svg',
  'gopher-holds-card.svg',
];

for (const target of [join(site, 'public', 'pictures'), join(site, 'src', 'assets', 'brand')]) {
  await mkdir(target, { recursive: true });
  for (const name of used) await copyFile(join(brand, name), join(target, name));
}

// The picture on the page background of the light theme, so the ink motion lines show.
const paper = '#fbf9f5';
const width = 1200;
const height = 630;
const svg = await readFile(join(brand, 'passing-rust.svg'));
const picture = await sharp(svg, { density: 144 })
  .resize({ width: 1080, height: 480, fit: 'inside' })
  .png()
  .toBuffer();
await sharp({ create: { width, height, channels: 3, background: paper } })
  .composite([{ input: picture, gravity: 'centre' }])
  .png({ compressionLevel: 9 })
  .toFile(join(site, 'public', 'og.png'));

const zipped = await buildSkillZip();
const left = (await readdir(brand)).filter((n) => n.endsWith('.svg') && !used.includes(n));
console.log(`prepare: copied ${used.length} pictures, rendered og.png, packed ${zipped} files of the skill (pictures not used here: ${left.join(', ')})`);
