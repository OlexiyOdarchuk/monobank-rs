// Renders the link-preview pictures, public/og-rust.png and public/og-go.png (1200x630),
// with headless Chrome. Run by hand when the pictures or the tokens change, then commit the
// PNGs: the build only copies them (chats and social networks do not read SVG).
//
//     npm run make-og          (needs google-chrome-stable or chromium on the PATH)
//
// The characters are the approved art of ../assets/brand, placed, never redrawn. The colours
// come from theme/tokens.css (ink and paper; the Rust accent). The Go accent is the gopher's
// blue named in tokens.css; the Go site keeps its own value there.
//
// Layout: everything that matters stays inside the central 1000x520 area, because Telegram
// and others crop the edges; the text is large enough to read at the ~400 px a chat shows.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const site = join(dirname(fileURLToPath(import.meta.url)), '..');
const brand = join(site, '..', 'assets', 'brand');
const tokens = readFileSync(join(site, 'theme', 'tokens.css'), 'utf8');
const token = (name) => {
  const m = new RegExp(`${name}:\\s*(#[0-9a-fA-F]{6})`).exec(tokens);
  if (!m) throw new Error(`${name} not found in theme/tokens.css`);
  return m[1];
};
const ink = token('--mono-ink');
const paper = token('--mono-plate');

const variants = [
  {
    file: 'og-rust.png',
    name: 'monobank-rs',
    line: 'Unofficial Rust SDK for the monobank APIs',
    accent: token('--mono-accent'),
    picture: 'ferris-holds-card.svg',
    nameSize: 88,
    pictureBox: { width: 470, height: 402 },
  },
  {
    file: 'og-go.png',
    name: 'go-monobank-sdk',
    line: 'Unofficial Go SDK for the monobank APIs',
    accent: '#61e0ee',
    picture: 'gopher-holds-card.svg',
    nameSize: 64,
    pictureBox: { width: 440, height: 440 },
  },
];

const work = join(site, 'node_modules', '.cache', 'og');
mkdirSync(work, { recursive: true });

for (const v of variants) {
  const svg = readFileSync(join(brand, v.picture), 'utf8')
    .replace(/<\?xml[^>]*\?>/, '');
  const html = `<!doctype html>
<html lang="en"><meta charset="utf-8">
<style>
  html, body { margin: 0; width: 1200px; height: 630px; overflow: hidden; background: ${paper}; }
  body { position: relative; font-family: "Noto Sans", "DejaVu Sans", "Liberation Sans", system-ui, sans-serif; color: ${ink}; }
  /* The central 1000x520 area: x 100..1100, y 55..575. */
  .text { position: absolute; left: 100px; top: 55px; width: 560px; height: 520px; display: flex; flex-direction: column; justify-content: center; }
  .name { font-size: ${v.nameSize}px; font-weight: 800; letter-spacing: -0.03em; line-height: 1.05; white-space: nowrap; }
  .bar { width: 150px; height: 14px; border-radius: 7px; background: ${v.accent}; margin: 30px 0 34px; }
  .line { font-size: 41px; font-weight: 500; line-height: 1.3; color: #2c3238; max-width: 520px; }
  .disc { position: absolute; left: 696px; top: 85px; width: 400px; height: 460px; }
  .disc::before { content: ""; position: absolute; left: 0; top: 30px; width: 400px; height: 400px; border-radius: 50%; background: ${v.accent}; opacity: 0.16; }
  .picture { position: absolute; left: ${700 + (400 - v.pictureBox.width) / 2}px; top: ${55 + (520 - v.pictureBox.height) / 2}px; width: ${v.pictureBox.width}px; height: ${v.pictureBox.height}px; }
  .picture svg { width: 100%; height: 100%; display: block; }
</style>
<div class="text"><div class="name">${v.name}</div><div class="bar"></div><div class="line">${v.line}</div></div>
<div class="disc"></div>
<div class="picture">${svg}</div>
</html>`;
  const page = join(work, `${v.file}.html`);
  writeFileSync(page, html);
  execFileSync(
    process.env.CHROME ?? 'google-chrome-stable',
    [
      '--headless=new',
      '--no-sandbox',
      '--disable-gpu',
      '--hide-scrollbars',
      '--force-device-scale-factor=1',
      '--allow-file-access-from-files',
      '--window-size=1200,630',
      `--screenshot=${join(site, 'public', v.file)}`,
      pathToFileURL(page).href,
    ],
    { stdio: 'ignore' },
  );
  console.log(`rendered public/${v.file}`);
}
