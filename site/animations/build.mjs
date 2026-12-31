// Writes the animations of the documentation from the scenes in ./scenes, one SVG per
// theme, into assets/animations/ (the files both sites and the READMEs use):
//
//     node site/animations/build.mjs           # write them
//     node site/animations/build.mjs --check   # fail when a file is not what the scenes make
//
// Those are the files of the Rust SDK, where Ferris is the SDK. The set of the Go SDK, where
// the gopher is, lives in its repository; the same scenes write it, or check it, there:
//
//     node site/animations/build.mjs --cast go --out <folder> [--check]
//
// No browser and no video encoder: the files are SVG with CSS keyframes, written as text.
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { gzipSync } from 'node:zlib';
import { CASTS, CREDITS, THEMES } from './lib.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const { check, cast, out: folder } = parseArgs({
  options: { check: { type: 'boolean', default: false }, cast: { type: 'string', default: 'rust' }, out: { type: 'string' } },
}).values;
if (!Object.hasOwn(CASTS, cast)) throw new Error(`no cast ${cast}; there are ${Object.keys(CASTS).join(' and ')}`);
if (cast !== 'rust' && !folder) throw new Error(`the ${cast} set is not kept in this repository; say where to with --out <folder>`);
const out = folder ? resolve(folder) : join(here, '..', '..', 'assets', 'animations');
const again = `node site/animations/build.mjs${cast === 'rust' ? '' : ` --cast ${cast}`}${folder ? ` --out ${folder}` : ''}`;
const label = folder ?? 'assets/animations';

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
if (!check) await mkdir(out, { recursive: true });
let stale = 0;
let scenes = 0;
const made = new Set();
for (const file of names) {
  const mod = await import(pathToFileURL(join(here, 'scenes', file)).href);
  // A scene without roles is one file for both sets; the Rust one has it.
  if (cast !== 'rust' && mod.ROLES === false) continue;
  const scene = mod.default(CASTS[cast]);
  scenes++;
  for (const theme of Object.keys(THEMES)) {
    const svg = scene.render(theme, CREDITS);
    const path = join(out, `${scene.name}-${theme}.svg`);
    made.add(`${scene.name}-${theme}.svg`);
    if (check) {
      const old = await readFile(path, 'utf8').catch(() => '');
      if (old !== svg) {
        console.error(`stale: ${label}/${scene.name}-${theme}.svg (run ${again})`);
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
for (const file of await readdir(out).catch(() => [])) {
  if (file.endsWith('.svg') && !made.has(file)) {
    console.error(`stale: ${label}/${file} comes from no scene in site/animations/scenes; delete it`);
    stale++;
  }
}
if (stale) process.exit(1);
if (check) console.log(`animations: ${scenes} scenes up to date`);
