import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { sep } from 'node:path';
import { joinEndpoints } from '../lib/endpoints.mjs';
import { sites } from '../theme/sites.mjs';

const crates = new URL('../../crates/', import.meta.url);
const data = new URL('../src/data/', import.meta.url);
const published = new URL('../public/', import.meta.url);

// The clients are re-exported at the crate root except for these public modules.
const modules = { JarClient: 'jar', Receiver: 'webhook', CertificateDesk: 'certificate' };

/** Read the block of rustdoc and attributes immediately above each public method. */
export function scan(source, crate, file, ref = 'main') {
  const entries = [];
  const blocks = /^((?:[ \t]*(?:\/\/.*|#\[[^\]]*\])?\r?\n)+)[ \t]*pub (?:async )?fn (\w+)/gm;
  for (const { 1: block, 2: name, index } of source.matchAll(blocks)) {
    // The first alias is the full wire path. JarClient also has a shorter search alias.
    const path = block.match(/^[ \t]*#\[doc\(alias = "(\/[^"]+)"\)\]/m)?.[1];
    if (!path) continue;
    // `impl Client {`, or `impl Client via send;` in an `endpoints!` list.
    const owner = [...source.slice(0, index).matchAll(/^[ \t]*impl (\w+)(?: \{| via \w+;)/gm)].at(-1)?.[1];
    if (!owner) throw new Error(`${file}: missing impl for ${name}`);
    const module = modules[owner];
    const item = [module, owner, name].filter(Boolean).join('::');
    const rustdoc = block.split('\n').filter(line => line.trimStart().startsWith('///')).join('\n');
    const method = rustdoc.match(/\b(GET|HEAD|POST|PUT|DELETE|PATCH) (?:https:\/\/[^/\s]+)?\//)?.[1];
    const bank = rustdoc.match(/\]\((https:\/\/[^\s)]+)\)/)?.[1];
    const line = source.slice(0, index + block.length).split('\n').length;
    const docs = `https://docs.rs/${crate}/latest/${crate.replaceAll('-', '_')}/${module ? module + '/' : ''}struct.${owner}.html#method.${name}`;
    const url = `${sites.rust.repo}/blob/${ref}/crates/${crate}/src/${file}#L${line}`;
    entries.push({ api: crate.slice('monobank-'.length), method, path, crate, item, docs, source: url, bank });
  }
  return entries;
}

export function generateEndpoints() {
  // The commit being built, so that line numbers in the links stay right.
  const ref = process.env.GITHUB_SHA || 'main';
  const entries = [];
  for (const crate of readdirSync(crates).sort()) {
    const dir = new URL(`${crate}/src/`, crates);
    for (const file of readdirSync(dir, { recursive: true }).sort()) {
      if (!file.endsWith('.rs')) continue;
      const path = file.split(sep).join('/');
      // The pure forms of the client methods (`calls::*`): the same endpoints again.
      if (path === 'calls.rs') continue;
      entries.push(...scan(readFileSync(new URL(path, dir), 'utf8'), crate, path, ref));
    }
  }
  // Stream helpers refer to their single-page method instead of repeating its docs.
  for (const entry of entries) {
    if (entry.method && entry.bank) continue;
    const peers = entries.filter(e => e.api === entry.api && e.path === entry.path);
    const target = peers.find(e => e.item === entry.item.replace(/_stream$/, ''));
    const methods = new Set(peers.map(e => e.method).filter(Boolean));
    entry.method ??= target?.method ?? (methods.size === 1 ? [...methods][0] : undefined);
    if (!entry.method) throw new Error(`Missing HTTP method for ${entry.item} ${entry.path}`);
    entry.bank ??= peers.find(e => e.method === entry.method && e.bank)?.bank;
  }
  // src/data/ is what the pages import; public/ publishes the same file for the Go site.
  const json = JSON.stringify(entries, null, 2) + '\n';
  for (const dir of [data, published]) writeFileSync(new URL('endpoints-rust.json', dir), json);
  const go = JSON.parse(readFileSync(new URL('endpoints-go.json', data)));
  const rows = joinEndpoints(entries, go);
  for (const row of rows) {
    if (!row.rust.length || !row.go.length) {
      console.warn(`::warning::No ${row.rust.length ? 'Go' : 'Rust'} match for ${row.api} ${row.method} ${row.path}`);
    }
  }
  return rows;
}
