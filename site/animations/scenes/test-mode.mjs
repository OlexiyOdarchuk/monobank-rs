// The test mode (guides/acquiring/testing, "What Mode::Test does"). Ferris is a client
// built with Mode::Test: the flask on the post says so. The gopher asks for three things:
//   an invoice: passed on to the bank as it is, and the answer comes back;
//   a split between two receivers: refused before anything is sent. The board says why: a
//     split may switch the token's split mode on (a switch flips) for good (a lock closes);
//   a receipt: refused too, a test token has none (an empty outline).
// The bank never sees the last two. The still is the outcome.
import { READY, Scene, at, bare, coin, floor, lines, ln, no, ok, slip, solid } from '../lib.mjs';

const FLOOR = 470;
const BANK = 1000;

const invoice = () => slip(lines(-18, -16, [20]) + at(0, 16, coin(14)));
/** One coin goes to two receivers. */
const split = () => slip(at(0, -14, coin(11)) + `<path d="M0 1V9M0 9-14 20M0 9 14 20" ${bare({ 'stroke-width': 4 })}/><circle cx="-16" cy="25" r="6" ${solid()}/><circle cx="16" cy="25" r="6" ${solid()}/>`);
const paper = 'M-29-41H29V37l-9.7 6-9.6-6-9.7 6-9.7-6-9.6 6-9.7-6Z';
/** A receipt: a slip with a torn edge. */
const receipt = () => `<path d="${paper}" ${ln()}/>${lines(-16, -24, [32, 32, 18])}<path d="M4 20H16" ${bare({ 'stroke-width': 6 })}/>`;
/** A switch, off without its parts, and an open lock: `on`, `knob` and `shackle` move. */
const locked = (on, knob, shackle) =>
  at(0, -28, `<rect x="-36" y="-19" width="72" height="38" rx="19" ${ln()}/>${on.svg}${knob.svg}`) +
  at(0, 35, `${shackle.svg}<rect x="-17" y="-8" width="34" height="25" rx="5" ${ln()}/><circle cy="4" r="3.5" ${solid()}/>`);
/** No such paper. */
const none = () => `<path d="${paper}" ${bare({ stroke: 'var(--faint)', 'stroke-dasharray': '7 10' })}/>`;

export default function testMode() {
  const s = new Scene({ name: 'test-mode', viewBox: [0, 0, 1112, 510], duration: 20 });
  s.add(floor(8, 1104, FLOOR));

  const on = s.part({}, `<rect x="-36" y="-19" width="72" height="38" rx="19" ${solid()}/>`);
  const knob = s.part({ x: 17 }, `<circle r="12" ${solid('card-chip')} stroke="var(--ink-lines)" stroke-width="3"/>`);
  const shackle = s.part({}, `<path d="M-8-8v-6a8 8 0 0 1 16 0v6" ${bare()}/>`);
  // Two boards with the reasons, on strings over Ferris; the post with the flask beside him.
  const reasons = [
    [422, split(), locked(on, knob, shackle)],
    [666, receipt(), none()],
  ].map(([x, what, why]) =>
    s.mover({ x, y: 100 }, `<path d="M-70-66V-240M70-66V-240" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/><rect x="-112" y="-66" width="224" height="132" rx="14" ${ln()}/>${at(-60, 0, what)}<path d="M-10 0H12M4-8l9 8-9 8" ${bare({ 'stroke-width': 4 })}/>${at(60, 0, why)}`),
  );
  s.add(at(744, FLOOR, `<path d="M0 0V-150M-26 0H26" ${bare({ 'stroke-width': 7 })}/><circle cy="-186" r="44" ${ln({ 'stroke-width': 6 })}/><path d="M-9-210v15l-17 28a5 5 0 0 0 4 8h44a5 5 0 0 0 4-8L9-195v-15M-14-210h28" ${bare()}/><path d="M-17-176H17l9 13a4 4 0 0 1-4 4H-22a4 4 0 0 1-4-4Z" ${solid('ok')}/>`));

  const bk = s.bank(BANK, FLOOR, ok(20));
  const f = s.ferris(544, FLOOR, 262);
  const g = s.gopher(118, FLOOR, 236);
  const way = s.way({ g, f, bk, bankX: BANK });
  s.add(g.shadowSvg, f.back, g.back);
  const inv = s.part({ x: way.hand[0], y: way.hand[1], o: 0 }, invoice());
  const refused = [split(), receipt()].map((what, i) => {
    const cross = s.part({ x: 30, y: -38 }, no());
    const p = s.part({ x: 266 + i * 84, y: FLOOR - 43, r: i ? 4 : -4 }, what + cross.svg);
    return Object.assign(p, { cross });
  });
  s.add(inv, ...refused, f.front, g.front, bk.back, bk.front);
  const passed = s.mover({ x: bk.sign[0], y: bk.sign[1] }, ok());

  const answer = s.mover({ x: way.hand[0], y: way.hand[1], o: 0 }, ok());

  s.clear([passed], { s: 0.4, o: 0 });
  s.clear(refused);
  s.clear(refused.map((p) => p.cross), { o: 0, s: 0.4 });
  s.clear(reasons, { y: -80 });
  on.set(0.45, { o: 0 });
  knob.set(0.45, { x: -17 });
  shackle.set(0.45, { x: 3, y: -7, r: 14 });

  const give = (p, t) => {
    f.face.to(t, t + 0.3, { x: -24, y: -6 }).to(t + 0.9, t + 1.1, { x: 0, y: -16 });
    return way.give(p, t);
  };

  // ---- 1: the invoice goes through, and its answer comes back.
  let t = give(inv, READY);
  f.blink(t + 0.4);
  f.face.to(t + 0.6, t + 0.9, { x: 26, y: -10 });
  t = way.pass(inv, t + 0.6);
  passed.to(t - 0.3, t, { o: 1, s: 1 }, 'back');
  t = way.answer(0, answer, t + 0.4);
  answer.to(t + 0.7, t + 0.9, { o: 0, s: 0.4 }, 'in');

  // ---- 2 and 3: he shakes his head, the reason goes up, the slip comes back.
  t += 1.6;
  refused.forEach((p, i) => {
    t = give(p, t);
    f.face.to(t + 0.35, t + 0.5, { x: -26, y: -4 }).to(t + 0.5, t + 0.7, { x: 26 }).to(t + 0.7, t + 0.9, { x: -26 }).to(t + 0.9, t + 1.05, { x: 0 });
    p.cross.to(t + 0.55, t + 0.8, { o: 1, s: 1 }, 'back');
    reasons[i].to(t + 1.0, t + 1.5, { y: 100 }, 'back');
    if (i === 0) {
      // The split switches something on ...
      knob.to(t + 1.8, t + 2.05, { x: 17 }, 'io');
      on.to(t + 1.85, t + 2.05, { o: 1 });
      // ... and it stays on.
      shackle.to(t + 2.4, t + 2.55, { x: 0, r: 0 }).to(t + 2.55, t + 2.7, { y: 0 }, 'in');
      t += 1.2;
    }
    f.pass(t + 1.9);
    p.toss(t + 2.2, t + 2.8, { x: 266 + i * 84, y: FLOOR - 43, r: i ? 4 : -4 }, 50);
    p.to(t + 2.8, t + 2.87, { sy: 0.92 }, 'out').to(t + 2.87, t + 3.1, { sy: 1 }, 'back');
    g.look.to(t + 2.25, t + 2.55, { x: 7, y: 8 });
    t += 3.7;
  });
  f.face.to(t - 0.8, t - 0.5, { x: 0, y: 0 });
  g.look.to(t - 0.5, t - 0.2, { x: 0, y: 0 });
  s.cast = { g, bank: bk.house, refused };
  return s;
}
