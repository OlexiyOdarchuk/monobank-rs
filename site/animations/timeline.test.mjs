// Tests of the timeline that turns the scenes' moves into CSS keyframes. Expected values
// are worked out by hand from the definitions (a parabola, percent of the loop), not taken
// from the code's output.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Track, EASES, curve, percent } from './timeline.mjs';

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
    '@keyframes k{0%,100%{transform:translate(5px,6px)}}',
  );
  assert.equal(t.restRule(), 'transform:translate(5px,6px)');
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

test('keyframes: equal frames share a rule; a hold says nothing about its ease', () => {
  const t = new Track('k', 4, { x: 0 });
  t.to(1, 2, { x: 10.04, s: 0.5 }).to(3, 4, { x: 0, s: 1 });
  // both moves have the common ease, so the track has it and no frame repeats it
  assert.equal(t.ease, EASES.io);
  const rest = 'transform:translate(0px,0px) scale(1)';
  const half = 'transform:translate(10px,0px) scale(0.5)';
  assert.equal(t.keyframes(), `@keyframes k{0%,25%,100%{${rest}}50%,75%{${half}}}`);
});

test('to(): the most used ease is the one of the track, the others are on the frames they start from', () => {
  const t = new Track('k', 10, { x: 0 });
  t.to(1, 2, { x: 10 }, 'out').to(3, 4, { x: 0 }, 'in').to(5, 6, { x: 10 }, 'out').to(7, 8, { x: 0 }, 'out');
  assert.equal(t.ease, EASES.out);
  const css = t.keyframes();
  assert.ok(css.includes(`30%{transform:translate(10px,0px);animation-timing-function:${EASES.in}}`), css);
  assert.equal(css.split('animation-timing-function').length, 2, css);
  assert.throws(() => t.to(8, 9, { x: 1 }, 'bounce'), /no ease/);
});

test('sx and sy stretch one axis on top of the scale', () => {
  const t = new Track('k', 10, { s: 0.5, sx: 1.2, sy: 0.8 });
  // 0.5 x 1.2 = 0.6 and 0.5 x 0.8 = 0.4
  assert.equal(t.restRule(), 'transform:scale(0.6,0.4)');
});

test('toss(): a thrown thing: even speed across, a parabola up and down, `height` over the middle', () => {
  const t = new Track('k', 10, { x: 0, y: 100, r: 0 });
  t.toss(2, 4, { x: 200, y: 100, r: 40 }, 80, 4);
  const f = t.frames.filter((k) => k.t >= 2 && k.t <= 4);
  assert.deepEqual(f.map((k) => k.t), [2, 2.5, 3, 3.5, 4]);
  assert.deepEqual(f.map((k) => k.x), [0, 50, 100, 150, 200]);
  assert.equal(t.ease, EASES.lin);
  // y = 100 - 4 * 80 * u(1 - u): 60 up at a quarter of the way, 80 at the half
  assert.deepEqual(f.map((k) => k.y), [100, 40, 20, 40, 100]);
  assert.deepEqual(f.map((k) => k.r), [0, 10, 20, 30, 40]);
});

test('toss(): ends of different heights: the arc is added to the straight line between them', () => {
  const t = new Track('k', 10, { x: 0, y: 0 });
  t.toss(0, 1, { x: 10, y: 100 }, 40, 2);
  assert.equal(t.frames[1].y, 50 - 40);
  assert.equal(t.frames[2].y, 100);
});

test('a track writes only what it changes, the same list in every frame', () => {
  const t = new Track('k', 10, { o: 0 });
  t.to(0, 5, { o: 1 }, 'lin').to(5, 10, { o: 0 }, 'lin');
  assert.equal(t.keyframes(), '@keyframes k{0%,100%{opacity:0}50%{opacity:1}}');
  const turn = new Track('k', 10, {});
  turn.to(0, 5, { r: 90 }).to(5, 10, { r: 0 });
  // the frames that are upright still say rotate(0deg): two transforms blend only when they match
  assert.ok(turn.keyframes().includes('100%{transform:rotate(0deg)}'));
});

test('a part that is hidden at rest may end anywhere, as long as it is hidden', () => {
  const t = new Track('k', 10, { x: 0, o: 0 });
  t.set(1, { o: 1 }).to(2, 3, { x: 50 }).set(4, { o: 0 });
  assert.doesNotThrow(() => t.keyframes());
  const seen = new Track('k', 10, { x: 0, o: 0 });
  seen.set(1, { o: 1 });
  assert.throws(() => seen.keyframes(), /does not end at rest/);
});

const near = (a, b, eps = 1e-6) => assert.ok(Math.abs(a - b) < eps, `${a} is not ${b}`);

test('curve(): goes through its keys, and around the loop', () => {
  const c = curve(4, [[1, 10], [2, 30], [3, -5]]);
  for (const [t, v] of [[1, 10], [2, 30], [3, -5]]) for (const turn of [-4, 0, 4]) near(c(t + turn), v);
});

test('curve(): turns at its highest and lowest key and does not go past them', () => {
  const c = curve(4, [[1, 10], [2, 30], [3, -5]]);
  for (let t = 0; t < 4; t += 0.01) assert.ok(c(t) <= 30 + 1e-9 && c(t) >= -5 - 1e-9, `${c(t)} at ${t}`);
});

test('curve(): the same place and speed on both sides of the seam', () => {
  const c = curve(4, [[0, 0], [1, 10], [3, -10]]);
  const h = 1e-5;
  near(c(4 - h), c(h), 1e-3);
  near((c(4) - c(4 - h)) / h, (c(h) - c(0)) / h, 1e-2);
  assert.ok(Math.abs((c(h) - c(0)) / h) > 1, 'it passes the seam in motion');
});

test('curve(): with the speeds at its ends a move is the parabola of a throw', () => {
  // y = 100 - 200t + 200t^2 between 0 and 1 s: speed -200 at 0, +200 at 1, 50 at the top
  const c = curve(3, [[0, 100, 0, -200], [1, 100, 200, 0]]);
  for (const t of [0.25, 0.5, 0.75]) near(c(t), 100 - 200 * t + 200 * t * t);
  // the second speed of a key is the one it leaves with: here it stays on the floor
  near(c(2), 100);
});

test('curve(): its keys go forward and stay inside the loop', () => {
  assert.throws(() => curve(4, [[2, 1], [1, 0]]), /forward/);
  assert.throws(() => curve(4, [[0, 1], [4, 0]]), /inside/);
});

test('follow(): the frames stay on the motion, and the loop closes', () => {
  const motion = (t) => ({ x: 100 * Math.sin((2 * Math.PI * t) / 4), r: 20 * Math.sin((4 * Math.PI * t) / 4) });
  const t = new Track('k', 4, {});
  t.follow(motion);
  const f = t.frames;
  assert.equal(f[0].t, 0);
  near(f.at(-1).t, 4);
  near(f.at(-1).x, 0);
  assert.ok(f.length < 240 / 2, `${f.length} frames`);
  for (let i = 1; i < f.length; i++) {
    const mid = motion((f[i - 1].t + f[i].t) / 2);
    near((f[i - 1].x + f[i].x) / 2, mid.x, 0.6);
    near((f[i - 1].r + f[i].r) / 2, mid.r, 0.3);
  }
  assert.doesNotThrow(() => t.keyframes());
});

test('follow(): the motion starts at the still and comes back to it', () => {
  assert.throws(() => new Track('k', 4, { x: 5 }).follow(() => ({ x: 0 })), /still/);
  assert.throws(() => new Track('k', 4, {}).follow((t) => ({ x: t })), /still/);
});

test('at(): where the browser has the part at a second, between two frames by their ease', () => {
  const t = new Track('k', 10, { x: 10 });
  t.to(1, 2, { x: 110 }, 'lin').to(3, 4, { x: 10 }, 'io').to(5, 6, { x: 110 }, 'out');
  assert.equal(t.at(0).x, 10);
  near(t.at(1.25).x, 35);
  assert.equal(t.at(2.5).x, 110);
  near(t.at(3.5).x, 60, 1e-4); // 'io' is the same from both ends
  // cubic-bezier(.16,.8,.4,1) at p = 1/2: x = (3 * .16 + 3 * .4 + 1) / 8 = .335, y = (3 * .8 + 3 + 1) / 8 = .8
  near(t.at(5.335).x, 90, 1e-3);
  assert.equal(t.at(10).x, 110);
});
