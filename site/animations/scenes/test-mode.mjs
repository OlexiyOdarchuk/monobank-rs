// The test mode (guides/acquiring/testing, "What Mode::Test does"). Ferris is a client
// built with Mode::Test: the flask on the post says so. The gopher asks for three things:
//   an invoice: passed on to the bank as it is;
//   a split between two receivers: refused before anything is sent. The board says why: a
//     split may switch the token's split mode on for good (a switch under a lock);
//   a receipt: refused too, a test token has none (an empty outline).
// The bank never sees the last two. The still is the outcome.
import { Scene, at, bare, coin, floor, lines, ln, no, ok, slip, solid } from '../lib.mjs';

const FLOOR = 470;
const BANK = 1000;

const invoice = () => slip(lines(-18, -16, [20]) + at(0, 16, coin(14)));
/** One coin goes to two receivers. */
const split = () => slip(at(0, -14, coin(11)) + `<path d="M0 1V9M0 9-14 20M0 9 14 20" ${bare({ 'stroke-width': 4 })}/><circle cx="-16" cy="25" r="6" ${solid()}/><circle cx="16" cy="25" r="6" ${solid()}/>`);
const paper = 'M-29-41H29V37l-9.7 6-9.6-6-9.7 6-9.7-6-9.6 6-9.7-6Z';
/** A receipt: a slip with a torn edge. */
const receipt = () => `<path d="${paper}" ${ln()}/>${lines(-16, -24, [32, 32, 18])}<path d="M4 20H16" ${bare({ 'stroke-width': 6 })}/>`;
/** A switch that is on, under a lock. */
const locked = () =>
  at(0, -18, `<rect x="-36" y="-19" width="72" height="38" rx="19" ${solid()}/><circle cx="17" r="12" ${solid('card-chip')}/>`) +
  at(0, 28, `<path d="M-8-8v-6a8 8 0 0 1 16 0v6" ${bare()}/><rect x="-17" y="-8" width="34" height="25" rx="5" ${ln()}/><circle cy="4" r="3.5" ${solid()}/>`);
/** No such paper. */
const none = () => `<path d="${paper}" ${bare({ stroke: 'var(--faint)', 'stroke-dasharray': '7 10' })}/>`;

export default function testMode() {
  const s = new Scene({ name: 'test-mode', viewBox: [0, 0, 1112, 510], duration: 14 });
  s.add(floor(8, 1104, FLOOR));

  // Two boards with the reasons, on strings over Ferris; the post with the flask beside him.
  const reasons = [
    [422, split(), locked()],
    [666, receipt(), none()],
  ].map(([x, what, why]) =>
    s.mover({ x, y: 100 }, `<path d="M-70-66V-240M70-66V-240" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/><rect x="-112" y="-66" width="224" height="132" rx="14" ${ln()}/>${at(-60, 0, what)}<path d="M-10 0H12M4-8l9 8-9 8" ${bare({ 'stroke-width': 4 })}/>${at(60, 0, why)}`),
  );
  s.add(at(744, FLOOR, `<path d="M0 0V-150M-26 0H26" ${bare({ 'stroke-width': 7 })}/><circle cy="-186" r="44" ${ln({ 'stroke-width': 6 })}/><path d="M-9-210v15l-17 28a5 5 0 0 0 4 8h44a5 5 0 0 0 4-8L9-195v-15M-14-210h28" ${bare()}/><path d="M-17-176H17l9 13a4 4 0 0 1-4 4H-22a4 4 0 0 1-4-4Z" ${solid('ok')}/>`));

  const bk = s.bank(BANK, FLOOR, ok(20));
  const f = s.ferris(544, FLOOR, 262);
  const g = s.gopher(118, FLOOR, 236);
  const hand = [g.paw[0] + 14, g.paw[1] - 10];
  const hold = [f.top[0], f.top[1] - 12];
  s.add(g.shadowSvg, f.back, g.back);
  const inv = s.part({ x: BANK, y: 300, o: 0 }, invoice());
  const refused = [split(), receipt()].map((what, i) => {
    const cross = s.part({ x: 30, y: -38 }, no());
    const p = s.part({ x: 266 + i * 84, y: FLOOR - 43, r: i ? 4 : -4 }, what + cross.svg);
    return Object.assign(p, { cross });
  });
  s.add(inv, ...refused, f.front, g.front, bk.back, bk.front);
  const passed = s.mover({ x: bk.sign[0], y: bk.sign[1] }, ok());

  // ---- The stage is cleared.
  passed.to(0.35, 0.6, { s: 0.4, o: 0 }, 'in');
  for (const p of refused) p.to(0.35, 0.6, { o: 0 });
  for (const p of refused) p.cross.set(0.62, { o: 0, s: 0.4 });
  for (const p of reasons) p.to(0.35, 0.75, { y: -80 }, 'in');

  // The gopher hands a slip to Ferris; Ferris has it at the time returned.
  const give = (p, t) => {
    p.set(t - 0.3, { x: hand[0] - 40, y: FLOOR - 60, s: 0.4, r: 0 }).to(t - 0.28, t, { x: hand[0], y: hand[1], s: 1, o: 1 }, 'out');
    g.armR.to(t, t + 0.2, { r: 22 }).to(t + 0.2, t + 0.32, { r: -28 }, 'out').to(t + 0.7, t + 1.0, { r: 0 });
    g.hop(t + 0.22, 20);
    p.to(t, t + 0.2, { x: hand[0] - 10, y: hand[1] + 12, r: -8 }).toss(t + 0.26, t + 0.9, { x: hold[0], y: hold[1], r: 0 }, 70);
    f.receive(t + 0.9);
    f.face.to(t, t + 0.3, { x: -24, y: -6 }).to(t + 0.9, t + 1.1, { x: 0, y: -16 });
    p.to(t + 0.9, t + 1.0, { y: f.top[1] }, 'out').to(t + 1.0, t + 1.3, { y: hold[1] }, 'back');
    return t + 0.9;
  };

  // ---- 1: the invoice goes through.
  let t = give(inv, 1.15);
  f.blink(t + 0.4);
  f.pass(t + 0.6);
  f.face.to(t + 0.7, t + 1.0, { x: 26, y: -10 });
  inv.toss(t + 0.9, t + 1.6, { x: BANK, y: 290 }, 90).to(t + 1.6, t + 1.75, { y: 400 }, 'in').set(t + 1.76, { o: 0 });
  bk.land(t + 1.68);
  passed.to(t + 1.95, t + 2.25, { o: 1, s: 1 }, 'back');

  // ---- 2 and 3: he shakes his head, the reason goes up, the slip comes back.
  refused.forEach((p, i) => {
    t = give(p, 4.75 + i * 4.1);
    f.face.to(t + 0.35, t + 0.5, { x: -26, y: -4 }).to(t + 0.5, t + 0.7, { x: 26 }).to(t + 0.7, t + 0.9, { x: -26 }).to(t + 0.9, t + 1.05, { x: 0 });
    p.cross.to(t + 0.55, t + 0.8, { o: 1, s: 1 }, 'back');
    reasons[i].to(t + 0.95, t + 1.45, { y: 100 }, 'back');
    f.pass(t + 1.75);
    p.toss(t + 2.05, t + 2.65, { x: 266 + i * 84, y: FLOOR - 43, r: i ? 4 : -4 }, 50);
    p.to(t + 2.65, t + 2.72, { sy: 0.92 }, 'out').to(t + 2.72, t + 2.95, { sy: 1 }, 'back');
    g.look.to(t + 2.1, t + 2.4, { x: 7, y: 8 });
  });
  f.face.to(t + 2.7, t + 3.0, { x: 0, y: 0 });
  g.look.to(t + 3.0, t + 3.3, { x: 0, y: 0 });
  s.cast = { g };
  return s;
}
