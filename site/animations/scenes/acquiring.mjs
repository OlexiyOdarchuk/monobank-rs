// Acquiring from the invoice to the refund (guides/acquiring/accept-payment). The gopher
// is the shop, Ferris the SDK in front of him, the phone the buyer's. In order:
//   1 the invoice goes to the bank                       create_invoice
//   2 the payment page comes back, and the buyer gets it page_url
//   3 the buyer pays by card, the money is at the bank
//   4 the bank's event: Ferris checks its seal first     webhook
//   5 the status, asked at any time                      invoice_status
//   6 the refund: the money goes back to the buyer       cancel_invoice
// The strip below has a sign for every step, so the still reads as the whole flow.
import { HOLD, Scene, at, bare, coin, envelope, floor, glass, lines, ln, ok, slip, solid } from '../lib.mjs';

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

export default function acquiring() {
  const s = new Scene({ name: 'acquiring', viewBox: [0, 40, 1112, 530], duration: 18.5 });
  s.add(floor(8, 1104, FLOOR));

  const bk = s.bank(BANK, FLOOR, page(), envelope(), ok(20), coin(24));

  // The buyer's phone; the page opens on its screen.
  const phone = s.part({}, `<rect x="-62" y="-118" width="124" height="236" rx="20" ${ln({ 'stroke-width': 7 })}/><path d="M-14-103H14" ${bare({ 'stroke-width': 6 })}/>`);
  const open = s.part({}, `<rect x="-46" y="-84" width="92" height="176" rx="9" ${ln({ 'stroke-width': 4 })}/><rect x="-34" y="-66" width="68" height="46" rx="6" ${solid('card-chip')}/><path d="M-30 6H30M-30 22H8" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`);
  const button = s.part({ y: 58 }, `<rect x="-32" y="-14" width="64" height="28" rx="9" ${solid('ok')}/><path d="M-9 0l6 7 12-14" fill="none" stroke="var(--on-sign)" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"/>`);
  const press = s.part({ y: 58, o: 0 }, `<rect x="-32" y="-14" width="64" height="28" rx="9" ${solid()}/>`);
  const pay = s.part({ y: -30, o: 0 }, card());
  s.add(at(...PHONE, phone.svg + open.svg + press.svg + button.svg));

  const g = s.gopher(112, FLOOR, 236);
  const f = s.ferris(352, FLOOR, 250, { up: HOLD });
  const hand = [g.paw[0] + 14, g.paw[1] - 10];
  s.add(g.shadowSvg, f.back, g.back);
  const inv = s.part({ x: hand[0], y: hand[1], o: 0 }, invoice());
  const pg = s.part({ x: bk.roof[0], y: bk.roof[1], o: 0 }, page());
  const checked = s.part({ x: 44, y: -30 }, ok());
  const ev = s.part({ x: f.top[0], y: f.top[1] }, envelope() + checked.svg);
  const ask = s.part({ x: hand[0], y: hand[1], o: 0 }, glass(24));
  const undo = s.part({ x: hand[0], y: hand[1], o: 0 }, refund());
  const money = s.part({ x: PHONE[0], y: PHONE[1] - 40, o: 0 }, coin(24));
  s.add(inv, pg, ev, ask, undo, bk.back, money, f.front, g.front, bk.front);
  s.add(at(...PHONE, pay.svg));
  const status = s.mover({ x: bk.roof[0], y: bk.roof[1], o: 0 }, ok(20));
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
  const stepX = (i) => 156 + i * 160;
  s.add(`<path d="M${stepX(0)} ${STRIP}H${stepX(5)}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`);
  const done = signs.map((sign, i) => {
    s.add(at(stepX(i), STRIP, `<circle r="13" ${ln({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`));
    return s.mover({ x: stepX(i), y: STRIP }, `<circle r="36" ${ln()}/>${sign}`);
  });

  // ---- The stage is cleared: the signs shrink to dots, the phone goes dark.
  done.forEach((d, i) => d.to(0.35 + i * 0.03, 0.65 + i * 0.03, { s: 0.3, o: 0 }, 'in'));
  const step = (i, t) => done[i].to(t, t + 0.35, { s: 1, o: 1 }, 'back');
  returned.to(0.35, 0.6, { o: 0, s: 0.4 }, 'in');
  for (const p of [open, button]) p.to(0.35, 0.65, { o: 0 });
  ev.to(0.35, 0.6, { o: 0 });
  checked.set(0.7, { o: 0, s: 0.4 });
  f.claws(0.4, 0.8, 0, 'io');

  // The gopher throws a thing to the bank, over Ferris; it is in at `t` + 1.05.
  const order = (p, t) => {
    p.set(t - 0.3, { x: hand[0] - 40, y: FLOOR - 60, s: 0.4 }).to(t - 0.28, t, { x: hand[0], y: hand[1], s: 1, o: 1 }, 'out');
    g.armR.to(t, t + 0.2, { r: 22 }).to(t + 0.2, t + 0.32, { r: -28 }, 'out').to(t + 0.7, t + 1.0, { r: 0 });
    g.hop(t + 0.22, 20);
    p.to(t, t + 0.2, { x: hand[0] - 10, y: hand[1] + 12, r: -8 }).toss(t + 0.26, t + 0.9, { x: BANK, y: 236, r: 0 }, 118).to(t + 0.9, t + 1.05, { y: 350 }, 'in').set(t + 1.06, { o: 0 });
    bk.land(t + 0.98);
  };

  // ---- 1: the invoice.
  order(inv, 1.15);
  step(0, 1.95);

  // ---- 2: its page comes back and goes on to the buyer.
  let t = bk.send(2.95, 0, pg, [f.top[0], f.top[1] - 12], 60, 0.6);
  f.receive(t);
  pg.to(t, t + 0.1, { y: f.top[1] }, 'out').to(t + 0.1, t + 0.4, { y: f.top[1] - 12 }, 'back');
  f.face.to(t + 0.2, t + 0.5, { x: 26, y: -8 });
  f.pass(t + 0.55);
  t += 0.85; // 4.85
  pg.toss(t, t + 0.85, { x: PHONE[0], y: PHONE[1], s: 1.3 }, 150).to(t + 0.85, t + 1.05, { s: 1.9, o: 0 }, 'out');
  t += 0.85;
  phone.to(t, t + 0.1, { x: 6 }, 'out').to(t + 0.1, t + 0.4, { x: 0 }, 'back');
  open.to(t, t + 0.25, { o: 1 });
  press.to(t, t + 0.25, { o: 1 });
  step(1, t + 0.1);

  // ---- 3: the buyer pays.
  t += 0.75; // 6.45
  pay.set(t, { x: 40, y: 170, r: 18 }).to(t + 0.02, t + 0.5, { x: 0, y: -41, r: 0, o: 1 }, 'out').to(t + 0.95, t + 1.2, { x: 40, y: 170, r: 18, o: 0 }, 'in');
  press.to(t + 0.62, t + 0.7, { s: 0.88 }, 'out').to(t + 0.7, t + 0.85, { s: 1, o: 0 });
  button.to(t + 0.65, t + 0.9, { o: 1 });
  money.set(t + 0.75, { s: 0.6 }).to(t + 0.77, t + 1.0, { o: 1, s: 1, y: PHONE[1] - 150 }, 'out').toss(t + 1.0, t + 1.6, { x: BANK, y: 236 }, 60).to(t + 1.6, t + 1.75, { y: 340 }, 'in').set(t + 1.76, { o: 0 });
  bk.land(t + 1.68);
  step(2, t + 0.8);

  // ---- 4: the bank tells the shop. First the seal.
  t = bk.send(t + 2.3, 1, ev, f.top, 70, 0.65);
  f.receive(t);
  f.face.to(t - 0.5, t - 0.2, { x: 0, y: -14 });
  ev.to(t, t + 0.1, { y: f.top[1] + 13 }, 'out').to(t + 0.1, t + 0.42, { y: f.top[1] }, 'back');
  f.blink(t + 0.25);
  checked.to(t + 0.5, t + 0.8, { o: 1, s: 1 }, 'back');
  step(3, t + 0.55);
  g.look.to(t, t + 0.3, { x: 8, y: -3 });

  // ---- 5: the status.
  t += 1.35;
  order(ask, t);
  t = bk.send(t + 1.6, 2, status, [hand[0] + 10, hand[1] - 14], 90, 0.7);
  status.to(t, t + 0.12, { s: 1.25 }, 'out').to(t + 0.12, t + 0.35, { s: 1 }).to(t + 0.6, t + 0.8, { o: 0, s: 0.4 }, 'in');
  step(4, t);

  // ---- 6: the refund.
  t += 1.1;
  order(undo, t);
  t = bk.send(t + 1.6, 3, returned, [PHONE[0] - 6, PHONE[1] - 160], 70, 0.65);
  returned.to(t, t + 0.12, { y: PHONE[1] - 144 }, 'in');
  phone.to(t + 0.1, t + 0.2, { y: 5 }, 'out').to(t + 0.2, t + 0.5, { y: 0 }, 'back');
  step(5, t + 0.1);
  f.face.to(t, t + 0.3, { x: 0, y: 0 });
  g.look.to(t, t + 0.3, { x: 0, y: 0 });
  s.cast = { g };
  return s;
}
