// The parts the scenes are drawn with: the brand characters, the card, a few plain
// pictograms, and the scene that collects them and writes one SVG per theme.
//
// Nothing in a frame is text, so one file serves both languages and both sites; the
// captions and the text alternative are on the page.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Track } from './timeline.mjs';

/** Who drew the characters; every file names them in a comment (assets/brand/CREDITS.md). */
export const CREDITS =
  'Ferris the crab: Karen Rustad Tölva, rustacean.net, CC0. The gopher: MariaLetta, free-gophers-pack, CC0, ' +
  'after the Go gopher by Renée French, CC BY 4.0. See assets/brand/CREDITS.md.';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

// The colours of the brand pictures, the same values as scripts/brand-bare.mjs (build.mjs
// checks that they still are): a black card and dark lines on the light theme, a white
// card and white lines on the dark one. `raised` and `faint` are the site's
// --mono-bg-raised and --mono-text-faint (site/theme/tokens.css), for the pictograms' fill
// and for what has not happened yet.
export const THEMES = {
  light: {
    'card-bg': '#141619', 'card-fg': '#FFFFFF', 'card-chip': '#E0B95E', 'card-edge': '#3A4048',
    'ink-lines': '#1E2329', shadow: '#000000', 'shadow-opacity': '1',
    raised: '#F4F1EA', faint: '#8A8F96',
  },
  dark: {
    'card-bg': '#F7F5F0', 'card-fg': '#141619', 'card-chip': '#E0B95E', 'card-edge': '#C9C4B8',
    'ink-lines': '#FFFFFF', shadow: '#FFFFFF', 'shadow-opacity': '0.3',
    raised: '#1B1E22', faint: '#6D737A',
  },
};

// Coordinates of the brand art have three decimals; one is far below a pixel at the size
// the characters are drawn here, and saves about a fifth of each file.
// The editor's `serif:id` attributes go too: they need a namespace the files do not declare.
const trim = (s) =>
  s.replace(/ serif:id="[^"]*"/g, '').replace(/-?\d+\.\d{2,}/g, (n) => String(Math.round(Number(n) * 10) / 10));

function brandPart(start, what) {
  const art = readFileSync(join(root, 'assets', 'brand', 'passing-air-bare.svg'), 'utf8');
  const i = art.indexOf(start);
  const j = art.indexOf('</svg>', i);
  if (i < 0 || j < 0) throw new Error(`passing-air-bare.svg no longer has ${what} at ${start}; update site/animations/lib.mjs`);
  return art.slice(i, j);
}

/** The brand art of passing-air-bare.svg, cut into the pieces the scenes move. */
export function brand() {
  const art = readFileSync(join(root, 'assets', 'brand', 'passing-air-bare.svg'), 'utf8');
  const ferris = brandPart('<svg x="-40" y="180" width="1000" height="667" viewBox="0 0 1200 800"', 'Ferris');
  const gopher = brandPart('<svg x="1240" y="120" width="740" height="740" viewBox="0 0 600 600"', 'the gopher');
  const inner = (s) => s.slice(s.indexOf('>') + 1);
  const card = art.match(/<g transform="rotate\(-8 1000 190\) translate\(800 64\)"><g>([\s\S]*?)<\/g><\/g>/);
  const arcs = art.match(/(<path d="M1210 52\.8[\s\S]*?)<\/svg>\s*$/);
  const flights = art.match(/^<svg[^>]*>(<path d="M600 400[^>]*\/><path d="M1180 150[^>]*\/>)/);
  if (!card || !arcs || !flights) throw new Error('passing-air-bare.svg changed its card, signal or flight lines; update site/animations/lib.mjs');
  const style = 'fill-rule:evenodd;clip-rule:evenodd;stroke-linecap:round;stroke-linejoin:round;stroke-miterlimit:1.5';
  return {
    // Ferris: 1200 x 800, the gopher: 600 x 600, as in the original.
    symbols:
      `<symbol id="ferris" viewBox="0 0 1200 800" style="${style}">${trim(inner(ferris))}</symbol>` +
      `<symbol id="gopher" viewBox="0 0 600 600" style="${style}">${trim(inner(gopher))}</symbol>`,
    // The card of the pictures, 400 x 252, with "mono" in its own type.
    card: card[1],
    arcs: trim(arcs[1]),
    flights: flights[1],
  };
}

/** Ferris standing on (x, y) (the middle of his feet), `w` wide. */
export const ferris = (x, y, w) => `<use href="#ferris" x="${x - w / 2}" y="${y - (w * 2) / 3 * 0.86}" width="${w}" height="${(w * 2) / 3}"/>`;
/** The gopher standing on (x, y), `w` wide. */
export const gopher = (x, y, w) => `<use href="#gopher" x="${x - w / 2}" y="${y - w * 0.9}" width="${w}" height="${w}"/>`;

// ---- Pictograms. Each is drawn around (0, 0); a scene places it. -----------------------

const attrs = (base, over) => Object.entries({ ...base, ...over }).map(([k, v]) => `${k}="${v}"`).join(' ');
const LINE = { stroke: 'var(--ink-lines)', 'stroke-width': 6, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' };
/** A filled shape with the ink outline. */
const ln = (over = {}) => attrs({ fill: 'var(--raised)', ...LINE }, over);
/** A line in ink. */
const bare = (over = {}) => attrs({ fill: 'none', ...LINE }, over);

export const at = (x, y, body, extra = '') => `<g transform="translate(${x} ${y})"${extra}>${body}</g>`;

/** A bank: a pediment on columns. The common sign for a bank, not monobank's logo. */
export const bank = () =>
  `<path d="M-62-18 0-56 62-18Z" ${ln()}/><path d="M-44-6v48M-15-6v48M15-6v48M44-6v48" ${bare()}/><path d="M-66 52h132" ${bare({ 'stroke-width': 8 })}/>`;

/** A program: a window with a title bar and lines of content (`empty`: none, for cards to land in). */
export const app = (empty = false) =>
  `<rect x="-70" y="-50" width="140" height="100" rx="14" ${ln()}/><path d="M-70-24h140" ${bare()}/>` +
  (empty ? '' : `<path d="M-46 0h60M-46 22h88" ${bare({ stroke: 'var(--faint)' })}/>`);

// What is on the right of a card: the brand's contactless mark, or the kind of event.
const marks = {
  wave: '<path d="M18-10q6 10 0 20M28-14q8 14 0 28" fill="none" stroke="var(--card-fg)" stroke-opacity=".6" stroke-width="4" stroke-linecap="round"/>',
  dot: '<circle cx="26" cy="0" r="11" fill="var(--card-fg)"/>',
  tri: '<path d="M26-12 38 9H14Z" fill="var(--card-fg)" stroke="var(--card-fg)" stroke-width="3" stroke-linejoin="round"/>',
  // The bank's signature: a seal with two ribbons.
  seal: '<path d="M20 6l-5 13 6-3 3 6 4-12M32 6l5 13-6-3-3 6-4-12" fill="var(--card-fg)"/><circle cx="26" cy="-2" r="11" fill="var(--card-bg)" stroke="var(--card-fg)" stroke-width="4"/>',
};

/** The card: an event of the bank. 96 x 60, the brand card without its word. */
export const card = (mark = 'wave') =>
  `<rect x="-48" y="-30" width="96" height="60" rx="9" fill="var(--card-bg)" stroke="var(--card-edge)" stroke-width="3"/>` +
  `<rect x="-38" y="-14" width="22" height="17" rx="4" fill="var(--card-chip)"/>${marks[mark]}`;

/** The shape a filter lets through, drawn on its gate. */
export const shape = (kind, size = 1) =>
  kind === 'dot'
    ? `<circle r="${12 * size}" fill="var(--ink-lines)"/>`
    : `<path d="M0 ${-13 * size} ${13 * size} ${10 * size}H${-13 * size}Z" fill="var(--ink-lines)" stroke="var(--ink-lines)" stroke-width="3" stroke-linejoin="round"/>`;

/** A filter: a funnel with the shape it lets through. */
export const gate = (kind) =>
  `<path d="M-36-34h72L10 2v30l-20 8V2Z" ${ln()}/>` + at(0, -14, shape(kind, 0.75));

/** Yes: a tick in a ring. */
export const tick = () => `<circle r="22" ${ln({ 'stroke-width': 5 })}/><path d="M-10 1l7 7 13-15" ${bare({ 'stroke-width': 6 })}/>`;
/** No: a cross in a ring. */
export const cross = () => `<circle r="22" ${ln({ 'stroke-width': 5 })}/><path d="M-8-8 8 8M8-8-8 8" ${bare({ 'stroke-width': 6 })}/>`;

/** A clock face: the line beside it is time. */
export const clock = () => `<circle r="24" ${ln({ 'stroke-width': 5 })}/><path d="M0-13V0l9 6" ${bare({ 'stroke-width': 5 })}/>`;

/** The deduper's memory: a list of the events already handled, three rows. */
export const memory = () =>
  `<rect x="-48" y="-62" width="96" height="124" rx="14" ${ln()}/>` +
  [-34, -2, 30].map((y) => `<rect x="-30" y="${y - 10}" width="60" height="20" rx="6" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`).join('');

/** A row of the memory, written. */
export const row = () => `<rect x="-30" y="-10" width="60" height="20" rx="6" fill="var(--ink-lines)"/>`;

/** A dotted route, as the flight lines of the brand pictures. */
export const route = (d, faint = false) =>
  `<path d="${d}" fill="none" stroke="var(--${faint ? 'faint' : 'ink-lines'})" stroke-width="5" stroke-dasharray="1 13" stroke-linecap="round"/>`;

// ---- The scene ------------------------------------------------------------------------

export class Scene {
  /**
   * @param {object} o
   * @param {string} o.name the file name
   * @param {[number, number, number, number]} o.viewBox
   * @param {number} o.duration one loop, in seconds
   * @param {number} [o.loops] how many times it plays before it rests on the still
   */
  constructor({ name, viewBox, duration, loops = 2 }) {
    Object.assign(this, { name, viewBox, duration, loops });
    this.defs = '';
    this.body = '';
    this.tracks = [];
  }

  add(markup) {
    this.body += markup;
    return this;
  }

  /** A part that moves: drawn around (0, 0), placed and moved by its track. */
  mover(rest, markup) {
    const n = this.tracks.length;
    const track = new Track(`k${n}`, this.duration, rest);
    this.tracks.push(track);
    this.body += `<g class="m${n}">${markup}</g>`;
    return track;
  }

  /** The SVG for one theme. `credits` goes into a comment, never into the picture. */
  render(theme, credits) {
    const vars = Object.entries(THEMES[theme]).map(([k, v]) => `--${k}:${v}`).join(';');
    const rules = this.tracks
      .map((t, n) => `.m${n}{${t.restRule()};animation:${t.name} ${this.duration}s linear ${this.loops} both}`)
      .join('');
    const keyframes = this.tracks.map((t) => t.keyframes()).join('');
    const style =
      `svg{${vars}}` +
      // Parts move in the coordinates of the picture, around their own (0, 0).
      `g[class]{transform-box:view-box;transform-origin:0 0}` +
      rules +
      keyframes +
      // The still: under reduced motion, and when the page asks for `#still`.
      `@media (prefers-reduced-motion:reduce){g[class]{animation:none!important}}` +
      `:target g[class]{animation:none!important}`;
    const [x, y, w, h] = this.viewBox;
    return (
      `<svg xmlns="http://www.w3.org/2000/svg" id="still" viewBox="${x} ${y} ${w} ${h}" width="${w}" height="${h}">` +
      `<!-- ${credits} -->` +
      `<style>${style}</style>` +
      (this.defs ? `<defs>${this.defs}</defs>` : '') +
      this.body +
      `</svg>\n`
    );
  }
}
