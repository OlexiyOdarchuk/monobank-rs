// The relay (guides/personal/webhook-relay). The bank sends one event, once. In the order
// of `Receiver::handle`:
//   Ferris checks its signature;
//   he queues a copy for every target whose filter lets the event through: the trays are
//     the queues. The first target has no filter; the second wants circles, and this event
//     is a triangle, so nothing is queued for it (a neutral sign, its tray stays empty);
//     the filter of the third lets it through;
//   the gopher, your own handler, gets the event;
//   the bank has its answer when the handler is done. It does not wait for the targets.
// Every target has a task of its own that starts as soon as something is queued for it, beside
// the handler: the first copy arrives while the gopher still works. The third program is
// down: the bank has its answer long before that copy is taken, 60 s later (one turn of
// the clock).
// The still is the outcome.
import { CASTS, READY, Scene, at, bare, dial, envelope, floor, hand, ln, no, ok, screen, solid } from '../lib.mjs';

const FLOOR = 484;
const BANK = 92;
const ROWS = [84, 249, 414];
const SDK = 300;
const FORK = 648; // where the line to the targets splits; it goes up from the SDK, over your code
const PLATE = 736;
const TRAY = 850;
const APP = 1000;

const TRI = (x, y, k = 1, color = 'card-fg') => `<path d="M${x} ${y - 9 * k}l${10 * k} ${17 * k}h${-20 * k}Z" fill="var(--${color})" stroke="var(--${color})" stroke-width="3" stroke-linejoin="round"/>`;

/** Neither done nor refused: nothing happens here. */
const nothing = (r = 20) => `<circle r="${r}" ${solid('faint')}/><path d="M${-r * 0.42} 0H${r * 0.42}" stroke="var(--on-sign)" stroke-width="${r * 0.27}" stroke-linecap="round"/>`;

/** A filter: a plate with the shape it lets through cut out. */
const plate = (inside) => `<rect x="-27" y="-52" width="54" height="104" rx="10" ${ln()}/>${inside}`;

export default function relay(cast = CASTS.rust) {
  const s = new Scene({ name: 'relay', viewBox: [0, 0, 1112, 520], duration: 18 });
  s.add(floor(20, 590, FLOOR));

  const lines = s.place();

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

  // The queues: a tray for each target. The third has the clock that says when to try again.
  for (const y of ROWS) s.add(at(TRAY, y, `<path d="M-54 22V44H54V22" ${bare()}/>`));
  const clock = s.part({}, dial(26));
  const minute = s.part({}, hand(26));
  s.add(at(TRAY, ROWS[2] - 74, clock.svg + minute.svg));

  const event = envelope(TRI(23, -9, 1.6));
  const bk = s.bank(BANK, FLOOR, event);
  const checked = s.part({ x: 44, y: -30, o: 0, s: 0.4 }, ok());
  s.add(bk.back, bk.front);

  const sdk = s.sdk(cast, SDK, FLOOR, 250);
  const you = s.you(cast, 524, FLOOR, 200);
  const { top, line } = sdk;
  // The line to the targets: the SDK feeds it, and it splits in three.
  lines(
    `<path d="M${line[0]} ${line[1]}V${ROWS[1] + 26}q0-26 26-26H${APP - 80}M${FORK - 26} ${ROWS[1]}q26 0 26-26V${ROWS[0] + 26}q0-26 26-26H${APP - 80}M${FORK - 26} ${ROWS[1]}q26 0 26 26V${ROWS[2] - 26}q0 26 26 26H${APP - 80}" ${bare({ stroke: 'var(--faint)', 'stroke-width': 4 })}/>`,
  );
  const paw = { x: you.pawL[0] - 18, y: you.pawL[1] - 6, r: 0, s: 0.8 };
  // Your handler keeps the event itself; the targets get copies.
  const ev = s.part(paw, event + checked.svg);
  s.add(you.shadowSvg, sdk.shadowSvg, sdk.back, you.back);
  const copies = [0, 2].map((i) => s.part({ x: APP, y: ROWS[i] + 13, s: 0.9 }, event));
  s.add(...copies, ev, sdk.front, you.front);

  // The plates are over the copies: a copy that passes goes through behind them.
  const p2 = s.part({}, plate(`<circle r="13" ${solid()}/>`));
  const p3 = s.part({}, plate(TRI(0, 1, 1.45, 'ink-lines')));
  s.add(at(PLATE, ROWS[1], p2.svg), at(PLATE, ROWS[2], p3.svg));
  const signs = [
    s.mover({ x: APP + 70, y: ROWS[0] - 52 }, ok()),
    s.mover({ x: PLATE + 22, y: ROWS[1] - 50 }, nothing()),
    s.mover({ x: APP + 70, y: ROWS[2] - 52 }, ok()),
  ];
  const answer = s.mover({ x: top[0], y: top[1], o: 0, s: 0.8 }, ok(17));
  const answered = s.mover({ x: bk.sign[0], y: bk.sign[1] }, ok(18));
  const down = s.mover({ x: APP - 78, y: ROWS[2], o: 0, s: 0.4 }, no());

  s.clear([...signs, answered], { o: 0, s: 0.4 });
  s.clear([...copies, ev]);
  apps[2].up.set(0.45, { o: 0 });
  apps[2].lamp.set(0.45, { o: 0 });
  apps[2].down.set(0.45, { o: 1 });

  // ---- The bank throws one event; the signature holds.
  let t = bk.send(READY, 0, ev, top, 74, 0.65); // 2.45
  sdk.look.to(t - 0.8, t - 0.5, { x: -22, y: -10 }).to(t - 0.1, t + 0.1, { x: 0, y: -18 });
  sdk.receive(t);
  ev.to(t, t + 0.1, { y: top[1] + 14 }, 'out').to(t + 0.1, t + 0.42, { y: top[1] }, 'back');
  sdk.blink(t + 0.35);
  checked.to(t + 0.65, t + 0.95, { o: 1, s: 1 }, 'back');

  // ---- The copies go on the line, only where the filter lets the event through.
  t += 1.4; // 3.85
  sdk.look.to(t - 0.1, t + 0.2, { x: 24, y: -14 });
  sdk.shove(t);
  for (const c of copies) {
    c.set(t, { x: top[0], y: top[1], s: 1, o: 1 });
    // The line does not start over the gopher's head but over his paw.
    const aside = line[0] !== top[0];
    if (aside) c.to(t + 0.02, t + 0.2, { x: line[0], y: line[1] });
    c.to(t + (aside ? 0.2 : 0.02), t + 0.35, { y: ROWS[1] + 26 }, 'in').to(t + 0.35, t + 0.45, { x: line[0] + 20, y: ROWS[1] }, 'lin').to(t + 0.45, t + 1.1, { x: FORK }, 'lin');
  }
  t += 1.1;
  copies.forEach((c, i) => {
    const [way, row] = i ? [-1, ROWS[2]] : [1, ROWS[0]];
    c.to(t, t + 0.4, { y: row + 26 * way }, 'lin').to(t + 0.4, t + 0.5, { x: FORK + 20, y: row }, 'lin').to(t + 0.5, t + 1.0, { x: TRAY, y: row + 10 }, 'out');
  });
  // The second gets none.
  t += 1.4; // 6.35
  p2.to(t, t + 0.08, { x: 6 }, 'out').to(t + 0.08, t + 0.4, { x: 0 }, 'back');
  signs[1].to(t, t + 0.3, { o: 1, s: 1 }, 'back');

  // ---- Your own handler.
  t += 0.7;
  sdk.pass(t);
  you.look.to(t, t + 0.3, { x: -8, y: -4 });
  you.armL.to(t + 0.4, t + 0.7, { r: 22 }).to(t + 0.95, t + 1.2, { r: 0 });
  ev.toss(t + 0.3, t + 0.85, paw, 50);
  checked.to(t + 0.85, t + 1.05, { o: 0, s: 0.4 }, 'in');
  you.root.catch(t + 0.85);
  you.hop(t + 1.6, 16);
  you.armR.to(t + 1.1, t + 1.3, { r: -22 }).to(t + 1.3, t + 1.5, { r: 8 }).to(t + 1.5, t + 1.7, { r: -22 }).to(t + 1.7, t + 2.0, { r: 0 });
  // He is still at it when the first program takes its copy.
  const early = t + 1.15;
  copies[0].to(early, early + 0.2, { x: TRAY - 10 }).to(early + 0.2, early + 0.65, { x: APP, y: ROWS[0] + 13, s: 0.9 }, 'out');
  apps[0].to(early + 0.4, early + 0.5, { x: 7 }, 'out').to(early + 0.5, early + 0.8, { x: 0 }, 'back');
  signs[0].to(early + 0.55, early + 0.85, { o: 1, s: 1 }, 'back');

  // ---- He is done: the answer to the bank, whatever the targets do.
  t += 2.8; // 9.85
  sdk.look.to(t - 0.4, t - 0.1, { x: -20, y: -8 }).to(t + 1.2, t + 1.5, { x: 0, y: 0 });
  you.look.to(t - 0.1, t + 0.2, { x: 0, y: 0 });
  const from = sdk.beside(-80, 30);
  sdk.wave(t, -1);
  answer.set(t, { o: 1, x: from[0], y: from[1] }).toss(t + 0.05, t + 0.65, { x: bk.sign[0], y: bk.sign[1], s: 1 }, 60).set(t + 0.7, { o: 0, x: top[0], y: top[1], s: 0.8 });
  answered.set(t + 0.65, { o: 1, s: 1.25 }).to(t + 0.67, t + 0.9, { s: 1 });

  // ---- The third is down.
  t += 1.5; // 11.35
  copies[1].to(t, t + 0.2, { x: TRAY - 10 }).to(t + 0.2, t + 0.5, { x: APP - 126, y: ROWS[2] }, 'in').to(t + 0.55, t + 1.0, { x: TRAY, y: ROWS[2] + 10 }, 'out');
  apps[2].to(t + 0.48, t + 0.58, { x: 5 }, 'out').to(t + 0.58, t + 0.83, { x: 0 }, 'back');
  down.to(t + 0.5, t + 0.8, { o: 1, s: 1 }, 'back').to(t + 3.0, t + 3.2, { o: 0, s: 0.4 }, 'in');

  // ---- A minute; the program comes back, and the copy is sent again.
  t += 1.2; // 12.55
  clock.to(t, t + 0.2, { s: 1.15 }, 'out').to(t + 2.0, t + 2.3, { s: 1 });
  minute.to(t, t + 0.2, { s: 1.15 }, 'out').to(t + 0.2, t + 2.0, { r: 360 }).to(t + 2.0, t + 2.3, { s: 1 }).set(t + 2.35, { r: 0 });
  apps[2].up.to(t + 1.8, t + 2.1, { o: 1 });
  apps[2].lamp.to(t + 1.8, t + 2.1, { o: 1 });
  apps[2].down.to(t + 1.8, t + 2.1, { o: 0 });
  t += 2.5; // 15.05
  copies[1].to(t, t + 0.2, { x: TRAY - 10 }).to(t + 0.2, t + 0.65, { x: APP, y: ROWS[2] + 13, s: 0.9 }, 'out');
  apps[2].to(t + 0.45, t + 0.55, { x: 7 }, 'out').to(t + 0.55, t + 0.85, { x: 0 }, 'back');
  signs[2].to(t + 0.6, t + 0.9, { o: 1, s: 1 }, 'back');
  sdk.blink(t + 1.3);
  s.cast = { you, sdk, ev, paw, checked, copies, line, ghost: apps[2].down, answered, signs, tray: TRAY, app: APP };
  return s;
}
