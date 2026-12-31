// Acquiring from the invoice to the refund (guides/acquiring/accept-payment). Your code
// is the shop's code, the SDK stands between it and the bank, the phone the buyer's. Every call and every answer
// goes over the SDK; the buyer has nothing to do with him. In order:
//   1 the invoice goes to the bank                         create_invoice
//   2 the address of the payment page comes back to the
//     gopher, and he sends the buyer there                 page_url
//   3 the buyer pays by card, the money is at the bank
//   4 the bank's event: the SDK checks its seal, your code
//     gets it, and then the bank has its answer            webhook
//   5 the status, asked at any time                        invoice_status
//   6 the refund, only if one is needed: the money goes
//     back to the buyer                                    cancel_invoice
// The strip below has a sign for every step that lights when the step begins, the sixth apart from the others, so the still
// reads as the whole flow.
import { CASTS, READY, Scene, at, bare, coin, envelope, floor, glass, lines, ln, ok, slip, solid } from '../lib.mjs';

const FLOOR = 420;
const BANK = 640;
const PHONE = [972, FLOOR - 121];
const STRIP = 508;

/** The payment page: a field for the card and a button. */
const page = () => `<rect x="-30" y="-43" width="60" height="86" rx="9" ${ln()}/><rect x="-18" y="-29" width="36" height="24" rx="4" ${solid('card-chip')}/><path d="M-14 24H14" ${bare({ 'stroke-width': 11 })}/>`;
const invoice = () => slip(lines(-18, -16, [20]) + at(0, 16, coin(14)));
const back = '<path d="M-8-4H7a11 11 0 0 1 0 22H-10" ';
const refund = () => slip(at(0, -4, `${back}${bare({ 'stroke-width': 5 })}/><path d="M0-14-10-4 0 6" ${bare({ 'stroke-width': 5 })}/>`));
/** The brand card, without its word. */
const card = () =>
  `<rect x="-50" y="-32" width="100" height="64" rx="8" ${solid('card-bg')} stroke="var(--card-edge)" stroke-width="3"/><rect x="-39" y="-15" width="24" height="18" rx="4" ${solid('card-chip')}/><path d="M20-10q6 10 0 20M30-14q8 14 0 28" fill="none" stroke="var(--card-fg)" stroke-opacity=".6" stroke-width="4" stroke-linecap="round"/>`;

export default function acquiring(cast = CASTS.rust) {
  const s = new Scene({ name: 'acquiring', viewBox: [0, 40, 1112, 530], duration: 32 });
  s.add(floor(8, 1104, FLOOR));

  const bk = s.bank(BANK, FLOOR, page(), envelope(), ok(20), coin(24));

  // The buyer's phone; the page opens on its screen.
  const phone = s.part({}, `<rect x="-62" y="-118" width="124" height="236" rx="20" ${ln({ 'stroke-width': 7 })}/><path d="M-14-103H14" ${bare({ 'stroke-width': 6 })}/>`);
  const open = s.part({}, `<rect x="-46" y="-84" width="92" height="176" rx="9" ${ln({ 'stroke-width': 4 })}/><rect x="-34" y="-66" width="68" height="46" rx="6" ${solid('card-chip')}/><path d="M-30 6H30M-30 22H8" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`);
  const button = s.part({ y: 58, o: 0 }, `<rect x="-32" y="-14" width="64" height="28" rx="9" ${solid('ok')}/><path d="M-9 0l6 7 12-14" fill="none" stroke="var(--on-sign)" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"/>`);
  const press = s.part({ y: 58, o: 0 }, `<rect x="-32" y="-14" width="64" height="28" rx="9" ${solid()}/>`);
  // Paid, and then not any more: the money is back.
  const repaid = s.part({ y: 58 }, `<rect x="-32" y="-14" width="64" height="28" rx="9" ${solid()}/><path d="M-11-3H6a5 5 0 0 1 0 10H-4M-6-8-11-3-6 2" fill="none" stroke="var(--raised)" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/>`);
  const pay = s.part({ y: -30, o: 0 }, card());
  s.add(at(...PHONE, phone.svg + open.svg + press.svg + button.svg + repaid.svg));

  const you = s.you(cast, 112, FLOOR, 236);
  const sdk = s.sdk(cast, 352, FLOOR, 250);
  const way = s.way({ you, sdk, bk, bankX: BANK });
  const { hand } = way;
  s.add(you.shadowSvg, sdk.shadowSvg, sdk.back, you.back);
  const inv = s.part({ x: hand[0], y: hand[1], o: 0 }, invoice());
  const pg = s.part({ x: hand[0], y: hand[1], o: 0 }, page());
  const checked = s.part({ x: 44, y: -30 }, ok());
  const ev = s.part({ x: hand[0], y: hand[1], o: 0 }, envelope() + checked.svg);
  const ask = s.part({ x: hand[0], y: hand[1], o: 0 }, glass(24));
  const undo = s.part({ x: hand[0], y: hand[1], o: 0 }, refund());
  const money = s.part({ x: PHONE[0], y: PHONE[1] - 40, o: 0 }, coin(24));
  s.add(inv, pg, ev, ask, undo, bk.back, money, sdk.front, you.front, bk.front);
  s.add(at(...PHONE, pay.svg));
  const status = s.mover({ x: hand[0], y: hand[1], o: 0 }, ok(20));
  const heard = s.mover({ x: bk.sign[0], y: bk.sign[1], o: 0 }, ok(17));
  const returned = s.mover({ x: PHONE[0] - 6, y: PHONE[1] - 144 }, coin(24));

  // The steps: a sign each, on one line.
  const signs = [
    at(0, 0, invoice(), ' scale(.52)'),
    at(0, 0, page(), ' scale(.54)'),
    at(0, 0, card(), ' scale(.5)'),
    at(0, 0, envelope(), ' scale(.6)'),
    at(-3, -3, glass(24), ' scale(.6)'),
    at(2, -7, `${back}${bare({ 'stroke-width': 5 })}/><path d="M0-14-10-4 0 6" ${bare({ 'stroke-width': 5 })}/>`, ' scale(.95)'),
  ];
  // The sixth is not a part of every payment: it stands apart, on a dashed line.
  const stepX = (i) => (i < 5 ? 112 + i * 160 : 984);
  s.add(`<path d="M${stepX(0)} ${STRIP}H${stepX(4)}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/><path d="M${stepX(4) + 52} ${STRIP}H${stepX(5) - 48}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4, 'stroke-dasharray': '3 15' })}/>`);
  const done = signs.map((sign, i) => {
    s.add(at(stepX(i), STRIP, `<circle r="13" ${ln({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`));
    return s.mover({ x: stepX(i), y: STRIP }, `<circle r="36" ${ln()}/>${sign}`);
  });

  s.clear(done, { s: 0.3, o: 0 });
  s.clear([checked], { o: 0, s: 0.4 });
  s.clear([returned, open, repaid]);
  const step = (i, t) => done[i].to(t, t + 0.35, { s: 1, o: 1 }, 'back');

  // ---- 1: the invoice.
  step(0, READY - 0.2);
  let t = way.call(inv, READY, 32); // 4.35

  // ---- 2: the address of its page comes back, and your code sends the buyer there.
  step(1, t + 0.1);
  t = way.answer(0, pg, t + 0.1, 30);
  t += 0.55;
  way.swing(pg, t);
  you.look.to(t - 0.2, t, { x: 8, y: -6 });
  pg.toss(t + 0.26, t + 1.25, { x: PHONE[0], y: PHONE[1], r: 0, s: 1.3 }, 190, 14).to(t + 1.25, t + 1.45, { s: 1.9, o: 0 }, 'out');
  t += 1.25;
  phone.to(t, t + 0.1, { x: 6 }, 'out').to(t + 0.1, t + 0.4, { x: 0 }, 'back');
  open.to(t, t + 0.25, { o: 1 });
  press.to(t, t + 0.25, { o: 1 });

  // ---- 3: the buyer pays.
  t += 0.7;
  step(2, t);
  pay.set(t, { x: 40, y: 170, r: 18 }).to(t + 0.02, t + 0.5, { x: 0, y: -41, r: 0, o: 1 }, 'out').to(t + 0.95, t + 1.2, { x: 40, y: 170, r: 18, o: 0 }, 'in');
  press.to(t + 0.62, t + 0.7, { s: 0.88 }, 'out').to(t + 0.7, t + 0.85, { s: 1, o: 0 });
  button.to(t + 0.65, t + 0.9, { o: 1 });
  t += 1.1;
  money.set(t, { s: 0.6 }).to(t + 0.02, t + 0.25, { o: 1, s: 1, y: PHONE[1] - 150 }, 'out').toss(t + 0.25, t + 0.85, { x: BANK, y: 236 }, 60).to(t + 0.85, t + 1.0, { y: 340 }, 'in').set(t + 1.01, { o: 0 });
  bk.land(t + 0.93);

  // ---- 4: the bank tells the shop: first the seal, then your code, then the answer.
  step(3, t + 1.6);
  t = way.arrive(1, ev, t + 1.6);
  sdk.look.to(t - 0.5, t - 0.2, sdk.held(14));
  sdk.blink(t + 0.35);
  checked.to(t + 0.6, t + 0.9, { o: 1, s: 1 }, 'back');
  t = way.handOn(ev, t + 1.3);
  ev.to(t + 0.7, t + 0.95, { o: 0, s: 0.5 }, 'in');
  you.hop(t + 1.0, 16);
  t += 1.6;
  const from = sdk.beside(60, 20);
  sdk.wave(t, 1);
  heard.set(t, { x: from[0], y: from[1], o: 1 }).toss(t + 0.02, t + 0.6, { x: bk.sign[0], y: bk.sign[1] }, 50).to(t + 1.2, t + 1.4, { o: 0, s: 0.4 }, 'in');
  heard.set(t + 1.42, { s: 1 });

  // ---- 5: the status, and its answer.
  step(4, t + 1.3);
  t = way.call(ask, t + 1.5, 24);
  t = way.answer(2, status, t, 20);
  status.to(t + 0.7, t + 0.9, { o: 0, s: 0.4 }, 'in');

  // ---- 6: the refund, after a while.
  step(5, t + 1.2);
  t = way.call(undo, t + 1.4, 32);
  t = bk.send(t, 3, returned, [PHONE[0] - 6, PHONE[1] - 160], 70, 0.65);
  returned.to(t, t + 0.12, { y: PHONE[1] - 144 }, 'in');
  phone.to(t + 0.1, t + 0.2, { y: 5 }, 'out').to(t + 0.2, t + 0.5, { y: 0 }, 'back');
  button.to(t + 0.2, t + 0.45, { o: 0 });
  repaid.to(t + 0.2, t + 0.45, { o: 1 });
  sdk.look.to(t, t + 0.3, { x: 0, y: 0 });
  you.look.to(t, t + 0.3, { x: 0, y: 0 });
  sdk.blink(t + 1);
  s.cast = { you, sdk, ev, checked, heard, hand, over: sdk.top, calls: [inv, ask, undo], answers: [pg, status], done, pay, button, repaid, returned };
  return s;
}
