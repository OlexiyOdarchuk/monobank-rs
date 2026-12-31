// A webhook in a Laravel for Rust app (guides/laravel/monobank-laravel, "Webhooks"), with a
// `#[listener(queued)]`. The app is a house with one door in its wall:
//   a letter from somebody else, without the secret segment of the path (the key), comes to
//     another address, the roof: no door there, 404;
//   the bank's event carries the key, so it gets in; Ferris, the route, checks the seal;
//   he puts the event on the queue, and the bank has its answer at once;
//   later a worker takes the job, and the listener (the gears) runs.
// Ferris is the package. No gopher: your code is the listener in the machine, and a Rust one. The still is the outcome.
import { CASTS, READY, Scene, at, bare, dial, envelope, floor, hand, ln, no, ok, solid } from '../lib.mjs';

const FLOOR = 440;
const WALL = 292;
const ROOF = 104;
const ROOFTOP = 900; // where the stranger's letter ends, far from the bank
const DOOR = 258; // the middle of the door in the wall
const BELT = 352;
const MACHINE = 968;
const slot = (i) => 634 + i * 92;

const keyhole = (x, y, color) => `<circle cx="${x}" cy="${y}" r="8" ${solid(color)}/><path d="M${x} ${y}v15" stroke="var(--${color})" stroke-width="8" stroke-linecap="round"/>`;
/** The secret segment: a key that hangs from the event. */
const key = () => `<path d="M0 0H26M18 0v9M26 0v11" fill="none" stroke="var(--card-chip)" stroke-width="6" stroke-linecap="round"/><circle cx="-7" r="9" fill="none" stroke="var(--card-chip)" stroke-width="6"/>`;
/** Somebody's letter: in outline, without the bank's seal. */
const stranger = () => `<rect x="-44" y="-30" width="88" height="60" rx="7" ${ln()}/><path d="M-40-25 0 8 40-25" ${bare({ 'stroke-width': 4 })}/>`;
/** A gear with `n` teeth. */
const gear = (r, n) =>
  Array.from({ length: n }, (_, i) => `<rect x="-6" y="${-r - 9}" width="12" height="14" rx="3" transform="rotate(${(i * 360) / n})" ${solid()}/>`).join('') +
  `<circle r="${r}" ${ln()}/><circle r="6" ${solid()}/>`;

export default function laravel(cast = CASTS.rust) {
  const s = new Scene({ name: 'laravel', viewBox: [0, 0, 1112, 480], duration: 15.5 });
  s.add(floor(8, 1104, FLOOR));

  // The house: a roof over the wall with the door, the queue and the worker.
  s.add(
    `<path d="M${WALL} ${FLOOR}V${DOOR + 48}M${WALL} ${DOOR - 48}V${ROOF}M1096 ${FLOOR}V${ROOF}M${WALL - 22} ${ROOF}H1104" ${bare({ 'stroke-width': 8 })}/>` +
    `<path d="M${WALL - 14} ${DOOR - 48}h28M${WALL - 14} ${DOOR + 48}h28" ${bare({ 'stroke-width': 8 })}/>`,
  );
  // The queue: a belt on legs, with four places.
  s.add(
    `<path d="M612 ${BELT + 22}V${FLOOR}M836 ${BELT + 22}V${FLOOR}" ${bare({ 'stroke-width': 7 })}/><rect x="572" y="${BELT}" width="304" height="24" rx="12" ${ln()}/>` +
    [592, 658, 724, 790, 856].map((x) => `<circle cx="${x}" cy="${BELT + 12}" r="4" ${solid()}/>`).join(''),
  );

  // A clock on the wall: the job waits as long as it has to.
  const minute = s.part({}, hand(30));
  s.add(at(724, 204, dial(30) + minute.svg));

  const bk = s.bank(92, FLOOR, envelope());
  s.add(bk.back);
  const lost = s.part({ x: ROOFTOP, y: ROOF - 36 }, stranger());
  const sdk = s.sdk(cast, 446, FLOOR, 236);
  s.add(sdk.shadowSvg, sdk.back);
  // The worker: a machine that takes a job from the belt; its gears are the listener.
  const box = s.part({}, `<path d="M-86 0V-150a14 14 0 0 1 14-14H72a14 14 0 0 1 14 14V0Z" ${ln()}/><rect x="-62" y="-142" width="124" height="82" rx="10" fill="none" stroke="var(--faint)" stroke-width="4"/><path d="M-58-32H58" ${bare({ 'stroke-width': 8 })}/>`);
  const big = s.part({}, gear(20, 8));
  const small = s.part({ r: 22 }, gear(13, 6));
  s.add(at(MACHINE, FLOOR, box.svg + at(-18, -100, big.svg) + at(27, -112, small.svg)));

  const tag = s.part({ x: 34, y: 30, o: 0 }, key());
  const seen = s.part({ x: 44, y: -30, o: 0, s: 0.4 }, ok());
  const ev = s.part({ x: bk.roof[0], y: bk.roof[1], o: 0 }, envelope() + tag.svg + seen.svg);
  s.add(ev, sdk.front, bk.front);
  // The door is in front of what goes through it.
  const door = s.part({}, `<rect x="-11" y="-46" width="22" height="92" rx="6" ${ln()}/>${keyhole(0, -6, 'ink-lines')}`);
  s.add(at(WALL, DOOR, door.svg), lost);
  const wrong = s.mover({ x: ROOFTOP + 46, y: ROOF - 68 }, no(17));
  const answered = s.mover({ x: bk.sign[0], y: bk.sign[1] }, ok(18));
  const answer = s.mover({ x: sdk.top[0], y: sdk.top[1], o: 0 }, ok(17));
  const ran = s.mover({ x: MACHINE + 82, y: FLOOR - 160 }, ok());

  s.clear([wrong, answered, ran], { s: 0.4, o: 0 });
  s.clear([lost]);

  // ---- A letter without the key, and not from the bank: there is no such address.
  lost.set(READY - 0.4, { x: 1010, y: -50, r: 24, o: 1 }).to(READY, READY + 0.5, { x: 936, y: ROOF - 38, r: 6 }, 'in');
  lost.toss(READY + 0.5, READY + 0.85, { x: ROOFTOP, y: ROOF - 36, r: 0 }, 16);
  wrong.to(READY + 0.95, READY + 1.25, { o: 1, s: 1 }, 'back');

  // ---- The bank's event has it.
  tag.set(3.2, { o: 1 });
  let t = bk.send(3.6, 0, ev, [WALL - 74, DOOR], 40, 0.55);
  ev.to(t + 0.1, t + 0.35, { x: WALL - 62 });
  // The door goes up, the key stays with the wall.
  door.to(t + 0.35, t + 0.7, { y: -96 });
  tag.to(t + 0.7, t + 0.95, { o: 0 });
  sdk.look.to(t, t + 0.3, { x: -26, y: -8 });
  ev.toss(t + 0.75, t + 1.3, { x: sdk.top[0], y: sdk.top[1] }, 26);
  t += 1.3;
  sdk.receive(t);
  door.to(t + 0.05, t + 0.35, { y: 0 }, 'in');
  sdk.look.to(t, t + 0.2, { x: 0, y: -14 });
  ev.to(t, t + 0.1, { y: sdk.top[1] + 12 }, 'out').to(t + 0.1, t + 0.42, { y: sdk.top[1] }, 'back');
  // The seal.
  sdk.blink(t + 0.25);
  seen.to(t + 0.5, t + 0.8, { o: 1, s: 1 }, 'back').to(t + 2.1, t + 2.3, { o: 0, s: 0.4 }, 'in');

  // ---- On the queue; a job is waiting there, and the bank has its answer.
  sdk.pass(t + 1.3);
  sdk.look.to(t + 1.3, t + 1.6, { x: 26, y: -8 }).to(t + 2.6, t + 2.9, { x: 0, y: 0 });
  ev.toss(t + 1.6, t + 2.15, { x: slot(0), y: BELT - 32 }, 60).to(t + 2.15, t + 2.23, { sy: 0.9 }, 'out').to(t + 2.23, t + 2.45, { sy: 1 }, 'back');
  t += 2.4;
  const from = sdk.beside(-50, 20);
  sdk.wave(t, -1);
  answer.set(t, { x: from[0], y: from[1], o: 1 }).toss(t + 0.05, t + 0.5, { x: WALL, y: DOOR }, 14).toss(t + 0.5, t + 1.0, { x: bk.sign[0], y: bk.sign[1] }, 40).set(t + 1.0, { o: 0 });
  door.to(t + 0.05, t + 0.35, { y: -96 }).to(t + 0.75, t + 1.05, { y: 0 }, 'in');
  answered.set(t + 1.0, { o: 1, s: 1.3 }).to(t + 1.02, t + 1.3, { s: 1 });
  sdk.blink(t + 1.4);

  // ---- Later the worker takes it and the listener runs.
  minute.to(t + 0.2, t + 1.8, { r: 720 }).set(t + 1.85, { r: 0 });
  t += 1.9;
  ev.to(t, t + 0.55, { x: slot(1) }).to(t + 0.75, t + 1.3, { x: slot(2) }).to(t + 1.4, t + 1.85, { x: MACHINE - 40, s: 0.5, o: 0 }, 'in');
  t += 1.8;
  box.to(t, t + 0.1, { sx: 1.03, sy: 0.97 }, 'out').to(t + 0.1, t + 0.4, { sx: 1, sy: 1 }, 'back');
  big.to(t, t + 1.8, { r: 360 });
  small.to(t, t + 1.8, { r: 22 - 480 });
  ran.to(t + 1.7, t + 2.0, { o: 1, s: 1 }, 'back');
  // A full turn is where it began.
  big.set(t + 1.85, { r: 0 });
  small.set(t + 1.85, { r: 22 });
  s.cast = { sdk, lost, wrong, ev, tag, door, seen, answer, answered, minute, big, ran, over: sdk.top, belt: slot(0) };
  return s;
}
