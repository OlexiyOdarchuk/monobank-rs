// The gopher's legs. MariaLetta's drawing (passing-air) has him in mid-jump, his feet out to
// the sides and higher than his bottom; on a floor he would sit. So his legs and feet are
// drawn anew here, in the same colours and lines, and this file works out where they are:
//   on the floor  both feet stay flat under him, and the body moves over them;
//   in the air    they spread to the sides, as in the drawing;
//   in between    they come under him before he lands.
// Plain geometry: a state in, places out. Lengths are in units of the drawing (600 x 600),
// around the point under the body (300, 470); `k` is its scale. Results are in pixels
// around the point of the floor he stands on.

/** How high the body is over the floor when he stands. */
export const STAND = 34;
/** The left foot, around its ankle; the right one is its mirror. `sole` is with the outline. */
export const FOOT = { sole: 17.4, toe: 44, heel: 16 };
/** The hips, inside the body: left and right. */
export const HIPS = [[-32, -36], [62, -36]];
/** The length a leg is drawn with. */
export const LEG = 50;

// The ankles: on the floor (x), and in the air (x, y and the turn of the foot).
const ON_FLOOR = [-34, 64];
const IN_AIR = [[-80, -39, -48], [120, -61, 20]];
// From how high up to how high he spreads his feet.
const SPREAD = [2, 26];
// How much further than its own squeeze the body goes down over bent knees.
const KNEES = 4;

const mix = (a, b, u) => a + (b - a) * u;

/** The body: a squeezed one bends the knees too, a stretched one stands on its toes. */
export const body = ({ x, y, r, sx, sy }, k) => ({ x, y: y - STAND * k * (1 - KNEES * (1 - sy)), r, sx, sy });

/**
 * Where the legs are: for the left and the right one, the `foot` and the `leg` from the hip.
 * `state` is the body's as if he had no legs: `y` is 0 on the floor and less in the air.
 */
export function legs(state, k) {
  const b = body(state, k);
  const a = (b.r * Math.PI) / 180;
  const onBody = ([px, py]) => {
    const [x, y] = [px * k * b.sx, py * k * b.sy];
    return [b.x + x * Math.cos(a) - y * Math.sin(a), b.y + x * Math.sin(a) + y * Math.cos(a)];
  };
  const h = Math.min(1, Math.max(0, (-state.y / k - SPREAD[0]) / (SPREAD[1] - SPREAD[0])));
  const u = h * h * (3 - 2 * h);
  return HIPS.map((hip, i) => {
    const [x, y, turn] = IN_AIR[i];
    const air = onBody([x, y]);
    const foot = {
      x: mix(b.x + ON_FLOOR[i] * k, air[0], u),
      y: mix(state.y - FOOT.sole * k, air[1], u),
      r: u * (turn + b.r),
    };
    const [hx, hy] = onBody(hip);
    const [dx, dy] = [foot.x - hx, foot.y - hy];
    return { foot, leg: { x: hx, y: hy, r: (Math.atan2(-dx, dy) * 180) / Math.PI, sy: Math.hypot(dx, dy) / (LEG * k) } };
  });
}
