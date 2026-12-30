// The queue between POST /report/v1 and GitHub, at its worst: reads a minute old, one write a
// second for a key, a day's writes used up, calls that fail with or without effect, runs that
// overlap or stop anywhere (doubles/cloud.mjs). Two things hold always: at most 5 new issues
// in a UTC day, and never two issues for one signature in a repository.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, test } from 'node:test';
import worker from '../src/worker.js';
import { DAILY_CAP, MAX_WAITING, forget, hourly } from '../src/report.js';
import { Cloud, DAY, HOUR, MINUTE, SECOND, random } from '../doubles/cloud.mjs';

const START = Date.UTC(2026, 11, 18);
const where = JSON.parse(readFileSync(new URL('../report/where.json', import.meta.url), 'utf8')).filter((w) => /^(GET|POST) /.test(w));
const base = JSON.parse(readFileSync(new URL('../../crates/monobank-core/tests/fixtures/reports/unexpected-status.json', import.meta.url), 'utf8')).payload;
const realFetch = globalThis.fetch;
const realDigest = crypto.subtle.digest;

// The n-th signature; a repository and a version do not change it.
function payload(n, { sdk = 'monobank-rs', version = '1.0.0' } = {}) {
  const p = structuredClone(base);
  p.sdk = `${sdk} ${version}`;
  p.date = '2026-12-18';
  p.where = where[n % where.length];
  p.got = { type: ['array', 'boolean', 'integer', 'null', 'number', 'object', 'string'][Math.floor(n / where.length)] };
  return p;
}

let sender = 0;
// Sends without waiting; the answer's status lands in `cloud.statuses`. Each comes from an
// address of its own, and `fresh` from a new instance of the Worker, which remembers nothing.
function post(cloud, body, { fresh = false } = {}) {
  if (fresh) forget();
  sender += 1;
  const { env } = cloud.program();
  const request = new Request('https://monobank.ishawyha.dev/report/v1', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'cf-connecting-ip': `10.${(sender >> 16) & 255}.${(sender >> 8) & 255}.${sender & 255}` },
    body: JSON.stringify(body),
  });
  cloud.statuses ??= [];
  const realNow = Date.now;
  Date.now = () => cloud.now;
  worker.fetch(request, env).then((res) => cloud.statuses.push(res.status));
  Date.now = realNow;
}

function cron(cloud, stop) {
  const { env, time, program } = cloud.program(stop);
  program.done = hourly(env, time).then(() => 'done', () => 'failed');
  return program;
}

function start(options) {
  const cloud = new Cloud({ now: START + 12 * HOUR, latency: 40, lag: MINUTE, ...options });
  globalThis.fetch = cloud.fetch;
  return cloud;
}

function holds(cloud, note = '') {
  assert.deepEqual(cloud.faults, [], note);
  const days = new Map();
  const signatures = new Set();
  for (const { repo, signature, at } of cloud.issues) {
    const day = new Date(at).toISOString().slice(0, 10);
    days.set(day, (days.get(day) ?? 0) + 1);
    assert.ok(days.get(day) <= DAILY_CAP, `${note} ${days.get(day)} issues on ${day}`);
    const key = `${repo}|${signature}`;
    assert.ok(!signatures.has(key), `${note} two issues for ${key}`);
    signatures.add(key);
  }
  // Every entry is kept under its own signature, with the number of its own issue.
  for (const [key, text] of cloud.rows('OlexiyOdarchuk/')) {
    const { repo, signature, issue } = JSON.parse(text);
    assert.equal(`${repo}|${signature}`, key, note);
    assert.equal(cloud.issues.find((i) => i.repo === repo && i.number === issue)?.signature, signature, note);
  }
}

// What a place of the queue holds, as `put` takes it.
async function waitingEntry(n) {
  const cloud = start({ lag: 0 });
  await fill(cloud, n + 1);
  const { value, metadata } = cloud.puts.at(-1);
  return { value, metadata, signature: JSON.parse(value).signature };
}

// Every signature in the queue at the start is an issue, still waits, or is under `asked|`,
// where a person finds it.
function nothingLost(cloud, count, note) {
  const found = new Set(cloud.issues.map((i) => i.signature));
  for (const text of [...cloud.rows('pending|').values(), ...cloud.rows('asked|').values()]) found.add(JSON.parse(text).signature);
  assert.equal(found.size, count, note);
}

async function fill(cloud, count) {
  for (let n = 0; n < count; n++) {
    post(cloud, payload(n), { fresh: true });
    await cloud.run(cloud.now + 2 * SECOND);
  }
  assert.ok(cloud.statuses.every((s) => s === 202));
}

beforeEach(() => forget());
afterEach(() => {
  globalThis.fetch = realFetch;
  assert.equal(crypto.subtle.digest, realDigest);
});

describe('reports at the same time', () => {
  test('many signatures: 5 issues a day, the rest wait', async () => {
    const cloud = start();
    for (let n = 0; n < 100; n++) post(cloud, payload(n), { fresh: n % 3 === 0 });
    await cloud.run();
    assert.equal(cloud.requests.length, 0, 'a report asks GitHub for nothing');
    for (let hour = 1; hour < 60; hour++) {
      await cloud.run(START + (12 + hour) * HOUR);
      cron(cloud);
    }
    await cloud.run();
    assert.equal(cloud.issues.length, 3 * DAILY_CAP);
    holds(cloud);
  });

  test('one signature: one issue', async () => {
    const cloud = start();
    for (let n = 0; n < 50; n++) post(cloud, payload(1), { fresh: n % 3 === 0 });
    for (let hour = 1; hour <= 30; hour++) {
      await cloud.run(START + (12 + hour) * HOUR);
      cron(cloud);
    }
    await cloud.run();
    assert.equal(cloud.issues.length, 1);
  });
});

describe('runs of the cron', () => {
  test('that overlap open nothing twice', async () => {
    for (let seed = 1; seed <= 30; seed++) {
      const cloud = start({ seed });
      await fill(cloud, 8);
      await cloud.run(START + 13 * HOUR);
      const next = random(seed);
      for (let i = 0; i < 4; i++) {
        cron(cloud);
        await cloud.run(cloud.now + Math.floor(next() * next() * 5 * MINUTE));
      }
      await cloud.run();
      assert.equal(cloud.issues.length, DAILY_CAP, `seed ${seed}`);
      holds(cloud, `seed ${seed}`);
    }
  });

  test('that stop at any call open nothing twice and lose nothing', async () => {
    for (const applied of [false, true]) {
      for (let stop = 1; ; stop++) {
        const note = `stopped at call ${stop}, ${applied ? 'after' : 'before'} its effect`;
        const cloud = start({ seed: stop });
        await fill(cloud, 7);
        await cloud.run(START + 13 * HOUR);
        const run = cron(cloud, { stop, applied });
        for (let hour = 2; hour <= 60; hour++) {
          await cloud.run(START + (12 + hour) * HOUR);
          cron(cloud);
        }
        await cloud.run();
        holds(cloud, note);
        nothingLost(cloud, 7, note);
        assert.equal(cloud.rows('pending|').size, 0, note);
        assert.ok(cloud.issues.length >= 6, `${note}: one report at most needs a person`);
        if (!run.stopped) {
          assert.ok(stop > 30, 'the run was long enough to stop it anywhere');
          break;
        }
      }
    }
  });

  test('a run that stops while it updates an issue leaves the update for the next', async () => {
    for (let stop = 1; ; stop++) {
      const cloud = start({ seed: stop });
      await fill(cloud, 1);
      await cloud.run(START + 13 * HOUR);
      cron(cloud);
      await cloud.run(START + 36 * HOUR);
      post(cloud, payload(0, { version: '1.1.0' }), { fresh: true });
      await cloud.run(START + 37 * HOUR);
      const run = cron(cloud, { stop, applied: stop % 2 === 0 });
      await cloud.run(START + 38 * HOUR);
      cron(cloud);
      await cloud.run();
      holds(cloud);
      assert.match(cloud.issues[0].body, /Reported on 2 days, first on 2026-12-18, last on 2026-12-19\.[^]*monobank-rs 1\.1\.0\./, `stop ${stop}`);
      assert.equal(cloud.rows('again|').size, 0);
      if (!run.stopped) break;
    }
  });

  test('a run whose name was written late gives way', async () => {
    const cloud = start({ lag: 0 });
    await fill(cloud, 3);
    const { env, time } = cloud.program();
    const { put } = env.REPORTS;
    env.REPORTS.put = async (key, ...rest) => {
      if (key === 'turn') await cloud.sleep(2 * MINUTE);
      return put(key, ...rest);
    };
    const run = hourly(env, time);
    await cloud.run();
    await run;
    assert.equal(cloud.requests.length, 0);
  });

  test('a run opens nothing once its time is up', async () => {
    const cloud = start({ lag: 0 });
    await fill(cloud, 3);
    const { env, time } = cloud.program();
    const run = hourly(env, { ...time, sleep: () => cloud.sleep(15 * MINUTE) });
    await cloud.run();
    await run;
    assert.equal(cloud.issues.length, 0);
    assert.equal([...cloud.rows('day|').values()][0], '0', 'the places are given back');
  });

  test('a run near midnight opens nothing, for the issue could be of the next day', async () => {
    const cloud = start({ now: START + 23 * HOUR + 50 * MINUTE });
    await fill(cloud, 7);
    await cloud.run(START + 23 * HOUR + 56 * MINUTE + 15 * SECOND);
    cron(cloud);
    await cloud.run();
    assert.equal(cloud.issues.length, 0);
    await cloud.run(START + 24 * HOUR + 40 * MINUTE);
    cron(cloud);
    await cloud.run();
    assert.equal(cloud.issues.length, DAILY_CAP);
  });

  test('a signature that took two places of the queue opens one issue', async () => {
    const cloud = start({ lag: 0, latency: 3 * SECOND });
    await fill(cloud, 1);
    await cloud.run();
    const [{ key, value, metadata }] = cloud.puts;
    cloud.put(key === 'pending|42' ? 'pending|43' : 'pending|42', value, { metadata });
    for (let hour = 1; hour <= 2; hour++) {
      await cloud.run(START + (12 + hour) * HOUR);
      cron(cloud);
    }
    await cloud.run();
    assert.equal(cloud.issues.length, 1);
    assert.equal(cloud.rows('pending|').size, 0);
  });

  test('a place written again during the wait: each issue is of its own signature', async () => {
    const other = await waitingEntry(1);
    forget();
    const cloud = start({ lag: 0 });
    await fill(cloud, 1);
    await cloud.run();
    const [{ key: place }] = cloud.puts;
    await cloud.run(START + 13 * HOUR);
    cron(cloud);
    await cloud.run(cloud.now + MINUTE);
    cloud.put(place, other.value, { metadata: other.metadata });
    await cloud.run();
    holds(cloud);
    assert.equal(cloud.issues.length, 0, 'the run listed another report');
    assert.ok(cloud.rows('pending|').has(place));
    await cloud.run(START + 14 * HOUR);
    cron(cloud);
    await cloud.run();
    holds(cloud);
    assert.deepEqual(cloud.issues.map((i) => i.signature), [other.signature]);
  });

  test('a place written again is not deleted unread', async () => {
    const other = await waitingEntry(1);
    // While GitHub opens the issue of the report that was there.
    forget();
    const cloud = start({ lag: 0 });
    await fill(cloud, 1);
    await cloud.run();
    const [{ key: place, value, metadata }] = cloud.puts;
    cloud.answer = ({ method }) => {
      if (method === 'POST' && cloud.issues.length === 0) cloud.put(place, other.value, { metadata: other.metadata });
      return 'ok';
    };
    await cloud.run(START + 13 * HOUR);
    cron(cloud);
    await cloud.run();
    assert.equal(cloud.issues.length, 1);
    assert.equal(cloud.rows('pending|').get(place), other.value);

    // While the run waits, over a leftover of a report that has its issue.
    await cloud.run(cloud.now + 2 * SECOND);
    cloud.put(place, value, { metadata });
    await cloud.run(START + 14 * HOUR);
    cron(cloud);
    await cloud.run(cloud.now + MINUTE);
    cloud.put(place, other.value, { metadata: other.metadata });
    await cloud.run();
    assert.equal(cloud.rows('pending|').get(place), other.value);
    await cloud.run(START + 15 * HOUR);
    cron(cloud);
    await cloud.run();
    assert.equal(cloud.issues.length, 2);
    holds(cloud);
  });

  test('a day or a version that comes while its issue is updated is kept for the next run', async () => {
    const cloud = start({ lag: 0 });
    await fill(cloud, 1);
    await cloud.run(START + 13 * HOUR);
    cron(cloud);
    await cloud.run(START + 36 * HOUR);
    post(cloud, payload(0, { version: '1.1.0' }), { fresh: true });
    await cloud.run(START + 37 * HOUR);
    cloud.answer = ({ method }) => {
      if (method === 'PATCH' && !cloud.sent) {
        cloud.sent = true;
        const [[key, text]] = cloud.rows('again|');
        const again = JSON.parse(text);
        cloud.put(key, JSON.stringify({ ...again, versions: [...again.versions, 'monobank-rs 1.2.0'] }), {});
      }
      return 'ok';
    };
    cron(cloud);
    await cloud.run(START + 38 * HOUR);
    cron(cloud);
    await cloud.run();
    assert.match(cloud.issues[0].body, /Reported on 2 days[^]*monobank-rs 1\.1\.0, monobank-rs 1\.2\.0\./);
    assert.equal(cloud.rows('again|').size, 0);
  });

  test('hold both rules with many reports in the minutes around each run', async () => {
    for (let seed = 1; seed <= 30; seed++) {
      const next = random(seed * 104729);
      const cloud = start({ seed });
      for (let day = 0; day < 3; day++) {
        await cloud.run(START + day * DAY + 13 * HOUR);
        const times = Array.from({ length: 60 }, () => Math.floor(next() * 4 * MINUTE)).sort((a, b) => a - b);
        const began = cloud.now;
        let ran = false;
        for (const at of times) {
          await cloud.run(began + at);
          if (!ran && at > MINUTE) {
            cron(cloud);
            if (next() < 0.3) cron(cloud);
            ran = true;
          }
          post(cloud, payload(Math.floor(next() * 40)), { fresh: next() < 0.7 });
        }
        await cloud.run(began + HOUR);
        cron(cloud);
      }
      await cloud.run();
      holds(cloud, `seed ${seed}`);
      assert.equal(cloud.issues.length, 3 * DAILY_CAP, `seed ${seed}`);
    }
  });

  test('hold both rules for days of failures, stops and overlaps', async () => {
    const answers = ['ok', 'ok', 'ok', 'ok', 500, 'lost', 'hang', 'hang-done', 401, 403, 404, 422, 429];
    let issues = 0;
    for (let seed = 1; seed <= 30; seed++) {
      const next = random(seed * 7919);
      const cloud = start({
        now: START,
        seed,
        failures: seed % 3 === 0 ? 0 : 0.04,
        quota: seed % 5 === 0 ? 40 : 1000,
        github: () => answers[Math.floor(next() * answers.length)],
      });
      for (let hour = 0; hour < 72; hour++) {
        await cloud.run(START + hour * HOUR + 5 * MINUTE);
        for (let runs = next() < 0.3 ? 2 : 1; runs > 0; runs--) {
          cron(cloud, next() < 0.2 ? { stop: 1 + Math.floor(next() * 40), applied: next() < 0.5 } : {});
          await cloud.run(cloud.now + Math.floor(next() * 2 * MINUTE));
        }
        for (let n = Math.floor(next() * 5); n > 0; n--) {
          const body = payload(Math.floor(next() * 30), { sdk: next() < 0.3 ? 'go-monobank-sdk' : 'monobank-rs', version: `1.${Math.floor(next() * 3)}.0` });
          for (let same = next() < 0.3 ? 4 : 1; same > 0; same--) post(cloud, body, { fresh: next() < 0.5 });
          await cloud.run(cloud.now + Math.floor(next() * 3 * MINUTE));
        }
      }
      await cloud.run();
      holds(cloud, `seed ${seed}`);
      issues += cloud.issues.length;
    }
    assert.ok(issues > 100, `${issues} issues: the runs did their work`);
  });
});

describe('GitHub', () => {
  test('a repeat of a report left under asked| does not wait again', async () => {
    const cloud = start({ lag: 0, github: ({ method }) => (method === 'POST' ? 500 : 'ok') });
    await fill(cloud, 1);
    await cloud.run(START + 13 * HOUR);
    cron(cloud);
    await cloud.run(START + 36 * HOUR);
    const before = cloud.puts.length;
    post(cloud, payload(0), { fresh: true });
    await cloud.run();
    assert.equal(cloud.statuses.at(-1), 202);
    assert.equal(cloud.puts.length, before);
    // The person looked, found no issue and deleted the key: the next report waits again.
    cloud.remove([...cloud.rows('asked|').keys()][0]);
    post(cloud, payload(0), { fresh: true });
    await cloud.run();
    assert.equal(cloud.rows('pending|').size, 1);
  });

  // [answer to POST, issues after it, whether a person has to look]
  for (const [plan, opened, parked] of [
    [500, 0, 1], ['lost', 1, 1], ['hang', 0, 1], ['hang-done', 1, 1], [422, 0, 1],
    [401, 0, 0], [403, 0, 0], [404, 0, 0], [429, 0, 0],
  ]) {
    test(`answers a new issue with ${plan}: ${parked ? 'not asked again, left under asked|' : 'asked again later'}`, async () => {
      let ill = true;
      const cloud = start({ github: ({ method }) => (method === 'POST' && ill ? plan : 'ok') });
      await fill(cloud, 1);
      await cloud.run(START + 13 * HOUR);
      cron(cloud);
      await cloud.run(START + 14 * HOUR);
      ill = false;
      assert.equal(cloud.issues.length, opened);
      assert.equal(cloud.rows('asked|').size, parked);
      cron(cloud);
      await cloud.run();
      assert.equal(cloud.issues.length, parked ? opened : 1);
      assert.equal(cloud.rows('pending|').size, 0);
      holds(cloud);
    });
  }

  test('that does not answer at all is not asked for issues, and takes no place of the day', async () => {
    for (const plan of [500, 401, 'hang']) {
      let ill = true;
      const cloud = start({ github: () => (ill ? plan : 'ok') });
      await fill(cloud, 6);
      for (let hour = 1; hour <= 5; hour++) {
        await cloud.run(START + (12 + hour) * HOUR);
        if (hour === 5) ill = false;
        cron(cloud);
      }
      await cloud.run();
      assert.equal(cloud.issues.length, DAILY_CAP, String(plan));
      assert.equal(cloud.rows('asked|').size, 0);
    }
  });

  test('a repository that refuses does not hold up the other', async () => {
    const cloud = start({ github: ({ path }) => (path.includes('go-monobank-sdk') ? 404 : 'ok') });
    for (let n = 0; n < 8; n++) {
      post(cloud, payload(n, { sdk: 'go-monobank-sdk' }));
      await cloud.run(cloud.now + 2 * SECOND);
    }
    await cloud.run(START + 30 * HOUR);
    post(cloud, payload(20));
    await cloud.run(START + 31 * HOUR);
    cron(cloud);
    await cloud.run();
    assert.deepEqual(cloud.issues.map((i) => i.repo), ['OlexiyOdarchuk/monobank-rs']);
  });

  test('an issue that is gone takes no more updates', async () => {
    const cloud = start({ github: ({ method }) => (method === 'PATCH' ? 410 : 'ok') });
    await fill(cloud, 1);
    await cloud.run(START + 13 * HOUR);
    cron(cloud);
    await cloud.run(START + 36 * HOUR);
    post(cloud, payload(0), { fresh: true });
    await cloud.run(START + 37 * HOUR);
    cron(cloud);
    await cloud.run(START + 38 * HOUR);
    cron(cloud);
    await cloud.run();
    assert.equal(cloud.requests.filter((r) => r.method === 'PATCH').length, 1);
    assert.equal(cloud.rows('again|').size, 0);
  });
});

describe('the limits of KV', () => {
  test('a repeat costs no write, but the first of a day and a new version', async () => {
    const cloud = start({ lag: 0 });
    await fill(cloud, 1);
    assert.equal(cloud.puts.length, 1, 'a new signature is one write');
    const posts = async (options) => {
      const before = cloud.puts.length;
      for (let i = 0; i < 100; i++) {
        post(cloud, payload(0, options), { fresh: true });
        await cloud.run(cloud.now + 2 * SECOND);
      }
      return cloud.puts.length - before;
    };
    assert.equal(await posts(), 0);
    assert.equal(await posts({ version: '1.1.0' }), 1);
    await cloud.run(START + 13 * HOUR);
    cron(cloud);
    await cloud.run(START + 14 * HOUR);
    assert.equal(await posts(), 0);
    assert.equal(await posts({ version: '1.2.0' }), 1);
    await cloud.run(START + 36 * HOUR);
    assert.equal(await posts(), 1);
    assert.ok(cloud.statuses.every((s) => s === 202));
  });

  test('an instance writes a report once, however old its reads are', async () => {
    const cloud = start();
    for (let i = 0; i < 100; i++) {
      post(cloud, payload(0));
      await cloud.run(cloud.now + 50);
    }
    await cloud.run();
    assert.equal(cloud.puts.length, 1);
  });

  test('of two signatures that write one place at once, the lost one comes back with a later report', async () => {
    const cloud = start({ lag: 0 });
    post(cloud, payload(0));
    await cloud.run();
    const [{ key: place, metadata }] = cloud.puts;
    const other = await waitingEntry(1);
    forget();
    globalThis.fetch = cloud.fetch;
    post(cloud, payload(0));
    await cloud.run(cloud.now + 2 * SECOND);
    cloud.put(place, other.value, { metadata: other.metadata });
    const waits = () => cloud.list({ prefix: 'pending|' }).keys.some((k) => k.metadata.key === metadata.key);
    await cloud.run(cloud.now + 5 * MINUTE);
    post(cloud, payload(0));
    await cloud.run(cloud.now + 6 * MINUTE);
    assert.ok(!waits(), 'the instance remembers it for some minutes');
    post(cloud, payload(0));
    await cloud.run();
    assert.ok(waits());
  });

  test('a limited number of reports waits; the next is refused with 503 and writes nothing', async () => {
    const cloud = start({ lag: 0 });
    for (let n = 0; n < 400; n++) {
      post(cloud, payload(n), { fresh: true });
      await cloud.run(cloud.now + 2 * SECOND);
    }
    const waiting = cloud.rows('pending|').size;
    assert.ok(waiting <= MAX_WAITING && waiting > MAX_WAITING * 0.9, `${waiting} wait`);
    assert.equal(cloud.statuses.filter((s) => s === 202).length, waiting, 'only what is kept is accepted');
    assert.equal(cloud.statuses.filter((s) => s === 503).length, 400 - waiting);
    assert.equal(cloud.puts.length, waiting);
    // Reads a minute old and all at once change nothing about the limit.
    const burst = start();
    for (let n = 0; n < 400; n++) post(burst, payload(n), { fresh: true });
    await burst.run();
    assert.ok(burst.rows('pending|').size <= MAX_WAITING);
  });

  test('a run costs little whatever waits', async () => {
    for (const page of [1000, 7]) {
      const cloud = start({ lag: 0, page });
      for (let n = 0; n < 400; n++) {
        post(cloud, payload(n), { fresh: true });
        await cloud.run(cloud.now + 2 * SECOND);
      }
      for (let hour = 2; hour < 24; hour++) {
        await cloud.run(START + (12 + hour) * HOUR);
        const before = cloud.reads;
        const issues = cloud.issues.length;
        const run = cron(cloud);
        await cloud.run();
        assert.ok(run.calls < 150, `${run.calls} calls`);
        assert.ok(cloud.reads - before < 60, `${cloud.reads - before} reads`);
        if (cloud.issues.length === issues) assert.ok(cloud.reads - before <= 1, 'the cap is reached: nothing is loaded');
      }
      assert.equal(cloud.issues.length, 2 * DAILY_CAP);
    }
  });

  test('many issues to update are spread over the runs', async () => {
    const cloud = start({ lag: 0 });
    await fill(cloud, 30);
    for (let day = 1; day <= 6; day++) {
      await cloud.run(START + day * DAY + 5 * MINUTE);
      cron(cloud);
    }
    await cloud.run(START + 8 * DAY);
    assert.equal(cloud.issues.length, 30);
    await fill(cloud, 30);
    for (let hour = 1; hour <= 8; hour++) {
      await cloud.run(START + 8 * DAY + hour * HOUR);
      const before = cloud.requests.length;
      cron(cloud);
      await cloud.run();
      assert.ok(cloud.requests.length - before <= 4);
    }
    assert.ok(cloud.issues.every((i) => i.body.includes('last on 2026-12-26')));
    assert.equal(cloud.rows('again|').size, 0);
  });

  test('used up: reports are answered 503, no issue opens, and the next day goes on', async () => {
    for (let quota = 8; quota <= 40; quota++) {
      const cloud = start({ quota, lag: 0 });
      for (let n = 0; n < 8; n++) {
        post(cloud, payload(n), { fresh: true });
        await cloud.run(cloud.now + 2 * SECOND);
      }
      await cloud.run(START + 13 * HOUR);
      cron(cloud);
      await cloud.run(START + 14 * HOUR);
      if (quota === 8) {
        assert.equal(cloud.issues.length, 0);
        post(cloud, payload(50));
        await cloud.run(START + 15 * HOUR);
        assert.equal(cloud.statuses.at(-1), 503);
      }
      cloud.quota = 1000;
      for (let hour = 24; hour < 80; hour++) {
        await cloud.run(START + hour * HOUR + 5 * MINUTE);
        cron(cloud);
      }
      await cloud.run();
      holds(cloud, `quota ${quota}`);
      nothingLost(cloud, 8, `quota ${quota}`);
      assert.ok(cloud.rows('asked|').size <= 1, `quota ${quota}`);
    }
  });
});
