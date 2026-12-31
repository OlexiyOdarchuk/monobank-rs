// Tests of the hands that hold things. Expected values come from what a hand does (it lies
// on the thing, near its edge, and both do the same), not from the code's output.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { GRIP, PAWS, SHOULDERS, holding } from './arms.mjs';

const K = 0.4;
/** Where paw `i` is when its arm is turned by `r` and drawn `s` times, in the drawing. */
const paw = (i, r, s) => {
  const a = (r * Math.PI) / 180;
  const [dx, dy] = [(PAWS[i][0] - SHOULDERS[i][0]) * s, (PAWS[i][1] - SHOULDERS[i][1]) * s];
  return [SHOULDERS[i][0] + dx * Math.cos(a) - dy * Math.sin(a), SHOULDERS[i][1] + dx * Math.sin(a) + dy * Math.cos(a)];
};
// The half width of what is held, in pixels: a tick, a magnifying glass, a slip, an envelope.
const THINGS = [17, 20, 24, 32, 44];

test('both paws lie on the thing, on its left and on its right half', () => {
  for (const half of THINGS) {
    const [l, r] = holding(half, K).map((turn, i) => paw(i, turn, GRIP.size));
    const [x0, x1] = [GRIP.at[0] - half / K, GRIP.at[0] + half / K];
    assert.ok(l[0] >= x0 - 1 && l[0] < GRIP.at[0], `left ${l[0]} on ${x0}..${x1}`);
    assert.ok(r[0] <= x1 + 1 && r[0] > GRIP.at[0], `right ${r[0]} on ${x0}..${x1}`);
    // no higher or lower than the smallest thing that has this width
    const tall = Math.min(half, 30) / K;
    for (const [, y] of [l, r]) assert.ok(Math.abs(y - GRIP.at[1]) <= tall, `${y} beside the thing of ${half}`);
  }
});

test('the wider the thing, the further apart the paws', () => {
  let last = 0;
  for (const half of THINGS) {
    const [l, r] = holding(half, K).map((turn, i) => paw(i, turn, GRIP.size)[0]);
    assert.ok(r - l >= last - 1e-9);
    last = r - l;
  }
});

test('the paws come from below, as arms do that catch: each turns down and in', () => {
  for (const half of THINGS) {
    const [l, r] = holding(half, K);
    assert.ok(l < -90 && l > -270, `left ${l}`);
    assert.ok(r > 90 && r < 270, `right ${r}`);
  }
});
