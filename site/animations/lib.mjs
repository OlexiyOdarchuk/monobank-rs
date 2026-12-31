// The parts the scenes are drawn with: the brand characters on strings (claws, arms and
// eyes move, the drawings stay as they are), a few pictograms, and the scene that collects
// them and writes one SVG per theme.
//
// The roles are the same everywhere, so what was learned in one scene holds in the next:
//   the bank      a pediment on columns with a coin; what happens at the bank happens here
//   the SDK       stands at the door: catches, checks the seal, refuses, passes on
//   your code     asks, carries, does the work, decides
// A call goes your code, SDK, bank; an answer or an event bank, SDK, your code (`way`).
// Who plays them is the cast (CASTS): in the docs of the Rust SDK Ferris is the SDK and the
// gopher your code, in those of the Go SDK it is the other way round. A scene is written
// once and names only the roles; `sdk()` and `you()` give each character what a role does.
//   an envelope   a signed event of the bank, solid as the brand card; its wax seal is the
//                 signature (X-Sign)
//   a slip        a request or a document, in outline
//   green, red    done and refused, always with a tick or a cross as well
// Everything stands on one floor line.
//
// Nothing in a frame is text, so one file serves both languages and both sites; the
// captions and the text alternative are on the page.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { GRIP, PAWS, SHOULDERS, holding } from './arms.mjs';
import { LEG, STAND, body, legs } from './legs.mjs';
import { Track } from './timeline.mjs';
import { MONO_WORD } from './word.mjs';

/** Who drew the characters; every file names them in a comment (assets/brand/CREDITS.md). */
export const CREDITS =
  'Ferris the crab: Karen Rustad Tölva, rustacean.net, CC0. The gopher: MariaLetta, free-gophers-pack, CC0, ' +
  'after the Go gopher by Renée French, CC BY 4.0. See assets/brand/CREDITS.md.';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');


// The colours of the brand pictures, the same values as scripts/brand-bare.mjs (build.mjs
// checks that they still are): a black card and dark lines on the light theme, a white
// card and white lines on the dark one. `raised` is the site's --mono-bg-raised
// (site/theme/tokens.css), the fill of the pictograms; `faint` is a grey for the floor and
// for what has not happened yet, at least 3:1 against the fill and the page, as a graphic
// needs; so are `ok` and `no`. `on-sign` is the tick or cross on them.
export const THEMES = {
  light: {
    'card-bg': '#141619', 'card-fg': '#FFFFFF', 'card-chip': '#E0B95E', 'card-edge': '#3A4048',
    'ink-lines': '#1E2329', shadow: '#000000', 'shadow-opacity': '1',
    raised: '#F4F1EA', faint: '#767B82', ok: '#1B7F47', no: '#BF2C18', 'on-sign': '#FFFFFF',
  },
  dark: {
    'card-bg': '#F7F5F0', 'card-fg': '#141619', 'card-chip': '#E0B95E', 'card-edge': '#C9C4B8',
    'ink-lines': '#FFFFFF', shadow: '#FFFFFF', 'shadow-opacity': '0.3',
    raised: '#1B1E22', faint: '#6D737A', ok: '#4CC38A', no: '#FF6B57', 'on-sign': '#141619',
  },
};

const r1 = (v) => Math.round(v * 10) / 10;

// Coordinates of the brand art have three decimals; one is far below a pixel at the size
// the characters are drawn here, and saves about a fifth of each file.
// The editor's `serif:id` attributes go too: they need a namespace the files do not declare.
const trim = (s) =>
  s
    .replace(/ serif:id="[^"]*"/g, '')
    .replace(/-?\d+\.\d{2,}/g, (n) => String(r1(Number(n))))
    .replace(/>\s+</g, '><');

const art = readFileSync(join(root, 'assets', 'brand', 'passing-air-bare.svg'), 'utf8');
const changed = (what) => new Error(`passing-air-bare.svg no longer has ${what}; update site/animations/lib.mjs`);
const STYLE = 'fill-rule:evenodd;clip-rule:evenodd;stroke-linecap:round;stroke-linejoin:round;stroke-miterlimit:1.5';

/** The markup of a character in passing-air-bare.svg, without its `<svg>`. */
function character(start, what) {
  const i = art.indexOf(start);
  const j = art.indexOf('</svg>', i);
  if (i < 0 || j < 0) throw changed(`${what} at ${start}`);
  return art.slice(art.indexOf('>', i) + 1, j);
}

// Ferris, 1200 x 800: nine shapes, from the back to the front.
const [UNDER, SHELL, CLAW_R, EYE_R, GLINT_R, EYE_L, GLINT_L, MOUTH, CLAW_L] = (() => {
  const shapes = character('<svg x="-40" y="180" width="1000" height="667" viewBox="0 0 1200 800"', 'Ferris').match(/<g transform="[^"]*">\s*<path [^>]*\/>\s*<\/g>/g);
  if (shapes?.length !== 9) throw changed('Ferris in nine shapes');
  return shapes.map(trim);
})();

// The gopher, 600 x 600: his arms, pupils and shadow are paths of their own.
const GOPHER = (() => {
  let body = character('<svg x="1240" y="120" width="740" height="740" viewBox="0 0 600 600"', 'the gopher');
  const cut = (re, what) => {
    const m = body.match(re);
    if (!m) throw changed(what);
    body = body.replace(m[0], '');
    return trim(m[0]);
  };
  const path = (start, what) => cut(new RegExp(`<path d="${start}[^>]*/>`), `the gopher's ${what}`);
  const armL = path('M145\\.834,257', 'left arm');
  const armR = path('M455\\.557,256', 'right arm');
  const pupils = path('M238\\.963,178', 'pupil') + path('M228\\.338,169', 'glint') + path('M337\\.634,180', 'pupil') + path('M327\\.485,172', 'glint');
  // In the drawing he jumps; his legs are drawn anew, so that he can stand (legs.mjs).
  path('M193\\.645,447', 'left foot');
  path('M446\\.759,415', 'right foot');
  const shadow = cut(/<ellipse [^>]*\/>/, "the gopher's shadow");
  return { armL, armR, pupils, shadow, body: trim(body) };
})();

// The gopher's own legs: the outline of the leg goes under the foot, its colour over it, so
// the two are one shape. The left foot points left.
const SKIN = '#d6c295';
const OUTLINE = 6.73;
const shin = (width, color) => `<path d="M0 0V${LEG}" fill="none" stroke="${color}" stroke-width="${width}"/>`;
const SHIN = [shin(16 + 2 * OUTLINE, '#000'), shin(16, SKIN)];
const foot = (side) =>
  `<path d="M${13 * side} 2C${13 * side}-9 ${5 * side}-13 ${-6 * side}-12.5C${-24 * side}-12 ${-40.6 * side}-11 ${-40.6 * side} 2C${-40.6 * side} 10 ${-37 * side} 14 ${-30 * side} 14H${6 * side}C${11 * side} 14 ${13 * side} 9 ${13 * side} 2Z" fill="${SKIN}" stroke="#000" stroke-width="${OUTLINE}"/>`;

// His closed eyes, over the open ones.
const LIDS = [[213, 170], [348, 171]].map(([x, y]) => `<ellipse cx="${x}" cy="${y}" rx="36" ry="37" fill="#5de0ee" stroke="#000" stroke-width="${OUTLINE}"/><path d="M${x - 33} ${y + 8}q33 16 66 0" fill="none" stroke="#000" stroke-width="${OUTLINE}"/>`).join('');

/** The card of the pictures, 400 x 252, drawn around its middle, its signal and its flight lines. */
export const BRAND = (() => {
  const card = art.match(/<g transform="rotate\(-8 1000 190\) translate\(800 64\)"><g>([\s\S]*?)<\/g><\/g>/);
  const arcs = art.match(/(<path d="M1210 52\.8[\s\S]*?)<\/svg>\s*$/);
  const flights = art.match(/^<svg[^>]*>(<path d="M600 400[^>]*\/>)(<path d="M1180 150[^>]*\/>)/);
  const word = card?.[1].match(/<text[^>]*>mono<\/text>/);
  if (!card || !word || !arcs || !flights) throw changed('its card, signal or flight lines');
  return {
    // The word is a path, so no font is needed.
    card: trim(`<g transform="translate(-200 -126)">${card[1].replace(word[0], `<path d="${MONO_WORD}" style="fill:var(--card-fg,#FFFFFF)"/>`)}</g>`),
    arcs: trim(arcs[1]),
    flights: [flights[1], flights[2]],
  };
})();

// ---- Pictograms. Each is drawn around (0, 0), or stands on it; a scene places it. ------

const attrs = (base, over) => Object.entries({ ...base, ...over }).map(([k, v]) => `${k}="${v}"`).join(' ');
const LINE = { stroke: 'var(--ink-lines)', 'stroke-width': 5, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' };
/** The attributes of a filled shape with the ink outline. */
export const ln = (over = {}) => attrs({ fill: 'var(--raised)', ...LINE }, over);
/** The attributes of a line in ink. */
export const bare = (over = {}) => attrs({ fill: 'none', ...LINE }, over);
/** The attributes of a solid shape. */
export const solid = (color = 'ink-lines') => `fill="var(--${color})"`;

export const at = (x, y, body, extra = '') => `<g transform="translate(${r1(x)} ${r1(y)})${extra}">${body}</g>`;

/** The floor of a scene, from x0 to x1. */
export const floor = (x0, x1, y) => `<path d="M${x0} ${y}H${x1}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`;

/** A bank on its steps: 156 wide, 142 tall. The common sign for a bank, not monobank's logo. */
export const bank = () =>
  [-49, -17, 17, 49].map((x) => `<rect x="${x - 9}" y="-86" width="18" height="66" ${ln({ 'stroke-width': 4 })}/>`).join('') +
  `<path d="M-72-86 0-140 72-86Z" ${ln()}/><circle cy="-106" r="10" ${solid('card-chip')} stroke="var(--ink-lines)" stroke-width="4"/>` +
  `<path d="M-64-20H64V-10H78V0H-78V-10H-64Z" ${ln()}/>`;

/** A signed event of the bank: 88 x 60, with its wax seal. `mark` is its kind, for the filters. */
export const envelope = (mark = '') =>
  `<rect x="-44" y="-30" width="88" height="60" rx="7" ${solid('card-bg')} stroke="var(--card-edge)" stroke-width="3"/>` +
  `<path d="M-40-25-6 4M40-25 6 4" fill="none" stroke="var(--card-fg)" stroke-opacity=".55" stroke-width="4" stroke-linecap="round"/>${mark}${seal()}`;

/** The bank's signature: wax with a stamped star of notches. */
export const seal = (x = 0, y = 4, r = 13) =>
  `<circle cx="${x}" cy="${y}" r="${r}" ${solid('card-chip')}/><circle cx="${x}" cy="${y}" r="${r1(r * 0.5)}" fill="none" stroke="#7A5B17" stroke-width="3"/>`;

/** Done: a tick on green. */
export const ok = (r = 20) =>
  `<circle r="${r}" ${solid('ok')}/><path d="M${r1(-r * 0.45)} ${r1(r * 0.05)}l${r1(r * 0.32)} ${r1(r * 0.34)} ${r1(r * 0.6)}-${r1(r * 0.72)}" fill="none" stroke="var(--on-sign)" stroke-width="${r1(r * 0.27)}" stroke-linecap="round" stroke-linejoin="round"/>`;
/** Refused: a cross on red. */
export const no = (r = 20) =>
  `<circle r="${r}" ${solid('no')}/><path d="M${r1(-r * 0.36)} ${r1(-r * 0.36)} ${r1(r * 0.36)} ${r1(r * 0.36)}M${r1(r * 0.36)} ${r1(-r * 0.36)} ${r1(-r * 0.36)} ${r1(r * 0.36)}" fill="none" stroke="var(--on-sign)" stroke-width="${r1(r * 0.27)}" stroke-linecap="round"/>`;

/** Not known: neither done nor refused. */
export const unknown = (r = 20) =>
  `<circle r="${r}" ${solid('card-chip')}/><g transform="scale(${r / 20})"><path d="M-6-4.5a6 6 0 1 1 8.5 5.5q-2.5 1.3-2.5 4.5" fill="none" stroke="#141619" stroke-width="4.5" stroke-linecap="round"/><circle cy="11.5" r="2.8" fill="#141619"/></g>`;

/** A tick in two pieces, the left and the right: an answer that did not arrive. */
export const halves = (r = 20) => {
  const [a, b] = [r1(r * 0.3), r1(r * 0.25)];
  const edge = `L${a} ${-b} ${-a} ${b}Z`;
  const mark = `fill="none" stroke="var(--on-sign)" stroke-width="${r1(r * 0.27)}" stroke-linecap="round"`;
  return [
    `<path d="M0 ${r}A${r} ${r} 0 0 1 0 ${-r}${edge}" ${solid('ok')}/><path d="M${r1(-r * 0.55)} ${r1(r * 0.05)}l${r1(r * 0.25)} ${r1(r * 0.27)}" ${mark}/>`,
    `<path d="M0 ${-r}A${r} ${r} 0 0 1 0 ${r}L${-a} ${b} ${a} ${-b}Z" ${solid('ok')}/><path d="M${r1(r * 0.35)} ${r1(-r * 0.12)}l${r1(r * 0.2)} ${r1(-r * 0.24)}" ${mark}/>`,
  ];
};
/** The connection breaks here. */
export const bolt = () => `<path d="M6-26-14 4H0L-6 26 14-6H0Z" ${ln({ fill: 'var(--card-chip)', 'stroke-width': 4 })}/>`;

/** A program: a window, 156 x 112, its bar solid; what arrives lands under the bar. */
export const screen = () =>
  `<rect x="-78" y="-56" width="156" height="112" rx="12" ${ln()}/><path d="M-78-30V-44a12 12 0 0 1 12-12H66a12 12 0 0 1 12 12v14Z" ${solid()} stroke="var(--ink-lines)" stroke-width="5" stroke-linejoin="round"/>`;

/** The face of a clock; its hand is a part of its own (`hand`). */
export const dial = (r = 30) =>
  `<circle r="${r}" ${ln()}/><path d="M0 ${-r + 5}v4M0 ${r - 5}v-4M${-r + 5} 0h4M${r - 5} 0h-4" ${bare({ 'stroke-width': 3 })}/>`;
export const hand = (r = 30) => `<path d="M0 0V${-r + 12}" ${bare({ 'stroke-width': 5 })}/><circle r="4" ${solid()}/>`;

/** A slip of paper, 64 x 82, for a request or a document. `inside` is what it is about. */
export const slip = (inside = '') => `<path d="M-32-41H14L32-23V41H-32Z" ${ln()}/><path d="M14-41v18H32" ${bare({ 'stroke-width': 4 })}/>${inside}`;
/** Lines of writing, from (x, y) down. */
export const lines = (x, y, widths, gap = 13) => `<path d="${widths.map((w, i) => `M${x} ${y + i * gap}h${w}`).join('')}" ${bare({ 'stroke-width': 4 })}/>`;

/** A coin. */
export const coin = (r = 20) =>
  `<circle r="${r}" ${solid('card-chip')} stroke="var(--ink-lines)" stroke-width="4.5"/><path d="M0 ${r1(-r * 0.45)}V${r1(r * 0.45)}" stroke="#7A5B17" stroke-width="4" stroke-linecap="round"/>`;

/** A magnifying glass: looking something up. Its lens is around (0, 0). */
export const glass = (r = 21) => `<path d="M${r1(r * 0.72)} ${r1(r * 0.72)}l${r1(r * 0.85)} ${r1(r * 0.85)}" ${bare({ 'stroke-width': 9 })}/><circle r="${r}" fill="var(--raised)" fill-opacity=".25" stroke="var(--ink-lines)" stroke-width="6"/>`;

// ---- The scene ------------------------------------------------------------------------

// At less than half of its size, whole numbers draw the same shape.
const whole = (markup, k) => (k > 0.45 ? markup : markup.replace(/-?\d*\.\d+/g, (n) => String(Math.round(Number(n)))));

/** Where each character's arms turn, where they hold (the gap of a claw, a paw), and the point
 *  he stands on, or would without legs: all in his drawing, left before right. */
export const HANDS = {
  ferris: { joints: [[283, 500], [917, 500]], tips: [[78, 276], [1125, 272]], at: [600, 700] },
  gopher: { joints: SHOULDERS, tips: PAWS, at: [300, 470] },
};

/** How far Ferris turns his claws up to hold an envelope, as the courier holds the card. */
export const HOLD = 58;

/** When a scene that ends starts over: it is out of sight then, and its things jump to
 *  where the story begins. Nothing moves before READY. */
export const CUT = 0.45;
export const READY = 1.35;

/** Who plays the SDK and who your code. */
export const CASTS = {
  rust: { sdk: 'ferris', you: 'gopher' },
  go: { sdk: 'gopher', you: 'ferris' },
};

/** A line in the SDK's colour: Ferris's orange, and the blue of Go, as dark as a line needs
 *  on a white page and as light as it needs on a black one. */
export const COLOR = { ferris: '#F74C00', gopher: '#0A8FB3' };

/** How wide Ferris is as your code. */
const CRAB = 210;

/** A track whose moves are given in the measure of another character: `by` times as big. */
const scaled = (track, by) => {
  const as = {
    to(t0, t1, props, ease) {
      track.to(t0, t1, Object.fromEntries(Object.entries(props).map(([k, v]) => [k, v * by])), ease);
      return as;
    },
  };
  return as;
};

export class Scene {
  /**
   * @param {object} o
   * @param {string} o.name the file name
   * @param {[number, number, number, number]} o.viewBox
   * @param {number} o.duration one loop, in seconds
   * @param {number | 'infinite'} [o.loops] how many times it plays before it rests on the still
   */
  constructor({ name, viewBox, duration, loops = 2 }) {
    Object.assign(this, { name, viewBox, duration, loops });
    this.body = '';
    this.tracks = [];
    this.last = [];
    // The still is the outcome, the story begins with an empty stage: the picture goes out
    // and comes back, so that nobody takes the one for the other. The hero has no seam.
    if (loops !== 'infinite') {
      this.stage = this.part({}, '');
      this.stage.to(0.08, 0.38, { o: 0 }).to(0.6, 0.95, { o: 1 });
    }
  }

  /** The things of the outcome are put away, or at their start, while nobody sees it. */
  clear(parts, props = { o: 0 }) {
    for (const p of parts) p.set(CUT, props);
  }

  /** An answer that is lost at (x, y): `strike(t)` breaks the tick that has just stopped there. */
  loss(x, y, r = 17) {
    const pieces = halves(r).map((half) => this.mover({ x, y, o: 0 }, half));
    const flash = this.mover({ x: x + 4, y: y - 40, o: 0, s: 0.4 }, bolt());
    return {
      flash,
      pieces,
      /** From `t` to `t` + 1.5. The caller hides his tick at `t` + 0.2. */
      strike(t) {
        flash.to(t + 0.05, t + 0.2, { o: 1, s: 1 }, 'back').to(t + 1.25, t + 1.45, { o: 0, s: 0.4 }, 'in');
        pieces.forEach((p, i) => {
          const side = i ? 1 : -1;
          p.set(t + 0.2, { x, y, r: 0, o: 1 }).to(t + 0.22, t + 0.42, { x: x + 9 * side, r: 14 * side }, 'out');
          p.to(t + 0.7, t + 1.15, { x: x + 20 * side, y: y + 110, r: 60 * side, o: 0 }, 'in');
        });
      },
    };
  }

  /**
   * The way of every call and every answer, for a scene with your code on the left, the SDK
   * in the middle and the bank on the right. `half` is half the width of the thing.
   */
  way({ you, sdk, bk, bankX, lift = 14 }) {
    const hand = [you.paw[0] + 14, you.paw[1] - 10];
    const hold = sdk.hold(lift);
    const way = {
      hand,
      hold,
      /** Your code takes `p` out just before `t`. */
      take: (p, t) => p.set(t - 0.3, { x: hand[0] - 40, y: you.y - 60, s: 0.4, r: 0 }).to(t - 0.28, t, { x: hand[0], y: hand[1], s: 1, o: 1 }, 'out'),
      /** Your code throws what it holds: it leaves at `t` + 0.26. */
      swing(p, t) {
        you.armR.to(t, t + 0.2, { r: 22 }).to(t + 0.2, t + 0.32, { r: -28 }, 'out').to(t + 0.7, t + 1.0, { r: 0 });
        you.hop(t + 0.22, 20);
        p.to(t, t + 0.2, { x: hand[0] - 10, y: hand[1] + 12, r: -8 });
      },
      /** From your code to the SDK, which has it at the time returned. */
      give(p, t, half) {
        way.take(p, t);
        way.swing(p, t);
        p.toss(t + 0.26, t + 0.9, { x: hold[0], y: hold[1], r: 0 }, 70);
        sdk.receive(t + 0.9, half);
        p.to(t + 0.9, t + 1.0, { y: hold[1] + lift }, 'out').to(t + 1.0, t + 1.3, { y: hold[1] }, 'back');
        return t + 0.9;
      },
      /** From the SDK into the bank, from `t` on; the bank can answer from the time
       *  returned. */
      pass(p, t) {
        sdk.pass(t);
        p.toss(t + 0.3, t + 0.9, { x: bankX, y: bk.roof[1] - 20 }, 80).to(t + 0.9, t + 1.05, { y: bk.roof[1] + 95 }, 'in').set(t + 1.06, { o: 0 });
        bk.land(t + 0.98);
        return t + 1.6;
      },
      /** A call: from your code over the SDK into the bank. */
      call: (p, t, half) => way.pass(p, way.give(p, t, half) + 0.5),
      /** From the bank to the SDK, which has it at the time returned. */
      arrive(i, p, t, half) {
        const c = bk.send(t, i, p, hold, 60, 0.6);
        sdk.receive(c, half);
        p.to(c, c + 0.1, { y: hold[1] + lift }, 'out').to(c + 0.1, c + 0.42, { y: hold[1] }, 'back');
        return c;
      },
      /** From the SDK on to your code, from `t` on, which has it at the time returned. */
      handOn(p, t, to = hand) {
        sdk.pass(t);
        p.toss(t + 0.3, t + 0.85, { x: to[0], y: to[1], r: 0 }, 60);
        you.armR.to(t + 0.5, t + 0.8, { r: -20 }).to(t + 1.1, t + 1.4, { r: 0 });
        you.root.catch(t + 0.85);
        return t + 0.85;
      },
      /** An answer: from the bank over the SDK to your code. */
      answer: (i, p, t, half, to) => way.handOn(p, way.arrive(i, p, t, half) + 0.5, to),
    };
    return way;
  }

  /** Puts markup, or parts, on top of what is there. */
  add(...pieces) {
    for (const p of pieces) this.body += typeof p === 'string' ? p : p.svg;
    return this;
  }

  /** Keeps a place in the scene, under all that comes later, for markup that is known then. */
  place() {
    const mark = `<!--${this.body.length}-->`;
    this.body += mark;
    return (markup) => {
      this.body = this.body.replace(mark, () => markup);
    };
  }

  /**
   * A part that moves, not yet in the scene: its markup is `svg`, so it can go inside
   * another part. Drawn around (0, 0), placed and moved by the track that is returned.
   */
  part(rest, markup) {
    const n = this.tracks.length;
    const track = new Track(`k${n}`, this.duration, rest);
    this.tracks.push(track);
    track.svg = `<g class="m${n}">${markup}</g>`;
    return track;
  }

  /** A part put into the scene at once. */
  mover(rest, markup) {
    const p = this.part(rest, markup);
    this.add(p);
    return p;
  }

  /** A part that turns or stretches around (x, y) of its own drawing. */
  #joint(x, y, markup, rest = {}) {
    const p = this.part(rest, `<g transform="translate(${-x} ${-y})">${markup}</g>`);
    p.svg = `<g transform="translate(${x} ${y})">${p.svg}</g>`;
    return p;
  }

  /** What every character does: `root` moves both halves (they share its class), so a
   *  thing can be held between them. */
  #character(x, y, k, cx, feet, back, front, rest = {}) {
    const place = (markup) => `<g transform="scale(${Math.round(k * 1000) / 1000}) translate(${-cx} ${-feet})" style="${STYLE}">${whole(markup, k)}</g>`;
    const root = this.part(rest, place(back));
    const half = root.svg.replace(place(back), place(front));
    /** A thing lands on him: down fast, up with a little too much. */
    root.catch = (t) => root.to(t, t + 0.1, { sy: 0.9, sx: 1.05 }, 'out').to(t + 0.1, t + 0.42, { sy: 1, sx: 1 }, 'back');
    /** He winds up at `t` and lets go at `t` + 0.3. */
    root.throw = (t) => root.to(t, t + 0.2, { sy: 0.9, sx: 1.05 }).to(t + 0.2, t + 0.32, { sy: 1.07, sx: 0.97 }, 'out').to(t + 0.32, t + 0.6, { sy: 1, sx: 1 });
    return { root, back: at(x, y, root.svg), front: at(x, y, half) };
  }

  /**
   * The bank on (x, y), 1.12 times its drawing. What it sends (`things`, one markup each)
   * rises from behind the roof: `back` goes into the scene before `front`.
   */
  bank(x, y, ...things) {
    const k = 1.12;
    const house = this.part({}, bank());
    const rising = things.map((markup) => this.part({ y: 0, o: 0 }, markup));
    const roof = r1(y - 140 * k);
    return {
      house,
      back: rising.map((p) => at(x, roof + 62, p.svg)).join(''),
      front: at(x, y, house.svg).replace(/"><g class/, ` scale(${k})"><g class`),
      /** Where a thing leaves the roof, and where a sign over it stands. */
      roof: [x, roof - 34],
      sign: [x, roof - 32],
      /** At `t` thing `i` rises; at `t` + 0.45 it is over the roof, as `track`, and flies to `to`. */
      send(t, i, track, to, height, dur = 0.75, extra = {}) {
        house.to(t - 0.2, t, { sy: 0.94, sx: 1.03 }).to(t, t + 0.15, { sy: 1.03, sx: 0.99 }, 'out').to(t + 0.15, t + 0.4, { sy: 1, sx: 1 });
        rising[i].set(t, { o: 1 }).to(t + 0.02, t + 0.42, { y: -96 }, 'out').set(t + 0.44, { o: 0 }).set(t + 0.5, { y: 0 });
        track.set(t + 0.43, { x, y: roof - 34, s: 1, r: 0, o: 1 }).toss(t + 0.45, t + 0.45 + dur, { x: to[0], y: to[1], r: 0, ...extra }, height);
        return t + 0.45 + dur;
      },
      /** Something lands on the roof. */
      land: (t) => house.to(t, t + 0.1, { sy: 0.95, sx: 1.02 }, 'out').to(t + 0.1, t + 0.4, { sy: 1, sx: 1 }, 'back'),
    };
  }

  /** Ferris standing on (x, y), `w` wide. `up` is how far his claws are turned up at rest. */
  ferris(x, y, w, { up = 0 } = {}) {
    const k = w / 1200;
    const size = 1 + (up / HOLD) * 0.15;
    const [left, right] = HANDS.ferris.joints;
    const clawL = this.#joint(...left, CLAW_L, { r: up, s: size });
    const clawR = this.#joint(...right, CLAW_R, { r: -up, s: size });
    const eyes = this.#joint(610, 450, EYE_R + GLINT_R + EYE_L + GLINT_L);
    const face = this.part({}, eyes.svg + MOUTH);
    const f = this.#character(x, y, k, 600, 700, UNDER + SHELL + face.svg, clawL.svg + clawR.svg);
    return Object.assign(f, {
      hands: HANDS.ferris, arms: [clawL, clawR], x, y, k,
      clawL, clawR, face, eyes,
      /** The middle of an envelope that he holds over his head, his claws turned by HOLD. */
      top: [x, r1(y - 585 * k)],
      /** Both claws, in degrees from where the drawing has them. */
      claws: (t0, t1, r, ease = 'out') => { const size = 1 + Math.min(r / HOLD, 1) * 0.15; clawL.to(t0, t1, { r, s: size }, ease); clawR.to(t0, t1, { r: -r, s: size }, ease); },
      /** Something the size of an envelope comes down on him at `t`. */
      receive(t) {
        this.claws(t - 0.5, t - 0.06, HOLD);
        f.root.catch(t);
      },
      /** He throws what he holds: it leaves at `t` + 0.3. */
      pass(t) {
        f.root.throw(t);
        this.claws(t + 0.24, t + 0.36, 14);
        this.claws(t + 0.6, t + 0.95, 0, 'io');
      },
      blink: (t) => eyes.to(t, t + 0.07, { sy: 0.08 }).to(t + 0.07, t + 0.2, { sy: 1 }),
    });
  }

  /**
   * The gopher on (x, y), `w` wide; `rest` is his still, such as over the floor in a jump.
   * His `root` says where he is as if he had no legs: `y` is 0 while he stands. finish()
   * puts the body on its legs, and the feet where the floor or the jump has them.
   * One who `holds` things before his belly has both arms in front, and lids to blink with.
   */
  gopher(x, y, w, rest, { holds = false } = {}) {
    const k = w / 600;
    const armL = this.#joint(...SHOULDERS[0], GOPHER.armL);
    const armR = this.#joint(...SHOULDERS[1], GOPHER.armR);
    const look = this.part({}, GOPHER.pupils);
    const shadow = this.part({}, `<ellipse rx="${r1(67 * k)}" ry="${r1(8 * k)}" fill="var(--shadow)" fill-opacity="var(--shadow-opacity)"/>`);
    // The pupils go over the eyes, under nothing else: the end of the body will do.
    const lids = holds && this.part({ o: 0 }, LIDS);
    const g = holds
      ? this.#character(x, y, k, 300, 470, GOPHER.body + look.svg + lids.svg, armL.svg + armR.svg, rest)
      : this.#character(x, y, k, 300, 470, armL.svg + GOPHER.body + look.svg, armR.svg, rest);
    const pose = legs(g.root.rest, k);
    const draw = (markup) => `<g transform="scale(${Math.round(k * 1000) / 1000})" style="${STYLE}">${markup}</g>`;
    const shins = pose.map((p) => this.part(p.leg, draw(SHIN[0])));
    const feet = pose.map((p, i) => this.part(p.foot, draw(foot(i ? -1 : 1))));
    const skin = shins.map((p) => p.svg.replace(draw(SHIN[0]), draw(SHIN[1])));
    g.back = at(x, y, [...shins, ...feet].map((p) => p.svg).join('') + skin.join('')) + g.back;
    this.last.push(() => {
      const poses = new Map();
      const at = (t) => poses.get(t) ?? poses.set(t, legs(g.root.at(t), k)).get(t);
      [0, 1].forEach((i) => {
        feet[i].follow((t) => at(t)[i].foot);
        shins[i].follow((t) => at(t)[i].leg);
      });
      g.root.map((state) => body(state, k));
    });
    return Object.assign(g, {
      armL, armR, look, lids, shadow, feet, shins, x, y, k,
      hands: HANDS.gopher, arms: [armL, armR],
      /** The middle of his left paw, in the drawing. */
      grip: [152, 246],
      /** A jump that is over the floor from `t` to `t` + 0.5. */
      hop(t, height = 18) {
        // Down over his feet, up on his toes, off; and down on his feet, with a bend.
        g.root.to(t - 0.2, t - 0.06, { sy: 0.88, sx: 1.06 }).to(t - 0.06, t + 0.02, { sy: 1.06, sx: 0.97 }, 'in');
        g.root.to(t + 0.02, t + 0.26, { y: -height, sy: 1, sx: 1 }, 'out').to(t + 0.26, t + 0.5, { y: 0 }, 'in');
        g.root.to(t + 0.5, t + 0.6, { sy: 0.88, sx: 1.06 }, 'out').to(t + 0.6, t + 0.9, { sy: 1, sx: 1 }, 'back');
        shadow.to(t, t + 0.25, { s: 0.72 }, 'out').to(t + 0.25, t + 0.5, { s: 1 }, 'in');
      },
      /** Where his right paw is, for a thing he holds. */
      paw: [r1(x + 152 * k), r1(y - (232 + STAND) * k)],
      pawL: [r1(x - 150 * k), r1(y - (230 + STAND) * k)],
      // Under both feet; their middle is a little to the right of his axis.
      shadowSvg: at(x + 15 * k, y + 2, shadow.svg, ' scale(1.3 1)'),
    });
  }

  /**
   * The SDK of a scene, played by the one the `cast` says, on (x, y). `w` is Ferris's width.
   * Both do the same at the same time, each in his own manner: Ferris holds a thing over his
   * head between his claws, the gopher before his belly with both paws.
   *   hold(lift)          the middle of what is held; over Ferris a tall thing stands higher
   *   receive(t, half)    a thing `half` wide on each side comes down on him
   *   raise(t0, t1, half) he takes up a thing that nobody sent
   *   pass(t)             he throws it: it leaves at `t` + 0.3
   *   look                where he looks, in units of Ferris's face (up to about 26)
   *   held(n)             where he looks at what he holds: Ferris up, the gopher down
   *   refuse(t)           he shakes his head, for 0.7 s
   *   line                where a line begins on which he sends things away: over the letter
   *                       that Ferris holds, over the gopher's right paw
   *   shove(t)            he pushes something onto it
   *   beside(dx, dy)      where a sign starts that he lets go to a side: of Ferris (dx, dy)
   *                       from the middle, of the gopher his paw of that side
   *   wave(t, side)       the arm that lets it go
   *   carry(part)         puts a part into the scene that he can hold, made after him
   */
  sdk(cast, x, y, w) {
    if (cast.sdk === 'ferris') {
      const f = this.ferris(x, y, w);
      const { receive } = f;
      return Object.assign(f, {
        look: f.face,
        held: (n) => ({ x: 0, y: -n }),
        shadowSvg: '',
        line: [x, Math.round(f.top[1] - 36)],
        hold: (lift = 0) => [f.top[0], f.top[1] - lift],
        receive: (t) => receive.call(f, t),
        raise: (t0, t1) => f.claws(t0, t1, HOLD),
        refuse: (t) => f.face.to(t, t + 0.15, { x: -26, y: -4 }).to(t + 0.15, t + 0.35, { x: 26 }).to(t + 0.35, t + 0.55, { x: -26 }).to(t + 0.55, t + 0.7, { x: 0 }),
        shove: (t) => f.clawR.to(t, t + 0.15, { r: -84 }).to(t + 0.15, t + 0.4, { r: -58 }, 'out'),
        beside: (dx, dy) => [f.top[0] + dx, f.top[1] + dy],
        wave() {},
        carry: (part) => this.add(part),
      });
    }
    const g = this.gopher(x, y, w * 0.95, undefined, { holds: true });
    const { k, armL, armR, look } = g;
    const top = [r1(x + (GRIP.at[0] - 300) * k), r1(y - (470 - GRIP.at[1] + STAND) * k)];
    let turned = [0, 0];
    const grasp = (t0, t1, half) => {
      turned = holding(half, k);
      [armL, armR].forEach((arm, i) => arm.to(t0, t1, { r: turned[i], s: GRIP.size }, 'out'));
    };
    return Object.assign(g, {
      top,
      look: scaled(look, 1 / 3),
      held: (n) => ({ x: 0, y: 12 + n / 2 }),
      line: [r1(x + 182 * k), r1(y - 300 * k)],
      hold: () => top,
      receive(t, half = 44) {
        grasp(t - 0.5, t - 0.06, half);
        g.root.catch(t);
      },
      raise: grasp,
      pass(t) {
        g.root.throw(t);
        // On over the top, the way the thing flies, until the circle is full.
        [armL, armR].forEach((arm, i) => arm.to(t + 0.29, t + 0.62, { r: i ? 360 : -360, s: 1 }, 'out').set(t + 0.64, { r: 0 }));
      },
      refuse(t) {
        look.to(t, t + 0.15, { x: -9, y: -1 }).to(t + 0.15, t + 0.35, { x: 9 }).to(t + 0.35, t + 0.55, { x: -9 }).to(t + 0.55, t + 0.7, { x: 0 });
        // He has only just caught it (receive).
        g.root.to(t + 0.07, t + 0.18, { r: -4 }).to(t + 0.18, t + 0.36, { r: 4 }).to(t + 0.36, t + 0.55, { r: -4 }).to(t + 0.55, t + 0.7, { r: 0 });
      },
      shove: (t) => armR.to(t, t + 0.2, { r: 360, s: 1 }, 'out').to(t + 0.45, t + 0.8, { r: turned[1], s: GRIP.size }),
      beside: (dx) => (dx < 0 ? g.pawL : g.paw),
      wave: (t, side) => (side < 0 ? armL : armR).to(t - 0.25, t - 0.05, { r: -22 * side }).to(t - 0.05, t + 0.1, { r: 28 * side }, 'out').to(t + 0.4, t + 0.7, { r: 0 }),
      blink: (t) => g.lids.set(t, { o: 1 }).set(t + 0.13, { o: 0 }),
      carry: (part) => {
        this.body = this.body.replace(g.front, () => part.svg + g.front);
      },
    });
  }

  /**
   * Your code, played by the other one, on (x, y). `w` is the gopher's width.
   *   paw, pawL   beside it he holds a thing: right and left
   *   armR, armL  the arms; look, where he looks: in the measure of the gopher
   *   hop(t)      over the floor from `t` to `t` + 0.5
   *   overhead    where a sign over his head stands
   *   spot        the place on the floor beside him for a slip that he puts down
   *   clear       how much higher he holds another one, so that both are seen
   */
  you(cast, x, y, w) {
    if (cast.you === 'gopher') return Object.assign(this.gopher(x, y, w), { overhead: [x + 6, y - 250], spot: x + 118, clear: 26 });
    // He is wide and low: this is the room there is beside the others.
    const k = CRAB / 1200;
    const f = this.ferris(x, y, CRAB);
    const { root } = f;
    // The gap of a claw; a thing stands in it.
    const gap = [525 * k, 428 * k];
    return Object.assign(f, {
      shadowSvg: '',
      look: scaled(f.face, 3),
      armL: scaled(f.clawL, 0.5),
      armR: scaled(f.clawR, 0.5),
      paw: [r1(x + gap[0] - 6), r1(y - gap[1] - 16)],
      pawL: [r1(x - gap[0] + 14), r1(y - gap[1] - 14)],
      overhead: [x, r1(y - 610 * k - 60)],
      spot: x + 168,
      clear: 10,
      hop(t, height = 18) {
        const h = height * 0.7;
        root.to(t - 0.2, t - 0.06, { sy: 0.88, sx: 1.04 }).to(t - 0.06, t + 0.02, { sy: 1.05, sx: 0.98 }, 'in');
        root.to(t + 0.02, t + 0.24, { y: -h, sy: 1, sx: 1 }, 'out').to(t + 0.24, t + 0.46, { y: 0 }, 'in');
        root.to(t + 0.46, t + 0.56, { sy: 0.9, sx: 1.04 }, 'out').to(t + 0.56, t + 0.86, { sy: 1, sx: 1 }, 'back');
      },
    });
  }

  /** What follows from the moves, when all of them are made; render() does it. */
  finish() {
    for (const step of this.last.splice(0)) step();
    return this;
  }

  /** The SVG for one theme. `credits` goes into a comment, never into the picture. */
  render(theme, credits) {
    this.finish();
    // Only the colours the scene uses.
    const vars = Object.entries(THEMES[theme]).filter(([k]) => this.body.includes(`var(--${k}`)).map(([k, v]) => `--${k}:${v}`).join(';');
    // A part that never moves keeps its place as an attribute of its rule, with no keyframes.
    const rules = this.tracks
      .map((t, n) => `.m${n}{${t.restRule()}${t.moves.length > 1 || n === 0 ? `;animation:${t.name} ${this.duration}s ${t.ease} ${this.loops} both` : ''}}`)
      .join('');
    const keyframes = this.tracks.filter((t, n) => t.moves.length > 1 || n === 0).map((t) => t.keyframes()).join('');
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
      (this.stage ? this.stage.svg.replace('></g>', `>${this.body}</g>`) : this.body) +
      `</svg>\n`
    );
  }
}
