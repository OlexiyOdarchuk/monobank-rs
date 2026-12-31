// Redeliveries of the personal API (guides/personal/webhooks). The bank waits 5 s for the
// answer; without one it sends the event again after 60 s and once more 600 s after that.
// Here the first two answers are lost, so the same event comes three times. Every time
// Ferris checks the signature first and then looks the event up in his book:
//   not there: he writes it down faintly (a claim), and the gopher, your code, gets it; the
//     line is solid only when the gopher is done, for a failure would take it out again;
//   there: it goes into the basket, and only the answer is sent.
// The line below is the bank's time, to scale: 0, 60 and 660 s; one turn of the clock is a
// minute. The still is the outcome: three deliveries, one line in the book, one event
// handled.
import { CASTS, READY, Scene, at, bare, dial, envelope, floor, hand, ln, ok, screen, solid } from '../lib.mjs';

const FLOOR = 414;
const BOOK = [506, 268];
const BASKET = 648;
const APP = [1000, 318];
const TIME = 510;
const START = 132;
const second = (sec) => START + (sec / 660) * 900;

export default function dedup(cast = CASTS.rust) {
  const s = new Scene({ name: 'dedup', viewBox: [0, 84, 1112, 474], duration: 25 });
  s.add(floor(8, 1104, FLOOR));

  const event = envelope();
  const bk = s.bank(92, FLOOR, event, event, event);
  s.add(bk.back, bk.front);

  // The book of handled events, on its stand.
  s.add(
    at(BOOK[0], BOOK[1],
      `<path d="M0 40V${FLOOR - BOOK[1]}M-34 ${FLOOR - BOOK[1]}H34" ${bare({ 'stroke-width': 7 })}/>` +
      `<path d="M0-40C-18-50-46-52-72-46V40C-46 34-18 36 0 46 18 36 46 34 72 40V-46C46-52 18-50 0-40Z" ${ln()}/><path d="M0-40V46" ${bare({ 'stroke-width': 4 })}/>` +
      `<path d="M-58 0q24-5 44 1M-58 20q24-5 44 1M14-19q20-6 44-1M14 1q20-6 44-1M14 21q20-6 44-1" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`),
  );
  const line = s.part({ x: -58 }, `<path d="M4 0q20-4 40 1" fill="none" stroke="var(--ink-lines)" stroke-width="9" stroke-linecap="round"/>`);
  const found = s.part({ o: 0 }, `<rect x="-68" y="-36" width="62" height="29" rx="8" fill="none" stroke="var(--card-chip)" stroke-width="7"/>`);
  s.add(at(BOOK[0], BOOK[1] - 21, line.svg), at(...BOOK, found.svg));

  // The program, on a leg of its own.
  const app = s.part({}, screen() + `<circle cx="-58" cy="-43" r="6" ${solid('ok')}/>`);
  s.add(at(APP[0], FLOOR, `<path d="M0 0V-46M-40 0H40" ${bare({ 'stroke-width': 7 })}/>`), at(...APP, app.svg));

  const sdk = s.sdk(cast, 306, FLOOR, 250);
  const you = s.you(cast, 816, FLOOR, 232);
  s.add(you.shadowSvg, sdk.shadowSvg, sdk.back, you.back);
  const rest = [
    { x: APP[0], y: APP[1] + 13, s: 0.9 },
    { x: BASKET - 14, y: FLOOR - 88, r: -16, s: 0.9 },
    { x: BASKET + 12, y: FLOOR - 98, r: 12, s: 0.9 },
  ];
  const checks = rest.map(() => s.part({ x: 44, y: -30, o: 0, s: 0.4 }, ok()));
  const events = rest.map((r, i) => s.part(r, event + checks[i].svg));
  s.add(...events, sdk.front, you.front);
  // The basket is in front of what fell into it.
  const basket = s.part({}, `<path d="M-52-72H52L40 0H-40Z" ${ln()}/><path d="M-22-54l4 38M22-54l-4 38M0-54v38" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`);
  s.add(at(BASKET, FLOOR, basket.svg));

  const handled = s.mover({ x: APP[0] + 72, y: APP[1] - 52 }, ok());
  const answered = s.mover({ x: bk.sign[0], y: bk.sign[1] }, ok(18));
  const from = sdk.beside(-70, 20);
  const answer = s.mover({ x: from[0], y: from[1], o: 0 }, ok(17));
  const loss = s.loss(196, 180);

  // The bank's time.
  s.add(`<path d="M${START} ${TIME}H${second(660)}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`);
  const tries = [0, 60, 660].map((sec) => {
    s.add(`<circle cx="${second(sec)}" cy="${TIME}" r="13" ${ln({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`);
    return s.mover({ x: second(sec), y: TIME }, `<circle r="13" ${solid()}/><circle r="5" ${solid('card-chip')}/>`);
  });
  const now = s.mover({ x: second(660), y: TIME - 24 }, `<path d="M0 0-10-15H10Z" ${solid()} stroke="var(--ink-lines)" stroke-width="4" stroke-linejoin="round"/>`);
  s.add(at(62, TIME, dial(32)));
  const minute = s.part({}, hand(32));
  s.add(at(62, TIME, minute.svg));

  s.clear([handled, answered], { s: 0.4, o: 0 });
  s.clear([...events, ...tries]);
  s.clear([line], { sx: 0, o: 0 });
  now.set(0.45, { x: second(0) });

  // The event comes at `t` and lies in the book's light at the time returned.
  const deliver = (i, t) => {
    tries[i].set(t, { s: 1.5 }).to(t + 0.02, t + 0.25, { o: 1, s: 1 }, 'out');
    const e = events[i];
    const caught = bk.send(t, i, e, sdk.top, 78, 0.6);
    sdk.receive(caught);
    e.to(caught, caught + 0.1, { y: sdk.top[1] + 13 }, 'out').to(caught + 0.1, caught + 0.42, { y: sdk.top[1] }, 'back');
    // First the signature, every time.
    checks[i].to(caught + 0.4, caught + 0.65, { o: 1, s: 1 }, 'back');
    const leaves = caught + (i ? 0.85 : 1.1);
    sdk.pass(leaves - 0.3);
    e.toss(leaves, leaves + 0.45, { x: BOOK[0] - 30, y: BOOK[1] - 86, r: -6 }, 60);
    e.to(leaves + 0.45, leaves + 0.6, { y: BOOK[1] - 80 }, 'out');
    checks[i].to(leaves + 0.5, leaves + 0.7, { o: 0, s: 0.4 }, 'in');
    return leaves + 0.6;
  };
  // The answer goes back; `lost` ones do not arrive.
  const reply = (t, lost) => {
    sdk.wave(t, -1);
    answer.set(t, { x: from[0], y: from[1], o: 1, s: 1, r: 0 });
    if (!lost) {
      answer.toss(t + 0.02, t + 0.6, { x: bk.sign[0], y: bk.sign[1] }, 60).set(t + 0.6, { o: 0 });
      answered.set(t + 0.6, { o: 1, s: 1.3 }).to(t + 0.62, t + 0.9, { s: 1 });
      return;
    }
    answer.to(t + 0.02, t + 0.35, { x: 196, y: 180 }, 'out').set(t + 0.65, { o: 0 });
    loss.strike(t + 0.45);
  };

  // ---- 0 s: new. A line in the book, and the gopher gets it.
  let t = deliver(0, READY);
  // Only a claim so far.
  line.set(t - 0.01, { o: 0.4 }).to(t, t + 0.45, { sx: 1 });
  // Over the basket and beside it, so that nobody takes it for the place where it goes.
  const held = [Math.max(you.pawL[0] - 26, 730), Math.min(you.pawL[1] + 2, 314)];
  events[0].to(t + 0.45, t + 0.55, { y: BOOK[1] - 72 }).toss(t + 0.6, t + 1.15, { x: held[0], y: held[1], r: 4 }, 70);
  you.look.to(t - 0.2, t + 0.1, { x: -7, y: -2 });
  you.armL.to(t + 0.7, t + 1.0, { r: 24 });
  you.hop(t + 1.45, 20);
  events[0].to(t + 1.2, t + 1.45, { y: held[1] + 12 }).toss(t + 1.5, t + 1.95, { x: APP[0], y: APP[1] + 13, r: 0, s: 0.9 }, 70);
  you.look.to(t + 1.4, t + 1.7, { x: 6, y: 0 });
  you.armL.to(t + 1.5, t + 1.8, { r: 0 });
  app.to(t + 1.95, t + 2.05, { y: 6 }, 'out').to(t + 2.05, t + 2.35, { y: 0 }, 'back');
  handled.to(t + 2.05, t + 2.35, { o: 1, s: 1 }, 'back');
  // Your code is done: now it is remembered.
  you.look.to(t + 2.4, t + 2.6, { x: -7, y: -2 });
  sdk.look.to(t + 2.3, t + 2.6, { x: 24, y: -4 }).to(t + 3.1, t + 3.4, { x: 0, y: 0 });
  line.to(t + 2.6, t + 2.85, { o: 1, s: 1.12 }, 'out').to(t + 2.85, t + 3.1, { s: 1 });
  // But the bank does not hear of it.
  reply(t + 3.4, true);
  t += 5.5;

  // ---- 60 s, then 600 s more: known. It goes no further.
  for (const [i, sec, wait] of [[1, 60, 0.7], [2, 660, 1.9]]) {
    now.to(t, t + wait, { x: second(sec) });
    const turns = i === 1 ? 1 : 10;
    minute.to(t, t + wait, { r: 360 * turns }).set(t + wait, { r: 0 });
    t = deliver(i, t + wait - 0.1);
    sdk.look.to(t - 0.3, t, { x: 24, y: -4 });
    found.to(t, t + 0.12, { o: 1 }).to(t + 0.7, t + 0.9, { o: 0 });
    events[i].to(t + 0.35, t + 0.45, { y: BOOK[1] - 86 }).toss(t + 0.45, t + 0.95, { ...rest[i], s: 0.9 }, 40);
    basket.to(t + 0.93, t + 1.02, { sy: 0.92 }, 'out').to(t + 1.02, t + 1.3, { sy: 1 }, 'back');
    reply(t + 1.4, i === 1);
    sdk.look.to(t + 0.9, t + 1.2, { x: 0, y: 0 });
    t += i === 1 ? 3.5 : 2.4;
  }
  sdk.blink(t - 0.3);
  you.look.to(t - 0.3, t, { x: 0, y: 0 });
  s.cast = { you, sdk, held, line, handled, answered, loss, events };
  return s;
}
