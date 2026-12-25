// The relay (guides/personal/webhook-relay): the bank sends one event, the receiver checks
// it (Ferris catches it, the gopher sends it on) and passes it on to every target whose filter matches. Two events of two kinds (a
// dot and a triangle) show the filters: the first target has none and gets both, the
// others get only their kind. The still is the outcome: who got what.
import { Scene, brand, at, bank, app, card, gate, tick, cross, route, ferris, gopher } from '../lib.mjs';

const BANK = [120, 300];
// Ferris catches the card and checks it, then passes it to the gopher, who sends it on.
const CATCH = [385, 262];
const THROW = [585, 282];
const ROWS = [110, 300, 490];
const GATE_X = 800;
const APP_X = 1070;
// Each target's filter: none, the dot, the triangle.
const FILTERS = [null, 'dot', 'tri'];
// A delivered card lands in its target's window; the first target gets two, side by side.
const stackAt = (row, n) => [row === 0 ? APP_X - 32 + n * 64 : APP_X, ROWS[row] + 13];

export default function relay() {
  const s = new Scene({ name: 'relay', viewBox: [0, 0, 1200, 600], duration: 11 });
  s.defs = brand().symbols;

  // The routes: bank to the receiver, the receiver to each target through its filter.
  s.add(route(`M${BANK[0] + 70} ${BANK[1] - 40}Q260 110 ${CATCH[0] - 50} ${CATCH[1] - 40}`));
  for (const y of ROWS) s.add(route(`M${THROW[0] + 60} ${THROW[1]}Q690 ${y} ${APP_X - 80} ${y}`));
  s.add(at(...BANK, bank()));
  s.add(ferris(375, 470, 250) + gopher(560, 478, 210));
  ROWS.forEach((y, i) => {
    s.add(at(APP_X, y, app(true)));
    if (FILTERS[i]) s.add(at(GATE_X, y - 4, gate(FILTERS[i])));
  });

  const check = s.mover({ x: CATCH[0], y: 150 }, tick());
  check.to(0.3, 0.5, { o: 0 });

  const events = [
    { kind: 'dot', t: 0.7 },
    { kind: 'tri', t: 5.3 },
  ];
  // The order in which each target's stack fills: target 0 gets both.
  const slot = [0, 0, 0];
  events.forEach(({ kind, t }, e) => {
    // From the bank to the receiver.
    const c = s.mover({ x: BANK[0], y: BANK[1] - 50, o: 0, s: 0.6 }, card(kind));
    c.to(t, t + 0.2, { o: 1, s: 1 });
    c.fly(t + 0.3, t + 1.2, [BANK[0], BANK[1] - 50], [260, 80], CATCH);
    // Checked: the tick shows until the copies have left.
    check.to(t + 1.3, t + 1.5, { o: 1 });
    // Ferris hands it to the gopher.
    c.fly(t + 1.5, t + 1.9, CATCH, [485, 200], THROW);
    c.set(t + 1.95, { o: 0 }).set(t + 2.0, { x: BANK[0], y: BANK[1] - 50, s: 0.6 });

    FILTERS.forEach((filter, row) => {
      const y = ROWS[row];
      const passes = !filter || filter === kind;
      const end = passes ? stackAt(row, slot[row]++) : [GATE_X - 70, y - 4];
      const rest = passes ? { x: end[0], y: end[1], s: 0.55 } : { x: end[0], y: end[1], o: 0, s: 0.8 };
      const copy = s.mover(rest, card(kind));
      // Hidden until it leaves (the delivered one fades out first, so the loop starts empty).
      if (passes) copy.to(0.3, 0.5, { o: 0 });
      copy.set(t + 1.95, { x: THROW[0], y: THROW[1], s: 1, o: 1 });
      if (passes) {
        copy.fly(t + 2.05, t + 3.2, THROW, [690, y], end, { s: 0.55 });
      } else {
        copy.fly(t + 2.05, t + 2.95, THROW, [680, y], end, { s: 0.8 });
        copy.to(t + 3.1, t + 3.5, { o: 0 });
        const no = s.mover({ x: GATE_X, y: y - 70, o: 0, s: 0.6 }, cross());
        no.to(t + 2.95, t + 3.15, { o: 1, s: 1 }).to(t + 4.1, t + 4.3, { o: 0, s: 0.6 });
      }
    });
    if (e === 0) check.to(t + 3.8, t + 4.0, { o: 0 });
  });
  return s;
}
