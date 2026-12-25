// Laravel for Rust (guides/laravel/monobank-laravel, webhooks), with an acquiring event and
// a `#[listener(queued)]`: the event comes in through the route whose path holds a secret
// (the door); the route (Ferris) checks it and puts the queued listener on the queue as a
// job, and the bank gets its answer at once; later a worker runs the listener (the gear).
// PersonalWebhook cannot be queued, so the card is an acquiring event. Only Ferris:
// monobank-laravel is a Rust package. The still is the outcome: checked, answered, run.
import { Scene, brand, at, bank, card, tick, door, queue, job, gear, route as dotted, ferris } from '../lib.mjs';

const BANK = [110, 260];
const FROM = [BANK[0], BANK[1] - 50];
const DOOR = [330, 262];
const CATCH = [560, 250];
const QUEUE = [850, 262];
const SLOT = [QUEUE[0] - 46, QUEUE[1]];
const WORKER = [1095, 262];
const BACK = [DOOR[0] + 40, DOOR[1] - 10];

export default function laravel() {
  const s = new Scene({ name: 'laravel', viewBox: [0, 0, 1200, 500], duration: 9.5 });
  s.defs = brand().symbols;

  s.add(dotted(`M${BANK[0] + 70} ${BANK[1] - 40}Q230 140 ${DOOR[0] - 40} ${DOOR[1] - 30}`));
  s.add(dotted(`M${DOOR[0] + 40} ${DOOR[1] - 20}Q450 170 ${CATCH[0] - 60} ${CATCH[1] - 20}`));
  s.add(dotted(`M${CATCH[0] + 70} ${CATCH[1]}H${QUEUE[0] - 90}`));
  s.add(dotted(`M${QUEUE[0] + 90} ${QUEUE[1]}H${WORKER[0] - 50}`));
  // The app's wall, with one door in it.
  s.add(`<path d="M${DOOR[0]} 70V${DOOR[1] - 80}M${DOOR[0]} ${DOOR[1] + 64}V450" stroke="var(--ink-lines)" stroke-width="8" stroke-linecap="round"/>`);
  s.add(at(...DOOR, door()));
  s.add(at(...BANK, bank()));
  s.add(at(...QUEUE, queue()));
  const route = s.mover({}, ferris(CATCH[0], 440, 250));
  const checked = s.mover({ x: CATCH[0], y: 120 }, tick());

  const answered = s.mover({ x: BANK[0], y: BANK[1] - 110 }, tick());
  const listener = s.mover({ x: WORKER[0], y: WORKER[1] }, gear());
  const done = s.mover({ x: WORKER[0], y: WORKER[1] - 80 }, tick());
  const event = s.mover({ x: CATCH[0], y: CATCH[1], o: 0 }, card('seal'));
  const work = s.mover({ x: WORKER[0], y: WORKER[1], o: 0, s: 0.6 }, job());
  const answer = s.mover({ x: BANK[0] + 40, y: BANK[1] - 60, o: 0, s: 0.6 }, tick());

  for (const p of [answered, done, checked]) p.to(0.3, 0.5, { o: 0 });

  // In through the door to the route.
  event.set(0.6, { x: FROM[0], y: FROM[1] }).to(0.61, 0.8, { o: 1 });
  event.fly(0.9, 1.6, FROM, [230, 120], [DOOR[0] - 10, DOOR[1] - 20]);
  event.fly(1.6, 2.2, [DOOR[0] - 10, DOOR[1] - 20], [450, 150], CATCH);
  route.to(2.15, 2.3, { y: 10 }).to(2.3, 2.55, { y: 0 });
  checked.to(2.3, 2.5, { o: 1 });

  // The route puts the queued listener, with the event, on the queue.
  event.to(2.6, 2.8, { o: 0 });
  work.set(2.6, { x: CATCH[0], y: CATCH[1], s: 0.6 }).to(2.61, 2.8, { o: 1, s: 1 });
  work.fly(2.85, 3.5, CATCH, [700, 230], SLOT);

  // The bank gets its answer now, not after the job.
  answer.set(3.6, { x: BACK[0] + 120, y: BACK[1] - 40, o: 1 });
  answer.fly(3.7, 4.6, [BACK[0] + 120, BACK[1] - 40], [300, 110], [BANK[0] + 40, BANK[1] - 60]);
  answer.to(4.6, 4.8, { o: 0 });
  answered.to(4.6, 4.8, { o: 1 });

  // Later a worker takes the job and runs the listener.
  work.fly(5.4, 6.0, SLOT, [QUEUE[0] + 120, QUEUE[1] - 60], WORKER, { s: 0.6 });
  work.to(6.0, 6.2, { o: 0 });
  listener.to(6.0, 7.4, { r: 180 }).set(7.4, { r: 0 });
  done.to(7.4, 7.6, { o: 1 });
  return s;
}
