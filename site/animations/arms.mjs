// Where the gopher's paws go when he holds a thing before his belly, as the SDK of the Go
// set does. His arms are short: they reach the middle of his belly and no more, so the paws
// lie on the thing near its edges. Plain geometry, in units of the drawing (600 x 600).

/** Where the arms turn: left and right. */
export const SHOULDERS = [[200, 280], [404, 284]];
/** The paws, where the drawing has them. */
export const PAWS = [[152, 246], [452, 238]];
/** The middle of what he holds, and how much an arm grows towards the viewer (Ferris's claws do the same). */
export const GRIP = { at: [302, 342], size: 1.15 };

// How far inside the edge a paw lies, and how far from the middle it is at most and at least.
const INSET = 10;
const WIDEST = 72;
const NARROWEST = 40;

/**
 * How far to turn both arms, in degrees, to hold a thing `half` wide on each side (in
 * pixels; `k` is the gopher's scale). The arms go down, and in from below: that is how he
 * catches. The rest of the circle, over the top, is a throw.
 */
export function holding(half, k) {
  const apart = Math.max(NARROWEST, Math.min(half / k - INSET, WIDEST));
  return SHOULDERS.map(([sx, sy], i) => {
    const [dx, dy] = [PAWS[i][0] - sx, PAWS[i][1] - sy];
    const reach = Math.hypot(dx, dy) * GRIP.size;
    const x = GRIP.at[0] + (i ? apart : -apart) - sx;
    const turn = ((Math.atan2(Math.sqrt(reach ** 2 - x ** 2), x) - Math.atan2(dy, dx)) * 180) / Math.PI;
    // The left arm turns against the clock, the right one with it.
    return i ? (turn + 360) % 360 : (turn - 360) % 360;
  });
}
