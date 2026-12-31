// A payment whose answer is lost (solutions/errors-and-retries, "Payments and calls that
// must not be repeated"). In order:
//   the gopher, your code, orders a payment; the bank pays, the coin is in the payee's box;
//   its answer breaks off on the way: Ferris can only say "not known", a gold "?";
//   the gopher takes the same order again and sees what it could do: the payee paid twice;
//   he puts the order down himself (the SDK does not stop a second call) and asks first;
//   the first payment was made, so the order is not needed.
// How he asks depends on the API, and in some he cannot (the caption says which): the
// magnifying glass is a row of the statement or the payment by its reference, never the
// status by an id, for the id was in the lost answer.
// The still is the outcome: one coin.
import { CASTS, READY, Scene, at, bare, coin, floor, glass, lines, ln, no, ok, slip, unknown } from '../lib.mjs';

const FLOOR = 444;
const BANK = 708;
const PAYEE = 984;
const BREAK = [556, 170];

/** The order to pay: a coin and an arrow away. */
const order = () => slip(at(-4, -6, coin(14)) + `<path d="M-16 24H14M6 16l9 8-9 8" ${bare({ 'stroke-width': 4 })}/>`);
/** What the bank says about it: the order, with a tick. */
const record = () => slip(at(-4, -6, coin(14)) + lines(-18, 24, [34])) + at(26, 34, ok(15));

export default function lostAnswer(cast = CASTS.rust) {
  const s = new Scene({ name: 'lost-answer', viewBox: [0, 92, 1112, 392], duration: 23 });
  s.add(floor(8, 1104, FLOOR));

  const bk = s.bank(BANK, FLOOR, coin(24), ok(20), record());
  // The payee's box, with a glass front, so the coins can be counted.
  const till = s.part({}, `<path d="M-74 0V-128a10 10 0 0 1 10-10H64a10 10 0 0 1 10 10V0Z" ${ln()}/><path d="M-26-138H26" ${bare({ 'stroke-width': 12 })}/><path d="M-74-20H74" ${bare()}/>`);
  s.add(at(PAYEE, FLOOR, till.svg));

  const sdk = s.sdk(cast, 404, FLOOR, 250);
  const you = s.you(cast, 118, FLOOR, 238);
  const way = s.way({ you, sdk, bk, bankX: BANK });
  const down = { x: you.spot, y: FLOOR - 43, r: 0 };
  s.add(you.shadowSvg, sdk.shadowSvg, sdk.back, you.back);
  const first = s.part({ x: way.hand[0], y: way.hand[1], o: 0 }, order());
  const spare = s.part({ x: 30, y: -38 }, no(17));
  const second = s.part(down, order() + spare.svg);
  const ask = s.part({ x: way.hand[0], y: way.hand[1], o: 0 }, glass(24));
  const got = [way.hand[0], way.hand[1] - you.clear];
  const told = s.part({ x: got[0], y: got[1] }, record());
  s.add(first, second, told, ask, sdk.front, you.front, bk.back);
  const paid = s.mover({ x: PAYEE - 30, y: FLOOR - 48 }, coin(24));
  // The payment that must not happen: only an outline.
  const twice = s.mover({ x: PAYEE + 30, y: FLOOR - 48, o: 0, s: 0.6 }, `<circle r="24" fill="none" stroke="var(--faint)" stroke-width="5" stroke-dasharray="7 10" stroke-linecap="round"/>`);
  s.add(bk.front);

  const answer = s.mover({ x: bk.roof[0], y: bk.roof[1], o: 0 }, ok(20));
  const loss = s.loss(...BREAK, 20);
  const doubt = s.part({ x: sdk.hold(2)[0], y: sdk.hold(2)[1], o: 0, s: 0.4 }, unknown(32));
  sdk.carry(doubt);
  const wrong = s.mover({ x: PAYEE + 62, y: FLOOR - 82, o: 0, s: 0.4 }, no(17));
  const good = s.mover({ x: PAYEE + 70, y: FLOOR - 136 }, ok());

  s.clear([paid, told, second]);
  s.clear([good, spare], { o: 0, s: 0.4 });

  // ---- The order goes over Ferris to the bank.
  you.look.to(READY - 0.2, READY, { x: 8, y: -4 });
  let t = way.call(first, READY, 32); // 4.35

  // ---- The bank does it: the money is with the payee.
  bk.send(t, 0, paid, [PAYEE, FLOOR - 160], 70, 0.6);
  t += 1.05;
  paid.to(t, t + 0.3, { x: PAYEE - 30, y: FLOOR - 48 }, 'in');
  till.to(t + 0.3, t + 0.38, { sy: 0.95 }, 'out').to(t + 0.38, t + 0.65, { sy: 1 }, 'back');

  // ---- Its answer breaks off half way.
  t = bk.send(t + 1.0, 1, answer, BREAK, 40, 0.4); // 6.95
  answer.set(t + 0.2, { o: 0 });
  loss.strike(t);
  sdk.look.to(t - 0.4, t - 0.1, { x: 24, y: -10 });

  // ---- Ferris does not know, and says so to the gopher.
  t += 1.5;
  sdk.look.to(t - 0.2, t, sdk.held(10));
  sdk.raise(t - 0.1, t + 0.25, 32);
  doubt.to(t, t + 0.3, { o: 1, s: 1 }, 'back');
  sdk.pass(t + 0.7);
  sdk.look.to(t + 0.7, t + 1.0, { x: -24, y: -4 });
  doubt.toss(t + 1.0, t + 1.6, { x: you.overhead[0], y: you.overhead[1] }, 40);

  // ---- Once more? Then the payee could have two. He puts the order down.
  t += 2.2; // 10.65
  way.take(second, t);
  you.armR.to(t - 0.3, t, { r: -20 });
  you.look.to(t + 0.3, t + 0.5, { x: 9, y: 2 });
  twice.to(t + 0.4, t + 0.7, { o: 1, s: 1 }, 'out').to(t + 2.4, t + 2.7, { o: 0, s: 0.6 }, 'in');
  wrong.to(t + 0.9, t + 1.15, { o: 1, s: 1 }, 'back').to(t + 2.4, t + 2.7, { o: 0, s: 0.4 }, 'in');
  you.look.to(t + 1.5, t + 1.7, { x: 7, y: 9 });
  you.armR.to(t + 1.6, t + 2.0, { r: 34 }).to(t + 2.2, t + 2.5, { r: 0 });
  second.to(t + 1.6, t + 2.05, down, 'in').to(t + 2.05, t + 2.12, { sy: 0.92 }, 'out').to(t + 2.12, t + 2.35, { sy: 1 }, 'back');

  // ---- He asks what became of the first one, over Ferris as everything.
  t += 3.3;
  you.look.to(t - 0.3, t, { x: 8, y: -4 });
  sdk.look.to(t, t + 0.3, sdk.held(8));
  t = way.call(ask, t, 24);
  t = way.answer(2, told, t, 32, got);

  // It was done: the order is not needed.
  doubt.to(t + 0.2, t + 0.45, { o: 0, s: 0.4 }, 'in');
  good.to(t + 0.5, t + 0.8, { o: 1, s: 1 }, 'back');
  spare.to(t + 0.9, t + 1.2, { o: 1, s: 1 }, 'back');
  sdk.look.to(t + 0.2, t + 0.5, { x: 0, y: 0 });
  you.look.to(t + 0.2, t + 0.5, { x: 0, y: 0 });
  sdk.blink(t + 1.4);
  s.cast = { you, sdk, hand: way.hand, got, second, down, ask, twice, doubt, over: sdk.top, calls: [first, ask], answers: [told] };
  return s;
}
