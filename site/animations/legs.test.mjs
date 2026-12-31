// Tests of the gopher's legs. Expected values come from what legs do (a foot on the floor
// stays there, a leg reaches from the hip to the ankle), not from the code's output.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { CASTS } from './lib.mjs';
import { FOOT, HIPS, LEG, STAND, body, legs } from './legs.mjs';
import hero from './scenes/hero.mjs';
import relay from './scenes/relay.mjs';
import dedup from './scenes/dedup.mjs';
import acquiring from './scenes/acquiring.mjs';
import laravel from './scenes/laravel.mjs';
import testMode from './scenes/test-mode.mjs';
import statement from './scenes/statement.mjs';
import lostAnswer from './scenes/lost-answer.mjs';

const near = (a, b, eps, what = '') => assert.ok(Math.abs(a - b) <= eps, `${what} ${a} is not ${b}`);
const state = (over = {}) => ({ x: 0, y: 0, r: 0, sx: 1, sy: 1, ...over });
/** Where a point of a part's drawing is, by the order translate, rotate, scale. */
const place = (p, [px, py], k = 1) => {
  const a = ((p.r ?? 0) * Math.PI) / 180;
  const [x, y] = [px * k * (p.sx ?? 1), py * k * (p.sy ?? 1)];
  return [(p.x ?? 0) + x * Math.cos(a) - y * Math.sin(a), (p.y ?? 0) + x * Math.sin(a) + y * Math.cos(a)];
};
const K = 1.233;

test('on the floor both feet are flat on it, in one place, whatever the body does', () => {
  const still = legs(state(), K);
  for (const sy of [0.84, 0.9, 1, 1.07]) for (const r of [-7, 0, 5]) {
    const now = legs(state({ sy, r, sx: 1 + (1 - sy) / 2 }), K);
    now.forEach(({ foot }, i) => {
      near(foot.y + FOOT.sole * K, 0, 1e-9, 'sole');
      near(foot.r, 0, 1e-9, 'angle');
      near(foot.x, still[i].foot.x, 1e-9, 'place');
    });
  }
});

test('the body stands clearly above the floor, and still does in a crouch', () => {
  assert.ok(-body(state(), K).y >= 25 * K);
  assert.ok(-body(state({ sy: 0.86 }), K).y >= 12 * K);
});

test('the feet stand under the body, one on each side of its middle', () => {
  const [l, r] = legs(state(), K);
  assert.ok(l.foot.x < 15 * K && r.foot.x > 15 * K, 'the middle of the body is 15 right of its axis');
  for (const { foot } of [l, r]) assert.ok(foot.x > -85 * K && foot.x < 115 * K);
});

test('a leg reaches from the hip in the body to the ankle, on the floor and in the air', () => {
  for (const s of [state(), state({ sy: 0.86, sx: 1.07, r: 4 }), state({ y: -20, r: -6 }), state({ y: -60, sy: 1.04 }), state({ y: -3 })]) {
    const b = body(s, K);
    legs(s, K).forEach(({ foot, leg }, i) => {
      const hip = place(b, HIPS[i], K);
      const [top, end] = [place(leg, [0, 0], K), place(leg, [0, LEG], K)];
      near(top[0], hip[0], 1e-6, 'hip x');
      near(top[1], hip[1], 1e-6, 'hip y');
      near(end[0], foot.x, 1e-6, 'ankle x');
      near(end[1], foot.y, 1e-6, 'ankle y');
    });
  }
});

test('no part of a foot goes through the floor, and the way up has no jump in it', () => {
  let last = legs(state(), K);
  for (let h = 0; h <= 90; h += 0.5) {
    const now = legs(state({ y: -h }), K);
    now.forEach(({ foot }, i) => {
      for (const p of [[FOOT.toe * (i ? 1 : -1), FOOT.sole], [FOOT.heel * (i ? -1 : 1), FOOT.sole]]) assert.ok(place(foot, p, K)[1] <= 1e-6, `foot ${i} at ${h}`);
      near(foot.x, last[i].foot.x, 4, 'x');
      near(foot.y, last[i].foot.y, 6, 'y');
      near(foot.r, last[i].foot.r, 4, 'r');
    });
    last = now;
  }
});

test('in the air the feet spread to the sides and turn out', () => {
  const [stand, air] = [legs(state(), K), legs(state({ y: -45 }), K)];
  assert.ok(air[0].foot.x < stand[0].foot.x - 20 * K && air[1].foot.x > stand[1].foot.x + 20 * K);
  assert.ok(air[0].foot.r < -20 && air[1].foot.r > 10);
});

const scenes = [relay, dedup, acquiring, testMode, statement, lostAnswer];
const casts = [
  [hero, 'both sets'],
  ...scenes.map((scene) => [scene, 'rust']),
  ...[...scenes, laravel].map((scene) => [scene, 'go']),
];
for (const [make, set] of casts) {
  test(`${set}: ${make.name}: while he stands his feet are on the floor, and they do not slide`, () => {
    const s = make(CASTS[set]);
    // In the Go set he is the SDK: he bends and rises on his toes, but never leaves the floor.
    const g = s.cast.g ?? (set === 'go' ? s.cast.sdk : s.cast.you);
    const air = Array.from({ length: Math.round(s.duration * 60) }, (_, i) => [i / 60, g.root.at(i / 60).y]);
    s.finish();
    const NEAR = 0.7; // what follow() may be off the motion, and the rounding
    let stood = 0;
    for (const [t, y] of air) {
      if (y < -1e-6) continue;
      stood++;
      g.feet.forEach((track, i) => {
        const now = track.at(t);
        near(now.y + FOOT.sole * g.k, 0, NEAR, `sole ${i} at ${t}`);
        near(now.x, legs(state(), g.k)[i].foot.x, NEAR, `foot ${i} at ${t}`);
      });
    }
    assert.ok(set === 'go' ? stood === air.length : stood > 60 && stood < air.length, `${stood} of ${air.length} frames on the floor`);
  });
}

test('hero: place and speed are the same on both sides of the seam', () => {
  const s = hero();
  s.finish();
  const { g, flight, card } = s.cast;
  const T = s.duration;
  const h = 1 / 60;
  // the units a second that a change of speed may be: straight steps are not smooth ones
  const slack = { x: 75, y: 75, r: 45, sx: 0.4, sy: 0.4, s: 0.4 };
  for (const track of [g.root, ...g.feet, ...g.shins, g.armL, g.armR, flight, card]) {
    for (const k of Object.keys(slack)) {
      near(track.at(T)[k], track.at(0)[k], 1e-6, `${track.name} ${k}`);
      near((track.at(T)[k] - track.at(T - h)[k]) / h, (track.at(h)[k] - track.at(0)[k]) / h, slack[k], `${track.name} speed of ${k}`);
    }
  }
});

test('hero: from the catch to the throw his paw is on the card', () => {
  const s = hero();
  s.finish();
  const { g, flight, card, times, at } = s.cast;
  for (let t = times.catch; t <= times.throw; t += 1 / 60) {
    const arm = g.armL.at(t);
    // the paw turns around the shoulder
    const a = (arm.r * Math.PI) / 180;
    const [dx, dy] = [g.grip[0] - 200, g.grip[1] - 280];
    const turned = place(g.root.at(t), [200 + dx * Math.cos(a) - dy * Math.sin(a) - 300, 280 + dx * Math.sin(a) + dy * Math.cos(a) - 470], g.k);
    const c = card.at(t);
    const p = [g.x + turned[0] - (at.x + flight.at(t).x), g.y + turned[1] - (at.y + flight.at(t).y)];
    const b = (-c.r * Math.PI) / 180;
    const [u, v] = [(p[0] * Math.cos(b) - p[1] * Math.sin(b)) / c.s, (p[0] * Math.sin(b) + p[1] * Math.cos(b)) / c.s];
    assert.ok(Math.abs(u) <= 200 && Math.abs(v) <= 126, `paw at ${Math.round(u)}, ${Math.round(v)} of the card at ${t.toFixed(2)} s`);
  }
});
