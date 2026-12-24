// Test mode (guides/acquiring/testing): a client built with Mode::Test (the flask on the
// wall) sends an invoice to the bank as usual, but refuses the split call and the receipt
// call itself, before anything leaves: the bank never sees them. The still shows the
// outcome: the invoice at the bank, the other two stopped at the wall.
import { Scene, brand, at, bank, doc, split, receipt, tick, cross, flask, route, ferris, gopher } from '../lib.mjs';

const ROWS = [160, 290, 420];
const FROM = [470, 290];
const WALL = 640;
const BANK = [1050, 290];
const ARRIVE = [BANK[0] - 130, BANK[1]];

export default function testMode() {
  const s = new Scene({ name: 'test-mode', viewBox: [0, 0, 1200, 520], duration: 8.5 });
  s.defs = brand().symbols;

  s.add(ferris(190, 400, 250) + gopher(385, 408, 200));
  for (const y of ROWS) s.add(route(`M${FROM[0] + 40} ${FROM[1]}Q${WALL - 60} ${y} ${WALL} ${y}`));
  s.add(route(`M${WALL} ${ROWS[0]}Q${WALL + 160} ${ROWS[0]} ${ARRIVE[0] - 50} ${ARRIVE[1] - 20}`));
  s.add(route(`M${WALL + 40} ${ROWS[1]}H${ARRIVE[0] - 50}`, true));
  s.add(route(`M${WALL + 40} ${ROWS[2]}Q${WALL + 160} ${ROWS[2]} ${ARRIVE[0] - 50} ${ARRIVE[1] + 20}`, true));
  // The client's own edge, marked as the test mode.
  s.add(`<path d="M${WALL} 110V470" stroke="var(--ink-lines)" stroke-width="8" stroke-linecap="round"/>`);
  s.add(at(WALL, 62, flask()));
  s.add(at(...BANK, bank()));

  const sent = s.mover({ x: ARRIVE[0], y: ARRIVE[1], s: 0.9 }, doc());
  const ok = s.mover({ x: BANK[0], y: BANK[1] - 110 }, tick());
  const stop = (y) => ({ x: WALL - 50, y, s: 0.9 });
  const refused = [split(), receipt()].map((sign, i) => s.mover(stop(ROWS[i + 1]), sign));
  const no = [1, 2].map((i) => s.mover({ x: WALL, y: ROWS[i] }, cross()));

  for (const p of [sent, ok, ...refused, ...no]) p.to(0.3, 0.5, { o: 0 });

  // The invoice goes through.
  sent.set(0.6, { x: FROM[0], y: FROM[1] }).to(0.61, 0.8, { o: 1 });
  sent.fly(0.9, 1.6, FROM, [WALL - 60, ROWS[0]], [WALL, ROWS[0]]);
  sent.fly(1.6, 2.3, [WALL, ROWS[0]], [WALL + 180, ROWS[0]], ARRIVE);
  ok.to(2.3, 2.5, { o: 1 });

  // The split and the receipt stop at the wall.
  refused.forEach((p, i) => {
    const t = 3.0 + i * 1.6;
    const y = ROWS[i + 1];
    p.set(t, { x: FROM[0], y: FROM[1] }).to(t + 0.01, t + 0.2, { o: 1 });
    p.fly(t + 0.3, t + 1.0, FROM, [WALL - 60, y], [WALL - 50, y]);
    no[i].to(t + 1.0, t + 1.2, { o: 1 });
  });
  return s;
}
