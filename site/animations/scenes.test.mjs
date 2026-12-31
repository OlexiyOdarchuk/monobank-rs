// Tests of what the scenes tell, against the processes they show. The expected order comes
// from the guides and the code named at each test, not from the scenes.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { CASTS, CUT, READY } from './lib.mjs';
import relay from './scenes/relay.mjs';
import dedup from './scenes/dedup.mjs';
import acquiring from './scenes/acquiring.mjs';
import testMode from './scenes/test-mode.mjs';
import laravel from './scenes/laravel.mjs';
import statement from './scenes/statement.mjs';
import lostAnswer from './scenes/lost-answer.mjs';

const STEP = 1 / 60;
/** A test of both sets: `make` gives the scene with the cast in turn, all its moves made. */
const both = (name, check) => {
  for (const [set, cast] of Object.entries(CASTS)) {
    test(`${set}: ${name}`, () => check((scene) => scene(cast).finish()));
  }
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
  both(`${scene.name}: the outcome goes out of sight before anything is put back to the start`, (make) => {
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

both('acquiring and lost answer: a call is with the SDK before the bank, an answer before your code', (make) => {
  for (const scene of [acquiring, lostAnswer]) {
    const s = make(scene);
    const { over, calls, answers } = s.cast;
    const atSdk = (p) => p.o > 0.9 && Math.abs(p.x - over[0]) < 3 && Math.abs(p.y - over[1]) < 30;
    for (const p of calls) {
      const there = when(s, p, atSdk);
      inOrder(when(s, p, shown), there, when(s, p, (q) => q.x > over[0] + 200 && q.o > 0.9), when(s, p, (q) => q.o < 0.1, there));
    }
    for (const p of answers) inOrder(when(s, p, (q) => q.x > over[0] + 200 && q.o > 0.9), when(s, p, atSdk), when(s, p, (q) => q.x < over[0] - 100 && q.o > 0.9, when(s, p, atSdk)));
  }
});

both('acquiring: the webhook: the seal, your code, then the answer; a refund ends "paid"', (make) => {
  const s = make(acquiring);
  const { ev, checked, heard, hand, button, repaid, returned } = s.cast;
  inOrder(when(s, ev, shown), when(s, checked, shown), when(s, ev, near(hand)), when(s, heard, shown));
  const paid = when(s, button, shown);
  const back = when(s, returned, shown);
  inOrder(paid, back, when(s, repaid, shown));
  assert.ok(when(s, button, (p) => p.o < 0.1, paid) > back);
});

// Receiver::handle in crates/monobank-personal/src/webhook/receiver.rs; the task of a target
// in relay/deliver.rs starts a job as soon as it is queued.
both('relay: the seal, the queues, your handler; a target runs beside it, and the answer waits for none', (make) => {
  const s = make(relay);
  const { you, ev, paw, checked, copies, ghost, answered, signs, tray, app } = s.cast;
  assert.equal(copies.length, 2, 'no copy for the target whose filter does not match');
  const out = copies.map((c) => when(s, c, shown));
  // a copy comes out of what the SDK holds
  copies.forEach((c, i) => near(ev.at(out[i]), 20)(c.at(out[i])) || assert.fail(`copy ${i} starts away from it`));
  const queued = copies.map((c) => when(s, c, (p) => p.o > 0.9 && Math.abs(p.x - tray) < 1));
  const handed = when(s, ev, near(paw, 3), READY + 2);
  let worked = handed; // his last move before the answer
  const done = when(s, answered, shown);
  for (let t = handed; t < done; t += STEP) if (you.root.at(t).y < you.root.at(0).y - 1) worked = t;
  inOrder(when(s, checked, shown), out[0], Math.max(...queued), handed, worked, done);
  const taken = copies.map((c) => when(s, c, (p) => p.o > 0.9 && p.x > app - 5));
  inOrder(handed, taken[0], worked);
  assert.ok(taken[1] > done, 'the bank does not wait for the target that is down');
  assert.ok(taken[1] > when(s, ghost, (p) => p.o < 0.1));
  inOrder(when(s, signs[0], shown), when(s, signs[2], shown));
});

// claim, then confirm, in crates/monobank-core/src/webhook/mod.rs.
both('dedup: the line is faint until your code is done; a lost answer breaks while the bolt is there', (make) => {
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

both('lost answer: your code sees the second coin, puts the order down itself, and asks then', (make) => {
  const s = make(lostAnswer);
  const { second, down, ask, twice, doubt, over } = s.cast;
  const taken = when(s, second, shown);
  inOrder(when(s, doubt, shown), when(s, doubt, (p) => p.x < over[0] - 200), taken, when(s, twice, shown), when(s, second, near(down, 1), taken), when(s, ask, shown));
  for (let t = taken; t < s.duration; t += STEP) assert.ok(second.at(t).x < over[0] - 100, 'the second order never gets to the SDK');
});

both('acquiring: the sign of a step lights when the step begins', (make) => {
  const s = make(acquiring);
  const { calls, answers, done, pay, ev } = s.cast;
  const starts = [calls[0], answers[0], pay, ev, calls[1], calls[2]].map((p) => when(s, p, (q) => q.o > 0.1));
  starts.forEach((t, i) => assert.ok(Math.abs(when(s, done[i], (p) => p.o > 0.1, 1) - t) < 0.7, `sign ${i}`));
});

// guides/laravel/monobank-laravel, "Webhooks": the path, the signature, the queue, the
// answer, the worker.
both('laravel: a wrong address is refused outside; the key, the seal, the queue, the answer, the listener', (make) => {
  const s = make(laravel);
  const { lost, wrong, ev, tag, door, seen, answer, answered, minute, big, ran, over, belt } = s.cast;
  for (let t = READY; t < s.duration; t += STEP) assert.ok(lost.at(t).x > over[0] + 200 && lost.at(t).y < 104, 'the stranger stays on the roof, far from the bank');
  const event = when(s, ev, shown);
  assert.ok(tag.at(event).o > 0.9, 'the event has the key');
  inOrder(
    when(s, wrong, shown), event, when(s, door, (p) => p.y < -90), when(s, ev, near(over, 3)), when(s, seen, shown),
    when(s, ev, (p) => p.o > 0.9 && Math.abs(p.x - belt) < 1), when(s, answer, shown), when(s, answered, shown), when(s, minute, (p) => p.r > 700), when(s, big, (p) => p.r > 10), when(s, ran, shown),
  );
});

// guides/personal/statements: from the newest window to the oldest, 60 s between two calls; a
// full window is asked for again, its older part.
both('statement: the windows from the newest to the oldest, a minute between two calls', (make) => {
  const s = make(statement);
  const { minute, from, to, pages, pile, read, left, window } = s.cast;
  const sent = pages.map((p) => when(s, p, shown));
  const landed = pages.map((p, i) => when(s, p, near(pile[i], 1), sent[i]));
  const frames = sent.map((t) => [from.at(t).x, to.at(t).x].map((x) => (x - left) / window));
  const [a, b, c, again, last] = frames;
  assert.deepEqual([a, b, c, last], [[3, 4], [2, 3], [1, 2], [0, 1]]);
  assert.ok(again[0] === 1 && again[1] > 1 && again[1] < 2, 'the older part of the full window');
  for (let i = 0; i < 5; i++) {
    inOrder(sent[i], when(s, read[i], shown), landed[i]);
    if (!i) continue;
    const turn = when(s, minute, (p) => p.r > 1, sent[i - 1]);
    const over = when(s, minute, (p) => p.r > 350, turn);
    inOrder(landed[i - 1], turn, over, when(s, to, (p) => Math.abs((p.x - left) / window - frames[i][1]) < 1e-6, turn), sent[i]);
    for (const track of [from, to]) assert.equal(track.at(over).x, track.at(sent[i - 1]).x, 'the frame waits for the minute');
  }
});

both('test mode: a board comes in finished, after the refusal, and before the slip goes back', (make) => {
  const s = make(testMode);
  const { refused, reasons } = s.cast;
  let last = READY;
  reasons.forEach((board, i) => {
    assert.equal(board.svg.match(/class="m/g).length, 1, 'nothing on it moves');
    const taken = when(s, refused[i], shown, last);
    const cross = when(s, refused[i].cross, shown, taken);
    const read = when(s, board, (p) => p.y >= 100, last);
    last = when(s, refused[i], (p) => p.y === refused[i].rest.y && p.x === refused[i].rest.x, read);
    inOrder(taken, cross, read, last);
  });
});

both('test mode: the refused slips do not get past the SDK', (make) => {
  const s = make(testMode);
  for (const p of s.cast.refused) for (let t = READY; t < s.duration; t += STEP) assert.ok(p.at(t).x < 560);
});

// ---- The hands ------------------------------------------------------------------------

/** Where hand `i` of a character is at second `t`: the arm turns in the drawing, the body
 *  moves with the drawing. */
const handAt = (who, i, t) => {
  const { joints, tips, at } = who.hands;
  const place = (p, [x, y]) => {
    const a = (p.r * Math.PI) / 180;
    const [px, py] = [x * p.s * p.sx, y * p.s * p.sy];
    return [p.x + px * Math.cos(a) - py * Math.sin(a), p.y + px * Math.sin(a) + py * Math.cos(a)];
  };
  const [jx, jy] = joints[i];
  const [ax, ay] = place(who.arms[i].at(t), [tips[i][0] - jx, tips[i][1] - jy]);
  const [x, y] = place(who.root.at(t), [(jx + ax - at[0]) * who.k, (jy + ay - at[1]) * who.k]);
  return [who.x + x, who.y + y];
};
/** How far the point is outside of a thing [half its width, half its height]. */
const gap = (thing, [hw, hh], [x, y]) => Math.hypot(Math.max(0, Math.abs(x - thing.x) - hw * thing.s), Math.max(0, Math.abs(y - thing.y) - hh * thing.s));

// Half sizes, as the pictograms in lib.mjs say them.
const [ENVELOPE, SLIP, PAGE, GLASS, TICK, SIGN] = [[44, 30], [32, 41], [35, 46], [24, 24], [20, 20], [32, 32]];
// A paw is a round end of this many pixels; so are the tips of a claw around its gap. Over
// Ferris's head the claws stand around a thing: beside a narrow one there is some room.
const HAND = 9;
const AROUND = 32;
/** While `thing` rests at `spot` (its place moves less than a pixel), the hands `which` are on it. */
const held = (s, who, which, thing, size, spot, what, reach = HAND) => {
  let seen = 0;
  for (let t = READY; t < s.duration - 0.2; t += STEP) {
    const [p, before, after] = [t, t - 0.1, t + 0.1].map((u) => thing.at(u));
    if (p.o < 0.9 || [p, before, after].some((q) => Math.hypot(q.x - spot[0], q.y - spot[1]) > 1.5 || q.o < 0.9)) continue;
    seen++;
    for (const i of which) {
      const d = gap(p, size, handAt(who, i, t));
      assert.ok(d < reach, `${what}: hand ${i} is ${d.toFixed(1)} px away at ${t.toFixed(2)} s`);
    }
  }
  assert.ok(seen > 5, `${what} is held for ${seen} frames`);
};

both('what the SDK holds, it holds with both hands', (make) => {
  const cases = [
    [relay, ({ ev }) => [[ev, ENVELOPE, 0, [0]]]], // the right one puts the copies on the line
    [dedup, ({ events }) => events.map((e) => [e, ENVELOPE])],
    [laravel, ({ ev }) => [[ev, ENVELOPE]]],
    [acquiring, ({ calls, answers, ev }) => [[calls[0], SLIP, 14], [calls[1], GLASS, 14], [calls[2], SLIP, 14], [answers[0], [30, 43], 14], [answers[1], TICK, 14], [ev, ENVELOPE, 14]]],
    [testMode, ({ refused }) => refused.map((p) => [p, SLIP, 14])],
    [statement, ({ pages }) => pages.map((p) => [p, PAGE, 14])],
    [lostAnswer, ({ calls, answers, doubt }) => [[calls[0], SLIP, 14], [calls[1], GLASS, 14], [answers[0], SLIP, 14], [doubt, SIGN, 2]]],
  ];
  for (const [scene, things] of cases) {
    const s = make(scene);
    const { sdk } = s.cast;
    things(s.cast).forEach(([thing, size, lift, hands = [0, 1]], i) => held(s, sdk, hands, thing, size, sdk.hold(lift), `${s.name}, thing ${i}`, sdk.claws ? AROUND : HAND));
  }
});

both('what your code holds, its hand is on', (make) => {
  const cases = [
    [relay, 0, ({ ev, paw }) => [[ev, ENVELOPE, [paw.x, paw.y]]]],
    [dedup, 0, ({ events, held }) => [[events[0], ENVELOPE, [held[0], held[1] + 12]]]],
    [acquiring, 1, ({ ev, answers, hand }) => [[ev, ENVELOPE, hand], [answers[0], [30, 43], hand], [answers[1], TICK, hand]]],
    [lostAnswer, 1, ({ second, answers, hand, got }) => [[second, SLIP, hand], [answers[0], SLIP, got]]],
  ];
  for (const [scene, side, things] of cases) {
    const s = make(scene);
    things(s.cast).forEach(([thing, size, spot], i) => held(s, s.cast.you, [side], thing, size, spot, `${s.name}, thing ${i}`));
  }
});
