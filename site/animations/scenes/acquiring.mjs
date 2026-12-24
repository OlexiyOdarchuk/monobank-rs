// Acquiring (guides/acquiring/testing, the whole flow): a sequence of messages between your
// shop (Ferris and the gopher), the bank and the buyer's phone, one row each, in order.
// The still shows every row with its sign half way, so it reads as a sequence diagram;
// the animation sends each sign along its row in turn and then shows them all again.
//
// 1 invoice, 2 the page's address back, 3 the buyer sent to the page, 4 the card paid,
// 5 the webhook, 6 invoice_status asked, 7 its answer, 8 the refund, 9 the money back.
import { Scene, brand, at, bank, phone, doc, page, card, tick, ask, refund, coin, head, ferris, gopher } from '../lib.mjs';

// Narrower than the other scenes, with thicker lines and bigger signs: it has nine rows,
// and on a phone (about 360 px) the arrows must stay over 2 px and the signs over 20 px.
const SHOP = 190;
const BANK = 560;
const BUYER = 920;
const WIDTH = 1040;
const TOP = 236; // the first row
const STEP = 70;
const SIGN = 1.05;
const rows = [
  [SHOP, BANK, doc()],
  [BANK, SHOP, page()],
  [SHOP, BUYER, page()],
  [BUYER, BANK, card()],
  [BANK, SHOP, card('seal')],
  [SHOP, BANK, ask()],
  [BANK, SHOP, tick()],
  [SHOP, BANK, refund()],
  [BANK, BUYER, coin()],
];

export default function acquiring() {
  const bottom = TOP + STEP * (rows.length - 1) + 40;
  const s = new Scene({ name: 'acquiring', viewBox: [0, 0, WIDTH, bottom + 20], duration: 13 });
  s.defs = brand().symbols;

  // Who is who, at the top of each line.
  s.add(ferris(SHOP - 78, 160, 190) + gopher(SHOP + 82, 162, 160));
  s.add(at(BANK, 105, bank()));
  s.add(at(BUYER, 97, phone()));
  for (const x of [SHOP, BANK, BUYER]) {
    s.add(`<path d="M${x} ${TOP - 30}V${bottom}" stroke="var(--faint)" stroke-width="4" stroke-dasharray="2 12" stroke-linecap="round"/>`);
  }

  const start = 0.8;
  const each = 1.15;
  rows.forEach(([from, to, sign], i) => {
    const y = TOP + STEP * i;
    const way = Math.sign(to - from);
    s.add(`<path d="M${from + way * 14} ${y}H${to - way * 18}" stroke="var(--ink-lines)" stroke-width="7" stroke-dasharray="1 14" stroke-linecap="round"/>`);
    s.add(at(to - way * 18, y, head(way, 7)));
    // Half way, or, on the row that crosses the bank's line, half way past it.
    const mid = Math.abs(to - from) > BUYER - SHOP - 1 ? (BANK + BUYER) / 2 : (from + to) / 2;
    const m = s.mover({ x: mid, y, s: SIGN }, sign);
    const t = start + each * i;
    m.to(0.3, 0.5, { o: 0 });
    m.set(t, { x: from, s: SIGN }).to(t + 0.01, t + 0.15, { o: 1 });
    m.to(t + 0.15, t + 0.95, { x: to });
    m.to(t + 0.95, t + 1.1, { o: 0 });
    // All of them back in place: the still.
    m.set(12.0, { x: mid }).to(12.01, 12.4, { o: 1 });
  });
  return s;
}
