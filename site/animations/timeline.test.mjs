// Tests of the timeline that turns the scenes' moves into CSS keyframes. Expected values
// are worked out by hand from the definitions (a quadratic Bézier, a cubic ease, percent
// of the loop), not taken from the code's output.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { quad, ease, Track, percent } from './timeline.mjs';

test('quad: the ends are the end points, the middle is the average of ends and control', () => {
  assert.deepEqual(quad([0, 0], [50, 100], [100, 0], 0), [0, 0]);
  assert.deepEqual(quad([0, 0], [50, 100], [100, 0], 1), [100, 0]);
  // B(0.5) = 0.25 p0 + 0.5 c + 0.25 p1
  assert.deepEqual(quad([0, 0], [50, 100], [100, 0], 0.5), [50, 50]);
  assert.deepEqual(quad([10, 20], [30, 40], [50, 60], 0.5), [30, 40]);
});

test('ease: fixed ends, symmetric, monotonic', () => {
  assert.equal(ease(0), 0);
  assert.equal(ease(1), 1);
  assert.ok(Math.abs(ease(0.5) - 0.5) < 1e-6);
  let last = -1;
  for (let i = 0; i <= 100; i++) {
    const v = ease(i / 100);
    assert.ok(v >= last, `not monotonic at ${i}`);
    assert.ok(Math.abs(v + ease(1 - i / 100) - 1) < 1e-6, `not symmetric at ${i}`);
    last = v;
  }
  // slow at the ends: the first tenth covers less than a tenth of the way
  assert.ok(ease(0.1) < 0.1);
});

test('percent: share of the loop, at most two decimals, no trailing zeros', () => {
  assert.equal(percent(0, 10), '0%');
  assert.equal(percent(10, 10), '100%');
  assert.equal(percent(2.5, 10), '25%');
  assert.equal(percent(1, 3), '33.33%');
  assert.throws(() => percent(-0.1, 10));
  assert.throws(() => percent(10.1, 10));
});

test('a track holds its rest state when nothing moves', () => {
  const t = new Track('k', 10, { x: 5, y: 6 });
  assert.equal(
    t.keyframes(),
    '@keyframes k{0%,100%{transform:translate(5px,6px) rotate(0deg) scale(1);opacity:1}}',
  );
  assert.equal(t.restRule(), 'transform:translate(5px,6px) rotate(0deg) scale(1);opacity:1');
});

test('to(): holds until the start, tweens to the end, then holds', () => {
  const t = new Track('k', 10, { x: 0 });
  t.to(1, 2, { x: 100 }).to(8, 9, { x: 0 });
  assert.deepEqual(
    t.frames.map((f) => [f.t, f.x]),
    [[0, 0], [1, 0], [2, 100], [8, 100], [9, 0], [10, 0]],
  );
});

test('set(): a jump is two frames a hundredth of a second apart', () => {
  const t = new Track('k', 10, { o: 1 });
  t.set(3, { o: 0 }).set(7, { o: 1 });
  assert.deepEqual(
    t.frames.map((f) => [f.t, f.o]),
    [[0, 1], [3, 1], [3.01, 0], [7, 0], [7.01, 1], [10, 1]],
  );
});

test('moves must go forward in time and stay inside the loop', () => {
  const t = new Track('k', 10, {});
  t.to(2, 3, { x: 1 });
  assert.throws(() => t.to(1, 2, { x: 2 }), /back in time/);
  assert.throws(() => t.to(9, 11, { x: 2 }), /outside/);
});

test('the loop must end where it starts, so the still is the first and the last frame', () => {
  const t = new Track('k', 10, { x: 0 });
  t.to(1, 2, { x: 100 });
  assert.throws(() => t.keyframes(), /does not end at rest/);
});

test('fly(): samples the curve with the ease, ends exactly on the target', () => {
  const t = new Track('k', 10, { x: 0, y: 0 });
  t.fly(1, 2, [0, 0], [50, 100], [100, 0], { samples: 4 });
  const xs = t.frames.filter((f) => f.t >= 1 && f.t <= 2);
  assert.equal(xs.length, 5);
  assert.deepEqual([xs[0].x, xs[0].y], [0, 0]);
  assert.deepEqual([xs[4].x, xs[4].y], [100, 0]);
  // the middle sample is at u = ease(0.5) = 0.5, the top of the curve (ease is solved
  // numerically, so compare to well under the one decimal the CSS keeps)
  assert.ok(Math.abs(xs[2].x - 50) < 1e-6 && Math.abs(xs[2].y - 50) < 1e-6);
});

test('keyframes: a tween starts eased, holds and flights are linear; equal frames share a rule', () => {
  const t = new Track('k', 4, { x: 0 });
  t.to(1, 2, { x: 10.04, s: 0.5 }).to(3, 4, { x: 0, s: 1 });
  const rest = 'transform:translate(0px,0px) rotate(0deg) scale(1);opacity:1';
  const half = 'transform:translate(10px,0px) rotate(0deg) scale(0.5);opacity:1';
  const eased = ';animation-timing-function:cubic-bezier(.45,0,.55,1)';
  assert.equal(
    t.keyframes(),
    `@keyframes k{0%,100%{${rest}}25%{${rest}${eased}}50%{${half}}75%{${half}${eased}}}`,
  );
});

test('fly() frames are linear, so the eased sampling is the only ease', () => {
  const t = new Track('k', 10, { x: 0, y: 0 });
  t.fly(1, 2, [0, 0], [50, 100], [100, 0], { samples: 4 }).to(5, 6, { x: 0, y: 0 });
  assert.ok(t.frames.filter((f) => f.t >= 1 && f.t < 2).every((f) => !f.eased));
  assert.ok(t.frames.find((f) => f.t === 5).eased);
});
