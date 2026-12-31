// POST /report/v1: reports of undocumented monobank API behaviour, sent by monobank-rs (its
// `autoreport` feature) and go-monobank-sdk. The rules are agreed in monobank-rs #127.
//
// A report holds names and JSON types only. This Worker checks every part of it against a
// closed vocabulary and rejects the whole report (400) when anything is outside it; the
// issue's title and body are then written here from the checked parts, so no text from the
// request reaches GitHub as it came. One signature, sha256("v1|kind|where|expected|got|
// action") computed here, opens one issue in the repository of the SDK that sent it, with
// the labels "undocumented behaviour" and "autoreport". A later report of the same signature
// on another day or from another SDK version is written into the issue's body; no comment is
// added.
//
// A request only checks the report and stores it. The hourly cron is the only place that asks
// GitHub for anything, because KV has no atomic counter and many apps report the same change
// of the bank in the same minute. It opens at most 5 new issues a UTC day across both
// repositories; the rest wait.
//
// Stored (KV binding REPORTS). An entry is the checked report, its signature, the SDK versions
// and the days. No IP and no other identifier: the per-sender limit lives only in this
// isolate's memory.
//
//   pending|NN     an entry that waits for its issue; NN is one of 100 places
//   REPO|SIGNATURE an entry with its issue's number; written by the cron only
//   again|...      what was reported since the issue's body was written
//   asked|...      an entry GitHub was asked to open, with no answer that says it did or did
//                  not: never asked again, a person looks (edge/README.md)
//   day|DATE       the places of the day's 5 that are taken
//   turn           the run of the cron whose turn it is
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
const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
// A sender's reports in one isolate per hour. The SDKs send at most 20 an hour each.
export const PER_IP_HOURLY = 30;
const MAX_IPS = 10000;
const MAX_VERSIONS = 20;
const GITHUB = 'https://api.github.com';
const GITHUB_TIMEOUT = 10 * SECOND;

// The places of the queue, and how many of them a signature may take: a fixed set of keys
// limits the queue with no counter.
export const MAX_WAITING = 100;
const PLACES_TRIED = 4;
// What one run of the cron does at most, to stay far below the free plan's 50 requests, 1000
// KV operations and 10 ms of CPU.
const MAX_LOADED = 25;
const MAX_UPDATES = 4; // for each repository
// A KV write is seen everywhere after about a minute. A run writes its name, waits three and
// goes on only if the name is still its own (`takeTurn`).
const SETTLE = 3 * MINUTE;
const RUN_TIME = 14 * MINUTE; // Cloudflare stops a run of the cron after 15
const TURN_LASTS = 30 * MINUTE;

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
// At most 4 digits a part: a version cannot carry a longer number into an issue.
const SEMVER = /^(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})$/;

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
      // A hidden field always shows as a string.
      if (isHidden(key) && item !== 'string') fail(field);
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
    // Nothing inside a hidden field is named.
    if (!last && isHidden(base)) return false;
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
  if (space < 0 || !Object.hasOwn(REPOS, name) || !SEMVER.test(version) || version === '0.0.0') fail('sdk');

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
  if (describesAPerson(expected.path) && got.type !== 'string') fail('got');
  if (told) {
    oneOf(got.class, ENUM_CLASSES, 'got');
    int(got.length, 0, MAX_ENUM_LENGTH, 'got');
  }
  return report;
}

// --- the text of the issue ------------------------------------------------------------------

// Whether `name` is one of report/hidden.json, in any letter case.
function isHidden(name) {
  const lower = name.toLowerCase();
  return HIDDEN.some((hidden) => hidden.toLowerCase() === lower);
}

// Whether `path`, such as `accounts[].gender`, is at or inside a hidden field.
function describesAPerson(path) {
  return path.split('.').some((name) => isHidden(name.replace(/(\[\])+$/, '')));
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
      // A hidden field always shows as a string, so its types would mislead.
      out += describesAPerson(p)
        ? `, and ${p} was a value, which the SDK could not read`
        : `, and ${p} was ${article(report.got.type)} where the SDK expects ${article(report.expected.type)}`;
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

// The issue's body, in the layout of the form `undocumented.yml`, with the days and versions.
export function body(entry) {
  const { report } = entry;
  const when = entry.days === 1 ? `on ${entry.first}` : `on ${entry.days} days, first on ${entry.first}, last on ${entry.last}`;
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
    `Reported ${when}.`,
    '',
    `SDK versions: ${entry.versions.join(', ')}.`,
    '',
    `Signature: \`${entry.signature}\``,
    '',
  ].join('\n');
}

// --- GitHub ---------------------------------------------------------------------------------

// The answer's status, 0 when none came in time, and for a new issue its number.
async function github(env, method, path, payload) {
  try {
    const response = await fetch(`${GITHUB}${path}`, {
      method,
      headers: {
        accept: 'application/vnd.github+json',
        authorization: `Bearer ${env.GITHUB_TOKEN}`,
        'content-type': 'application/json',
        'user-agent': 'monobank-autoreport',
        'x-github-api-version': '2022-11-28',
      },
      body: payload && JSON.stringify(payload),
      redirect: 'manual',
      signal: AbortSignal.timeout(GITHUB_TIMEOUT),
    });
    if (method === 'POST' && response.ok) return { status: response.status, number: (await response.json()).number };
    await response.body?.cancel();
    return { status: response.status };
  } catch {
    return { status: 0 };
  }
}

// GitHub did nothing, and may do it later: the token, its rights or the rate limit.
function refused(status) {
  return [401, 403, 404, 410, 429].includes(status) || (status >= 300 && status < 400);
}

// --- what KV holds --------------------------------------------------------------------------

async function load(env, key) {
  const text = await env.REPORTS.get(key);
  return text === null ? null : JSON.parse(text);
}

async function store(env, key, value, options) {
  await env.REPORTS.put(key, JSON.stringify(value), options);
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

function withVersions(have, more) {
  return [...have, ...more.filter((v) => !have.includes(v))].slice(0, MAX_VERSIONS).sort(byVersion);
}

// `seen` ({ days, last, versions }) with a report of `today` added, or null when it tells
// nothing new: only the first report of a day and a new version are worth a write.
function noted(seen, sdk, today) {
  const later = today > seen.last;
  const versions = withVersions(seen.versions, [sdk]);
  if (!later && versions.length === seen.versions.length) return null;
  return { ...seen, days: seen.days + (later ? 1 : 0), last: later ? today : seen.last, versions };
}

// The places of the queue a signature may take.
function placesOf(sig) {
  const places = Array.from({ length: PLACES_TRIED }, (_, i) => parseInt(sig.slice(i * 8, i * 8 + 8), 16) % MAX_WAITING);
  return [...new Set(places)].map((n) => `pending|${String(n).padStart(2, '0')}`);
}

// Stores a checked report. False when the queue has no place for it.
async function keep(env, key, sig, repo, report, today) {
  const [entry, asked] = await Promise.all([load(env, key), env.REPORTS.get(`asked|${key}`)]);
  if (entry !== null) {
    const again = await load(env, `again|${key}`);
    const next = noted(again ?? { days: 0, last: entry.last, versions: entry.versions }, report.sdk, today);
    if (next) await store(env, `again|${key}`, next);
    return true;
  }
  if (asked !== null) return true;

  const places = placesOf(sig);
  const held = await Promise.all(places.map((place) => env.REPORTS.getWithMetadata(place)));
  const mine = held.findIndex((h) => h.value !== null && h.metadata?.key === key);
  if (mine >= 0) {
    const waiting = JSON.parse(held[mine].value);
    const next = noted(waiting, report.sdk, today);
    if (next) await store(env, places[mine], next, { metadata: { key, first: next.first } });
    return true;
  }
  const free = held.findIndex((h) => h.value === null);
  if (free < 0) return false;
  const fresh = { repo, signature: sig, report, days: 1, first: today, last: today, versions: [report.sdk] };
  await store(env, places[free], fresh, { metadata: { key, first: today } });
  return true;
}

// What this isolate stored in the last minutes, or saw stored, and when: a repeat needs
// neither a read nor a write. Not for longer, because another report may have been written
// over it at the same moment, and then the next one has to bring it back.
const known = new Map();
const KNOWN_LASTS = 10 * MINUTE;
const MAX_KNOWN = 5000;

// What is being stored right now, and since when; an equal report is not waited for, as a
// promise must not be shared between requests. An entry older than a minute no longer
// counts, and beyond the cap the oldest goes.
const storing = new Map();
const STORING_LASTS = MINUTE;
export const MAX_STORING = 1000;

// 'kept', 'full' (the queue has no place for it) or 'storing' (an equal report is being
// stored, so nothing is known yet). ctx.waitUntil keeps the store going when the request
// ends before it.
async function record(env, ctx, report, now) {
  const sig = await signature(report);
  const repo = REPOS[report.sdk.split(' ')[0]];
  const key = `${repo}|${sig}`;
  const today = day(now);
  const memo = `${today}|${key}|${report.sdk}`;
  if (now - known.get(memo) < KNOWN_LASTS) return 'kept';
  for (const [other, since] of storing) {
    if (now - since < STORING_LASTS) break;
    storing.delete(other);
  }
  if (now - storing.get(memo) < STORING_LASTS) return 'storing';
  storing.delete(memo);
  if (storing.size >= MAX_STORING) storing.delete(storing.keys().next().value);
  storing.set(memo, now);
  const stored = (async () => {
    try {
      if (!(await keep(env, key, sig, repo, report, today))) return 'full';
      if (known.size >= MAX_KNOWN) known.clear();
      known.set(memo, now);
      return 'kept';
    } finally {
      if (storing.get(memo) === now) storing.delete(memo);
    }
  })();
  // A failure is the request's to answer.
  ctx?.waitUntil(stored.catch(() => {}));
  return stored;
}

function configured(env) {
  return Boolean(env.REPORTS && env.GITHUB_TOKEN);
}

// --- the cron -------------------------------------------------------------------------------

// The reports that wait, the oldest first, from the list alone.
async function waitingOnes(env) {
  const waiting = [];
  let cursor;
  do {
    const page = await env.REPORTS.list({ prefix: 'pending|', cursor });
    for (const { name, metadata } of page.keys) if (metadata) waiting.push({ place: name, ...metadata });
    cursor = page.list_complete ? undefined : page.cursor;
  } while (cursor);
  const order = (w) => `${w.first} ${w.place}`;
  return waiting.sort((a, b) => (order(a) < order(b) ? -1 : 1));
}

async function takenToday(env, today) {
  const text = await env.REPORTS.get(`day|${today}`);
  const taken = Number(text ?? 0);
  return Number.isInteger(taken) && taken >= 0 ? taken : DAILY_CAP;
}

async function take(env, today, taken) {
  // Two days: the counter outlives its day.
  await env.REPORTS.put(`day|${today}`, String(taken), { expirationTtl: (2 * 24 * HOUR) / SECOND });
}

// Whether this run may go on: of the runs that overlap, one does. Each writes its name, waits
// until the write of every other that saw no name must be visible, and looks whose name is
// there. The name stays, so that a run that starts later sees it.
async function takeTurn(env, clock, sleep) {
  const began = clock();
  if ((await env.REPORTS.get('turn')) !== null) return false;
  const name = crypto.randomUUID();
  await env.REPORTS.put('turn', name, { expirationTtl: TURN_LASTS / SECOND });
  // A write this slow may land after another run has looked.
  if (clock() - began > 10 * SECOND) return false;
  await sleep(SETTLE);
  return (await env.REPORTS.get('turn')) === name;
}

// Empties a place, unless another report was written there since `key` was read from it.
async function vacate(env, place, key) {
  const { metadata } = await env.REPORTS.getWithMetadata(place);
  if (metadata?.key === key) await env.REPORTS.delete(place);
}

// The entries to open, at most `free` for a repository, so that one that refuses leaves the
// other its places. What GitHub was asked for already leaves the queue.
async function choose(env, waiting, free) {
  const chosen = [];
  const keys = new Set();
  const count = {};
  let loaded = 0;
  for (const { place, key } of waiting) {
    const [repo] = key.split('|');
    if ((count[repo] ?? 0) >= free || keys.has(key)) continue;
    if (loaded++ >= MAX_LOADED) break;
    const [done, asked] = await Promise.all([env.REPORTS.get(key), env.REPORTS.get(`asked|${key}`)]);
    if (done !== null) {
      if (asked !== null) await env.REPORTS.delete(`asked|${key}`);
      await vacate(env, place, key);
      continue;
    }
    if (asked !== null) {
      await vacate(env, place, key);
      continue;
    }
    // The place may have been written again since it was listed, before the wait: then the
    // next run lists it under its own key.
    const entry = await load(env, place);
    if (entry === null || `${entry.repo}|${entry.signature}` !== key) continue;
    keys.add(key);
    count[repo] = (count[repo] ?? 0) + 1;
    chosen.push({ place, key, entry });
  }
  return chosen;
}

// Opens issues as the day allows. Every step is written before it is taken, so that a run
// that stops anywhere leaves at worst an issue that was not opened: the places of the day
// first, then `asked|` before the request, and the issue's number after it.
async function openIssues(env, waiting, clock, sleep, timeLeft) {
  const today = day(clock());
  const taken = await takenToday(env, today);
  let chosen = await choose(env, waiting, DAILY_CAP - taken);
  // Asked first for nothing: a GitHub that is down or refuses the token costs no place.
  for (const repo of new Set(chosen.map((c) => c.entry.repo))) {
    const { status } = await github(env, 'GET', `/repos/${repo}`);
    if (status !== 200) chosen = chosen.filter((c) => c.entry.repo !== repo);
  }
  const places = Math.min(DAILY_CAP - taken, chosen.length);
  if (places <= 0) return;
  await take(env, today, taken + places);

  let used = 0;
  const refusing = new Set();
  for (const { place, key, entry } of chosen) {
    // Not near midnight: the issue must be of the day whose place it takes.
    if (used === places || !timeLeft() || day(clock() + MINUTE) !== today) break;
    if (refusing.has(entry.repo)) continue;
    await store(env, `asked|${key}`, entry);
    used += 1;
    const { status, number } = await github(env, 'POST', `/repos/${entry.repo}/issues`, { title: title(entry.report), body: body(entry), labels: LABELS });
    if (refused(status)) {
      await env.REPORTS.delete(`asked|${key}`);
      used -= 1;
      refusing.add(entry.repo);
      continue;
    }
    if (Number.isInteger(number)) {
      await store(env, key, { ...entry, issue: number });
      await env.REPORTS.delete(`asked|${key}`);
    }
    await vacate(env, place, key);
    // No clear answer: the next request may end the same way, and each needs a person.
    if (!Number.isInteger(number) && status !== 422) break;
  }
  if (used < places) {
    await sleep(2 * SECOND); // one write a second for a key
    await take(env, today, taken + used);
  }
}

// Writes the later days and versions into the bodies of a repository's issues, open and closed
// alike.
async function updateIssues(env, names, timeLeft) {
  for (const name of names) {
    if (!timeLeft()) return;
    const key = name.slice('again|'.length);
    const [entry, text] = await Promise.all([load(env, key), env.REPORTS.get(name)]);
    if (text === null) continue;
    if (entry !== null) {
      const again = JSON.parse(text);
      const next = {
        ...entry,
        days: entry.days + (again.last > entry.last ? again.days : 0),
        last: again.last > entry.last ? again.last : entry.last,
        versions: withVersions(entry.versions, again.versions),
      };
      const { status } = await github(env, 'PATCH', `/repos/${entry.repo}/issues/${entry.issue}`, { body: body(next) });
      // Tried again next hour, unless the issue is gone or moved.
      if (status === 0 || status >= 500 || [401, 403, 429].includes(status)) return;
      await store(env, key, next);
    }
    // What was reported since it was read is for the next run.
    if ((await env.REPORTS.get(name)) === text) await env.REPORTS.delete(name);
  }
}

// One run of the hourly cron. `clock` and `sleep` are the tests' to replace.
export async function hourly(env, { clock = Date.now, sleep = (ms) => new Promise((done) => setTimeout(done, ms)) } = {}) {
  if (!configured(env)) return;
  const started = clock();
  const timeLeft = () => clock() - started < RUN_TIME;
  const waiting = (await takenToday(env, day(started))) < DAILY_CAP ? await waitingOnes(env) : [];
  const again = await Promise.all(Object.values(REPOS).map((repo) => env.REPORTS.list({ prefix: `again|${repo}|`, limit: MAX_UPDATES })));
  if (waiting.length === 0 && again.every((page) => page.keys.length === 0)) return;
  if (!(await takeTurn(env, clock, sleep))) return;
  if (waiting.length > 0) await openIssues(env, waiting, clock, sleep, timeLeft);
  for (const page of again) await updateIssues(env, page.keys.map((k) => k.name), timeLeft);
}

// --- the endpoint ---------------------------------------------------------------------------

// Per sender, in this isolate's memory only: never written anywhere, gone when the isolate
// is.
const senders = new Map();

// An IPv6 network of one sender is a /64: its first four groups stand for it.
function senderOf(ip) {
  if (!ip.includes(':')) return ip;
  const [head, tail] = ip.split('::').map((half) => (half === '' ? [] : half.split(':')));
  const groups = tail ? [...head, ...Array(Math.max(0, 8 - head.length - tail.length)).fill('0'), ...tail] : head;
  return groups.slice(0, 4).map((g) => parseInt(g, 16)).join(':');
}

function limited(address, now) {
  if (!address) return false;
  const ip = senderOf(address);
  let seen = senders.get(ip);
  if (!seen || now - seen.since >= HOUR) {
    if (senders.size >= MAX_IPS) senders.clear();
    seen = { since: now, count: 0 };
    senders.set(ip, seen);
  }
  seen.count += 1;
  return seen.count > PER_IP_HOURLY;
}

// A new isolate, for the tests.
export function forget() {
  senders.clear();
  known.clear();
  storing.clear();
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

export async function handleReport(request, env, ctx, now = Date.now()) {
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
  // The SDKs send a report once and only log the answer, so a refusal says what happened.
  const outcome = await record(env, ctx, report, now);
  if (outcome === 'storing') return answer(503, 'The report is being stored', { 'retry-after': '60' });
  if (outcome === 'full') return answer(503, 'Too many reports are waiting', { 'retry-after': '86400' });
  return answer(202, 'Accepted');
}
