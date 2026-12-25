// The hero: the card of the brand pictures thrown from Ferris to the gopher and back.
// Rust and Go hand the same card to each other: two SDKs for one bank. The still is the
// picture passing-air itself, so the page looks the same before and after it plays.
import { Scene, brand } from '../lib.mjs';

export default function hero() {
  const art = brand();
  // Once, in 5 s: it needs no stop button (WCAG 2.2.2), so the READMEs can show it too.
  const s = new Scene({ name: 'hero', viewBox: [-50, 0, 2050, 900], duration: 5, loops: 1 });
  s.defs = art.symbols;
  s.add(art.flights);

  const ferris = s.mover({}, '<use href="#ferris" x="-40" y="180" width="1000" height="667"/>');
  const gopher = s.mover({}, '<use href="#gopher" x="1240" y="120" width="740" height="740"/>');
  const signal = s.mover({}, art.arcs);
  // The card turns around its middle; in passing-air that is (1000, 190).
  const card = s.mover({ x: 1000, y: 190, r: -8 }, `<g transform="translate(-200 -126)">${art.card}</g>`);

  const top = [1000, 190];
  // The ends of the two flight lines of the picture: the gopher's paw, Ferris's back.
  const atGopher = [1345, 375];
  const atFerris = [615, 335];

  // The signal goes quiet while the card is in the air and comes back when it is home.
  signal.to(0.25, 0.35, { o: 0 }).to(3.8, 3.95, { o: 1 });

  // Down the right line into the gopher's paw; he gives a little under its weight.
  card.fly(0.35, 0.85, top, [1320, 150], atGopher, { r: 16, s: 0.45 });
  gopher.to(0.82, 0.92, { y: 12 }).to(0.92, 1.15, { y: 0 });

  // He throws it back over the top to Ferris.
  gopher.to(1.45, 1.6, { y: -22 }).to(1.6, 1.85, { y: 0 });
  card.fly(1.5, 1.95, atGopher, [1320, 150], top, { r: -8, s: 0.8 });
  card.fly(1.95, 2.4, top, [680, 150], atFerris, { r: -10, s: 0.5 });
  ferris.to(2.37, 2.47, { y: 12 }).to(2.47, 2.7, { y: 0 });

  // Ferris sends it up to where it started.
  ferris.to(3.1, 3.25, { y: -18 }).to(3.25, 3.5, { y: 0 });
  card.fly(3.15, 3.75, atFerris, [680, 150], top, { r: -8, s: 1 });
  return s;
}
