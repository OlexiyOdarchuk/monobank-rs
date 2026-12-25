// Signature check and dedup (guides/personal/client-info, the webhook): the bank signs
// each event, the receiver checks the signature, remembers the event, hands it to the
// program and answers. When the answer does not reach the bank, the bank sends the event
// again after 60 s; the receiver knows it, answers again and the program does not get it
// twice. The bank's third try, 600 s after the second, is not needed.
//
// The time line at the bottom is to scale: 0, 60 and 660 s.
import { Scene, brand, at, bank, app, card, clock, tick, memory, row, route, ferris, gopher } from '../lib.mjs';

const BANK = [120, 250];
const FROM = [BANK[0], BANK[1] - 50];
// Ferris catches the card and checks the seal, then passes it to the gopher.
const CATCH = [385, 250];
const THROW = [585, 270];
const MEM = [770, 250];
const APP = [1060, 250];
const AXIS_Y = 545;
const AXIS = [170, 1100];
const tAt = (sec) => AXIS[0] + ((AXIS[1] - AXIS[0]) * sec) / 660;
const MID = [280, 125]; // half way back to the bank
const UP = [260, 70]; // control point of the bank's route
const BACK = [CATCH[0] - 50, CATCH[1] - 40]; // where an answer leaves

export default function dedup() {
  const s = new Scene({ name: 'dedup', viewBox: [0, 0, 1200, 600], duration: 12 });
  s.defs = brand().symbols;

  s.add(route(`M${BANK[0] + 70} ${BANK[1] - 40}Q260 90 ${CATCH[0] - 50} ${CATCH[1] - 40}`));
  s.add(route(`M${THROW[0] + 60} ${MEM[1]}H${MEM[0] - 60}`));
  s.add(route(`M${MEM[0] + 60} ${MEM[1]}H${APP[0] - 80}`));
  s.add(at(...BANK, bank()));
  s.add(ferris(375, 450, 250) + gopher(560, 458, 210));
  s.add(at(...MEM, memory()));
  s.add(at(...APP, app(true)));

  // The bank's clock: a line with its three tries, the last one hollow.
  s.add(at(AXIS[0] - 62, AXIS_Y, clock()));
  s.add(`<path d="M${AXIS[0]} ${AXIS_Y}H${AXIS[1]}" stroke="var(--faint)" stroke-width="4" stroke-linecap="round"/>`);
  for (const sec of [0, 60, 660]) {
    s.add(`<circle cx="${tAt(sec)}" cy="${AXIS_Y}" r="13" fill="var(--raised)" stroke="var(--${sec === 660 ? 'faint' : 'ink-lines'})" stroke-width="4"/>`);
  }
  const tries = [0, 60].map((sec) => s.mover({ x: tAt(sec), y: AXIS_Y }, '<circle r="8" fill="var(--ink-lines)"/>'));
  const hand = s.mover({ x: tAt(60), y: AXIS_Y - 30 }, '<path d="M0-12V12" stroke="var(--ink-lines)" stroke-width="5" stroke-linecap="round"/>');

  const signed = s.mover({ x: CATCH[0], y: 125 }, tick());
  const remembered = s.mover({ x: MEM[0], y: MEM[1] - 34 }, row());
  const known = s.mover({ x: MEM[0], y: MEM[1] - 34, o: 0 }, '<rect x="-40" y="-18" width="80" height="36" rx="10" fill="none" stroke="var(--ink-lines)" stroke-width="5"/>');
  const done = s.mover({ x: BANK[0], y: BANK[1] - 110 }, tick());
  const first = s.mover({ x: APP[0], y: APP[1] + 13, s: 0.6 }, card('seal'));
  const second = s.mover({ x: MEM[0] - 100, y: MEM[1], o: 0 }, card('seal'));
  const lost = s.mover({ x: MID[0], y: MID[1], o: 0, s: 0.4 }, tick());
  const answer = s.mover({ x: BANK[0] + 40, y: BANK[1] - 60, o: 0, s: 0.6 }, tick());

  // Back to the start of the story.
  for (const p of [...tries, signed, remembered, done, first]) p.to(0.3, 0.5, { o: 0 });
  hand.to(0.3, 0.5, { o: 0 }).set(0.5, { x: tAt(0) }).to(0.6, 0.8, { o: 1 });

  // First delivery, at 0 s: checked, remembered, handled.
  const pass = (c, t) => {
    c.set(t, { x: FROM[0], y: FROM[1], s: 1 }).to(t + 0.01, t + 0.2, { o: 1 });
    c.fly(t + 0.3, t + 1.2, FROM, UP, CATCH);
    signed.to(t + 1.3, t + 1.5, { o: 1 });
    c.fly(t + 1.6, t + 2.0, CATCH, [485, 190], THROW);
    c.fly(t + 2.1, t + 2.7, THROW, [THROW[0] + 50, MEM[1]], [MEM[0] - 100, MEM[1]]);
  };
  tries[0].to(0.8, 1.0, { o: 1 });
  pass(first, 0.8);
  remembered.to(3.5, 3.7, { o: 1 });
  first.fly(3.7, 4.5, [MEM[0] - 100, MEM[1]], [920, 330], [APP[0], APP[1] + 13], { s: 0.6 });
  // Its answer is lost on the way.
  lost.set(4.6, { x: BACK[0], y: BACK[1], o: 1, s: 0.6 });
  lost.fly(4.7, 5.4, BACK, [330, 110], MID, { o: 0, s: 0.4 });
  signed.to(4.9, 5.1, { o: 0 });

  // The bank waits 60 s and sends it again.
  hand.to(5.4, 6.4, { x: tAt(60) });
  tries[1].to(6.4, 6.6, { o: 1 });
  pass(second, 6.4);
  // Known: the program does not get it again.
  known.to(9.1, 9.3, { o: 1 }).to(10.0, 10.3, { o: 0 });
  second.to(9.4, 9.8, { o: 0 });
  // This answer gets through, and the bank stops.
  answer.set(9.8, { x: BACK[0], y: BACK[1], o: 1, s: 0.6 });
  answer.fly(9.9, 10.8, BACK, UP, [BANK[0] + 40, BANK[1] - 60]);
  answer.to(10.8, 11.0, { o: 0 });
  done.to(10.8, 11.0, { o: 1 });
  return s;
}
