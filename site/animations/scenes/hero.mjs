// The hero (the home page and the READMEs): Ferris and the gopher throw the card to each
// other. Two SDKs, one bank. It never stops: the card flies, is caught, and is thrown back,
// along one parabola both ways, and nothing shows where the loop begins.
// The still, the picture passing-air, is the moment the card comes over the top on its way
// to the gopher. The loop starts there, and passes it in motion.
import { BRAND, HOLD, Scene, at } from '../lib.mjs';
import { curve } from '../timeline.mjs';

const LOOP = 4.2;
const FLOOR = 763;
const TOP = { x: 1000, y: 190, r: -8 };
const FERRIS = 460;
// How high the gopher's feet are over the floor in the still.
const JUMP = 40;

// The flight, 1.2 s from hand to hand, through three points: over Ferris's shell, the TOP
// of the picture, and the gopher's left paw. The card moves evenly across, so with X the
// way from the TOP, y = TOP.y + b X + c X^2.
const HANDS = [{ x: FERRIS, y: 262 }, { x: 1322, y: 440 }];
const [c, b] = (() => {
  const [l, r] = HANDS.map((p) => [p.x - TOP.x, p.y - TOP.y]);
  const c = (l[1] / l[0] - r[1] / r[0]) / (l[0] - r[0]);
  return [c, l[1] / l[0] - c * l[0]];
})();
const FLIGHT = 1.2;
const SPEED = (HANDS[1].x - HANDS[0].x) / FLIGHT;
const flightY = (x) => TOP.y + b * (x - TOP.x) + c * (x - TOP.x) ** 2;
const climb = (x) => SPEED * (b + 2 * c * (x - TOP.x)); // px/s down, on the way to the gopher

// When: the gopher catches, he throws, the card is over the top again, Ferris catches, he throws.
const G_CATCH = (HANDS[1].x - TOP.x) / SPEED;
const G_THROW = G_CATCH + 0.9;
const OVER = G_THROW + G_CATCH;
const F_CATCH = G_THROW + FLIGHT;
const F_THROW = LOOP - (TOP.x - HANDS[0].x) / SPEED;

const loop = (...keys) => curve(LOOP, keys);
const wave = (turns, size) => (t) => size * Math.sin((2 * Math.PI * turns * t) / LOOP);
const GRAVITY = 1000;
/** The keys of a jump `height` high that is at its top at `t`: up and down as a thrown thing. */
const jump = (t, height, gravity = GRAVITY) => {
  const half = Math.sqrt((2 * height) / gravity);
  const v = half * gravity;
  return { up: [t - half, 0, 0, -v], down: [t + half, 0, v, 0] };
};
/** What is squeezed gets wider. */
const squash = (sy) => ({ sy, sx: 1 + (1 - sy) * 0.5 });

/** Nobody is the SDK here: both sets show the same picture. */
export const ROLES = false;

export default function hero() {
  const s = new Scene({ name: 'hero', viewBox: [-50, -70, 2050, 900], duration: LOOP, loops: 'infinite' });
  const lines = BRAND.flights.map((line) => s.mover({}, line));

  const f = s.ferris(FERRIS, FLOOR, 1000);
  // In the picture he is in the middle of a jump.
  const g = s.gopher(1610, FLOOR, 740, { y: -JUMP });
  s.add(at(1629, FLOOR + 10, g.shadow.svg), f.back);
  // Between Ferris and his claws, and behind the gopher, so that both are seen to hold it.
  // The three arcs of the signal, from the card outwards, go with it, but do not turn.
  const card = s.part({ r: TOP.r }, BRAND.card);
  const arcs = BRAND.arcs.match(/<path[^>]*\/>/g).map((arc) => s.part({}, arc));
  const flight = s.mover({}, at(TOP.x, TOP.y, card.svg) + arcs.map((a) => a.svg).join(''));
  s.add(f.front, g.back, g.front);

  // ---- Ferris: catches over his head, gives way, winds up, throws and hops after it.
  const fHop = jump(F_THROW + 0.16, 34);
  const fY = loop([0, 0], fHop.up, fHop.down);
  const fSquash = loop(
    [0, 1, -0.2], [0.12, 0.985], [0.5, 1.015], [1.05, 0.985], [1.6, 1.01], [F_CATCH - 0.3, 0.97], [F_CATCH - 0.02, 1.03],
    [F_CATCH + 0.13, 0.88], [F_CATCH + 0.36, 1.015], [F_THROW - 0.23, 0.87], [F_THROW, 1.07], [F_THROW + 0.2, 1.0], [fHop.down[0], 1.02], [fHop.down[0] + 0.1, 0.94],
  );
  const fLean = loop([0, 0, 5], [0.45, 1.6], [1.15, -1.4], [1.8, 1.2], [F_CATCH + 0.1, -2.6], [F_CATCH + 0.45, 0.6], [F_THROW - 0.12, -2.8], [F_THROW + 0.2, 2.6]);
  f.root.follow((t) => ({ y: fY(t), r: fLean(t), ...squash(fSquash(t)) }));
  // In the air his claws wave, each in its own time.
  const claws = loop([0, 0, -60], [0.32, -9], [0.85, 7], [1.4, -6], [F_CATCH - 0.04, HOLD], [F_THROW - 0.2, HOLD + 3], [F_THROW + 0.1, 8]);
  const own = (t) => wave(4, 3)(t) * Math.min(1, Math.max(0, 1 - claws(t) / 30));
  const claw = (r) => ({ r, s: 1 + (Math.min(Math.abs(r) / HOLD, 1) * 0.15) });
  f.clawL.follow((t) => claw(claws(t) + own(t)));
  f.clawR.follow((t) => { const { r, s: size } = claw(claws(t) - own(t)); return { r: -r, s: size }; });
  // He looks after the card, and up to it.
  const fLookX = loop([0, 0, 90], [0.42, 34], [G_THROW, 36], [F_CATCH - 0.1, 2], [F_THROW - 0.1, -4]);
  const fLookY = loop([0, 0, 40], [0.45, 6], [G_THROW, 2], [OVER, -18], [F_CATCH, -30], [F_THROW - 0.32, -20], [F_THROW + 0.1, -32]);
  f.face.follow((t) => ({ x: fLookX(t), y: fLookY(t) }));
  const blink = loop([0.95, 1], [1.03, 0.08], [1.16, 1], [2.95, 1], [3.03, 0.08], [3.16, 1]);
  f.eyes.follow((t) => ({ sy: blink(t) }));

  // ---- The gopher: jumps for it, lands with it, winds up, throws and jumps after it.
  // The still is a tenth of a second before the top of his jump, on the way up.
  const RISE = 0.1;
  // Lighter than the throw's hop, so that he comes down just as he gets the card.
  const FLOAT = 700;
  const high = JUMP + (FLOAT * RISE ** 2) / 2;
  const gUp = jump(LOOP + RISE, high, FLOAT).up;
  const gDown = jump(RISE, high, FLOAT).down;
  const gHop = jump(G_THROW + 0.17, 46);
  const gY = loop([0, -JUMP, -FLOAT * RISE], gDown, gHop.up, gHop.down, gUp);
  const gSquash = loop(
    [0, 1, 0.12], [gDown[0], 1.03], [G_CATCH + 0.14, 0.86], [G_CATCH + 0.38, 1.02], [G_THROW - 0.22, 0.88], [G_THROW, 1.07], [G_THROW + 0.2, 1.0], [gHop.down[0], 1.02],
    [gHop.down[0] + 0.1, 0.92], [gHop.down[0] + 0.35, 1.015], [2.75, 0.985], [3.2, 1.015], [gUp[0] - 0.14, 0.9], [gUp[0] + 0.02, 1.05],
  );
  const gLean = loop([0, 0, -14], [G_CATCH - 0.1, -2], [G_CATCH + 0.16, 3], [G_CATCH + 0.42, 0.5], [G_THROW - 0.22, 5], [G_THROW + 0.12, -7], [2.1, 1.6], [2.65, -1.8], [3.2, 1.6], [gUp[0], 0.8]);
  g.root.follow((t) => ({ y: gY(t), r: gLean(t), ...squash(gSquash(t)) }));
  g.shadow.follow((t) => ({ s: 1.4 + (0.4 * gY(t)) / JUMP }));
  const armL = loop([0, 0, 70], [G_CATCH - 0.12, 24], [G_CATCH + 0.1, -8], [G_CATCH + 0.4, -4], [G_THROW - 0.2, -20], [G_THROW - 0.09, -6], [G_THROW + 0.06, 46], [2.1, -4], [2.6, 14], [3.02, -6], [3.5, 12]);
  const armR = loop([0, 0, -50], [0.3, -14], [G_CATCH + 0.15, 10], [G_CATCH + 0.45, -4], [G_THROW - 0.2, 12], [G_THROW + 0.08, -18], [2.1, 8], [2.6, -12], [3.02, 10], [3.45, -12]);
  g.armL.follow((t) => ({ r: armL(t) }));
  g.armR.follow((t) => ({ r: armR(t) }));
  const gLookX = loop([0, 0, -12], [0.4, -4], [G_THROW - 0.2, -3], [G_THROW + 0.4, -6], [F_CATCH, -7], [F_THROW, -6]);
  const gLookY = loop([0, 0, 14], [G_CATCH, 6], [G_THROW - 0.1, 5], [OVER, -5], [F_CATCH, 0], [F_THROW, -1], [F_THROW + 0.4, -5]);
  g.look.follow((t) => ({ x: gLookX(t), y: gLookY(t) }));

  // ---- The card. In the air it is on the parabola; the gopher's paw gives way under it;
  // on Ferris it goes with his shell, and the last of its speed runs out there.
  const [hold, paw] = HANDS;
  const fall = climb(paw.x);
  const pawX = loop([G_CATCH, paw.x, SPEED], [G_CATCH + 0.17, paw.x + 26], [G_CATCH + 0.42, paw.x + 12], [G_THROW - 0.2, paw.x + 28], [G_THROW, paw.x, -SPEED]);
  const pawY = loop([G_CATCH, paw.y, fall], [G_CATCH + 0.16, 502], [G_CATCH + 0.42, 460], [G_THROW - 0.2, 502], [G_THROW, paw.y, -fall]);
  // Where the shell carries it, and the speed of that point.
  const carried = (t) => FLOOR + fY(t) - (FLOOR - hold.y) * fSquash(t);
  const drift = (t) => (carried(t + 1e-4) - carried(t - 1e-4)) / 2e-4;
  const rise = climb(hold.x);
  const REST = 0.17;
  const offX = loop([F_CATCH, 0, -SPEED], [F_CATCH + REST, 0], [F_THROW - REST, 0], [F_THROW, 0, SPEED]);
  const offY = loop(
    [F_CATCH, hold.y - carried(F_CATCH), -rise - drift(F_CATCH)], [F_CATCH + REST, 0], [F_THROW - REST, 0],
    [F_THROW, hold.y - carried(F_THROW), rise - drift(F_THROW)],
  );
  const place = (t) => {
    if (t <= G_CATCH || t >= F_THROW) {
      const x = TOP.x + SPEED * (t <= G_CATCH ? t : t - LOOP);
      return { x, y: flightY(x) };
    }
    if (t < G_THROW) return { x: pawX(t), y: pawY(t) };
    if (t <= F_CATCH) {
      const x = TOP.x - SPEED * (t - OVER);
      return { x, y: flightY(x) };
    }
    return { x: hold.x + offX(t), y: carried(t) + offY(t) };
  };
  // Every throw turns it around once, in the way it goes, and it comes over the top upright.
  // One turn each way, so the angle closes too.
  const turn = loop(
    [0, -8, 65], [G_CATCH, 9], [G_CATCH + 0.42, 3], [G_THROW - 0.2, 14], [G_THROW - 0.02, 0, -500], [OVER, -368, -40], [F_CATCH, -358], [F_CATCH + 0.4, -361],
    [F_THROW - 0.13, -370], [F_THROW, -360, 400],
  );
  const size = loop([0, 1, 0.2], [0.1, 1.01], [G_CATCH, 0.78], [G_THROW, 0.78], [OVER, 1], [F_CATCH, 0.78], [F_THROW, 0.78]);
  card.follow((t) => ({ r: turn(t), s: size(t) }));
  flight.follow((t) => { const p = place(t); return { x: p.x - TOP.x, y: p.y - TOP.y }; });

  // ---- The signal, twice in a loop: over the top, both ways. It goes out arc by arc.
  arcs.forEach((arc, i) => {
    const [on, off] = [0.1 - i * 0.04, 0.06 + i * 0.05];
    const o = loop([0, 1, 0], [off, 1], [off + 0.14, 0], [OVER - on - 0.12, 0], [OVER - on, 1], [OVER + off, 1], [OVER + off + 0.14, 0], [LOOP - on - 0.12, 0], [LOOP - on, 1]);
    arc.follow((t) => ({ o: o(t) }));
  });
  // The flight lines: the card draws one behind it and wipes out the other.
  const left = loop([0, 1, 0], [0.12, 1], [0.6, 0], [OVER - 0.1, 0], [OVER + 0.2, 1], [F_CATCH - 0.15, 1], [F_CATCH + 0.2, 0], [F_THROW + 0.15, 0], [F_THROW + 0.6, 1]);
  const right = loop([0, 1, 0], [0.15, 1], [G_CATCH + 0.1, 0], [G_THROW + 0.05, 0], [OVER - 0.05, 1], [OVER + 0.15, 1], [OVER + 0.6, 0], [LOOP - 0.3, 0], [LOOP - 0.02, 1]);
  lines[0].follow((t) => ({ o: left(t) }));
  lines[1].follow((t) => ({ o: right(t) }));
  s.cast = { g, card, flight, at: TOP, times: { catch: G_CATCH, throw: G_THROW } };
  return s;
}
