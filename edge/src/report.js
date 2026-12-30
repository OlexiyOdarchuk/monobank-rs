// POST /report/v1: reports of undocumented monobank API behaviour, sent by monobank-rs (its
// `autoreport` feature) and go-monobank-sdk. The rules are agreed in monobank-rs #127.
//
// A report holds names and JSON types only. This Worker checks every part of it against a
// closed vocabulary and rejects the whole report (400) when anything is outside it; the
// issue's title and body are then written here from the checked parts, so no text from the
// request reaches GitHub as it came. One signature, sha256("v1|kind|where|expected|got|
// action") computed here, opens one issue in the repository of the SDK that sent it, with
// the labels "undocumented behaviour" and "autoreport". A later report of the same
// signature counts: the issue's body is rewritten with the counter and the SDK versions, at
// most once an hour per issue, and no comment is added. At most 5 new issues a day across
// both repositories; a report over the cap, or one GitHub failed, waits in KV and the hourly
// cron opens it.
//
// Stored (KV binding REPORTS): per `repo|signature`, the checked report, the counter, the
// versions, the issue number and the days; per UTC day, the count of issues opened. No IP
// and no other identifier: the per-IP limit lives only in this isolate's memory.
//
// Needs the secret GITHUB_TOKEN (fine-grained, Issues: write on the two repositories only)
// and the KV binding REPORTS. Without either, the endpoint answers 503 (edge/README.md).

import WHERE from '../report/where.json' with { type: 'json' };
import FIELDS from '../report/fields.json' with { type: 'json' };
import HIDDEN from '../report/hidden.json' with { type: 'json' };

export const REPORT_PATH = '/report/v1';

export const REPOS = {
  'monobank-rs': 'OlexiyOdarchuk/monobank-rs',
  'go-monobank-sdk': 'OlexiyOdarchuk/go-monobank-sdk',
};

export const LABELS = ['undocumented behaviour', 'autoreport'];

const MAX_PAYLOAD = 16 * 1024;
export const DAILY_CAP = 5;
const HOUR = 3600 * 1000;
// A sender's reports in one isolate per hour. The SDKs send at most 20 an hour each.
export const PER_IP_HOURLY = 30;
const MAX_IPS = 10000;
const MAX_VERSIONS = 20;
const GITHUB = 'https://api.github.com';

const KINDS = ['unknown-value', 'unparsed', 'unexpected-status', 'new-field'];

// Action, its text in the reason, where it may come (webhook, response or both), the kinds
// it may come with, and the webhook answer it implies.
const ACTIONS = {
  'decoded-as-unknown': { text: 'decoded as unknown', kinds: ['unknown-value', 'new-field'] },
  'returned-decode-error': { text: 'returned a decode error', on: 'response', kinds: ['unparsed'] },
  'returned-api-error': { text: 'returned an API error', on: 'response', kinds: ['unexpected-status'] },
  'answered-200-to-OnUnparsed': { text: 'answered 200 and passed the event to OnUnparsed', on: 'webhook', kinds: ['unparsed'], answer: 200 },
  'answered-200-to-OnUnknownType': { text: 'answered 200 and passed the event to OnUnknownType', on: 'webhook', kinds: ['unknown-value'], answer: 200 },
  'answered-400': { text: 'answered 400', on: 'webhook', kinds: ['unparsed'], answer: 400 },
  'answered-500': { text: 'answered 500', on: 'webhook', kinds: ['unparsed'], answer: 500 },
  'passed-raw-to-OnRequest': { text: 'passed the raw body to OnRequest', on: 'webhook', kinds: ['unparsed'] },
};

const TYPES = ['array', 'boolean', 'integer', 'null', 'number', 'object', 'string'];
// Leaves and the key the SDKs may write where they cut a shape (#127, 2026-12-18).
const MARKER_KEY = '...';
const MARKER_LEAVES = ['...', 'cut to fit the link', 'nested too deep'];
const MAX_SHAPE_DEPTH = 34;

const ENUM_CLASSES = ['empty', 'lowercase', 'UPPERCASE', 'camelCase', 'PascalCase', 'snake_case', 'SCREAMING_SNAKE_CASE', 'digits', 'other'];
const MAX_ENUM_LENGTH = 64;

// Both SDKs' lists: each sends its native names.
const CLIENTS = ['acquiring', 'bank', 'business', 'corporate', 'installment', 'jar', 'openbanking', 'personal'];
const OPTIONS = [
  // go-monobank-sdk
  'base-url', 'http-client', 'insecure-base-url', 'logger', 'max-response-size', 'rate-limiter',
  'request-hook', 'response-hook', 'retry', 'unsafe-retries', 'user-agent',
  // monobank-rs
  'client-identity', 'connect-timeout', 'proxy', 'root-certificate', 'timeout',
];
const QUERY = [
  'bookingStatus', 'cancelRef', 'cardToken', 'code', 'cursor', 'dateFrom', 'dateTo', 'direction',
  'email', 'externalPaymentId', 'externalReference', 'from', 'id', 'identification', 'invoiceId', 'limit',
  'offset', 'page', 'pageId', 'period', 'qrId', 'query', 'requestId', 'splitReceiverId', 'status',
  'subscriptionId', 'to', 'walletId', 'withBalance',
];
const HEADERS = ['Content-Length', 'Content-Type', 'Date', 'Retry-After', 'Server', 'Trace-Id', 'X-Request-Id'];
const CONTENT_TYPES = [
  'application/json', 'application/octet-stream', 'application/pdf', 'application/xml',
  'text/csv', 'text/html', 'text/plain', 'text/xml', 'other',
];
const OS = [
  // go tool dist list
  'aix', 'android', 'darwin', 'dragonfly', 'freebsd', 'illumos', 'ios', 'js', 'linux', 'netbsd',
  'openbsd', 'plan9', 'solaris', 'wasip1', 'windows',
  // std::env::consts::OS
  'fuchsia', 'haiku', 'macos', 'redox', 'wasi',
];
const ARCH = [
  // GOARCH
  '386', 'amd64', 'arm', 'arm64', 'loong64', 'mips', 'mips64', 'mips64le', 'mipsle', 'ppc64',
  'ppc64le', 'riscv64', 's390x', 'wasm',
  // std::env::consts::ARCH
  'aarch64', 'loongarch64', 'powerpc', 'powerpc64', 'riscv32', 'sparc', 'sparc64', 'wasm32',
  'wasm64', 'x86', 'x86_64',
];
const WEBHOOK_ANSWERS = [200, 400, 500];
const MAX_ATTEMPT = 100;
const MAX_OTHER_HEADERS = 10000;
const FIRST_DAY = '2026-01-01';

const WHERE_SET = new Set(WHERE);
const NAMES = new Set(FIELDS);
const NAME = /^[A-Za-z0-9_]{1,64}$/;
const SEMVER = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;

// --- checking -----------------------------------------------------------------------------

class Invalid extends Error {
  constructor(field) {
    super(field);
    this.field = field;
  }
}

function fail(field) {
  throw new Invalid(field);
}

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

// An object with exactly `required` and at most `optional` besides. JSON.parse keeps the
// last of repeated keys; the compact check below rejects a repeat, since the canonical text
// of the parsed object is shorter than the payload.
function keys(value, field, required, optional = []) {
  if (!isObject(value)) fail(field);
  const got = Object.keys(value);
  for (const key of got) if (!required.includes(key) && !optional.includes(key)) fail(field);
  for (const key of required) if (!Object.hasOwn(value, key)) fail(field);
  return value;
}

function oneOf(value, list, field) {
  if (typeof value !== 'string' || !list.includes(value)) fail(field);
  return value;
}

function int(value, lo, hi, field) {
  if (!Number.isInteger(value) || value < lo || value > hi) fail(field);
  return value;
}

function bool(value, field) {
  if (typeof value !== 'boolean') fail(field);
}

function sortedNames(value, list, field) {
  if (!Array.isArray(value)) fail(field);
  for (let i = 0; i < value.length; i++) {
    oneOf(value[i], list, field);
    if (i > 0 && !(value[i - 1] < value[i])) fail(field);
  }
}

function types(text) {
  if (typeof text !== 'string') return 0;
  let last = -1;
  let count = 0;
  for (const part of text.split('|')) {
    const at = TYPES.indexOf(part);
    if (at <= last) return 0;
    last = at;
    count++;
  }
  return count;
}

function singleType(value, field) {
  if (types(value) !== 1) fail(field);
  return value;
}

function shape(value, field, depth = 0) {
  if (depth === 0 && value === null) return;
  if (depth > MAX_SHAPE_DEPTH) fail(field);
  if (typeof value === 'string') {
    if (types(value) === 0 && !MARKER_LEAVES.includes(value)) fail(field);
  } else if (Array.isArray(value)) {
    if (value.length > 1) fail(field);
    for (const item of value) shape(item, field, depth + 1);
  } else if (isObject(value)) {
    for (const [key, item] of Object.entries(value)) {
      if (key !== '?' && key !== MARKER_KEY && !(NAME.test(key) && NAMES.has(key))) fail(field);
      shape(item, field, depth + 1);
    }
  } else {
    fail(field);
  }
}

// A path of the SDKs' JSON names joined by ".", "[]" after a name (or alone at the start)
// for an array element; "?" only as the last segment, and only (and always) for new-field.
function path(text, kind) {
  if (typeof text !== 'string') return false;
  if (text === '') return kind !== 'new-field';
  if (text.length > 512) return false;
  const parts = text.split('.');
  for (const [i, part] of parts.entries()) {
    let base = part;
    while (base.endsWith('[]')) base = base.slice(0, -2);
    const last = i === parts.length - 1;
    if (base === '?') {
      if (!last || kind !== 'new-field' || base !== part) return false;
    } else if (base === '') {
      if (i !== 0 || part === '') return false;
    } else if (!NAME.test(base) || !NAMES.has(base)) {
      return false;
    }
  }
  return kind !== 'new-field' || parts.at(-1) === '?';
}

function day(now) {
  return new Date(now).toISOString().slice(0, 10);
}

// The report, checked; or an Invalid naming the part that failed, never its value.
export function check(text, now = Date.now()) {
  if (typeof text !== 'string' || new TextEncoder().encode(text).length > MAX_PAYLOAD) fail('payload');
  // The vocabulary needs no escapes, and the SDKs write compact JSON.
  if (text.includes('\\')) fail('payload');
  let report;
  try {
    report = JSON.parse(text);
  } catch {
    fail('payload');
  }
  if (JSON.stringify(report) !== text) fail('payload');
  keys(report, 'payload', ['v', 'sdk', 'platform', 'date', 'kind', 'where', 'options', 'request', 'webhook', 'response', 'expected', 'got', 'action']);
  if (report.v !== 1) fail('v');

  if (typeof report.sdk !== 'string') fail('sdk');
  const space = report.sdk.indexOf(' ');
  const name = report.sdk.slice(0, space);
  const version = report.sdk.slice(space + 1);
  // 0.0.0 is no release: monobank-rs's version between releases.
  if (space < 0 || !Object.hasOwn(REPOS, name) || version.length > 64 || !SEMVER.test(version) || version === '0.0.0') fail('sdk');

  keys(report.platform, 'platform', ['os', 'arch']);
  oneOf(report.platform.os, OS, 'platform');
  oneOf(report.platform.arch, ARCH, 'platform');

  const tomorrow = day(now + 24 * HOUR);
  if (typeof report.date !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(report.date) || Number.isNaN(Date.parse(report.date))
    || day(Date.parse(report.date)) !== report.date || report.date < FIRST_DAY || report.date > tomorrow) fail('date');

  const kind = oneOf(report.kind, KINDS, 'kind');
  if (typeof report.where !== 'string' || !WHERE_SET.has(report.where)) fail('where');
  const webhook = report.where.startsWith('webhook:');
  const action = ACTIONS[typeof report.action === 'string' && Object.hasOwn(ACTIONS, report.action) ? report.action : ''];
  if (!action) fail('action');
  if ((webhook && action.on === 'response') || (!webhook && action.on === 'webhook')) fail('action');
  if (!action.kinds.includes(kind)) fail('action');

  sortedNames(report.options, OPTIONS, 'options');

  if (webhook) {
    if (report.request !== null) fail('request');
    keys(report.webhook, 'webhook', ['signature', 'answer']);
    if (report.webhook.signature !== 'valid') fail('webhook');
    if (!WEBHOOK_ANSWERS.includes(report.webhook.answer)) fail('webhook');
    if (action.answer !== undefined && report.webhook.answer !== action.answer) fail('webhook');
  } else {
    if (report.webhook !== null) fail('webhook');
    keys(report.request, 'request', ['client', 'query', 'body', 'attempt']);
    oneOf(report.request.client, CLIENTS, 'request');
    sortedNames(report.request.query, QUERY, 'request');
    shape(report.request.body, 'request');
    int(report.request.attempt, 1, MAX_ATTEMPT, 'request');
  }

  const response = keys(report.response, 'response', ['status', 'contentType', 'headers', 'otherHeaders', 'rateLimitHeaders', 'retryAfter', 'body', 'bodyCut']);
  if (webhook ? response.status !== null : !Number.isInteger(response.status) || response.status < 100 || response.status > 599) fail('response');
  oneOf(response.contentType, CONTENT_TYPES, 'response');
  sortedNames(response.headers, HEADERS, 'response');
  int(response.otherHeaders, 0, MAX_OTHER_HEADERS, 'response');
  for (const flag of ['rateLimitHeaders', 'retryAfter', 'bodyCut']) bool(response[flag], 'response');
  shape(response.body, 'response');

  const expected = keys(report.expected, 'expected', ['path', 'type'], ['enum']);
  if (Object.hasOwn(expected, 'enum') && expected.enum !== true) fail('expected');
  const isEnum = expected.enum === true;
  if (!path(expected.path, kind)) fail('expected');
  singleType(expected.type, 'expected');
  if (kind === 'unknown-value' && (!isEnum || expected.type !== 'string')) fail('expected');
  if (kind === 'new-field' && expected.type !== 'object') fail('expected');

  // An unknown value is told by its class and length, but for a field that describes a
  // person: nothing about its value is sent, so those two are refused.
  const told = kind === 'unknown-value' && !describesAPerson(expected.path);
  const got = keys(report.got, 'got', told ? ['type', 'class', 'length'] : ['type']);
  singleType(got.type, 'got');
  if (told) {
    oneOf(got.class, ENUM_CLASSES, 'got');
    int(got.length, 0, MAX_ENUM_LENGTH, 'got');
  }
  return report;
}

// --- the text of the issue ------------------------------------------------------------------

// The field a path ends in, such as `accounts[].gender`, is one of report/hidden.json.
function describesAPerson(path) {
  return HIDDEN.includes(path.split('.').at(-1).replace(/(\[\])+$/, ''));
}

function canonicalExpected(expected) {
  return JSON.stringify(expected.enum ? { enum: true, path: expected.path, type: expected.type } : { path: expected.path, type: expected.type });
}

function canonicalGot(kind, got) {
  return JSON.stringify(kind === 'unknown-value' && got.class !== undefined ? { class: got.class, length: got.length, type: got.type } : { type: got.type });
}

export async function signature(report) {
  const text = `v1|${report.kind}|${report.where}|${canonicalExpected(report.expected)}|${canonicalGot(report.kind, report.got)}|${report.action}`;
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

// The form's title rule: the path only when it is plain names joined by ".".
export function title(report) {
  const base = `Undocumented behaviour: ${report.kind} ${report.where}`;
  const p = report.expected.path;
  const plain = p !== '' && p.length <= 100 && p.split('.').every((s) => /^[A-Za-z0-9_]{1,64}$/.test(s));
  return plain ? `${base} (${p})` : base;
}

function article(type) {
  return `${/^[aeiou]/.test(type) ? 'an' : 'a'} ${type}`;
}

// The SDKs' reason sentence, from the parts on the wire: no value is sent, so an unknown
// value is told by its class and length, or for a field that describes a person not at all.
export function reason(report) {
  let out = report.where;
  out += report.webhook ? ' delivered an event' : ` answered ${report.response.status}`;
  const p = report.expected.path || 'the body';
  switch (report.kind) {
    case 'unknown-value':
      out += `, and ${p} was a value the SDK does not know`;
      if (report.got.class !== undefined) out += ` (${report.got.class}, ${report.got.length} characters)`;
      break;
    case 'unparsed':
      out += `, and ${p} was ${article(report.got.type)} where the SDK expects ${article(report.expected.type)}`;
      break;
    case 'unexpected-status':
      out += ', a status or an error body the SDK does not expect';
      break;
    default: {
      const object = p.replace(/\?$/, '').replace(/\.$/, '') || 'the body';
      out += `, and ${object} had a field the SDK does not know, holding ${article(report.got.type)}`;
    }
  }
  return `${out}; ${ACTIONS[report.action].text}.`;
}

// The form's `shape` field: request (or webhook), response, expected and got, one a line.
function shapeText(report) {
  const first = report.webhook ? `  "webhook": ${JSON.stringify(report.webhook)}` : `  "request": ${JSON.stringify(report.request)}`;
  return [
    '{',
    `${first},`,
    `  "response": ${JSON.stringify(report.response)},`,
    `  "expected": ${canonicalExpected(report.expected)},`,
    `  "got": ${canonicalGot(report.kind, report.got)}`,
    '}',
  ].join('\n');
}

// The issue's body, in the layout of the form `undocumented.yml`, and the counter.
export function body(entry) {
  const { report } = entry;
  const times = entry.count === 1 ? 'once' : `${entry.count} times`;
  return [
    '<!-- Opened by the autoreport endpoint at monobank.ishawyha.dev. Every word below comes from the closed vocabulary of monobank-rs #127; no text from the report is copied. -->',
    '',
    '### SDK',
    '',
    report.sdk,
    '',
    '### Platform',
    '',
    `${report.platform.os} ${report.platform.arch}`,
    '',
    '### Kind',
    '',
    report.kind,
    '',
    '### Where',
    '',
    report.where,
    '',
    '### Reason',
    '',
    reason(report),
    '',
    '### Shape',
    '',
    '```json',
    shapeText(report),
    '```',
    '',
    '### Reports',
    '',
    `Reported ${times}, first on ${entry.first}, last on ${entry.last}.`,
    '',
    `SDK versions: ${entry.versions.join(', ')}.`,
    '',
    `Signature: \`${entry.signature}\``,
    '',
  ].join('\n');
}

// --- storage and GitHub ---------------------------------------------------------------------

async function github(env, method, path, payload) {
  const response = await fetch(`${GITHUB}${path}`, {
    method,
    headers: {
      accept: 'application/vnd.github+json',
      authorization: `Bearer ${env.GITHUB_TOKEN}`,
      'content-type': 'application/json',
      'user-agent': 'monobank-autoreport',
      'x-github-api-version': '2022-11-28',
    },
    body: JSON.stringify(payload),
  });
  if (!response.ok) return null;
  return response.json();
}

async function load(env, key) {
  const text = await env.REPORTS.get(key);
  return text === null ? null : JSON.parse(text);
}

async function store(env, key, value) {
  await env.REPORTS.put(key, JSON.stringify(value));
}

// SDK names in order, then their versions by number (1.9.0 before 1.10.0).
function byVersion(a, b) {
  const [nameA, versionA] = a.split(' ');
  const [nameB, versionB] = b.split(' ');
  if (nameA !== nameB) return nameA < nameB ? -1 : 1;
  const x = versionA.split('.').map(Number);
  const y = versionB.split('.').map(Number);
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i];
  return 0;
}

function pendingKey(key) {
  return `pending|${key}`;
}

// Opens the entry's issue if today's cap allows; true when it did.
async function open(env, key, entry, now) {
  const capKey = `day|${day(now)}`;
  const opened = Number((await env.REPORTS.get(capKey)) ?? 0);
  if (opened >= DAILY_CAP) return false;
  const issue = await github(env, 'POST', `/repos/${entry.repo}/issues`, { title: title(entry.report), body: body(entry), labels: LABELS });
  if (!issue || !Number.isInteger(issue.number)) return false;
  // Kept two days, so the counter of the day outlives its day in every time zone.
  await env.REPORTS.put(capKey, String(opened + 1), { expirationTtl: 2 * 24 * 3600 });
  entry.issue = issue.number;
  entry.patched = now;
  await store(env, key, entry);
  await env.REPORTS.delete(pendingKey(key));
  return true;
}

// Takes a checked report: counts it, opens its issue or updates the counter in it.
export async function record(env, report, now = Date.now()) {
  const sig = await signature(report);
  const repo = REPOS[report.sdk.split(' ')[0]];
  const key = `${repo}|${sig}`;
  const today = day(now);
  let entry = await load(env, key);
  if (entry === null) {
    entry = { repo, signature: sig, report, count: 1, versions: [report.sdk], first: today, last: today, issue: null, patched: 0 };
    await store(env, key, entry);
    await env.REPORTS.put(pendingKey(key), '1');
    return (await open(env, key, entry, now)) ? 'opened' : 'queued';
  }
  entry.count += 1;
  entry.last = today;
  if (!entry.versions.includes(report.sdk) && entry.versions.length < MAX_VERSIONS) {
    entry.versions = [...entry.versions, report.sdk].sort(byVersion);
  }
  if (entry.issue === null) {
    await store(env, key, entry);
    return (await open(env, key, entry, now)) ? 'opened' : 'queued';
  }
  if (now - entry.patched >= HOUR) {
    const updated = await github(env, 'PATCH', `/repos/${repo}/issues/${entry.issue}`, { body: body(entry) });
    if (updated) entry.patched = now;
  }
  await store(env, key, entry);
  return 'counted';
}

// The cron: opens the reports that waited for the cap, oldest first, as today's cap allows.
export async function openPending(env, now = Date.now()) {
  if (!configured(env)) return 0;
  let opened = 0;
  let cursor;
  const waiting = [];
  do {
    const page = await env.REPORTS.list({ prefix: 'pending|', cursor });
    waiting.push(...page.keys.map((k) => k.name.slice('pending|'.length)));
    cursor = page.list_complete ? undefined : page.cursor;
  } while (cursor);
  const entries = [];
  for (const key of waiting) {
    const entry = await load(env, key);
    if (entry === null || entry.issue !== null) {
      await env.REPORTS.delete(pendingKey(key));
    } else {
      entries.push([key, entry]);
    }
  }
  entries.sort((a, b) => (a[1].first < b[1].first ? -1 : a[1].first > b[1].first ? 1 : 0));
  for (const [key, entry] of entries) {
    if (!(await open(env, key, entry, now))) break;
    opened++;
  }
  return opened;
}

function configured(env) {
  return Boolean(env.REPORTS && env.GITHUB_TOKEN);
}

// --- the endpoint ---------------------------------------------------------------------------

// Per sender, in this isolate's memory only: never written anywhere, gone when the isolate
// is.
const senders = new Map();

function limited(ip, now) {
  if (!ip) return false;
  let seen = senders.get(ip);
  if (!seen || now - seen.since >= HOUR) {
    if (senders.size >= MAX_IPS) senders.clear();
    seen = { since: now, count: 0 };
    senders.set(ip, seen);
  }
  seen.count += 1;
  return seen.count > PER_IP_HOURLY;
}

export function forgetSenders() {
  senders.clear();
}

function answer(status, text, extra = {}) {
  return new Response(`${text}\n`, {
    status,
    headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store', ...extra },
  });
}

// The body, or null once it passes `cap` bytes: a body sent without Content-Length
// (chunked) is read only that far, never whole.
async function readCapped(stream, cap) {
  if (stream === null) return new Uint8Array(0);
  const reader = stream.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > cap) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.byteLength;
  }
  return bytes;
}

export async function handleReport(request, env, now = Date.now()) {
  if (request.method !== 'POST') return answer(405, 'Method not allowed', { allow: 'POST' });
  const type = (request.headers.get('content-type') ?? '').split(';')[0].trim().toLowerCase();
  if (type !== 'application/json') return answer(415, 'A report is application/json');
  const length = Number(request.headers.get('content-length') ?? 0);
  if (length > MAX_PAYLOAD) return answer(413, 'A report is at most 16 KiB');
  if (limited(request.headers.get('cf-connecting-ip'), now)) return answer(429, 'Too many reports', { 'retry-after': '3600' });
  if (!configured(env)) return answer(503, 'Reports are not taken right now');

  const bytes = await readCapped(request.body, MAX_PAYLOAD);
  if (bytes === null) return answer(413, 'A report is at most 16 KiB');
  let report;
  try {
    report = check(new TextDecoder('utf-8', { fatal: true }).decode(bytes), now);
  } catch (error) {
    if (error instanceof Invalid) return answer(400, `Rejected: ${error.field} is outside the shared vocabulary`);
    return answer(400, 'Rejected: payload is outside the shared vocabulary');
  }
  const outcome = await record(env, report, now);
  return answer(202, outcome);
}
