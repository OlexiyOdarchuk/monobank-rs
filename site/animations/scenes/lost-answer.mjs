// A payment whose answer is lost (solutions/errors-and-retries, "Payments and calls that
// must not be repeated"). The gopher asks to pay; the bank does it, and its answer breaks
// off on the way: a timeout. Nobody on this side knows whether the money has moved. The
// gopher would send it again, and the payee would be paid twice, so the bank is asked
// first: it was done, so nothing is sent again. Ferris carries both here, but the SDK does
// not do this by itself (it sends a second call): the caller's code has to ask. The caption
// says so.
// Gold is "not known", beside green and red. The still is the outcome: one payment.
import { HOLD, Scene, at, bare, bolt, coin, floor, glass, lines, ln, no, ok, slip, unknown } from '../lib.mjs';

const FLOOR = 444;
const BANK = 708;
const PAYEE = 984;

/** The order to pay: a coin and an arrow away. */
const order = () => slip(at(-4, -6, coin(14)) + `<path d="M-16 24H14M6 16l9 8-9 8" ${bare({ 'stroke-width': 4 })}/>`);
/** What the bank says about it: the order, with a tick. */
const record = () => slip(at(-4, -6, coin(14)) + lines(-18, 24, [34])) + at(26, 34, ok(15));

export default function lostAnswer() {
  const s = new Scene({ name: 'lost-answer', viewBox: [0, 92, 1112, 392], duration: 15.5 });
  s.add(floor(8, 1104, FLOOR));

  const bk = s.bank(BANK, FLOOR, coin(24), ok(20), record());
  // The payee: a till with a glass front, so the coins can be counted.
  const till = s.part({}, `<path d="M-74 0V-128a10 10 0 0 1 10-10H64a10 10 0 0 1 10 10V0Z" ${ln()}/><path d="M-26-138H26" ${bare({ 'stroke-width': 12 })}/><path d="M-74-20H74" ${bare()}/>`);
  s.add(at(PAYEE, FLOOR, till.svg));

  const f = s.ferris(404, FLOOR, 250, { up: HOLD });
  const g = s.gopher(118, FLOOR, 238);
  const g2 = [g.paw[0] + 16, g.paw[1] - 12];
  s.add(g.shadowSvg, f.back, g.back);
  const first = s.part({ x: BANK, y: 300, o: 0 }, order());
  const second = s.part({ x: g2[0], y: g2[1], r: 8 }, order());
  const ask = s.part({ x: f.top[0], y: f.top[1], o: 0 }, glass(24));
  const told = s.part({ x: f.top[0], y: f.top[1] - 14 }, record());
  s.add(first, second, told, ask, f.front, g.front, bk.back);
  const paid = s.mover({ x: PAYEE - 30, y: FLOOR - 48 }, coin(24));
  // The payment that must not happen: only an outline.
  const twice = s.mover({ x: PAYEE + 30, y: FLOOR - 48, o: 0, s: 0.6 }, `<circle r="24" fill="none" stroke="var(--faint)" stroke-width="5" stroke-dasharray="7 10" stroke-linecap="round"/>`);
  s.add(bk.front);

  const answer = s.mover({ x: bk.roof[0], y: bk.roof[1], o: 0 }, ok(20));
  const broken = s.mover({ x: 556, y: 150, o: 0, s: 0.4 }, bolt());
  const doubt = s.mover({ x: f.top[0], y: f.top[1] - 2, o: 0, s: 0.4 }, unknown(32));
  const stop = s.mover({ x: g2[0] + 34, y: g2[1] - 40 }, no());
  const wrong = s.mover({ x: PAYEE + 62, y: FLOOR - 82, o: 0, s: 0.4 }, no(17));
  const good = s.mover({ x: PAYEE + 70, y: FLOOR - 136 }, ok());

  // ---- The stage is cleared; the gopher takes up his order.
  for (const p of [stop, good]) p.to(0.35, 0.6, { s: 0.4, o: 0 }, 'in');
  for (const p of [paid, told]) p.to(0.35, 0.6, { o: 0 });
  // The slip in his paw is the first order now.
  second.set(0.9, { o: 0 });
  first.set(0.89, { x: g2[0], y: g2[1], r: 8, o: 1 });
  f.claws(0.4, 0.8, 0, 'io');

  // ---- 1.1: the order goes over Ferris to the bank.
  g.look.to(0.8, 1.0, { x: 8, y: -4 });
  g.armR.to(1.0, 1.25, { r: 22 }).to(1.25, 1.4, { r: -26 }, 'out').to(1.7, 2.0, { r: 0 });
  g.hop(1.3, 18);
  first.to(1.0, 1.25, { x: g2[0] - 12, y: g2[1] + 14, r: -4 }).toss(1.35, 1.95, { x: f.top[0], y: f.top[1] - 14, r: 0 }, 60);
  f.receive(1.95);
  first.to(1.95, 2.05, { y: f.top[1] }, 'out').to(2.05, 2.3, { y: f.top[1] - 14 }, 'back');
  f.pass(2.45);
  first.toss(2.75, 3.3, { x: BANK, y: 262 }, 110).to(3.3, 3.48, { y: 380 }, 'in').set(3.5, { o: 0 });
  bk.land(3.4);

  // ---- 3.8: the bank does it: the money is with the payee.
  bk.send(4.0, 0, paid, [PAYEE, FLOOR - 160], 70, 0.6);
  paid.to(5.05, 5.35, { x: PAYEE - 30, y: FLOOR - 48 }, 'in');
  till.to(5.35, 5.43, { sy: 0.95 }, 'out').to(5.43, 5.7, { sy: 1 }, 'back');

  // ---- 5.8: its answer breaks off half way.
  bk.send(5.95, 1, answer, [556, 156], 46, 0.35);
  broken.to(6.7, 6.86, { o: 1, s: 1 }, 'back').to(7.7, 7.95, { o: 0, s: 0.4 }, 'in');
  answer.to(6.85, 7.35, { y: FLOOR - 60, x: 540, r: -80, o: 0 }, 'in');
  f.face.to(5.9, 6.2, { x: 24, y: -10 });
  doubt.to(7.3, 7.6, { o: 1, s: 1 }, 'back').to(12.0, 12.2, { o: 0, s: 0.4 }, 'in');

  // ---- 8.0: once more? Then the payee would have two. Ferris says no.
  second.set(7.9, { x: 60, y: FLOOR - 50, r: 0, s: 0.4 }).to(8.0, 8.35, { x: g2[0], y: g2[1], r: 8, s: 1, o: 1 }, 'out');
  g.armR.to(8.1, 8.35, { r: -24 });
  g.look.to(7.4, 7.6, { x: 2, y: 2 }).to(8.4, 8.6, { x: 8, y: -4 });
  twice.to(8.4, 8.7, { o: 1, s: 1 }, 'out').to(10.0, 10.3, { o: 0, s: 0.6 }, 'in');
  f.face.to(8.5, 8.75, { x: -30, y: 0 });
  f.clawL.to(8.7, 8.95, { r: 30, s: 1.1 }, 'back').to(9.7, 10.0, { r: 0, s: 1 });
  stop.to(8.95, 9.2, { o: 1, s: 1 }, 'back');
  wrong.to(9.05, 9.3, { o: 1, s: 1 }, 'back').to(10.0, 10.3, { o: 0, s: 0.4 }, 'in');
  g.armR.to(9.2, 9.6, { r: 0 });

  // ---- 10.3: he asks the bank what became of the first one.
  f.face.to(10.0, 10.3, { x: 24, y: -6 });
  ask.set(10.2, { x: f.top[0] + 96, y: f.top[1] + 26, s: 0.5 }).to(10.25, 10.45, { o: 1, s: 1 }, 'back');
  f.clawR.to(10.2, 10.45, { r: 16 }).to(10.5, 10.62, { r: -18 }, 'out').to(10.9, 11.2, { r: 0 });
  ask.toss(10.55, 11.1, { x: BANK, y: 270 }, 60).to(11.1, 11.28, { y: 380 }, 'in').set(11.3, { o: 0, x: f.top[0], y: f.top[1] });
  bk.land(11.2);
  const back = bk.send(11.85, 2, told, [f.top[0], f.top[1] - 14], 80, 0.7);
  f.receive(back);
  told.to(back, back + 0.1, { y: f.top[1] }, 'out').to(back + 0.1, back + 0.42, { y: f.top[1] - 14 }, 'back');
  // It was done: nothing to repeat.
  good.to(back + 0.5, back + 0.8, { o: 1, s: 1 }, 'back');
  f.face.to(back + 0.2, back + 0.5, { x: 0, y: 0 });
  g.look.to(back + 0.2, back + 0.5, { x: 0, y: 0 });
  f.blink(back + 1.1);
  s.cast = { g };
  return s;
}
