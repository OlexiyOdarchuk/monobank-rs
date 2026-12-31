// The timeline of the animations: each moving part of a scene is a Track, a list of
// states in seconds, written out as one CSS @keyframes rule. CSS and not SMIL, so that
// `prefers-reduced-motion` and the `#still` fragment can switch every move off.
//
// Every track ends where it starts: the first frame, the last frame and the still are one
// picture, so a loop never jumps and the page can show the still before anything moves.
//
// A scene that tells a story rests on its still between two loops and uses `to()`, `set()`
// and `toss()`. A scene that never rests (the hero) says where a part is at every moment,
// with `curve()`, and `follow()` writes that down: then the speed closes the loop too.

// The curve of a move that is carried from one place to another: slow at both ends.
export const EASE_CSS = 'cubic-bezier(.45,0,.55,1)';

/** The curves of `to()`. A thrown thing uses none of them: see `toss()`. */
export const EASES = {
  io: EASE_CSS,
  // Arrives and settles: fast first, slow at the end.
  out: 'cubic-bezier(.16,.8,.4,1)',
  // Gathers speed: falls, or is pulled away.
  in: 'cubic-bezier(.6,0,.9,.45)',
  // Goes a little too far and comes back: a sign that pops up, a body after a push.
  back: 'cubic-bezier(.3,1.6,.6,1)',
  lin: 'linear',
};
/** The offset of second `t` in a loop of `duration` seconds, as a keyframe selector. */
export function percent(t, duration) {
  if (t < -1e-9 || t > duration + 1e-9) throw new Error(`${t} s is outside the loop of ${duration} s`);
  return `${Math.round((t / duration) * 10000) / 100}%`;
}

const DEFAULTS = { x: 0, y: 0, r: 0, s: 1, sx: 1, sy: 1, o: 1 };
const KEYS = Object.keys(DEFAULTS);
const JUMP = 0.01;

const round = (v, places) => {
  const f = 10 ** places;
  const n = Math.round(v * f) / f;
  return Object.is(n, -0) ? 0 : n;
};

// What the frames write: only the parts of the state that some frame of the track uses, so
// a sign that only fades does not repeat its angle and size in every frame. The list is one
// for the whole track, as a browser blends two transforms only when their functions match.
const PARTS = [
  [['x', 'y'], (f) => `translate(${round(f.x, 1)}px,${round(f.y, 1)}px)`],
  [['r'], (f) => `rotate(${round(f.r, 1)}deg)`],
  [['s', 'sx', 'sy'], (f) => {
    const [sx, sy] = [round(f.s * f.sx, 3), round(f.s * f.sy, 3)];
    return `scale(${sx === sy ? sx : `${sx},${sy}`})`;
  }],
];
const uses = (frames, keys) => frames.some((f) => keys.some((k) => f[k] !== DEFAULTS[k]));

/** Writes a frame of `frames` as CSS declarations. */
function css(state, frames) {
  const transform = PARTS.filter(([keys]) => uses(frames, keys)).map(([, write]) => write(state));
  return [
    ...(transform.length ? [`transform:${transform.join(' ')}`] : []),
    ...(uses(frames, ['o']) ? [`opacity:${round(state.o, 2)}`] : []),
  ].join(';');
}

// Two frames that look the same: a hidden part looks the same wherever it is.
const same = (a, b) => (a.o === 0 && b.o === 0) || KEYS.every((k) => Math.abs(a[k] - b[k]) < 0.05);
const lerp = (a, b, u) => a + (b - a) * u;

/**
 * A smooth motion that repeats every `duration` seconds, through `keys`: [second, value],
 * and if needed the speed it arrives with and the speed it leaves with (units per second;
 * two different ones are a bounce). Without speeds it turns at its highest and lowest keys
 * and never goes past them. The last key leads to the first, so there is no seam.
 */
export function curve(duration, keys) {
  const n = keys.length;
  keys.forEach(([t], i) => {
    if (t < 0 || t >= duration) throw new Error(`the key at ${t} s is not inside the loop of ${duration} s`);
    if (i && t <= keys[i - 1][0]) throw new Error(`the keys do not go forward at ${t} s`);
  });
  const span = (i) => (keys[(i + 1) % n][0] - keys[i][0] + duration) % duration || duration;
  const slope = (i) => (keys[(i + 1) % n][1] - keys[i][1]) / span(i);
  const speeds = keys.map(([, , arrives, leaves = arrives], i) => {
    if (arrives !== undefined) return [arrives, leaves];
    const [a, b] = [slope((i + n - 1) % n), slope(i)];
    // Fritsch and Carlson: at most three times the flatter side keeps the curve inside its keys.
    const v = a * b <= 0 ? 0 : Math.sign(a) * Math.min(Math.abs(a + b) / 2, 3 * Math.abs(a), 3 * Math.abs(b));
    return [v, v];
  });
  return (time) => {
    const t = ((time % duration) + duration) % duration;
    let i = keys.findLastIndex(([k]) => k <= t);
    if (i < 0) i = n - 1;
    const j = (i + 1) % n;
    const h = span(i);
    const u = ((t - keys[i][0] + duration) % duration) / h;
    return (
      (1 + 2 * u) * (1 - u) ** 2 * keys[i][1] + u * (1 - u) ** 2 * h * speeds[i][1] +
      u * u * (3 - 2 * u) * keys[j][1] + u * u * (u - 1) * h * speeds[j][0]
    );
  };
}

// How far a straight line between two frames of `follow()` may be from the motion.
const NEAR = { x: 0.6, y: 0.6, r: 0.25, s: 0.003, sx: 0.003, sy: 0.003, o: 0.015 };
const FPS = 60;

/** How far a move with this curve has come when `u` of its time is over, as CSS counts it. */
function eased(name, u) {
  const points = /cubic-bezier\((.*)\)/.exec(EASES[name] ?? '');
  if (!points) return u;
  const [x1, y1, x2, y2] = points[1].split(',').map(Number);
  const bezier = (a, b, p) => 3 * a * p * (1 - p) ** 2 + 3 * b * p * p * (1 - p) + p ** 3;
  let [lo, hi] = [0, 1];
  for (let i = 0; i < 40; i++) {
    const p = (lo + hi) / 2;
    if (bezier(x1, x2, p) < u) lo = p;
    else hi = p;
  }
  return bezier(y1, y2, (lo + hi) / 2);
}

export class Track {
  /**
   * @param {string} name the @keyframes name
   * @param {number} duration the loop, in seconds
   * @param {Partial<typeof DEFAULTS>} rest the still: translate x, y, rotate r (deg),
   *   scale s, stretch of one axis sx, sy, opacity o
   */
  constructor(name, duration, rest) {
    this.name = name;
    this.duration = duration;
    this.rest = { ...DEFAULTS, ...rest };
    this.moves = [{ t: 0, ...this.rest, eased: false }];
  }

  /** The frames, held to the end of the loop. */
  get frames() {
    const last = this.last;
    return last.t < this.duration - 1e-9 ? [...this.moves, { ...last, t: this.duration, eased: false }] : this.moves;
  }

  get last() {
    return this.moves[this.moves.length - 1];
  }

  /** The state at second `t`, as the browser shows it. */
  at(t) {
    const { frames } = this;
    const j = frames.findIndex((f) => f.t >= t);
    if (j <= 0) return { ...frames[j < 0 ? frames.length - 1 : 0] };
    const [a, b] = [frames[j - 1], frames[j]];
    const u = eased(a.eased, (t - a.t) / (b.t - a.t));
    return Object.fromEntries(KEYS.map((k) => [k, lerp(a[k], b[k], u)]));
  }

  #check(t0, t1) {
    if (t0 < 0 || t1 > this.duration + 1e-9 || t1 < t0) {
      throw new Error(`${this.name}: ${t0}..${t1} s is outside the loop of ${this.duration} s`);
    }
    if (t0 < this.last.t - 1e-9) throw new Error(`${this.name}: ${t0} s goes back in time (at ${this.last.t} s)`);
  }

  #hold(t) {
    if (t > this.last.t + 1e-9) this.moves.push({ ...this.last, t, eased: false });
  }

  /** Stays still until `t0`, then moves to `props` by `t1` along one of the EASES. */
  to(t0, t1, props, ease = 'io') {
    if (!EASES[ease]) throw new Error(`${this.name}: no ease ${ease}`);
    this.#check(t0, t1);
    this.#hold(t0);
    this.last.eased = ease;
    this.moves.push({ ...this.last, ...props, t: t1, eased: false });
    return this;
  }

  /** Jumps to `props` at `t` (in a hundredth of a second). */
  set(t, props) {
    this.#check(t, t + JUMP);
    this.#hold(t);
    this.moves.push({ ...this.last, ...props, t: t + JUMP, eased: false });
    return this;
  }

  /**
   * Is thrown to `props` between `t0` and `t1`: even speed across and a parabola up and
   * down, `height` above the straight line at the middle, as gravity makes it. Rotation,
   * scale and opacity change evenly on the way.
   */
  toss(t0, t1, props, height, samples = 8) {
    this.#check(t0, t1);
    this.#hold(t0);
    const from = this.last;
    const to = { ...from, ...props };
    from.eased = 'lin';
    for (let i = 1; i <= samples; i++) {
      const u = i / samples;
      const frame = { t: t0 + (t1 - t0) * u, eased: i < samples && 'lin' };
      for (const k of KEYS) frame[k] = lerp(from[k], to[k], u);
      frame.y -= 4 * height * u * (1 - u);
      this.moves.push(frame);
    }
    return this;
  }

  /**
   * Is at `motion(t)` at every second `t` of the loop. The motion is written as straight
   * steps, as few as keep to it (see NEAR), so it may bend at any moment.
   */
  follow(motion) {
    const n = Math.round(this.duration * FPS);
    const states = Array.from({ length: n + 1 }, (_, i) => ({ ...this.rest, ...motion((i / n) * this.duration) }));
    for (const end of [states[0], states[n]]) {
      if (KEYS.some((k) => Math.abs(end[k] - this.rest[k]) > 1e-6)) throw new Error(`${this.name}: the motion does not start and end at the still`);
    }
    const straight = (i, j) => {
      for (let m = i + 1; m < j; m++) {
        for (const k of KEYS) if (Math.abs(lerp(states[i][k], states[j][k], (m - i) / (j - i)) - states[m][k]) > NEAR[k]) return false;
      }
      return true;
    };
    this.last.eased = 'lin';
    for (let i = 0; i < n; ) {
      let j = i + 1;
      while (j < n && straight(i, j + 1)) j++;
      this.moves.push({ ...states[j], t: (j / n) * this.duration, eased: j < n && 'lin' });
      i = j;
    }
    return this;
  }

  /** Changes every frame, and the still, by the same linear `change`: the moves keep their curves. */
  map(change) {
    this.rest = { ...this.rest, ...change(this.rest) };
    this.moves = this.moves.map((f) => ({ ...f, ...change(f) }));
    return this;
  }

  /** The curve most of its moves have: the animation has it, and a frame names only another. */
  get ease() {
    const count = new Map();
    for (const { eased } of this.moves) if (eased) count.set(eased, (count.get(eased) ?? 0) + 1);
    let best = 'lin';
    for (const [k, n] of count) if (n > (count.get(best) ?? 0)) best = k;
    return EASES[best];
  }

  /** The CSS of the still. */
  restRule() {
    return css(this.rest, this.frames);
  }

  /** The @keyframes rule; fails when the track does not come back to rest. */
  keyframes() {
    const frames = this.frames;
    if (!same(frames[frames.length - 1], this.rest)) {
      throw new Error(`${this.name} does not end at rest: ${css(frames[frames.length - 1], frames)} instead of ${css(this.rest, frames)}`);
    }
    const rules = new Map();
    const seen = new Map();
    for (const f of frames) {
      const at = percent(f.t, this.duration);
      const body = css(f, frames) + (f.eased && EASES[f.eased] !== this.ease ? `;animation-timing-function:${EASES[f.eased]}` : '');
      if (seen.has(at) && seen.get(at) !== body) {
        throw new Error(`${this.name}: two different frames at ${at}; make the moves longer`);
      }
      if (seen.has(at)) continue;
      seen.set(at, body);
      if (!rules.has(body)) rules.set(body, []);
      rules.get(body).push(at);
    }
    const parts = [...rules].map(([body, at]) => `${at.join(',')}{${body}}`);
    return `@keyframes ${this.name}{${parts.join('')}}`;
  }
}
