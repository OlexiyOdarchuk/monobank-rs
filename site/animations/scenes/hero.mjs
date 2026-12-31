// The hero (the home page and the READMEs): Ferris and the gopher throw the card to each
// other. Two SDKs, one bank. The card hangs at the top of its flight; it comes down into
// the gopher's paws and presses him to the floor, he throws it back with a turn, Ferris
// catches it over his head as the courier carries it, and sends it up again.
// The still is the picture passing-air.
import { BRAND, HOLD, Scene, at } from '../lib.mjs';

const FLOOR = 763;
const TOP = { x: 1000, y: 190, r: -8, s: 1 };

export default function hero() {
  // Once, in 5 s: it needs no stop button (WCAG 2.2.2), so the READMEs can show it too.
  const s = new Scene({ name: 'hero', viewBox: [-50, -70, 2050, 900], duration: 5, loops: 1 });
  const [left, right] = BRAND.flights.map((line) => s.mover({}, line));
  // The three arcs of the signal, from the card outwards.
  const arcs = BRAND.arcs.match(/<path[^>]*\/>/g).map((arc) => s.mover({}, arc));

  const f = s.ferris(460, FLOOR, 1000);
  // In the picture he is in the middle of a jump.
  const g = s.gopher(1610, FLOOR, 740, { y: -63 });
  s.add(at(1636, FLOOR + 10, g.shadow.svg), f.back);
  // Between Ferris and his claws, and behind the gopher, so that both are seen to hold it.
  const card = s.mover(TOP, BRAND.card);
  s.add(f.front, g.back, g.front);

  // ---- 0.4: down to the gopher.
  arcs.forEach((a, i) => a.to(0.3, 0.45, { o: 0 }));
  left.to(0.3, 0.5, { o: 0 });
  g.look.to(0.35, 0.55, { x: -4, y: 2 });
  g.armL.to(0.5, 0.85, { r: 24 }).to(1.05, 1.2, { r: -8 }, 'out');
  card.to(0.35, 0.5, { y: 178, r: -10 }, 'out').toss(0.5, 1.05, { x: 1322, y: 420, r: 10, s: 0.78 }, 60);
  right.to(1.05, 1.25, { o: 0 });
  // Its weight: he lands, and gives a little.
  g.root.to(1.0, 1.18, { y: 0 }, 'in').to(1.18, 1.28, { sy: 0.88, sx: 1.06 }, 'out').to(1.28, 1.6, { sy: 1, sx: 1 }, 'back');
  g.shadow.to(1.0, 1.18, { s: 1.25 }, 'in').to(1.92, 2.2, { s: 0.9 }, 'out').to(2.3, 2.6, { s: 1.25 }, 'in').to(4.0, 4.5, { s: 1 });
  card.to(1.05, 1.18, { y: 482 }, 'out').to(1.18, 1.28, { y: 506 }, 'out').to(1.28, 1.6, { y: 484, r: 6 }, 'back');

  // ---- 1.7: he winds up and throws it back, once around.
  g.root.to(1.65, 1.88, { sy: 0.9, sx: 1.05, r: 5 }).to(1.88, 2.1, { y: -50, sy: 1.04, sx: 0.98, r: -7 }, 'out').to(2.1, 2.45, { y: 0, r: 0, sy: 1, sx: 1 }, 'in').to(2.45, 2.53, { sy: 0.94 }, 'out').to(2.53, 2.8, { sy: 1 }, 'back');
  card.to(1.65, 1.88, { x: 1336, y: 520, r: 14 }).to(1.88, 1.96, { x: 1300, y: 440, r: 0 }, 'lin');
  g.armL.to(1.65, 1.88, { r: -20 }).to(1.88, 1.98, { r: 48 }, 'out').to(2.3, 2.7, { r: 0 });
  card.toss(1.96, 2.62, { x: 460, y: 262, r: -360 }, 190, 14);

  // ---- 2.6: Ferris has it.
  f.face.to(0.45, 0.8, { x: 34, y: -14 }).to(2.2, 2.5, { x: 0, y: -30 });
  f.claws(2.15, 2.56, HOLD);
  f.root.catch(2.62);
  card.to(2.62, 2.72, { y: 320 }, 'out').to(2.72, 3.04, { y: 262 }, 'back').set(3.05, { r: 0 });
  f.blink(3.0);

  // ---- 3.2: and up again, to where it was.
  f.root.throw(3.2);
  card.to(3.2, 3.4, { y: 308 }).to(3.4, 3.5, { y: 236 }, 'lin').toss(3.5, 4.1, { x: 1000, y: 204, r: -8, s: 1 }, 120).to(4.1, 4.4, { y: 190 }, 'back');
  f.claws(3.44, 3.56, 14);
  f.claws(3.8, 4.15, 0, 'io');
  f.face.to(3.5, 3.8, { x: 34, y: -20 }).to(4.4, 4.7, { x: 0, y: 0 });
  left.to(3.7, 4.0, { o: 1 });
  right.to(4.0, 4.3, { o: 1 });
  g.root.to(3.9, 4.08, { sy: 0.92, sx: 1.04 }).to(4.08, 4.5, { y: -63, sy: 1, sx: 1 }, 'out');
  g.look.to(4.4, 4.7, { x: 0, y: 0 });
  // The signal goes out from the card, arc by arc.
  arcs.forEach((a, i) => a.to(4.3 + i * 0.13, 4.45 + i * 0.13, { o: 1 }));
  return s;
}
