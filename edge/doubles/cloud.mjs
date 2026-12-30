// Workers KV and GitHub for the tests of the reports, on a clock of their own: nothing here
// waits for real time or reaches the network. KV behaves as its documentation says: a read
// may be up to a minute old, a key takes one write a second, and the writes and deletes of a
// UTC day are limited. Any call may fail, and a program may stop for good at any call.
import assert from 'node:assert/strict';

export const SECOND = 1000;
export const MINUTE = 60 * SECOND;
export const HOUR = 60 * MINUTE;
export const DAY = 24 * HOUR;

// mulberry32: the same seed gives the same run.
export function random(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
}

const utcDay = (at) => new Date(at).toISOString().slice(0, 10);
const never = () => new Promise(() => {});

export class Cloud {
  constructor({ now, seed = 1, latency = 0, lag = 0, quota = 1000, failures = 0, github = () => 'ok', page = 1000 } = {}) {
    Object.assign(this, { now, latency, lag, quota, failures, page, answer: github });
    this.random = random(seed);
    this.timers = [];
    this.history = new Map();
    this.puts = []; // { key, value, at }: every write KV took
    this.refusedWrites = 0;
    this.deletes = [];
    this.lists = 0;
    this.reads = 0;
    this.requests = []; // { method, path, data, at }: every request GitHub received
    this.issues = []; // { repo, number, signature, title, body, labels, at }
    this.programs = new Map();
    this.faults = []; // what no request may do; the code under test may swallow the error
  }

  // --- the clock ---

  sleep(ms) {
    return new Promise((resolve) => this.timers.push({ at: this.now + ms, order: this.timers.length + this.random(), resolve }));
  }

  // Runs the clock until nothing is left to happen, or up to `until`.
  async run(until = Infinity) {
    const digest = crypto.subtle.digest;
    let hashing = 0;
    // SHA-256 is computed on another thread: the clock waits for it.
    crypto.subtle.digest = async function counted(...args) {
      hashing += 1;
      try {
        return await digest.apply(crypto.subtle, args);
      } finally {
        hashing -= 1;
      }
    };
    const realNow = Date.now;
    Date.now = () => this.now;
    try {
      for (;;) {
        do for (let i = 0; i < 3; i++) await new Promise((next) => setImmediate(next)); while (hashing > 0);
        this.timers.sort((a, b) => a.at - b.at || a.order - b.order);
        if (this.timers.length === 0 || this.timers[0].at > until) break;
        const timer = this.timers.shift();
        this.now = Math.max(this.now, timer.at);
        timer.resolve();
      }
      if (until !== Infinity) this.now = Math.max(this.now, until);
    } finally {
      crypto.subtle.digest = digest;
      Date.now = realNow;
    }
  }

  // --- a program: one request or one run of the cron ---

  // `stop` is the number of the KV or GitHub call at which it stops for good; `applied` says
  // whether that call still took effect.
  program({ stop = Infinity, applied = false } = {}) {
    const token = `test-only-${this.programs.size}`;
    const program = { stop, applied, calls: 0, stopped: false };
    this.programs.set(token, program);
    const call = (effect, mayFail = true) => this.call(program, effect, mayFail);
    const kv = {
      get: (key) => call(() => { this.reads += 1; return this.read(key).value; }),
      getWithMetadata: (key) => call(() => { this.reads += 1; return this.read(key); }),
      put: (key, value, options = {}) => call(() => this.put(key, value, options)),
      delete: (key) => call(() => this.remove(key)),
      list: (options = {}) => call(() => this.list(options)),
    };
    return {
      program,
      env: { REPORTS: kv, GITHUB_TOKEN: token },
      time: { clock: () => this.now, sleep: (ms) => (program.stopped ? never() : this.sleep(ms)) },
    };
  }

  async call(program, effect, mayFail) {
    if (program.stopped) return never();
    program.calls += 1;
    const stops = program.calls === program.stop;
    if (stops) program.stopped = true;
    if (this.latency) await this.sleep(this.random() * this.latency);
    if (stops && !program.applied) return never();
    const fails = mayFail && this.random() < this.failures;
    // A call that fails may still have taken effect.
    const result = fails && this.random() < 0.5 ? null : effect();
    if (stops) return never();
    if (this.latency) await this.sleep(this.random() * this.latency);
    if (fails) throw new Error('KV failed');
    return result;
  }

  // --- KV ---

  at(key, at) {
    const versions = this.history.get(key) ?? [];
    const last = versions.findLast((v) => v.at <= at);
    return last && last.value !== null && at < last.expires ? last : { value: null, metadata: null };
  }

  read(key) {
    const { value, metadata } = this.at(key, this.now - this.random() * this.lag);
    return { value, metadata: metadata === null ? null : structuredClone(metadata) };
  }

  count(what) {
    const today = utcDay(this.now);
    return what.filter((w) => utcDay(w.at) === today).length;
  }

  put(key, value, { expirationTtl, metadata = null }) {
    assert.equal(typeof value, 'string');
    assert.ok(expirationTtl === undefined || expirationTtl >= 60, 'KV refuses a shorter life');
    assert.ok(metadata === null || JSON.stringify(metadata).length <= 1024, 'KV refuses larger metadata');
    const versions = this.history.get(key) ?? [];
    if (this.count(this.puts) >= this.quota) {
      this.refusedWrites += 1;
      throw new Error('KV: the writes of the day are used up');
    }
    if (versions.some((v) => v.value !== null && this.now - v.at < SECOND)) {
      this.refusedWrites += 1;
      throw new Error('KV: 429, one write a second for a key');
    }
    versions.push({ at: this.now, value, metadata, expires: expirationTtl ? this.now + expirationTtl * SECOND : Infinity });
    this.history.set(key, versions);
    this.puts.push({ key, value, metadata, at: this.now });
  }

  remove(key) {
    if (this.count(this.deletes) >= this.quota) throw new Error('KV: the deletes of the day are used up');
    this.deletes.push({ key, at: this.now });
    const versions = this.history.get(key);
    versions?.push({ at: this.now, value: null, metadata: null, expires: Infinity });
  }

  list({ prefix = '', limit = 1000, cursor }) {
    this.lists += 1;
    const seen = this.now - this.random() * this.lag;
    const names = [...this.history.keys()].filter((k) => k.startsWith(prefix) && this.at(k, seen).value !== null).sort();
    const from = Number(cursor ?? 0);
    const end = from + Math.min(limit, this.page);
    const keys = names.slice(from, end).map((name) => {
      const { metadata } = this.at(name, seen);
      return metadata === null ? { name } : { name, metadata: structuredClone(metadata) };
    });
    return end >= names.length ? { keys, list_complete: true } : { keys, list_complete: false, cursor: String(end) };
  }

  // What KV holds now, by key.
  rows(prefix = '') {
    const live = [...this.history.keys()].filter((k) => k.startsWith(prefix) && this.at(k, this.now).value !== null);
    return new Map(live.sort().map((k) => [k, this.at(k, this.now).value]));
  }

  // --- GitHub ---

  // `answer({ method, path, data, at })` gives 'ok', a status to refuse with, or: 'lost' (done,
  // then a 502), 'hang' (nothing done, no answer), 'hang-done' (done, no answer).
  fetch = async (input, init) => {
    try {
      return await this.request(input, init);
    } catch (error) {
      if (error instanceof assert.AssertionError) this.faults.push(error);
      throw error;
    }
  };

  async request(input, init = {}) {
    const url = new URL(String(input));
    assert.equal(url.origin, 'https://api.github.com');
    const program = this.programs.get(init.headers.authorization.replace('Bearer ', ''));
    assert.ok(program, 'the request has the secret');
    assert.ok(init.signal instanceof AbortSignal, 'a request to GitHub has a time limit');
    const method = init.method ?? 'GET';
    const data = init.body === undefined ? null : JSON.parse(init.body);
    const request = { method, path: url.pathname, data, at: this.now };
    const how = await this.call(program, () => {
      this.requests.push({ ...request, at: this.now });
      const plan = this.answer(request);
      const done = plan === 'ok' || plan === 'lost' || plan === 'hang-done';
      return { plan, result: done ? this.apply(request) : null };
    }, false);
    if (String(how.plan).startsWith('hang')) {
      if (this.latency) await this.sleep(10 * SECOND);
      throw new DOMException('The operation timed out', 'TimeoutError');
    }
    if (how.plan === 'lost') return new Response('bad gateway', { status: 502 });
    if (how.plan !== 'ok') return new Response('{"message":"no"}', { status: how.plan });
    return Response.json(how.result, { status: method === 'POST' ? 201 : 200 });
  }

  apply({ method, path, data }) {
    const repo = path.split('/').slice(2, 4).join('/');
    if (method === 'GET') return { full_name: repo };
    const signature = /Signature: `([0-9a-f]{64})`/.exec(data.body)[1];
    if (method === 'POST') {
      assert.equal(path, `/repos/${repo}/issues`);
      const number = this.issues.filter((i) => i.repo === repo).length + 1;
      this.issues.push({ repo, number, signature, ...data, at: this.now });
      return { number };
    }
    const number = Number(path.split('/').at(-1));
    const issue = this.issues.find((i) => i.repo === repo && i.number === number);
    assert.equal(issue?.signature, signature, 'an update goes to the issue of its signature');
    issue.body = data.body;
    return { number };
  }
}
