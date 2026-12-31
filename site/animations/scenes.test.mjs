// Tests of what the scenes tell, against the processes they show. The expected order comes
// from the guides and the code named at each test, not from the scenes.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { CUT, READY } from './lib.mjs';
import relay from './scenes/relay.mjs';
import dedup from './scenes/dedup.mjs';
import acquiring from './scenes/acquiring.mjs';
import testMode from './scenes/test-mode.mjs';
import laravel from './scenes/laravel.mjs';
import statement from './scenes/statement.mjs';
import lostAnswer from './scenes/lost-answer.mjs';

const STEP = 1 / 60;
const make = (scene) => {
  const s = scene();
  s.finish();
  return s;
};
/** The first second after `from` when `is(state)` holds, or a failure. */
const when = (s, track, is, from = READY) => {
  for (let t = from; t <= s.duration; t += STEP) if (is(track.at(t))) return t;
  return assert.fail(`${track.name} never gets there after ${from.toFixed(2)} s`);
};
const shown = (p) => p.o > 0.9;
const near = (to, d = 25) => (p) => p.o > 0.9 && Math.hypot(p.x - (to.x ?? to[0]), p.y - (to.y ?? to[1])) < d;
const inOrder = (...times) => times.forEach((t, i) => i && assert.ok(t > times[i - 1], `step ${i} at ${t.toFixed(2)} s, step ${i - 1} at ${times[i - 1].toFixed(2)} s`));

for (const scene of [relay, dedup, acquiring, testMode, laravel, statement, lostAnswer]) {
  test(`${scene.name}: the outcome goes out of sight before anything is put back to the start`, () => {
    const s = make(scene);
    assert.equal(s.stage.at(0).o, 1);
    assert.equal(s.stage.at(CUT).o, 0);
    assert.equal(s.stage.at(READY).o, 1);
    for (const track of s.tracks) {
      if (track === s.stage) continue;
      const still = track.at(0);
      const start = track.at(CUT + 0.02);
      for (let t = 0; t < READY - 0.45; t += STEP) {
        if (s.stage.at(t).o < 1e-6) continue;
        const [now, then] = [track.at(t), t < CUT ? still : start];
        for (const k of ['x', 'y', 'r', 's', 'sx', 'sy', 'o']) assert.ok(Math.abs(now[k] - then[k]) < 1e-6, `${track.name}: ${k} at ${t.toFixed(2)} s`);
      }
    }
  });
}

test('acquiring and lost answer: a call is with Ferris before the bank, an answer before the gopher', () => {
  for (const scene of [acquiring, lostAnswer]) {
    const s = make(scene);
    const { over, calls, answers } = s.cast;
    const ferris = (p) => p.o > 0.9 && Math.abs(p.x - over[0]) < 3 && Math.abs(p.y - over[1]) < 30;
    for (const p of calls) {
      const there = when(s, p, ferris);
      inOrder(when(s, p, shown), there, when(s, p, (q) => q.x > over[0] + 200 && q.o > 0.9), when(s, p, (q) => q.o < 0.1, there));
    }
    for (const p of answers) inOrder(when(s, p, (q) => q.x > over[0] + 200 && q.o > 0.9), when(s, p, ferris), when(s, p, (q) => q.x < over[0] - 100 && q.o > 0.9, when(s, p, ferris)));
  }
});

test('acquiring: the webhook: the seal, your code, then the answer; a refund ends "paid"', () => {
  const s = make(acquiring);
  const { ev, checked, heard, hand, button, repaid, returned } = s.cast;
  inOrder(when(s, ev, shown), when(s, checked, shown), when(s, ev, near(hand)), when(s, heard, shown));
  const paid = when(s, button, shown);
  const back = when(s, returned, shown);
  inOrder(paid, back, when(s, repaid, shown));
  assert.ok(when(s, button, (p) => p.o < 0.1, paid) > back);
});

// Receiver::handle in crates/monobank-personal/src/webhook/receiver.rs.
test('relay: the seal, the queues, your handler, the answer; only then the targets', () => {
  const s = make(relay);
  const { ev, paw, checked, copies, answered, signs, tray, app } = s.cast;
  assert.equal(copies.length, 2, 'no copy for the target whose filter does not match');
  const queued = copies.map((c) => when(s, c, (p) => p.o > 0.9 && Math.abs(p.x - tray) < 1));
  const done = when(s, answered, shown);
  inOrder(when(s, checked, shown), when(s, copies[0], shown), Math.max(...queued), when(s, ev, near(paw, 3), READY + 2), done);
  for (const c of copies) assert.ok(when(s, c, (p) => p.o > 0.9 && p.x > app - 5) > done);
  assert.ok(when(s, signs[2], shown) > when(s, signs[0], shown));
});

// claim, then confirm, in crates/monobank-core/src/webhook/mod.rs.
test('dedup: the line is faint until your code is done; a lost answer breaks while the bolt is there', () => {
  const s = make(dedup);
  const { line, handled, answered, loss, events } = s.cast;
  const claimed = when(s, line, (p) => p.o > 0.1 && p.sx > 0.9);
  assert.ok(line.at(claimed).o < 0.6);
  inOrder(claimed, when(s, handled, shown), when(s, line, shown), when(s, loss.pieces[0], shown), when(s, answered, shown));
  // both losses, each with the pieces apart before the bolt goes
  let t = READY;
  for (const e of [null, events[1]]) {
    const bolt = when(s, loss.flash, shown, t);
    if (e) for (const k of ['x', 'y']) assert.equal(e.at(bolt)[k], e.at(s.duration)[k], 'the repeat is in the basket');
    const apart = when(s, loss.pieces[0], (p) => p.o > 0.9 && p.r < -10, bolt);
    t = when(s, loss.flash, (p) => p.o < 0.9, bolt);
    inOrder(bolt, apart, t);
  }
});

test('lost answer: the gopher sees the second coin, puts the order down himself, and asks then', () => {
  const s = make(lostAnswer);
  const { second, down, ask, twice, doubt, over } = s.cast;
  const taken = when(s, second, shown);
  inOrder(when(s, doubt, shown), when(s, doubt, (p) => p.x < over[0] - 200), taken, when(s, twice, shown), when(s, second, near(down, 1), taken), when(s, ask, shown));
  for (let t = taken; t < s.duration; t += STEP) assert.ok(second.at(t).x < over[0] - 100, 'the second order never gets to Ferris');
});

test('test mode: the refused slips do not get past Ferris', () => {
  const s = make(testMode);
  for (const p of s.cast.refused) for (let t = READY; t < s.duration; t += STEP) assert.ok(p.at(t).x < 560);
});
