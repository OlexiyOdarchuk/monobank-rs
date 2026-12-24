// Writes the animations of the documentation from the scenes in ./scenes, one SVG per
// theme, into assets/animations/ (the files both sites and the READMEs use):
//
//     node site/animations/build.mjs           # write them
//     node site/animations/build.mjs --check   # fail when a file is not what the scenes make
//
// No browser and no video encoder: the files are SVG with CSS keyframes, written as text.
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { gzipSync } from 'node:zlib';
import { CREDITS, THEMES } from './lib.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, '..', '..', 'assets', 'animations');
const check = process.argv.includes('--check');

// The theme colours are copied from scripts/brand-bare.mjs; make sure they still match.
const bareScript = await readFile(join(here, '..', '..', 'scripts', 'brand-bare.mjs'), 'utf8');
for (const [theme, vars] of Object.entries(THEMES)) {
  for (const key of ['card-bg', 'card-fg', 'card-edge', 'ink-lines']) {
    if (!bareScript.includes(`'${key}': '${vars[key]}'`)) {
      throw new Error(`--${key} of the ${theme} theme is not ${vars[key]} in scripts/brand-bare.mjs any more; update site/animations/lib.mjs`);
    }
  }
}

const names = (await readdir(join(here, 'scenes'))).filter((f) => f.endsWith('.mjs')).sort();
await mkdir(out, { recursive: true });
let stale = 0;
const made = new Set();
for (const file of names) {
  const mod = await import(pathToFileURL(join(here, 'scenes', file)).href);
  const scene = mod.default();
  for (const theme of Object.keys(THEMES)) {
    const svg = scene.render(theme, CREDITS);
    const path = join(out, `${scene.name}-${theme}.svg`);
    made.add(`${scene.name}-${theme}.svg`);
    if (check) {
      const old = await readFile(path, 'utf8').catch(() => '');
      if (old !== svg) {
        console.error(`stale: assets/animations/${scene.name}-${theme}.svg (run node site/animations/build.mjs)`);
        stale++;
      }
    } else {
      await writeFile(path, svg);
      const kb = (n) => (n / 1024).toFixed(1);
      console.log(`${scene.name}-${theme}.svg: ${kb(svg.length)} KiB, ${kb(gzipSync(svg).length)} KiB gzipped, ${scene.duration} s x ${scene.loops}`);
    }
  }
}
// A file that no scene makes any more is stale too: it would be served and copied on.
for (const file of await readdir(out)) {
  if (file.endsWith('.svg') && !made.has(file)) {
    console.error(`stale: assets/animations/${file} comes from no scene in site/animations/scenes; delete it`);
    stale++;
  }
}
if (stale) process.exit(1);
if (check) console.log(`animations: ${names.length} scenes up to date`);
