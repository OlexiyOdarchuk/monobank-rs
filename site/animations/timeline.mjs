// The timeline of the animations: each moving part of a scene is a Track, a list of
// states in seconds, written out as one CSS @keyframes rule. CSS and not SMIL, so that
// `prefers-reduced-motion` and the `#still` fragment can switch every move off.
//
// Every track ends where it starts: the first frame, the last frame and the still are one
// picture, so a loop never jumps and the page can show the still before anything moves.

// The one curve of every move: slow at both ends, as a thing that is thrown and caught.
export const EASE_CSS = 'cubic-bezier(.45,0,.55,1)';
const [X1, Y1, X2, Y2] = [0.45, 0, 0.55, 1];

const bez = (a, b, u) => 3 * a * u * (1 - u) ** 2 + 3 * b * u ** 2 * (1 - u) + u ** 3;

/** The same curve as EASE_CSS, for the moves the scenes sample themselves (flights). */
export function ease(t) {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  // x(u) is monotonic, so bisection finds the u that gives x = t.
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 40; i++) {
    const mid = (lo + hi) / 2;
    if (bez(X1, X2, mid) < t) lo = mid;
    else hi = mid;
  }
  return bez(Y1, Y2, (lo + hi) / 2);
}

/** A point of the quadratic Bézier curve from p0 over c to p1. */
export function quad(p0, c, p1, u) {
  const a = (1 - u) ** 2;
  const b = 2 * u * (1 - u);
  const d = u ** 2;
  return [a * p0[0] + b * c[0] + d * p1[0], a * p0[1] + b * c[1] + d * p1[1]];
}

/** The offset of second `t` in a loop of `duration` seconds, as a keyframe selector. */
export function percent(t, duration) {
  if (t < -1e-9 || t > duration + 1e-9) throw new Error(`${t} s is outside the loop of ${duration} s`);
  return `${Math.round((t / duration) * 10000) / 100}%`;
}

const DEFAULTS = { x: 0, y: 0, r: 0, s: 1, o: 1 };
const KEYS = Object.keys(DEFAULTS);
const JUMP = 0.01;

const round = (v, places) => {
  const f = 10 ** places;
  const n = Math.round(v * f) / f;
  return Object.is(n, -0) ? 0 : n;
};

function css(state) {
  return (
    `transform:translate(${round(state.x, 1)}px,${round(state.y, 1)}px) ` +
    `rotate(${round(state.r, 1)}deg) scale(${round(state.s, 2)});opacity:${round(state.o, 2)}`
  );
}

const same = (a, b) => KEYS.every((k) => Math.abs(a[k] - b[k]) < 0.05);

export class Track {
  /**
   * @param {string} name the @keyframes name
   * @param {number} duration the loop, in seconds
   * @param {Partial<typeof DEFAULTS>} rest the still: translate x, y, rotate r (deg), scale s, opacity o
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

  #check(t0, t1) {
    if (t0 < 0 || t1 > this.duration + 1e-9 || t1 < t0) {
      throw new Error(`${this.name}: ${t0}..${t1} s is outside the loop of ${this.duration} s`);
    }
    if (t0 < this.last.t - 1e-9) throw new Error(`${this.name}: ${t0} s goes back in time (at ${this.last.t} s)`);
  }

  #hold(t) {
    if (t > this.last.t + 1e-9) this.moves.push({ ...this.last, t, eased: false });
  }

  /** Stays still until `t0`, then moves to `props` by `t1` along the ease. */
  to(t0, t1, props) {
    this.#check(t0, t1);
    this.#hold(t0);
    this.last.eased = true;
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
   * Flies from p0 (where the track is) over the control point c to p1 between `t0` and
   * `t1`, along the ease, changing rotation, scale or opacity on the way if `props` asks.
   */
  fly(t0, t1, p0, c, p1, { samples = 8, ...props } = {}) {
    this.#check(t0, t1);
    this.#hold(t0);
    const from = this.last;
    if (Math.abs(from.x - p0[0]) > 0.5 || Math.abs(from.y - p0[1]) > 0.5) {
      throw new Error(`${this.name}: the flight at ${t0} s starts at ${p0}, the track is at ${from.x},${from.y}`);
    }
    const to = { ...from, ...props };
    for (let i = 1; i <= samples; i++) {
      const u = ease(i / samples);
      const [x, y] = quad(p0, c, p1, u);
      const frame = { t: t0 + ((t1 - t0) * i) / samples, x, y, eased: false };
      for (const k of ['r', 's', 'o']) frame[k] = from[k] + (to[k] - from[k]) * u;
      this.moves.push(frame);
    }
    return this;
  }

  /** The CSS of the still. */
  restRule() {
    return css(this.rest);
  }

  /** The @keyframes rule; fails when the track does not come back to rest. */
  keyframes() {
    const frames = this.frames;
    if (!same(frames[frames.length - 1], this.rest)) {
      throw new Error(`${this.name} does not end at rest: ${css(frames[frames.length - 1])} instead of ${css(this.rest)}`);
    }
    const rules = new Map();
    const seen = new Map();
    for (const f of frames) {
      const at = percent(f.t, this.duration);
      const body = css(f) + (f.eased ? `;animation-timing-function:${EASE_CSS}` : '');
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
