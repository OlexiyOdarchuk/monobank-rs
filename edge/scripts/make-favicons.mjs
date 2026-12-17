// Renders the hub's raster icons from assets/brand/passing-air-favicon.svg with headless
// Chrome, and copies the SVG itself:
//
//   hub/favicon.svg           the SVG favicon (the same file as in assets/brand; it switches
//                             to the white card and white effects by the browser's scheme)
//   hub/favicon-32.png        32x32 on a rounded plate in the page's paper colour
//   hub/favicon.ico           16, 32 and 48 px, PNG inside, the same
//   hub/apple-touch-icon.png  180x180 on a full square of the paper colour (iOS rounds it)
//
// The raster files cannot follow the scheme, and the light picture (a black card, black
// outlines on the gopher) would vanish on a dark tab strip, so they carry the paper plate;
// the SVG, which does follow the scheme, has none.
//
// Run it by hand after scripts/brand-bare.mjs changes the favicon, then commit the files:
// the tests only check their sizes and that favicon.svg is the file in assets/brand.
//
//     node scripts/make-favicons.mjs        (from edge/; needs google-chrome-stable or chromium)
//
// The raster files are not byte-for-byte reproducible across Chrome versions, so nothing
// compares them with a fresh render.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const edge = join(dirname(fileURLToPath(import.meta.url)), '..');
const hub = join(edge, 'hub');
const source = join(edge, '..', 'assets', 'brand', 'passing-air-favicon.svg');
const chrome = process.env.CHROME ?? 'google-chrome-stable';
const paper = '#fbf9f5';
// The plate of the small icons: its corner radius as a share of the side.
const ROUND = 0.2;

const work = mkdtempSync(join(tmpdir(), 'favicons-'));
const dataUrl = `data:image/svg+xml;base64,${readFileSync(source).toString('base64')}`;

/** A size x size PNG of the picture on a plate: `inset` px of margin on every side, the
 *  plate's corners rounded by `round` (a share of the side; 0 is a full square). */
function render(size, { inset = 0, round = ROUND } = {}) {
  const page = join(work, `page-${size}-${inset}-${round}.html`);
  const out = join(work, `icon-${size}-${inset}-${round}.png`);
  writeFileSync(
    page,
    `<!doctype html><meta charset="utf-8"><style>html,body{margin:0;width:${size}px;height:${size}px;overflow:hidden;background:transparent}div{position:absolute;inset:0;background:${paper};border-radius:${Math.round(size * round)}px}img{position:absolute;inset:${inset}px;width:${size - 2 * inset}px;height:${size - 2 * inset}px}</style><div></div><img src="${dataUrl}" alt="">`,
  );
  execFileSync(chrome, [
    '--headless=new', '--no-sandbox', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=1',
    '--force-color-profile=srgb', '--default-background-color=00000000',
    `--window-size=${size},${size}`, `--screenshot=${out}`, `file://${page}`,
  ], { stdio: 'ignore' });
  return readFileSync(out);
}

// An .ico is a directory of images; each may be a whole PNG file (Windows Vista and later,
// every browser).
function ico(images) {
  const head = Buffer.alloc(6 + 16 * images.length);
  head.writeUInt16LE(1, 2); // type: icon
  head.writeUInt16LE(images.length, 4);
  let offset = head.length;
  images.forEach(({ size, png }, i) => {
    const at = 6 + 16 * i;
    head.writeUInt8(size, at); // width
    head.writeUInt8(size, at + 1); // height
    head.writeUInt16LE(1, at + 4); // colour planes
    head.writeUInt16LE(32, at + 6); // bits per pixel
    head.writeUInt32LE(png.length, at + 8);
    head.writeUInt32LE(offset, at + 12);
    offset += png.length;
  });
  return Buffer.concat([head, ...images.map(({ png }) => png)]);
}

try {
  copyFileSync(source, join(hub, 'favicon.svg'));
  const png32 = render(32, { inset: 1 });
  writeFileSync(join(hub, 'favicon-32.png'), png32);
  writeFileSync(join(hub, 'favicon.ico'), ico([
    { size: 16, png: render(16) },
    { size: 32, png: png32 },
    { size: 48, png: render(48) },
  ]));
  writeFileSync(join(hub, 'apple-touch-icon.png'), render(180, { inset: 10, round: 0 }));
  console.log('wrote hub/favicon.svg, favicon-32.png, favicon.ico, apple-touch-icon.png');
} finally {
  rmSync(work, { recursive: true, force: true });
}
