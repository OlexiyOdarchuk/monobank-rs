// The relay (guides/personal/webhook-relay). The bank sends one event, once. Ferris checks
// its signature, and the gopher puts a copy on the line of every target:
//   the first has no filter and gets it at once;
//   the second lets through circles only, and this event is a triangle: it stops there;
//   the third lets it through, but its program is down: the copy waits in the queue, is
//   sent again after 60 s (one turn of the clock) and is taken.
// The bank gets its answer before any of that: it never waits for the targets.
// The still is the outcome.
import { Scene, at, bare, dial, envelope, floor, hand, ln, no, ok, screen, solid } from '../lib.mjs';

const FLOOR = 484;
const BANK = 92;
const ROWS = [84, 249, 414];
const FORK = 648; // where the line splits
const PLATE = 736;
const TRAY = 850;
const APP = 1000;

const TRI = (x, y, k = 1, color = 'card-fg') => `<path d="M${x} ${y - 9 * k}l${10 * k} ${17 * k}h${-20 * k}Z" fill="var(--${color})" stroke="var(--${color})" stroke-width="3" stroke-linejoin="round"/>`;

/** A filter: a plate with the shape it lets through cut out. */
const plate = (inside) => `<rect x="-27" y="-52" width="54" height="104" rx="10" ${ln()}/>${inside}`;

export default function relay() {
  const s = new Scene({ name: 'relay', viewBox: [0, 0, 1112, 520], duration: 14 });
  s.add(floor(20, 590, FLOOR));

  // The lines to the targets start at the gopher's paw: one trunk, three branches.
  s.add(
    `<path d="M568 ${ROWS[2]}H${APP - 80}M${FORK - 26} ${ROWS[2]}q26 0 26-26V${ROWS[0] + 26}q0-26 26-26H${APP - 80}M${FORK} ${ROWS[1]}H${APP - 80}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`,
  );

  // The three programs. The third is down first: a dashed ghost of itself.
  const apps = ROWS.map((y, i) => {
    const up = s.part({}, `<g>${screen()}</g>`);
    const lamp = s.part({}, `<circle cx="-58" cy="-43" r="6" ${solid('ok')}/>`);
    const p = s.part({}, up.svg + lamp.svg);
    if (i === 2) {
      const down = s.part({ o: 0 }, `<rect x="-78" y="-56" width="156" height="112" rx="12" ${ln({ stroke: 'var(--faint)', 'stroke-dasharray': '10 12' })}/><circle cx="-58" cy="-40" r="7" ${solid('no')}/>`);
      p.svg = p.svg.replace(up.svg + lamp.svg, down.svg + up.svg + lamp.svg);
      Object.assign(p, { up, lamp, down });
    }
    s.add(at(APP, y, p.svg));
    return p;
  });

  // The queue of the third target: a tray, and the clock that says when to try again.
  s.add(at(TRAY, ROWS[2], `<path d="M-54 22V44H54V22" ${bare()}/>`));
  const clock = s.part({}, dial(26));
  const minute = s.part({}, hand(26));
  s.add(at(TRAY, ROWS[2] - 74, clock.svg + minute.svg));

  const event = envelope(TRI(26, -12));
  const bk = s.bank(BANK, FLOOR, event);
  const checked = s.part({ x: 44, y: -30, o: 0, s: 0.4 }, ok());
  const ev = s.part({ x: bk.roof[0], y: bk.roof[1], o: 0 }, event + checked.svg);
  s.add(bk.back, bk.front);

  const f = s.ferris(312, FLOOR, 262);
  const g = s.gopher(508, FLOOR, 238);
  const top = f.top;
  s.add(g.shadowSvg, f.back, g.back);
  const copies = ROWS.map((y, i) => {
    const rest = [{ x: APP, y: y + 13, s: 0.9 }, { x: PLATE - 76, y: ROWS[1] + 32, r: -14 }, { x: APP, y: y + 13, s: 0.9 }][i];
    return s.part(rest, event);
  });
  s.add(...copies, ev, f.front, g.front);

  // The plates are over the copies: a copy that passes goes through behind them.
  const p2 = s.part({}, plate(`<circle r="13" ${solid()}/>`));
  const p3 = s.part({}, plate(TRI(0, 1, 1.45, 'ink-lines')));
  s.add(at(PLATE, ROWS[1], p2.svg), at(PLATE, ROWS[2], p3.svg));
  const signs = [
    s.mover({ x: APP + 70, y: ROWS[0] - 52 }, ok()),
    s.mover({ x: PLATE + 22, y: ROWS[1] - 50 }, no()),
    s.mover({ x: APP + 70, y: ROWS[2] - 52 }, ok()),
  ];
  const answer = s.mover({ x: top[0], y: top[1], o: 0, s: 0.8 }, ok(17));
  const answered = s.mover({ x: bk.sign[0], y: bk.sign[1] }, ok(18));
  const down = s.mover({ x: APP - 78, y: ROWS[2], o: 0, s: 0.4 }, no());

  // ---- 0.4: the stage is cleared, and the third program goes down.
  for (const p of [...signs, answered]) p.to(0.35, 0.6, { s: 0.4, o: 0 }, 'in');
  for (const p of copies) p.to(0.35, 0.6, { o: 0 });
  apps[2].up.to(0.5, 0.8, { o: 0 });
  apps[2].lamp.to(0.5, 0.8, { o: 0 });
  apps[2].down.to(0.5, 0.8, { o: 1 });

  // ---- 1.0: the bank throws one event.
  bk.send(0.85, 0, ev, top, 74, 0.7);
  f.face.to(1.0, 1.3, { x: -22, y: -10 }).to(2.0, 2.2, { x: 0, y: -18 });
  f.receive(2.0);
  ev.to(2.0, 2.1, { y: top[1] + 14 }, 'out').to(2.1, 2.42, { y: top[1] }, 'back');

  // ---- 2.6: the signature holds. The bank is answered; the targets come later.
  f.blink(2.3);
  checked.to(2.55, 2.85, { o: 1, s: 1 }, 'back').to(4.5, 4.55, { o: 0, s: 0.4 });

  // ---- 3.4: Ferris hands it to the gopher.
  g.look.to(1.9, 2.2, { x: -8, y: -4 });
  g.armL.to(3.2, 3.5, { r: 26 }).to(4.3, 4.6, { r: 0 });
  f.pass(3.2);
  ev.to(3.2, 3.4, { y: top[1] + 14 }).toss(3.5, 4.0, { x: 570, y: ROWS[2] - 14, r: 8 }, 70);
  f.face.to(3.5, 3.8, { x: 26, y: -10 });
  g.hop(3.6, 16);
  g.armR.to(3.5, 3.8, { r: -30 }).to(4.0, 4.1, { r: 10 }, 'out').to(4.6, 4.9, { r: 0 });
  g.look.to(3.5, 3.8, { x: 8, y: -6 });
  // ... the answer to the bank leaves at once
  answer.set(4.0, { o: 1, x: top[0] - 90, y: top[1] + 40 }).toss(4.05, 4.75, { x: bk.sign[0], y: bk.sign[1], s: 1 }, 70);
  answer.set(4.8, { o: 0, x: top[0], y: top[1], s: 0.8 });
  answered.set(4.75, { o: 1, s: 1.25 }).to(4.77, 5.0, { s: 1 });

  // ---- 4.0: one event becomes three copies.
  ev.to(4.1, 4.4, { x: FORK - 8, y: ROWS[2], r: 0 }).set(4.45, { o: 0 }).set(4.56, { x: bk.roof[0], y: bk.roof[1] });
  for (const c of copies) c.set(4.43, { x: FORK - 8, y: ROWS[2], s: 1, r: 0, o: 1 });
  copies[1].to(4.45, 5.0, { x: FORK, y: ROWS[1] }, 'io');
  copies[0].to(4.45, 5.05, { x: FORK, y: ROWS[0] + 26 }, 'in').to(5.05, 5.15, { x: FORK + 20, y: ROWS[0] }, 'lin');
  // The first: nothing in the way.
  copies[0].to(5.15, 5.65, { x: APP, y: ROWS[0] + 13, s: 0.9 }, 'out');
  apps[0].to(5.35, 5.45, { x: 7 }, 'out').to(5.45, 5.75, { x: 0 }, 'back');
  signs[0].to(5.5, 5.8, { o: 1, s: 1 }, 'back');

  // ---- 5.9: the second: the shapes do not match.
  copies[1].to(5.9, 6.2, { x: PLATE - 74 }, 'in').to(6.2, 6.5, { x: PLATE - 98, r: -8 }, 'out').to(6.5, 6.8, { x: PLATE - 76, y: ROWS[1] + 32, r: -14 }, 'in');
  p2.to(6.18, 6.26, { x: 6 }, 'out').to(6.26, 6.6, { x: 0 }, 'back');
  signs[1].to(6.25, 6.55, { o: 1, s: 1 }, 'back');

  // ---- 7.0: the third: the filter lets it through, the program does not answer.
  copies[2].to(7.0, 7.9, { x: APP - 126 }, 'io').to(7.9, 8.4, { x: TRAY, y: ROWS[2] + 10 }, 'out');
  apps[2].to(7.85, 7.95, { x: 5 }, 'out').to(7.95, 8.2, { x: 0 }, 'back');
  down.to(7.85, 8.15, { o: 1, s: 1 }, 'back').to(9.9, 10.1, { o: 0, s: 0.4 }, 'in');

  // ---- 8.6: it waits a minute, the program comes back, it is sent again.
  clock.to(8.4, 8.6, { s: 1.15 }, 'out').to(10.4, 10.7, { s: 1 });
  minute.to(8.4, 8.6, { s: 1.15 }, 'out').to(8.6, 10.4, { r: 360 }).to(10.4, 10.7, { s: 1 }).set(10.75, { r: 0 });
  apps[2].up.to(9.9, 10.2, { o: 1 });
  apps[2].lamp.to(9.9, 10.2, { o: 1 });
  apps[2].down.to(9.9, 10.2, { o: 0 });
  copies[2].to(10.5, 10.7, { x: TRAY - 10 }).to(10.7, 11.15, { x: APP, y: ROWS[2] + 13, s: 0.9 }, 'out');
  apps[2].to(10.95, 11.05, { x: 7 }, 'out').to(11.05, 11.35, { x: 0 }, 'back');
  signs[2].to(11.1, 11.4, { o: 1, s: 1 }, 'back');
  f.face.to(11.4, 11.8, { x: 0, y: 0 });
  g.look.to(11.4, 11.8, { x: 0, y: 0 });
  f.blink(12.4);
  s.cast = { g };
  return s;
}
