// Tests of POST /report/v1 (src/report.js): `node --test` from edge/.
// The payloads are go-monobank-sdk's goldens (testdata/undocumented/snapshots), which
// monobank-rs's own tests also compare against. KV and GitHub are local doubles: a test
// never opens an issue.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, test } from 'node:test';
import worker from '../src/worker.js';
import { DAILY_CAP, LABELS, PER_IP_HOURLY, check, forgetSenders, openPending, reason, signature, title } from '../src/report.js';

const HOST = 'https://monobank.ishawyha.dev';
const HOUR = 3600000;
const NOW = Date.UTC(2026, 11, 18, 12);
const IP = '192.0.2.127';
const TOKEN = 'test-only-no-access';
const KINDS = ['unknown-value', 'unparsed', 'unexpected-status', 'new-field'];
const realFetch = globalThis.fetch;
const realNow = Date.now;

function golden(kind) {
  const file = new URL(`../../crates/monobank-core/tests/fixtures/reports/${kind}.json`, import.meta.url);
  return JSON.parse(readFileSync(file, 'utf8'));
}

// The golden's payload as monobank-rs 1.0.0 would send it.
function payload(kind = 'unknown-value', change = (p) => p) {
  const p = structuredClone(golden(kind).payload);
  p.sdk = 'monobank-rs 1.0.0';
  p.platform = { os: 'linux', arch: 'x86_64' };
  return change(p) ?? p;
}

function setup() {
  const rows = new Map();
  const writes = [];
  const github = [];
  const kv = {
    async get(key) { return rows.has(key) ? rows.get(key) : null; },
    async put(key, value) {
      assert.equal(typeof value, 'string');
      writes.push([key, value]);
      rows.set(key, value);
    },
    async delete(key) { rows.delete(key); },
    async list({ prefix = '' } = {}) {
      return { keys: [...rows.keys()].filter((k) => k.startsWith(prefix)).map((name) => ({ name })), list_complete: true };
    },
  };
  globalThis.fetch = async (input, init = {}) => {
    const url = new URL(String(input));
    assert.equal(url.origin, 'https://api.github.com');
    assert.equal(init.headers.authorization, `Bearer ${TOKEN}`);
    const data = JSON.parse(init.body);
    github.push({ method: init.method, path: url.pathname, data });
    const number = init.method === 'POST'
      ? github.filter((c) => c.method === 'POST').length
      : Number(url.pathname.split('/').at(-1));
    return Response.json({ number }, { status: init.method === 'POST' ? 201 : 200 });
  };
  return { rows, writes, github, env: { REPORTS: kv, GITHUB_TOKEN: TOKEN } };
}

async function post(env, body, { now = NOW, ip = IP, type = 'application/json' } = {}) {
  const text = typeof body === 'string' ? body : JSON.stringify(body);
  Date.now = () => now;
  try {
    return await worker.fetch(new Request(`${HOST}/report/v1`, {
      method: 'POST',
      headers: { 'content-type': type, 'cf-connecting-ip': ip },
      body: text,
    }), env);
  } finally {
    Date.now = realNow;
  }
}

beforeEach(() => forgetSenders());
afterEach(() => {
  globalThis.fetch = realFetch;
  Date.now = realNow;
});

describe('the shared goldens', () => {
  for (const kind of KINDS) {
    test(`${kind}: accepted, with the golden's signature`, async () => {
      assert.doesNotThrow(() => check(JSON.stringify(payload(kind)), NOW));
      assert.doesNotThrow(() => check(JSON.stringify(golden(kind).payload), NOW));
      // The signature leaves the SDK, its version and the platform out.
      assert.equal(await signature(payload(kind)), golden(kind).signature);
    });
  }

  test('the title follows the form', () => {
    for (const kind of KINDS) assert.equal(title(payload(kind)), golden(kind).issue.title, kind);
  });

  test('the reason is the SDKs\' sentence; a value is told by its class and length', () => {
    for (const kind of ['unparsed', 'unexpected-status', 'new-field']) {
      assert.equal(reason(payload(kind)), golden(kind).issue.reason, kind);
    }
    assert.equal(
      reason(payload('unknown-value')),
      'GET /personal/client-info answered 200, and accounts[].type was a value the SDK does not know '
        + '(camelCase, 7 characters); decoded as unknown.',
    );
  });
});

describe('the closed vocabulary', () => {
  const free = 'Ivan Petrenko UA213223130000026007233566001';
  const cases = {
    sdk: (p) => { p.sdk = free; },
    'another SDK name': (p) => { p.sdk = 'other-sdk 1.0.0'; },
    'a pre-release': (p) => { p.sdk = 'monobank-rs 1.0.0-rc.1'; },
    'the unreleased 0.0.0': (p) => { p.sdk = 'monobank-rs 0.0.0'; },
    os: (p) => { p.platform.os = free; },
    'an impossible date': (p) => { p.date = '2026-13-01'; },
    'a date in the future': (p) => { p.date = '2027-01-01'; },
    where: (p) => { p.where = `GET /personal/${free}`; },
    'the unlisted endpoint': (p) => { p.where = 'endpoint:unlisted'; },
    option: (p) => { p.options = [free]; },
    'unsorted options': (p) => { p.options = ['retry', 'base-url']; },
    client: (p) => { p.request.client = free; },
    query: (p) => { p.request.query = [free]; },
    'a body key': (p) => { p.response.body = { [free]: 'string' }; },
    'a body leaf': (p) => { p.response.body = { accounts: free }; },
    'a number as a leaf': (p) => { p.response.body = { accounts: 1 }; },
    'an array of two shapes': (p) => { p.response.body = ['string', 'string']; },
    header: (p) => { p.response.headers = [free]; },
    'too many other headers': (p) => { p.response.otherHeaders = 10001; },
    'a path of unknown names': (p) => { p.expected.path = 'accounts[].Ivan'; },
    'the value itself': (p) => { p.got.value = 'newCard'; },
    'a class outside the list': (p) => { p.got.class = free; },
    'a length over 64': (p) => { p.got.length = 65; },
    'an extra field': (p) => { p.note = free; },
    'a missing field': (p) => { delete p.action; },
    'an action of another kind': (p) => { p.action = 'returned-api-error'; },
    'a webhook action on a response': (p) => { p.action = 'answered-200-to-OnUnknownType'; },
    'version 2': (p) => { p.v = 2; },
  };
  for (const [name, change] of Object.entries(cases)) {
    test(`rejects ${name}`, async () => {
      const { env, writes, github } = setup();
      const res = await post(env, payload('unknown-value', change));
      assert.equal(res.status, 400);
      const text = await res.text();
      assert.ok(!text.includes('Ivan') && !text.includes('newCard'), text);
      assert.equal(writes.length, 0);
      assert.equal(github.length, 0);
    });
  }

  test('rejects text that is not compact JSON, escapes and repeated keys', async () => {
    const { env, writes } = setup();
    const compact = JSON.stringify(payload());
    for (const body of [
      JSON.stringify(payload(), null, 2),
      compact.replace('"string"', '"str\\u0069ng"'),
      compact.replace('{"v":1,', '{"v":1,"v":1,'),
      'not json',
    ]) {
      assert.equal((await post(env, body)).status, 400, body.slice(0, 40));
    }
    assert.equal(writes.length, 0);
  });

  test('"?" ends a path, and only a new field\'s', async () => {
    const { env } = setup();
    assert.equal((await post(env, payload('new-field'))).status, 202);
    assert.equal((await post(env, payload('unparsed', (p) => { p.expected.path = '?'; }))).status, 400);
    assert.equal((await post(env, payload('new-field', (p) => { p.expected.path = '?.amount'; }))).status, 400);
  });

  test('accepts the markers of a cut shape, and Go\'s names', async () => {
    const { env } = setup();
    const cut = payload('unparsed', (p) => {
      p.response.body = [{ '...': 'cut to fit the link', amount: 'nested too deep' }];
    });
    assert.equal((await post(env, cut)).status, 202);
    assert.equal((await post(env, golden('unexpected-status').payload)).status, 202);
  });

  test('rejects other methods, media types and sizes', async () => {
    const { env } = setup();
    assert.equal((await worker.fetch(new Request(`${HOST}/report/v1`), env)).status, 405);
    assert.equal((await post(env, payload(), { type: 'text/plain' })).status, 415);
    const big = JSON.stringify(payload()).padEnd(17 * 1024, ' ');
    assert.equal((await post(env, big)).status, 413);
  });

  test('a body with no length is read only up to 16 KiB', async () => {
    const { env, writes } = setup();
    let pulled = 0;
    const chunk = new TextEncoder().encode(' '.repeat(1024));
    // An endless stream: reading it whole would never end.
    const body = new ReadableStream({
      pull(controller) {
        pulled += 1;
        controller.enqueue(chunk);
      },
    });
    const res = await worker.fetch(new Request(`${HOST}/report/v1`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'cf-connecting-ip': IP },
      body,
      duplex: 'half',
    }), env);
    assert.equal(res.status, 413);
    assert.ok(pulled <= 20, `${pulled} chunks read`);
    assert.equal(writes.length, 0);
  });

  test('without the token or the KV binding: 503', async () => {
    const { env } = setup();
    assert.equal((await post({ REPORTS: env.REPORTS }, payload())).status, 503);
    assert.equal((await post({ GITHUB_TOKEN: TOKEN }, payload())).status, 503);
  });
});

describe('issues', () => {
  test('one signature opens one issue, in the sending SDK\'s repository, with the labels', async () => {
    const { env, github } = setup();
    assert.equal(await (await post(env, payload('unparsed'))).text(), 'opened\n');
    assert.equal(await (await post(env, payload('unparsed'), { now: NOW + 1000 })).text(), 'counted\n');
    assert.equal(await (await post(env, golden('unparsed').payload, { now: NOW + 2000 })).text(), 'opened\n');
    const opened = github.filter((c) => c.method === 'POST');
    assert.deepEqual(opened.map((c) => c.path), [
      '/repos/OlexiyOdarchuk/monobank-rs/issues',
      '/repos/OlexiyOdarchuk/go-monobank-sdk/issues',
    ]);
    assert.deepEqual(LABELS, ['undocumented behaviour', 'autoreport']);
    assert.deepEqual(opened[0].data.labels, LABELS);
    assert.equal(opened[0].data.title, golden('unparsed').issue.title);
    const text = opened[0].data.body;
    for (const heading of ['SDK', 'Platform', 'Kind', 'Where', 'Reason', 'Shape', 'Reports']) {
      assert.ok(text.includes(`\n### ${heading}\n`), heading);
    }
    assert.ok(text.includes('\nmonobank-rs 1.0.0\n') && text.includes('\nlinux x86_64\n'), text);
    assert.ok(text.includes(golden('unparsed').issue.reason), text);
    assert.ok(text.includes('Reported once, first on 2026-12-18, last on 2026-12-18.'), text);
  });

  test('a repeat updates the counter in the body, at most once an hour, and adds no comment', async () => {
    const { env, github } = setup();
    await post(env, payload('new-field'));
    await post(env, payload('new-field'), { now: NOW + 10 * 60000 });
    assert.equal(github.length, 1, 'the second within the hour is only counted');
    await post(env, payload('new-field', (p) => { p.sdk = 'monobank-rs 1.1.0'; }), { now: NOW + 2 * HOUR });
    assert.equal(github.length, 2);
    const patch = github[1];
    assert.equal(patch.method, 'PATCH');
    assert.equal(patch.path, '/repos/OlexiyOdarchuk/monobank-rs/issues/1');
    assert.deepEqual(Object.keys(patch.data), ['body']);
    assert.ok(patch.data.body.includes('Reported 3 times'), patch.data.body);
    assert.ok(patch.data.body.includes('SDK versions: monobank-rs 1.0.0, monobank-rs 1.1.0.'), patch.data.body);
    // By version, not as text: 1.10.0 after 1.9.0.
    for (const version of ['1.10.0', '1.9.0']) {
      await post(env, payload('new-field', (p) => { p.sdk = `monobank-rs ${version}`; }), { now: NOW + 4 * HOUR });
    }
    await post(env, payload('new-field'), { now: NOW + 6 * HOUR });
    assert.ok(
      github.at(-1).data.body.includes('SDK versions: monobank-rs 1.0.0, monobank-rs 1.1.0, monobank-rs 1.9.0, monobank-rs 1.10.0.'),
      github.at(-1).data.body,
    );
    assert.ok(github.every((c) => !c.path.includes('/comments')));
  });

  test('at most 5 new issues a day; the rest wait, and the cron opens them the next day', async () => {
    const { env, github, rows } = setup();
    const places = [
      'GET /personal/client-info', 'POST /api/merchant/invoice/create', 'GET /api/merchant/invoice/status',
      'GET /api/merchant/details', 'GET /api/merchant/invoice/receipt', 'GET /api/merchant/employee/list',
      'GET /api/merchant/monopay/pubkey-list',
    ];
    const outcomes = [];
    for (const [at, where] of places.entries()) {
      const p = payload('unexpected-status', (q) => {
        q.where = where;
        q.request.client = where.includes('personal') ? 'personal' : 'acquiring';
      });
      outcomes.push(await (await post(env, p, { ip: `192.0.2.${at}` })).text());
    }
    assert.deepEqual(outcomes, [...Array(DAILY_CAP).fill('opened\n'), 'queued\n', 'queued\n']);
    assert.equal(github.length, DAILY_CAP);
    assert.equal(await openPending(env, NOW + HOUR), 0, 'the same day: still capped');
    assert.equal(await openPending(env, NOW + 24 * HOUR), 2);
    assert.equal(github.length, DAILY_CAP + 2);
    assert.ok(![...rows.keys()].some((k) => k.startsWith('pending|')));
  });

  test('no IP or token is stored; a sender is limited in memory', async () => {
    const { env, writes } = setup();
    for (let i = 0; i < PER_IP_HOURLY; i++) assert.equal((await post(env, payload())).status, 202);
    assert.equal((await post(env, payload())).status, 429);
    assert.equal((await post(env, payload(), { ip: '192.0.2.200' })).status, 202);
    assert.ok(writes.length > 0);
    for (const [key, value] of writes) {
      for (const secret of [IP, '192.0.2.200', TOKEN]) {
        assert.ok(!key.includes(secret) && !value.includes(secret), key);
      }
    }
  });

  test('a GitHub failure keeps the report waiting', async () => {
    const { env, rows } = setup();
    globalThis.fetch = async () => new Response('no', { status: 500 });
    assert.equal(await (await post(env, payload())).text(), 'queued\n');
    assert.ok([...rows.keys()].some((k) => k.startsWith('pending|')));
  });
});

describe('fields that describe a person', () => {
  const hidden = () => payload('unknown-value-hidden');

  test('type alone is accepted, with the golden\'s signature', async () => {
    assert.doesNotThrow(() => check(JSON.stringify(hidden()), NOW));
    assert.doesNotThrow(() => check(JSON.stringify(golden('unknown-value-hidden').payload), NOW));
    assert.equal(await signature(hidden()), golden('unknown-value-hidden').signature);
  });

  test('a class or a length for them is refused with 400', async () => {
    const { env, github } = setup();
    for (const path of ['gender', 'documentType', 'accounts[].gender', 'accounts.documentType', 'gender[]']) {
      const alone = hidden();
      alone.expected.path = path;
      assert.doesNotThrow(() => check(JSON.stringify(alone), NOW), path);
      for (const got of [
        { class: 'lowercase', length: 3, type: 'string' },
        { class: 'lowercase', type: 'string' },
        { length: 3, type: 'string' },
      ]) {
        const told = hidden();
        told.expected.path = path;
        told.got = got;
        assert.equal((await post(env, told)).status, 400, `${path} ${JSON.stringify(got)}`);
      }
    }
    assert.equal(github.length, 0);
  });

  test('any other field needs all three', () => {
    for (const path of ['accounts[].type', 'type', 'gender.type']) {
      for (const got of [{ type: 'string' }, { class: 'lowercase', type: 'string' }, { length: 3, type: 'string' }]) {
        const p = hidden();
        p.expected.path = path;
        p.got = got;
        assert.throws(() => check(JSON.stringify(p), NOW), `${path} ${JSON.stringify(got)}`);
      }
      const all = hidden();
      all.expected.path = path;
      all.got = { class: 'lowercase', length: 3, type: 'string' };
      assert.doesNotThrow(() => check(JSON.stringify(all), NOW), path);
    }
  });

  test('the issue says only that the value is not one the SDK knows', async () => {
    assert.equal(reason(hidden()), golden('unknown-value-hidden').issue.reason.replace(', which the SDK does not know', ' the SDK does not know'));
    assert.equal(title(hidden()), golden('unknown-value-hidden').issue.title);
    const { env, github } = setup();
    assert.ok((await post(env, hidden())).ok);
    const text = github[0].data.body;
    assert.ok(text.includes('"got": {"type":"string"}'), text);
    assert.doesNotMatch(text, /class|characters|"length"/);
  });
});

describe('an unknown value that did not come as a string', () => {
  const integer = () => payload('unknown-value-integer');

  test('is accepted with its type, with the golden\'s signature', async () => {
    assert.doesNotThrow(() => check(JSON.stringify(integer()), NOW));
    assert.doesNotThrow(() => check(JSON.stringify(golden('unknown-value-integer').payload), NOW));
    assert.equal(await signature(integer()), golden('unknown-value-integer').signature);
    const { env, github } = setup();
    assert.ok((await post(env, integer())).ok);
    assert.ok(github[0].data.body.includes('"got": {"class":"digits","length":10,"type":"integer"}'), github[0].data.body);
  });
});
