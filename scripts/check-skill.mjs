#!/usr/bin/env node
// Checks that the Agent Skill (skills/monobank) tells the truth about the crates.
//
//     node scripts/check-skill.mjs          check; exit 1 on a problem
//     node scripts/check-skill.mjs --fix    also rewrite the example blocks from the examples
//
// It needs only Node (no npm install). What it checks, in SKILL.md and references/*.md:
//
// 1. Front matter: valid YAML for the small subset a skill uses (an unquoted value with
//    `: ` in it is rejected, as real loaders reject it; a self-test keeps the checker honest);
//    `name` is lower-case letters, digits and hyphens, at most 64 characters, and equals the
//    folder name; `description` is present and at most 1024 characters.
// 2. Every ```rust block is introduced by `<!-- example: crate/file#region -->` and holds
//    exactly that region of crates/<crate>/examples/<file>.rs (the files CI compiles, and the
//    same regions the site shows). So code in the skill always builds.
// 3. Every name in `inline code` that looks like an item of the SDK (`Type::method`,
//    `monobank::personal::path`, `.method(..)`, `snake_case_name`, `CamelCaseType`) is defined in the
//    source of crates/*/src. A name that does not exist fails the check. Names of other
//    libraries (std, tokio, jiff, ...) are allowed by the lists below.
// 4. Links to files inside the skill exist.
//
// "Defined" is a grep over the sources, not a compiler: a fn, struct, enum, trait, type,
// const, mod, an enum variant or a public field of that name exists somewhere in the
// crates. It cannot tell that a method belongs to another type, so it catches invented
// names, not misplaced ones; the compiled examples catch those.
import { readFileSync, readdirSync, statSync, writeFileSync, existsSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { extract, parseReference } from '../site/lib/regions.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const skillDir = join(root, 'skills', 'monobank');
const fix = process.argv.includes('--fix');

/** Names from outside the SDK that the skill may use. Extend when a page needs one. */
const EXTERNAL_ROOTS = new Set([
  'std', 'core', 'alloc', 'tokio', 'jiff', 'futures_util', 'serde', 'serde_json', 'reqwest',
  'http', 'axum', 'actix_web', 'tracing', 'anyhow', 'thiserror', 'laravel',
]);
const EXTERNAL_NAMES = new Set([
  // std and the usual libraries
  'Duration', 'Instant', 'HashMap', 'Arc', 'Mutex', 'Vec', 'Option', 'Result', 'String', 'Box',
  'Some', 'None', 'Ok', 'Err', 'Self', 'Default', 'Clone', 'Debug', 'Display', 'Send', 'Sync',
  'Timestamp', 'SignedDuration', 'TryStreamExt', 'Stream', 'Cow', 'StatusCode', 'HeaderMap',
  'IntoResponse', 'Router', 'Rust', 'Cargo', 'Go', 'Ferris',
  // actix-web
  'HttpServer', 'App', 'default_service', 'Resource', 'Route', 'ResponseError',
  'Serialize', 'Deserialize', 'Hash', 'Ord', 'PartialEq', 'Eq', 'Copy',
  'unwrap', 'expect', 'await', 'clone', 'into', 'from', 'new', 'default', 'to_string', 'as_str',
  'try_next', 'from_secs', 'from_millis', 'from_hours', 'elapsed', 'checked_add', 'is_err',
  'tracing', 'span', 'lock', 'iter', 'collect', 'get', 'entry', 'or_insert_with', 'sort_by_key',
  'tokio', 'main', 'async', 'pin', 'try_fold', 'map', 'ok_or', 'first', 'next', 'len',
]);
// Example programs (`jar_progress`) may be named in backticks on their own, but never as
// a method: `client_info` the example and `Client::client_info` the method are checked apart.
const exampleNames = new Set();

const problems = [];
const fail = (file, line, message) =>
  problems.push(`${relative(root, file)}${line ? `:${line}` : ''}: ${message}`);

// --- The SDK's names, grepped from the sources -----------------------------------------

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) yield* walk(path);
    else if (name.endsWith('.rs')) yield path;
  }
}

const defined = new Set();
const crates = new Set();
for (const crate of readdirSync(join(root, 'crates'))) {
  crates.add(crate.replaceAll('-', '_'));
  const examples = join(root, 'crates', crate, 'examples');
  if (existsSync(examples)) {
    for (const name of readdirSync(examples)) if (name.endsWith('.rs')) exampleNames.add(name.slice(0, -3));
  }
  const src = join(root, 'crates', crate, 'src');
  if (!existsSync(src)) continue;
  for (const file of walk(src)) {
    let enumDepth = null; // brace depth inside an `enum`
    for (const raw of readFileSync(file, 'utf8').split('\n')) {
      if (/^\s*\/\//.test(raw)) continue; // comments, doc comments
      const line = raw;
      for (const m of line.matchAll(/\b(?:fn|struct|enum|trait|type|const|static|mod|union)\s+([A-Za-z_]\w*)/g)) {
        defined.add(m[1]);
      }
      // `pub use some_crate as name;` makes `name` a module of the facade.
      const alias = /^\s*pub use .* as ([A-Za-z_]\w*)\s*;/.exec(line);
      if (alias) defined.add(alias[1]);
      // `pub name:` fields, and variants of enums and of `string_enum!`.
      const field = /^\s*pub(?:\([^)]*\))?\s+([a-z_]\w*)\s*:/.exec(line);
      if (field) defined.add(field[1]);
      const macroVariant = /^\s+([A-Z]\w*)\s*=\s*"/.exec(line);
      if (macroVariant) defined.add(macroVariant[1]);
      if (enumDepth === null && /\benum\s+\w+/.test(line) && line.includes('{')) {
        enumDepth = 0;
      }
      if (enumDepth !== null) {
        if (enumDepth === 1) {
          const variant = /^\s*([A-Z]\w*)\s*(?:[,({=]|$)/.exec(line);
          if (variant) defined.add(variant[1]);
        }
        enumDepth += (line.match(/\{/g) ?? []).length - (line.match(/\}/g) ?? []).length;
        if (enumDepth <= 0) enumDepth = null;
      }
    }
  }
}
const known = (name) => defined.has(name) || EXTERNAL_NAMES.has(name);

// --- The skill's files ------------------------------------------------------------------

const files = [join(skillDir, 'SKILL.md')];
const refs = join(skillDir, 'references');
if (existsSync(refs)) {
  for (const name of readdirSync(refs).sort()) if (name.endsWith('.md')) files.push(join(refs, name));
}

/**
 * Reads the front matter the way a YAML parser would for the small subset a skill uses
 * (`key: value` lines, quoted or plain scalars, `>` and `|` blocks) and reports what such a
 * parser rejects. A plain value must not contain `: ` or ` #`, which is how
 * `description: Write code for the SDK: exchange rates` breaks real loaders.
 * @returns {{ fields: Map<string, string>, problems: string[] } | null} null without front matter
 */
export function parseFrontMatter(text) {
  const m = /^---\n([\s\S]*?)\n---\n/.exec(text);
  if (!m) return null;
  const fields = new Map();
  const problems = [];
  const lines = m[1].split('\n');
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim() === '' || line.trimStart().startsWith('#')) continue;
    const entry = /^([A-Za-z_][\w-]*):(?:\s+(.*))?$/.exec(line);
    if (!entry) {
      problems.push(`front matter line ${i + 1} is not \`key: value\`: ${line}`);
      continue;
    }
    const [, key, raw = ''] = entry;
    const value = raw.trim();
    if (value === '') {
      fields.set(key, '');
    } else if (/^[>|][+-]?\d?$/.test(value)) {
      const block = [];
      while (i + 1 < lines.length && /^\s+\S|^\s*$/.test(lines[i + 1])) block.push(lines[(i += 1)].trim());
      fields.set(key, block.join(value.startsWith('>') ? ' ' : '\n').trim());
    } else if (value.startsWith('"')) {
      try {
        fields.set(key, JSON.parse(value));
      } catch {
        problems.push(`\`${key}\` is not a valid double-quoted YAML string`);
      }
    } else if (value.startsWith("'")) {
      if (/^'(?:[^']|'')*'$/.test(value)) fields.set(key, value.slice(1, -1).replaceAll("''", "'"));
      else problems.push(`\`${key}\` is not a valid single-quoted YAML string`);
    } else {
      if (/^[[\]{},#&*!%@`]/.test(value)) problems.push(`\`${key}\`: a plain value cannot start with "${value[0]}"; quote it`);
      else if (/: |:$/.test(value)) problems.push(`\`${key}\`: a plain value cannot contain ": "; quote it (or use \`>-\`)`);
      else if (/ #/.test(value)) problems.push(`\`${key}\`: a plain value cannot contain " #"; quote it`);
      fields.set(key, value);
    }
  }
  return { fields, problems };
}

function checkFrontMatter(file, text) {
  const parsed = parseFrontMatter(text);
  if (!parsed) return fail(file, 1, 'SKILL.md must start with YAML front matter');
  for (const problem of parsed.problems) fail(file, 1, problem);
  const name = parsed.fields.get('name');
  const description = parsed.fields.get('description');
  if (!name) fail(file, 1, 'front matter has no `name`');
  else {
    if (!/^[a-z0-9]+(-[a-z0-9]+)*$/.test(name) || name.length > 64) fail(file, 1, `bad skill name "${name}"`);
    if (name !== 'monobank') fail(file, 1, `name "${name}" must equal the folder name "monobank"`);
  }
  if (!description) fail(file, 1, 'front matter has no `description`');
  else if (description.length > 1024) fail(file, 1, `description is ${description.length} characters (max 1024)`);
}

/** The checker must reject what a YAML loader rejects; fail loudly if it stops doing so. */
function selfTest() {
  const wrap = (body) => `---\nname: monobank\n${body}\n---\n`;
  const bad = [
    'description: Write code for the SDK: exchange rates and money',
    'description: Rates # and money',
    'description: "Unclosed',
    'description: *star',
  ];
  const good = [
    'description: "Write code for the SDK: exchange rates and money"',
    "description: 'Write code for the SDK: it''s fine'",
    'description: >-\n  Write code for the SDK: exchange rates\n  and money',
    'description: Plain text with a colon:inside and no space',
  ];
  for (const body of bad) {
    if ((parseFrontMatter(wrap(body))?.problems.length ?? 0) === 0) {
      throw new Error(`check-skill self-test: this front matter should be rejected but is accepted:\n${body}`);
    }
  }
  for (const body of good) {
    const parsed = parseFrontMatter(wrap(body));
    if (!parsed || parsed.problems.length > 0 || !parsed.fields.get('description')) {
      throw new Error(`check-skill self-test: this front matter should be accepted:\n${body}\n${parsed?.problems.join('\n')}`);
    }
  }
}
selfTest();

function checkInline(file, lineNo, span) {
  // Environment variables, headers, JSON names, versions, paths and the like are not Rust.
  if (/^[A-Z0-9_]+$/.test(span) || /[\s/-]/.test(span.replace(/\(.*$/s, '')) && !/::|\./.test(span)) return;
  // Brace groups: `monobank::{Error, Money, ...}`. Each name in them must exist.
  for (const m of span.matchAll(/(?:^|[^\w])([A-Za-z_]\w*)::\{([^}]*)\}/g)) {
    if (EXTERNAL_ROOTS.has(m[1])) continue;
    for (const name of m[2].split(',').map((n) => n.trim()).filter((n) => /^[A-Za-z_]\w*$/.test(n))) {
      if (!known(name)) fail(file, lineNo, `\`${span}\`: "${name}" is not defined in crates/*/src`);
    }
  }
  // Paths: Type::member, monobank::personal::Item.
  for (const m of span.matchAll(/[A-Za-z_]\w*(?:::[A-Za-z_]\w*)+/g)) {
    const segments = m[0].split('::');
    if (EXTERNAL_ROOTS.has(segments[0])) continue;
    segments.forEach((segment, index) => {
      if (index === 0 && crates.has(segment)) return;
      if (!known(segment)) fail(file, lineNo, `\`${m[0]}\`: "${segment}" is not defined in crates/*/src`);
    });
  }
  // Method calls: `.name(` and `name(` at the start.
  const calls = [...span.matchAll(/\.([a-z_]\w*)\s*\(/g)].map((m) => m[1]);
  const lead = /^([a-z_]\w*)\s*\(/.exec(span);
  if (lead) calls.push(lead[1]);
  for (const name of calls) {
    if (!known(name)) fail(file, lineNo, `\`${span}\`: method "${name}" is not defined in crates/*/src`);
  }
  // A bare type: CamelCase with a lower-case letter in it.
  if (/^[A-Z][A-Za-z0-9]*$/.test(span) && /[a-z]/.test(span) && !known(span)) {
    fail(file, lineNo, `\`${span}\` is not defined in crates/*/src`);
  }
  // A bare snake_case name.
  if (/^[a-z][a-z0-9]*(?:_[a-z0-9]+)+$/.test(span) && !known(span) && !crates.has(span) && !exampleNames.has(span)) {
    fail(file, lineNo, `\`${span}\` is not defined in crates/*/src`);
  }
}

for (const file of files) {
  let text = readFileSync(file, 'utf8');
  if (file.endsWith('SKILL.md')) {
    checkFrontMatter(file, text);
    if (text.split('\n').length > 500) fail(file, 0, 'SKILL.md is over 500 lines: move detail into references/');
  }
  const lines = text.split('\n');
  const out = [];
  let inFence = false;
  let fenceLang = '';
  let fenceStart = 0;
  let fenceBody = [];
  let pendingExample = null; // { reference, line }
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    const fence = /^```(\w*)/.exec(line);
    if (!inFence && fence) {
      inFence = true;
      fenceLang = fence[1];
      fenceStart = i + 1;
      fenceBody = [];
      out.push(line);
      continue;
    }
    if (inFence && /^```\s*$/.test(line)) {
      inFence = false;
      if (fenceLang === 'rust') {
        if (!pendingExample) {
          fail(file, fenceStart, 'a ```rust block needs `<!-- example: crate/file#region -->` right before it');
          out.push(...fenceBody, line);
        } else {
          try {
            const ref = parseReference(pendingExample.reference);
            const expected = extract(readFileSync(join(root, ref.path), 'utf8'), ref.region, ref.path);
            if (fenceBody.join('\n') !== expected) {
              if (fix) out.push(...expected.split('\n'), line);
              else {
                fail(file, fenceStart, `the block differs from ${pendingExample.reference} (run with --fix)`);
                out.push(...fenceBody, line);
              }
            } else out.push(...fenceBody, line);
          } catch (error) {
            fail(file, pendingExample.line, error instanceof Error ? error.message : String(error));
            out.push(...fenceBody, line);
          }
        }
      } else out.push(...fenceBody, line);
      pendingExample = null;
      continue;
    }
    if (inFence) {
      fenceBody.push(line);
      continue;
    }
    out.push(line);
    const marker = /^<!--\s*example:\s*(\S+)\s*-->\s*$/.exec(line);
    if (marker) {
      pendingExample = { reference: marker[1], line: i + 1 };
      continue;
    }
    if (line.trim() !== '') pendingExample = null;
    // Prose: inline code and links.
    for (const m of line.matchAll(/`([^`\n]+)`/g)) checkInline(file, i + 1, m[1]);
    for (const m of line.matchAll(/\]\((?!https?:|#)([^)#\s]+)/g)) {
      if (!existsSync(join(dirname(file), m[1]))) fail(file, i + 1, `broken link to ${m[1]}`);
    }
  }
  if (inFence) fail(file, fenceStart, 'a code block is never closed');
  if (fix) {
    const fixed = out.join('\n');
    if (fixed !== text) writeFileSync(file, fixed);
  }
}

if (problems.length > 0) {
  console.error(problems.join('\n'));
  console.error(`\n${problems.length} problem(s) in the Agent Skill.`);
  process.exit(1);
}
console.log(`Agent Skill ok: ${files.length} files, ${defined.size} names known from crates/*/src.`);
