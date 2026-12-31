// Tests of the timeline that turns the scenes' moves into CSS keyframes. Expected values
// are worked out by hand from the definitions (a parabola, percent of the loop), not taken
// from the code's output.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Track, EASES, percent } from './timeline.mjs';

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
