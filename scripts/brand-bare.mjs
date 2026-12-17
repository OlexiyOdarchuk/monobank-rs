// Writes the "bare" variants of the pictures in assets/brand: the same drawing with the
// card's colours and the ink of the motion lines behind CSS custom properties, so that a
// page can show a black card on paper and a white card on the dark theme. Nothing is
// redrawn: only those colours change, the empty 600x600 frame of the gopher drawings
// (a rect with fill:none) is dropped, and passing-air's frame is widened so Ferris's claw
// is not cut off. The original files stay as they are.
//
//     node scripts/brand-bare.mjs          writes the files
//     node scripts/brand-bare.mjs --check  fails if a written file is out of date
//
// For each picture X it writes:
//   X-bare.svg        custom properties with black-card defaults; for inlining into a page
//                     that sets them (--card-bg, --card-fg, --card-chip, --card-edge,
//                     --ink-lines)
//   X-bare-light.svg  fixed colours, black card, for an <img> on a light page
//   X-bare-dark.svg   fixed colours, white card, for an <img> on a dark page
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const brand = join(dirname(fileURLToPath(import.meta.url)), '..', 'assets', 'brand');
const pictures = ['rust-courier', 'go-courier', 'passing-air'];

// The two themes. Light is the drawing's own colours. Dark is the white card: a warm white
// face, a light edge so it does not melt into the white of the page around a picture, the
// card's black for the text and the contactless mark, and grey motion lines that show on
// the dark page.
export const themes = {
  light: { 'card-bg': '#141619', 'card-fg': '#FFFFFF', 'card-chip': '#E0B95E', 'card-edge': '#3A4048', 'ink-lines': '#1E2329' },
  dark: { 'card-bg': '#F7F5F0', 'card-fg': '#141619', 'card-chip': '#E0B95E', 'card-edge': '#C9C4B8', 'ink-lines': '#7D838A' },
};

function replaceAll(svg, pattern, replacement, file, what) {
  let count = 0;
  const out = svg.replace(pattern, (...m) => {
    count += 1;
    return typeof replacement === 'function' ? replacement(...m) : replacement;
  });
  if (count === 0) throw new Error(`${file}: no ${what} found; the drawing changed, update scripts/brand-bare.mjs`);
  return out;
}

export function bare(file, svg) {
  let s = svg;
  // The card: its face and edge. The edge keeps the drawing's own colour as the default.
  s = replaceAll(s, /fill="#141619" stroke="(#[0-9A-Fa-f]+)"/g, (_, edge) => `style="fill:var(--card-bg,#141619);stroke:var(--card-edge,${edge})"`, file, 'card face');
  s = replaceAll(s, /(<rect[^>]*?)fill="#E0B95E"/g, (_, head) => `${head}style="fill:var(--card-chip,#E0B95E)"`, file, 'chip');
  s = replaceAll(s, /(<text[^>]*?)fill="#fff"/g, (_, head) => `${head}style="fill:var(--card-fg,#FFFFFF)"`, file, '"mono" text');
  s = replaceAll(s, /stroke="#fff"/g, 'style="stroke:var(--card-fg,#FFFFFF)"', file, 'contactless mark');
  s = replaceAll(s, /stroke="#1E2329"/g, 'style="stroke:var(--ink-lines,#1E2329)"', file, 'motion lines');
  // passing-air places Ferris at x=-40, so the picture's own frame cuts off the tip of
  // his left claw. The bare variant widens the frame to the left to show the whole crab.
  if (file === 'passing-air.svg') {
    s = replaceAll(s, /^(<svg[^>]*?)viewBox="0 0 2000 900"/, (_, head) => `${head}viewBox="-50 0 2050 900"`, file, 'frame');
  }
  // The gopher drawings' empty frame: no fill, but an <img> of it is a 600x600 box.
  s = s.replace(/<rect(?: id="[^"]*")?(?: serif:id="[^"]*")? x="0" y="0" width="600" height="600" style="fill:none;"\s*\/>/g, '');
  return s;
}

export function fixed(svg, theme) {
  return svg.replace(/var\(--([a-z-]+),(#[0-9A-Fa-f]+)\)/g, (_, name) => {
    const value = themes[theme][name];
    if (!value) throw new Error(`no ${theme} value for --${name}`);
    return value;
  });
}

export function outputs() {
  const files = {};
  for (const name of pictures) {
    const source = readFileSync(join(brand, `${name}.svg`), 'utf8');
    const variable = bare(`${name}.svg`, source);
    files[`${name}-bare.svg`] = variable;
    files[`${name}-bare-light.svg`] = fixed(variable, 'light');
    files[`${name}-bare-dark.svg`] = fixed(variable, 'dark');
  }
  return files;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const check = process.argv.includes('--check');
  let stale = 0;
  for (const [file, content] of Object.entries(outputs())) {
    const path = join(brand, file);
    if (check) {
      let current = '';
      try {
        current = readFileSync(path, 'utf8');
      } catch {}
      if (current !== content) {
        console.error(`out of date: assets/brand/${file} (run node scripts/brand-bare.mjs)`);
        stale += 1;
      }
    } else {
      writeFileSync(path, content);
      console.log(`wrote assets/brand/${file}`);
    }
  }
  if (stale) process.exit(1);
}
