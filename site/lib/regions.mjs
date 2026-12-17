// Named regions in source files:
//
//     // region: convert
//     let uah = rates.convert(dollars, Currency::UAH)?;
//     // endregion
//
// Pages of the site and the Agent Skill show code taken from the examples that CI
// compiles, so a page cannot show code that does not build. Used by the <Example> component
// (src/components/Example.astro) and by scripts/check-skill.mjs.
//
// Rules:
// - Regions may nest. An `endregion` closes the innermost open region.
// - The marker lines never appear in the output.
// - A region's text is dedented by its smallest indent and trimmed of blank lines at
//   both ends.
// - A mistake (an unclosed region, a stray `endregion`, a name used twice, an unknown
//   region) is an error, so a broken example fails the build instead of showing the
//   wrong lines.

const START = /^\s*\/\/\s*region:\s*([A-Za-z0-9_-]+)\s*$/;
const END = /^\s*\/\/\s*endregion\s*$/;

/**
 * Cuts one region, or the whole file when `name` is empty, out of `text`.
 * @param {string} text Contents of the example file.
 * @param {string} name Region name, or '' for the whole file.
 * @param {string} where Name of the file, for error messages.
 * @returns {string}
 */
export function extract(text, name, where) {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  /** @type {Map<string, string[]>} */
  const regions = new Map();
  /** @type {{ name: string, line: number }[]} */
  const open = [];
  const whole = [];
  lines.forEach((line, index) => {
    const start = START.exec(line);
    if (start) {
      const regionName = start[1];
      if (regions.has(regionName)) {
        throw new Error(`${where}:${index + 1}: region "${regionName}" is defined twice`);
      }
      regions.set(regionName, []);
      open.push({ name: regionName, line: index + 1 });
      return;
    }
    if (END.test(line)) {
      if (open.pop() === undefined) {
        throw new Error(`${where}:${index + 1}: "endregion" without an open region`);
      }
      return;
    }
    whole.push(line);
    for (const region of open) regions.get(region.name)?.push(line);
  });
  if (open.length > 0) {
    const last = open[open.length - 1];
    throw new Error(`${where}:${last.line}: region "${last.name}" is never closed`);
  }
  const picked = name === '' ? whole : regions.get(name);
  if (picked === undefined) {
    const known = [...regions.keys()].join(', ') || 'none';
    throw new Error(`${where}: no region "${name}" (regions: ${known})`);
  }
  return dedent(picked);
}

/** Lists the region names of a file. */
export function regionNames(text) {
  return [...text.matchAll(new RegExp(START.source, 'gm'))].map((m) => m[1]);
}

/** Removes the common indent and the blank lines around the text. */
function dedent(lines) {
  const kept = [...lines];
  while (kept.length > 0 && kept[0].trim() === '') kept.shift();
  while (kept.length > 0 && kept[kept.length - 1].trim() === '') kept.pop();
  const indents = kept.filter((l) => l.trim() !== '').map((l) => /^ */.exec(l)?.[0].length ?? 0);
  const cut = indents.length > 0 ? Math.min(...indents) : 0;
  return kept.map((l) => l.slice(cut)).join('\n');
}

/**
 * Splits `crate/file#region` into its parts and checks their shape, so a page cannot
 * name a file outside crates/<crate>/examples.
 * @returns {{ crate: string, file: string, region: string, path: string }}
 */
export function parseReference(reference) {
  const match = /^([a-z0-9-]+)\/([a-z0-9_]+)(?:#([A-Za-z0-9_-]+))?$/.exec(reference);
  if (!match) {
    throw new Error(
      `bad example reference "${reference}": write crate/file or crate/file#region ` +
        '(file without .rs, found in crates/<crate>/examples/)',
    );
  }
  const [, crate, file, region = ''] = match;
  return { crate, file, region, path: `crates/${crate}/examples/${file}.rs` };
}
