// Renders the link-preview pictures (1200x630) with headless Chrome:
//
//   public/og-rust.png, public/og-go.png    one per site: the courier with its signal and
//                                           motion lines, the site's name and one line
//   public/og-pair-uk.png, og-pair-en.png   the "Rust and Go" page: the two SDKs passing a
//                                           card, the names of both and one line
//
// Run by hand when the pictures or the tokens change, then commit the PNGs: the build only
// copies them (chats and social networks do not read SVG).
//
//     npm run make-og          (needs google-chrome-stable or chromium on the PATH)
//
// The characters are the approved art of ../assets/brand, placed, never redrawn. The colours
// come from theme/tokens.css (ink and paper; the Rust accent). The Go accent is the gopher's
// blue; the Go site keeps its own value in tokens.css.
//
// Layout: everything that matters stays inside the central 1000x520 area, because Telegram
// and others crop the edges; the text is large enough to read at the ~400 px a chat shows.
// The courier files carry their effects inside their own viewBox, so fitting the whole file
// into its box never crops them.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { sites } from '../theme/sites.mjs';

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
const accent = { rust: token('--mono-accent'), go: '#61e0ee' };

// The central area that must hold everything important: x 100..1100, y 55..575.
const AREA = { left: 100, top: 55, width: 1000, height: 520 };

/** The picture as inline SVG, and the size that fits its viewBox into maxWidth x maxHeight. */
function load(file, maxWidth, maxHeight) {
  const svg = readFileSync(join(brand, file), 'utf8').replace(/<\?xml[^>]*\?>/, '');
  const box = /viewBox="\s*(-?[\d.]+)[\s,]+(-?[\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)\s*"/.exec(svg);
  if (!box) throw new Error(`${file} has no viewBox`);
  const ratio = Number(box[3]) / Number(box[4]);
  const width = Math.min(maxWidth, maxHeight * ratio);
  return { svg, width: Math.round(width), height: Math.round(width / ratio) };
}

const css = `
  html, body { margin: 0; width: 1200px; height: 630px; overflow: hidden; background: ${paper}; }
  body { position: relative; font-family: "Noto Sans", "DejaVu Sans", "Liberation Sans", system-ui, sans-serif; color: ${ink}; }
  .name { font-weight: 800; letter-spacing: -0.03em; line-height: 1.05; white-space: nowrap; }
  .line { font-weight: 500; color: #2c3238; }
  .picture svg { width: 100%; height: 100%; display: block; }
  .picture, .disc { position: absolute; }
`;

/** One site: the text on the left, the courier on the right. */
function siteCard(key, { file, name, line, nameSize }) {
  const pic = load(file, 500, 420);
  const left = 1100 - pic.width;
  const top = AREA.top + (AREA.height - pic.height) / 2;
  const disc = Math.round(Math.min(pic.width, pic.height) * 0.95);
  return `<!doctype html><html lang="en"><meta charset="utf-8"><style>${css}
  .text { position: absolute; left: ${AREA.left}px; top: ${AREA.top}px; width: ${left - AREA.left - 10}px; height: ${AREA.height}px; display: flex; flex-direction: column; justify-content: center; }
  .name { font-size: ${nameSize}px; }
  .bar { width: 150px; height: 14px; border-radius: 7px; background: ${accent[key]}; margin: 30px 0 34px; }
  .line { font-size: 38px; line-height: 1.3; max-width: 490px; }
  .disc { left: ${left + (pic.width - disc) / 2}px; top: ${top + (pic.height - disc) / 2}px; width: ${disc}px; height: ${disc}px; border-radius: 50%; background: ${accent[key]}; opacity: 0.16; }
  .picture { left: ${left}px; top: ${top}px; width: ${pic.width}px; height: ${pic.height}px; }
</style>
<div class="text"><div class="name">${name}</div><div class="bar"></div><div class="line">${line}</div></div>
<div class="disc"></div>
<div class="picture">${pic.svg}</div>
</html>`;
}

/** The "Rust and Go" page: both names on top, the picture below. */
function pairCard({ lang, line }) {
  const pic = load('passing-air.svg', 820, 300);
  const top = AREA.top + AREA.height - pic.height;
  return `<!doctype html><html lang="${lang}"><meta charset="utf-8"><style>${css}
  .text { position: absolute; left: ${AREA.left}px; top: ${AREA.top}px; width: ${AREA.width}px; }
  .name { font-size: 62px; }
  .bar { display: flex; width: 220px; height: 14px; border-radius: 7px; overflow: hidden; margin: 18px 0 20px; }
  .bar i { flex: 1; }
  .line { font-size: 38px; line-height: 1.3; }
  .picture { left: ${AREA.left + (AREA.width - pic.width) / 2}px; top: ${top}px; width: ${pic.width}px; height: ${pic.height}px; }
</style>
<div class="text"><div class="name">${sites.rust.title} · ${sites.go.title}</div><div class="bar"><i style="background:${accent.rust}"></i><i style="background:${accent.go}"></i></div><div class="line">${line}</div></div>
<div class="picture">${pic.svg}</div>
</html>`;
}

const cards = [
  {
    file: 'og-rust.png',
    html: siteCard('rust', {
      file: 'rust-courier.svg',
      name: sites.rust.title,
      line: 'Unofficial Rust SDK for the monobank APIs',
      nameSize: 80,
    }),
  },
  {
    file: 'og-go.png',
    html: siteCard('go', {
      file: 'go-courier.svg',
      name: sites.go.title,
      line: 'Unofficial Go SDK for the monobank APIs',
      nameSize: 60,
    }),
  },
  { file: 'og-pair-uk.png', html: pairCard({ lang: 'uk', line: 'Неофіційні SDK для API monobank: Rust і Go' }) },
  { file: 'og-pair-en.png', html: pairCard({ lang: 'en', line: 'Unofficial SDKs for the monobank APIs: Rust and Go' }) },
];

const work = join(site, 'node_modules', '.cache', 'og');
mkdirSync(work, { recursive: true });

for (const card of cards) {
  const page = join(work, `${card.file}.html`);
  writeFileSync(page, card.html);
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
      `--screenshot=${join(site, 'public', card.file)}`,
      pathToFileURL(page).href,
    ],
    { stdio: 'ignore' },
  );
  console.log(`rendered public/${card.file}`);
}
