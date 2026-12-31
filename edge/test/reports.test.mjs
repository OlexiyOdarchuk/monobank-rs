// Tests of POST /report/v1 (src/report.js): `node --test` from edge/.
// The payloads are go-monobank-sdk's goldens (testdata/undocumented/snapshots), which
// monobank-rs's own tests also compare against. KV and GitHub are local doubles
// (doubles/cloud.mjs): a test never opens an issue. What KV and GitHub do at their worst is in
// queue.test.mjs.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, test } from 'node:test';
import worker from '../src/worker.js';
import { DAILY_CAP, LABELS, MAX_STORING, MAX_WAITING, PER_IP_HOURLY, check, forget, hourly, reason, signature, title } from '../src/report.js';
import { Cloud } from '../doubles/cloud.mjs';

const HOST = 'https://monobank.ishawyha.dev';
const HOUR = 3600000;
const NOW = Date.UTC(2026, 11, 18, 12);
const IP = '192.0.2.127';
const KINDS = ['unknown-value', 'unparsed', 'unexpected-status', 'new-field'];
const realFetch = globalThis.fetch;
const realNow = Date.now;
let cloud;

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
  cloud = new Cloud({ now: NOW });
  globalThis.fetch = cloud.fetch;
  return { cloud, env: cloud.program().env, writes: cloud.puts, github: cloud.requests };
}

// The hourly cron at `now`; its waits pass at once.
async function cron(env, now) {
  cloud.now = now;
  await hourly(env, { clock: () => cloud.now, sleep: async (ms) => { cloud.now += ms; } });
}

async function post(env, body, { now = NOW, ip = IP, type = 'application/json', ctx } = {}) {
  const text = typeof body === 'string' ? body : JSON.stringify(body);
  Date.now = () => now;
  cloud.now = now;
  try {
    return await worker.fetch(new Request(`${HOST}/report/v1`, {
      method: 'POST',
      headers: { 'content-type': type, 'cf-connecting-ip': ip },
      body: text,
    }), env, ctx);
  } finally {
    Date.now = realNow;
  }
}

beforeEach(() => forget());
afterEach(() => {
  globalThis.fetch = realFetch;
  Date.now = realNow;
  assert.deepEqual(cloud?.faults ?? [], []);
});

// The kinds' goldens, and Go's second of an unparsed body.
const SAMPLES = [...KINDS, 'unparsed-ccy'];

describe('the shared goldens', () => {
  for (const kind of SAMPLES) {
    test(`${kind}: accepted, with the golden's signature`, async () => {
      assert.doesNotThrow(() => check(JSON.stringify(payload(kind)), NOW));
      assert.doesNotThrow(() => check(JSON.stringify(golden(kind).payload), NOW));
      // The signature leaves the SDK, its version and the platform out.
      assert.equal(await signature(payload(kind)), golden(kind).signature);
    });
  }

  test('the title follows the form', () => {
    for (const kind of SAMPLES) assert.equal(title(payload(kind)), golden(kind).issue.title, kind);
  });

  test('the reason is the SDKs\' sentence; a value is told by its class and length', () => {
    for (const kind of ['unparsed', 'unparsed-ccy', 'unexpected-status', 'new-field']) {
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
    'a long major version': (p) => { p.sdk = 'monobank-rs 10000.0.0'; },
    'a long minor version': (p) => { p.sdk = 'monobank-rs 1.12345.0'; },
    'a long patch version': (p) => { p.sdk = 'monobank-rs 1.0.380501234567'; },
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

  test('a part of a version has at most 4 digits', () => {
    for (const version of ['9999.9999.9999', '1.0.0', '10.20.300']) {
      const p = payload('unparsed', (q) => { q.sdk = `monobank-rs ${version}`; });
      assert.doesNotThrow(() => check(JSON.stringify(p), NOW), version);
    }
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
    assert.equal((await post({ GITHUB_TOKEN: env.GITHUB_TOKEN }, payload())).status, 503);
  });
});

describe('a report that is being stored', () => {
  // The KV writes wait until the test lets them succeed or fail; `reached(n)` resolves once
  // n of them wait. The fake ctx keeps what the Worker hands to waitUntil.
  function held() {
    const { env, writes } = setup();
    const put = env.REPORTS.put;
    const waiting = [];
    let wake = () => {};
    env.REPORTS.put = (...args) => new Promise((resolve, reject) => {
      waiting.push({ succeed: () => resolve(put(...args)), fail: () => reject(new Error('KV failed')) });
      wake();
    });
    const reached = async (n) => {
      while (waiting.length < n) await new Promise((resolve) => { wake = resolve; });
    };
    const waited = [];
    const ctx = { waitUntil: (promise) => waited.push(promise) };
    return { env, writes, waiting, reached, ctx, waited, restore: () => { env.REPORTS.put = put; } };
  }
  const told = async (res) => [res.status, await res.text()];
  const BEING_STORED = [503, 'The report is being stored\n'];

  test('a slow store: an equal report is told so at once, and 202 only once it is stored', async () => {
    const { env, writes, waiting, reached, ctx, waited } = held();
    const first = post(env, payload(), { ctx });
    await reached(1);
    const second = await post(env, payload(), { ctx });
    assert.equal(second.headers.get('retry-after'), '60');
    assert.deepEqual(await told(second), BEING_STORED);
    assert.equal(waited.length, 1);
    waiting[0].succeed();
    assert.equal((await first).status, 202);
    assert.equal((await post(env, payload(), { ctx })).status, 202);
    assert.equal(writes.length, 1);
  });

  test('a failing store: 503, and a later equal report is stored', async () => {
    const { env, writes, waiting, reached, ctx, waited, restore } = held();
    const first = post(env, payload(), { ctx });
    await reached(1);
    assert.deepEqual(await told(await post(env, payload(), { ctx })), BEING_STORED);
    waiting[0].fail();
    assert.equal((await first).status, 503);
    // What waitUntil got does not reject.
    await Promise.all(waited);
    assert.equal(writes.length, 0);
    restore();
    assert.equal((await post(env, payload(), { ctx })).status, 202);
    assert.equal(writes.length, 1);
  });

  test('a cancelled request: waitUntil holds the store, which ends without it', async () => {
    const { env, writes, waiting, reached, ctx, waited } = held();
    post(env, payload(), { ctx });
    await reached(1);
    assert.equal(waited.length, 1);
    waiting[0].succeed();
    await waited[0];
    assert.equal(writes.length, 1);
    assert.equal((await post(env, payload(), { ctx })).status, 202);
    assert.equal(writes.length, 1);
  });

  test('an entry older than a minute no longer counts', async () => {
    const { env, writes, reached, ctx, restore } = held();
    post(env, payload(), { ctx });
    await reached(1);
    restore();
    assert.deepEqual(await told(await post(env, payload(), { now: NOW + 59999, ctx })), BEING_STORED);
    assert.equal((await post(env, payload(), { now: NOW + 60000, ctx })).status, 202);
    assert.equal(writes.length, 1);
  });

  test('the map of stores is bounded: the oldest goes first', async () => {
    const { env, reached, ctx, restore } = held();
    const nth = (n) => payload('unknown-value', (p) => { p.sdk = `monobank-rs 1.0.${n}`; });
    const from = (n) => ({ ctx, ip: `198.51.${Math.floor(n / 250)}.${n % 250}` });
    // One more store than the map holds, none of which ends.
    for (let n = 0; n <= MAX_STORING; n++) {
      post(env, nth(n), from(n));
      await reached(n + 1);
    }
    restore();
    assert.deepEqual(await told(await post(env, nth(1), from(1))), BEING_STORED);
    assert.equal((await post(env, nth(0), from(0))).status, 202);
  });

  test('a report that found no place is not taken for stored', async () => {
    const { env, writes } = setup();
    for (let n = 0; n < MAX_WAITING; n++) {
      await env.REPORTS.put(`pending|${String(n).padStart(2, '0')}`, '{}', { metadata: { key: 'other', first: '2026-12-18' } });
    }
    const full = writes.length;
    assert.deepEqual(await told(await post(env, payload())), [503, 'Too many reports are waiting\n']);
    for (let n = 0; n < MAX_WAITING; n++) await env.REPORTS.delete(`pending|${String(n).padStart(2, '0')}`);
    // KV takes one write a second for a key.
    assert.equal((await post(env, payload(), { now: NOW + 2000 })).status, 202);
    assert.equal(writes.length, full + 1);
  });
});

describe('issues', () => {
  test('a report is stored; the cron opens one issue for each signature, in the sending SDK\'s repository, with the labels', async () => {
    const { env, github } = setup();
    for (const [at, p] of [payload('unparsed'), payload('unparsed'), golden('unparsed').payload].entries()) {
      const res = await post(env, p, { now: NOW + at * 1000 });
      assert.equal(res.status, 202);
      assert.equal(await res.text(), 'Accepted\n');
    }
    assert.equal(github.length, 0, 'a report asks GitHub for nothing');
    await cron(env, NOW + HOUR);
    const opened = github.filter((c) => c.method === 'POST');
    assert.deepEqual(opened.map((c) => c.path).sort(), [
      '/repos/OlexiyOdarchuk/go-monobank-sdk/issues',
      '/repos/OlexiyOdarchuk/monobank-rs/issues',
    ]);
    const { data } = opened.find((c) => c.path.includes('monobank-rs'));
    assert.deepEqual(LABELS, ['undocumented behaviour', 'autoreport']);
    assert.deepEqual(data.labels, LABELS);
    assert.equal(data.title, golden('unparsed').issue.title);
    for (const heading of ['SDK', 'Platform', 'Kind', 'Where', 'Reason', 'Shape', 'Reports']) {
      assert.ok(data.body.includes(`\n### ${heading}\n`), heading);
    }
    assert.ok(data.body.includes('\nmonobank-rs 1.0.0\n') && data.body.includes('\nlinux x86_64\n'), data.body);
    assert.ok(data.body.includes(golden('unparsed').issue.reason), data.body);
    assert.ok(data.body.includes('Reported on 2026-12-18.'), data.body);
    await cron(env, NOW + 2 * HOUR);
    assert.equal(github.filter((c) => c.method === 'POST').length, 2, 'once');
  });

  test('a later day or a new version is written into the body by the cron, with no comment', async () => {
    const { env, github } = setup();
    const from = (version) => payload('new-field', (p) => { p.sdk = `monobank-rs ${version}`; });
    await post(env, from('1.0.0'));
    await cron(env, NOW + HOUR);
    const updates = () => github.filter((c) => c.method === 'PATCH');

    await post(env, from('1.0.0'), { now: NOW + 2 * HOUR });
    await cron(env, NOW + 3 * HOUR);
    assert.equal(updates().length, 0, 'nothing new was said');

    await post(env, from('1.10.0'), { now: NOW + 26 * HOUR });
    await post(env, from('1.9.0'), { now: NOW + 26 * HOUR + 5000 });
    assert.equal(updates().length, 0, 'only the cron asks GitHub');
    await cron(env, NOW + 27 * HOUR);
    assert.equal(updates().length, 1);
    const [update] = updates();
    assert.equal(update.path, '/repos/OlexiyOdarchuk/monobank-rs/issues/1');
    assert.deepEqual(Object.keys(update.data), ['body']);
    assert.ok(update.data.body.includes('Reported on 2 days, first on 2026-12-18, last on 2026-12-19.'), update.data.body);
    // By version, not as text: 1.10.0 after 1.9.0.
    assert.ok(update.data.body.includes('SDK versions: monobank-rs 1.0.0, monobank-rs 1.9.0, monobank-rs 1.10.0.'), update.data.body);
    await cron(env, NOW + 28 * HOUR);
    assert.equal(updates().length, 1);
    assert.ok(github.every((c) => !c.path.includes('/comments')));
  });

  test('a report that waits takes the later days and versions into its issue', async () => {
    const { env, cloud: { issues } } = setup();
    await post(env, payload('new-field'));
    await post(env, payload('new-field', (p) => { p.sdk = 'monobank-rs 1.1.0'; }), { now: NOW + 24 * HOUR });
    await cron(env, NOW + 25 * HOUR);
    assert.equal(issues.length, 1);
    assert.ok(issues[0].body.includes('Reported on 2 days, first on 2026-12-18, last on 2026-12-19.'), issues[0].body);
    assert.ok(issues[0].body.includes('SDK versions: monobank-rs 1.0.0, monobank-rs 1.1.0.'), issues[0].body);
  });

  test('at most 5 new issues a day, the oldest first; the rest wait for the next day', async () => {
    const { env, cloud: { issues, rows } } = setup();
    const places = [
      'GET /personal/client-info', 'POST /api/merchant/invoice/create', 'GET /api/merchant/invoice/status',
      'GET /api/merchant/details', 'GET /api/merchant/invoice/receipt', 'GET /api/merchant/employee/list',
      'GET /api/merchant/monopay/pubkey-list',
    ];
    for (const [at, where] of places.entries()) {
      const p = payload('unexpected-status', (q) => {
        q.where = where;
        q.request.client = where.includes('personal') ? 'personal' : 'acquiring';
      });
      // The first two came a day later than the rest.
      assert.equal((await post(env, p, { now: at < 2 ? NOW : NOW - 24 * HOUR })).status, 202);
    }
    await cron(env, NOW + HOUR);
    assert.equal(issues.length, DAILY_CAP);
    assert.ok(issues.every((i) => !i.title.includes('client-info') && !i.title.includes('invoice/create')));
    await cron(env, NOW + 2 * HOUR);
    assert.equal(issues.length, DAILY_CAP, 'the same day: still 5');
    await cron(env, NOW + 13 * HOUR);
    assert.equal(issues.length, places.length);
    assert.equal(rows.call(cloud, 'pending|').size, 0);
  });

  test('no address or token is stored; a sender is limited in memory', async () => {
    const { env, writes } = setup();
    for (let i = 0; i < PER_IP_HOURLY; i++) assert.equal((await post(env, payload())).status, 202);
    assert.equal((await post(env, payload())).status, 429);
    assert.equal((await post(env, payload('unparsed'), { ip: '192.0.2.200' })).status, 202);
    await cron(env, NOW + HOUR);
    assert.ok(writes.length > 0);
    for (const { key, value, metadata } of writes) {
      for (const secret of [IP, '192.0.2.200', env.GITHUB_TOKEN]) {
        assert.ok(!`${key} ${value} ${JSON.stringify(metadata)}`.includes(secret), key);
      }
    }
  });

  test('an IPv6 sender is its /64, however the address is written', async () => {
    const { env } = setup();
    const from = async (ip) => (await post(env, payload(), { ip })).status;
    for (let i = 0; i < PER_IP_HOURLY; i++) assert.equal(await from(`2001:db8:0:7:${i.toString(16)}::1`), 202);
    for (const ip of ['2001:db8:0:7::', '2001:DB8::7:1:2:3:4', '2001:0db8:0000:0007:ffff:ffff:ffff:ffff']) {
      assert.equal(await from(ip), 429, ip);
    }
    for (const ip of ['2001:db8:0:8::1', '2001:db8::7', '::1', '192.0.2.7', '192.0.2.8']) assert.equal(await from(ip), 202, ip);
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
    for (const path of ['gender', 'documentType', 'accounts[].gender', 'accounts.documentType', 'gender[]', 'accounts[].documentType[]']) {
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

  test('a path that goes on inside one is refused with 400', async () => {
    const { env, github } = setup();
    for (const path of ['gender.type', 'documentType[].type', 'accounts.gender.type', 'Gender.?']) {
      for (const kind of ['unparsed', 'unknown-value', 'new-field']) {
        const p = kind === 'unknown-value' ? hidden() : payload(kind);
        p.expected = { ...p.expected, path };
        p.got = { type: 'string' };
        assert.equal((await post(env, p)).status, 400, `${kind} ${path}`);
      }
    }
    assert.equal(github.length, 0);
  });

  test('any other field needs all three', () => {
    for (const path of ['accounts[].type', 'type']) {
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

  test('a body that shows more than a string at one is refused with 400', async () => {
    const { env, github } = setup();
    const wrong = ['integer', 'null', 'string|null', {}, { type: 'string' }, ['string'], [], null];
    for (const value of wrong) {
      for (const body of [
        { gender: value },
        { accounts: [{ type: 'string', documentType: value }] },
        { accounts: { '?': { gender: value } } },
      ]) {
        for (const part of ['response', 'request']) {
          const p = hidden();
          p[part].body = body;
          assert.throws(() => check(JSON.stringify(p), NOW), `${part} ${JSON.stringify(body)}`);
        }
      }
    }
    const told = hidden();
    told.response.body = { gender: 'integer' };
    assert.equal((await post(env, told)).status, 400);
    const fine = hidden();
    fine.response.body = { accounts: [{ gender: 'string', documentType: 'string' }] };
    fine.request.body = fine.response.body;
    assert.doesNotThrow(() => check(JSON.stringify(fine), NOW));
    assert.equal(github.length, 0);
  });

  test('another type in got is refused, whatever the kind', () => {
    for (const kind of ['unparsed', 'unknown-value']) {
      for (const path of ['gender', 'accounts[].documentType', 'documentType[]']) {
        for (const type of ['integer', 'object', 'array', 'null']) {
          const p = kind === 'unparsed' ? payload(kind) : hidden();
          p.expected = { ...p.expected, path };
          p.got = { type: 'string' };
          assert.doesNotThrow(() => check(JSON.stringify(p), NOW), `${kind} ${path}`);
          p.got = { type };
          assert.throws(() => check(JSON.stringify(p), NOW), `${kind} ${path} ${type}`);
        }
      }
    }
  });

  test('the issue says only that the value is not one the SDK knows', async () => {
    assert.equal(reason(hidden()), golden('unknown-value-hidden').issue.reason.replace(', which the SDK does not know', ' the SDK does not know'));
    assert.equal(title(hidden()), golden('unknown-value-hidden').issue.title);
    const { env, github } = setup();
    assert.ok((await post(env, hidden())).ok);
    await cron(env, NOW + HOUR);
    const text = github.find((c) => c.method === 'POST').data.body;
    assert.ok(text.includes('"got": {"type":"string"}'), text);
    assert.doesNotMatch(text, /class|characters|"length"/);
  });
});

describe('a hidden name in any letter case', () => {
  test('is hidden', () => {
    const p = payload('unparsed');
    for (const path of ['Gender', 'list[].DOCUMENTTYPE']) {
      p.expected = { path, type: 'string' };
      p.got = { type: 'string' };
      assert.ok(reason(p).includes(`, and ${path} was a value, which the SDK could not read;`), reason(p));
    }
  });
});

describe('a hidden field that did not decode', () => {
  test('the reason names no type', () => {
    const p = payload('unparsed');
    for (const path of ['gender', 'list[].documentType']) {
      p.expected = { path, type: 'string' };
      p.got = { type: 'string' };
      assert.ok(reason(p).includes(`, and ${path} was a value, which the SDK could not read;`), reason(p));
    }
    p.expected = { path: 'list[].type', type: 'string' };
    p.got = { type: 'integer' };
    assert.ok(reason(p).includes(', and list[].type was an integer where the SDK expects a string;'), reason(p));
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
    await cron(env, NOW + HOUR);
    const text = github.find((c) => c.method === 'POST').data.body;
    assert.ok(text.includes('"got": {"class":"digits","length":10,"type":"integer"}'), text);
  });
});
