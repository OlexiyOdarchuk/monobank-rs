// A long statement (guides/personal/statements): one call of the API covers at most 31
// days, returns at most 500 rows and may be made once a minute. The band at the top is the
// period, the oldest day on the left, the bars how many transactions there were. The frame is one
// call: it goes from the newest window to the oldest. When a page has landed the clock makes
// one turn, a minute, then the frame moves on, and the next call is made.
// The third window is busy: its page comes back full to the brim, so there may be more.
// Only the newest rows of it are there; the frame closes in on the rest and asks again.
// The gopher asks once, for the whole period; the calls are Ferris's, and the gopher gets
// one pile. The still is the outcome:
// the whole band read, five calls for four windows.
import { CASTS, COLOR, READY, Scene, at, bare, dial, floor, hand, ln, slip } from '../lib.mjs';

const FLOOR = 510;
const LEFT = 76;
const WINDOW = 240;
const DAYS = 12; // bars in a window: enough to see its shape
const STEP = WINDOW / DAYS;
const BASE = 176;
const PILE = 792;

// How busy each window is; the second from the left is the busy one.
const BUSY = 1;
const height = (w, d) => (w === BUSY ? 62 + ((d * 37) % 26) : 12 + ((w * 29 + d * 17) % 30));
/** The bars of the days from `a` to `b` of window `w`. */
const bars = (w, a, b, color) => {
  let d = '';
  for (let i = a; i < b; i++) d += `M${LEFT + w * WINDOW + i * STEP + STEP / 2} ${BASE - 7}v${-height(w, i)}`;
  return `<path d="${d}" fill="none" stroke="var(--${color})" stroke-width="11" stroke-linecap="round"/>`;
};
/** A page of the answer: `rows` of the eight it has room for. */
const page = (rows) => {
  let d = '';
  for (let i = 0; i < rows; i++) d += `M-24 ${-33 + i * 9.5}H${rows === 8 ? 24 : 24 - ((i * 13) % 17)}`;
  return `<rect x="-35" y="-46" width="70" height="92" rx="7" ${ln()}/><path d="${d}" ${bare({ 'stroke-width': 4 })}/>` + (rows === 8 ? `<path d="M-35 38H35" stroke="var(--no)" stroke-width="6"/>` : '');
};

// The five calls: the window, the days of it that they bring, the rows on the page.
const CALLS = [
  { w: 3, a: 0, b: DAYS, rows: 3 },
  { w: 2, a: 0, b: DAYS, rows: 4 },
  { w: BUSY, a: 5, b: DAYS, rows: 8 },
  { w: BUSY, a: 0, b: 5, rows: 5, again: true },
  { w: 0, a: 0, b: DAYS, rows: 3 },
];

export default function statement(cast = CASTS.rust) {
  const s = new Scene({ name: 'statement', viewBox: [0, 24, 1112, 524], duration: 28 });
  s.add(floor(8, 1104, FLOOR));

  // The band: faint until it is read.
  s.add(bars(0, 0, DAYS, 'faint') + bars(1, 0, DAYS, 'faint') + bars(2, 0, DAYS, 'faint') + bars(3, 0, DAYS, 'faint'));
  const read = CALLS.map(({ w, a, b }) => s.mover({}, bars(w, a, b, 'ink-lines')));
  let ticks = '';
  for (let w = 0; w <= 4; w++) ticks += `M${LEFT + w * WINDOW} ${BASE}v14`;
  s.add(`<path d="M${LEFT} ${BASE}H${LEFT + 4 * WINDOW}${ticks}" ${bare({ 'stroke-width': 4 })}/>`);
  // The frame of a call: two sides that move, in the SDK's colour.
  const X = (w, d) => LEFT + w * WINDOW + d * STEP;
  const side = (way) => `<path d="M${way * 14}-52H0V52H${way * 14}" fill="none" stroke="${COLOR[cast.sdk]}" stroke-width="8" stroke-linecap="round" stroke-linejoin="round"/>`;
  const from = s.mover({ x: X(0, 0), y: BASE - 48 }, side(1));
  const to = s.mover({ x: X(0, DAYS), y: BASE - 48 }, side(-1));

  const bk = s.bank(96, FLOOR, ...CALLS.map(({ rows }) => page(rows)));
  // The clock on its post.
  const minute = s.part({}, hand(46));
  s.add(at(296, FLOOR, `<path d="M0 0V-110M-28 0H28" ${bare({ 'stroke-width': 7 })}/>${at(0, -150, dial(46) + minute.svg)}`));
  const sdk = s.sdk(cast, 530, FLOOR, 250);
  const you = s.you(cast, 984, FLOOR, 236);
  s.add(you.shadowSvg, sdk.shadowSvg, sdk.back, you.back);
  s.add(at(PILE, FLOOR, `<path d="M-58-6H58" ${bare({ 'stroke-width': 10 })}/>`));
  const pile = CALLS.map((_, i) => ({ x: PILE + [-7, 6, -3, 8, -2][i], y: FLOOR - 58 - i * 17, r: [-4, 3, -2, 4, -1][i] }));
  const pages = CALLS.map(({ rows }, i) => s.part(pile[i], page(rows)));
  // What the gopher asks for: a period of the chart.
  const wish = s.part({ x: you.pawL[0] - 10, y: you.pawL[1] - 10, o: 0 }, slip(`<path d="M-20 26H20M-12 16V2M0 16V-8M12 16V6" ${bare({ 'stroke-width': 4 })}/>`));
  s.add(...pages, wish, sdk.front, you.front, bk.back, bk.front);

  const over = ({ w, a, b, again }) => [X(w, again ? a : 0), X(w, again ? b : DAYS)];
  let [x0, x1] = over(CALLS[0]);
  s.clear([...read, ...pages]);
  from.set(0.45, { x: x0 });
  to.set(0.45, { x: x1 });
  const hold = sdk.hold(14);

  // ---- One request of the gopher's, over Ferris to the bank.
  let t = READY;
  const [px, py] = [you.pawL[0] - 10, you.pawL[1] - 10];
  you.look.to(t - 0.3, t, { x: -8, y: 2 });
  wish.set(t - 0.3, { x: px + 30, y: FLOOR - 60, s: 0.4 }).to(t - 0.28, t, { x: px, y: py, s: 1, o: 1 }, 'out').to(t, t + 0.2, { x: px + 10, y: py + 12, r: 8 });
  you.armL.to(t, t + 0.2, { r: -18 }).to(t + 0.2, t + 0.32, { r: 26 }, 'out').to(t + 0.7, t + 1.0, { r: 0 });
  you.hop(t + 0.22, 20);
  wish.toss(t + 0.26, t + 0.9, { x: hold[0], y: hold[1], r: 0 }, 70);
  t += 0.9;
  sdk.receive(t, 32);
  wish.to(t, t + 0.1, { y: hold[1] + 14 }, 'out').to(t + 0.1, t + 0.4, { y: hold[1] }, 'back');
  sdk.pass(t + 0.6);
  wish.toss(t + 0.9, t + 1.5, { x: 96, y: 320 }, 60).to(t + 1.5, t + 1.65, { y: 440 }, 'in').set(t + 1.66, { o: 0 });
  bk.land(t + 1.58);
  t += 2.2; // 4.45

  CALLS.forEach((call, i) => {
    if (i) {
      // The page is on the pile. A minute, one turn; then the frame moves on, or closes in
      // on what is missing, which takes a look first.
      minute.to(t, t + 0.9, { r: 360 }).set(t + 0.92, { r: 0 });
      t += call.again ? 1.7 : 1.05;
      [x0, x1] = over(call);
      from.to(t, t + 0.55, { x: x0 });
      to.to(t, t + 0.55, { x: x1 });
      t += 0.75;
    }
    const p = pages[i];
    let c = bk.send(t, i, p, hold, 60, 0.55);
    sdk.receive(c, 35);
    p.to(c, c + 0.1, { y: hold[1] + 14 }, 'out').to(c + 0.1, c + 0.35, { y: hold[1] }, 'back');
    read[i].to(c, c + 0.35, { o: 1 });
    // A full page is worth a look.
    if (call.rows === 8) {
      sdk.look.to(c + 0.15, c + 0.4, sdk.held(24)).to(c + 1.0, c + 1.3, { x: 0, y: 0 });
      sdk.blink(c + 0.6);
      c += 0.75;
    }
    sdk.pass(c + 0.45);
    p.toss(c + 0.75, c + 1.2, pile[i], 50);
    p.to(c + 1.2, c + 1.27, { sy: 0.94 }, 'out').to(c + 1.27, c + 1.45, { sy: 1 }, 'back');
    t = c + 1.6;
  });
  you.hop(t, 24);
  you.look.to(t, t + 0.3, { x: 0, y: 0 });
  s.cast = { you, sdk, minute, from, to, pages, pile, read, left: LEFT, window: WINDOW };
  return s;
}
