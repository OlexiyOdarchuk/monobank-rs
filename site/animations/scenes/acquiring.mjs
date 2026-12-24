// Acquiring (guides/acquiring/testing, the whole flow): a sequence of messages between your
// shop (Ferris and the gopher), the bank and the buyer's phone, one row each, in order.
// The still shows every row with its sign half way, so it reads as a sequence diagram;
// the animation sends each sign along its row in turn and then shows them all again.
//
// 1 invoice, 2 the page's address back, 3 the buyer sent to the page, 4 the card paid,
// 5 the webhook, 6 invoice_status asked, 7 its answer, 8 the refund, 9 the money back.
import { Scene, brand, at, bank, phone, doc, page, card, tick, ask, refund, coin, head, ferris, gopher } from '../lib.mjs';

const SHOP = 230;
const BANK = 640;
const BUYER = 1020;
const TOP = 220; // the first row
const STEP = 62;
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
  const s = new Scene({ name: 'acquiring', viewBox: [0, 0, 1200, bottom + 20], duration: 13 });
  s.defs = brand().symbols;

  // Who is who, at the top of each line.
  s.add(ferris(SHOP - 70, 150, 170) + gopher(SHOP + 75, 152, 140));
  s.add(at(BANK, 100, bank()));
  s.add(at(BUYER, 92, phone()));
  for (const x of [SHOP, BANK, BUYER]) {
    s.add(`<path d="M${x} ${TOP - 30}V${bottom}" stroke="var(--faint)" stroke-width="3" stroke-dasharray="2 10" stroke-linecap="round"/>`);
  }

  const start = 0.8;
  const each = 1.15;
  rows.forEach(([from, to, sign], i) => {
    const y = TOP + STEP * i;
    const way = Math.sign(to - from);
    s.add(`<path d="M${from + way * 14} ${y}H${to - way * 16}" stroke="var(--ink-lines)" stroke-width="4" stroke-dasharray="1 11" stroke-linecap="round"/>`);
    s.add(at(to - way * 16, y, head(way)));
    // Half way, or, on the row that crosses the bank's line, half way past it.
    const mid = Math.abs(to - from) > BUYER - SHOP - 1 ? (BANK + BUYER) / 2 : (from + to) / 2;
    const m = s.mover({ x: mid, y, s: 0.8 }, sign);
    const t = start + each * i;
    m.to(0.3, 0.5, { o: 0 });
    m.set(t, { x: from, s: 0.8 }).to(t + 0.01, t + 0.15, { o: 1 });
    m.to(t + 0.15, t + 0.95, { x: to });
    m.to(t + 0.95, t + 1.1, { o: 0 });
    // All of them back in place: the still.
    m.set(12.0, { x: mid }).to(12.01, 12.4, { o: 1 });
  });
  return s;
}
