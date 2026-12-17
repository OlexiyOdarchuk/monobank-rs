// Tests of the edge Worker: `node --test` from edge/ (Node 22, no dependencies).
// The Worker's fetch handler is called directly; the global fetch (GitHub Pages) and the
// assets binding (the hub) are stubs that record what they were asked.
import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, test } from 'node:test';
import worker from '../src/worker.js';

const HOST = 'https://monobank.ishawyha.dev';
const RUST = 'https://olexiyodarchuk.github.io/monobank-rs/';
const GO = 'https://olexiyodarchuk.github.io/go-monobank-sdk/';

const realFetch = globalThis.fetch;
let calls;
let reply;

beforeEach(() => {
  calls = [];
  reply = () => new Response('<!doctype html><p>page</p>', {
    status: 200,
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'max-age=600',
      'x-github-request-id': 'ABCD:1234',
      'x-served-by': 'cache-fra-123',
      'x-cache': 'HIT',
      via: '1.1 varnish',
    },
  });
  globalThis.fetch = async (input, init = {}) => {
    calls.push({ url: String(input), init });
    return reply(String(input), init);
  };
});

afterEach(() => {
  globalThis.fetch = realFetch;
});

function env(extra = {}) {
  const assets = [];
  return {
    GO_SITE_LIVE: 'false',
    RUST_UPSTREAM: RUST,
    GO_UPSTREAM: GO,
    ASSETS: {
      seen: assets,
      async fetch(request) {
        assets.push(new URL(request.url).pathname);
        return new Response('<!doctype html><p>hub</p>', {
          status: 200,
          headers: { 'content-type': 'text/html; charset=utf-8' },
        });
      },
    },
    ...extra,
  };
}

function get(path, init) {
  return worker.fetch(new Request(`${HOST}${path}`, init), env());
}

describe('path mapping', () => {
  test('/rust/<rest> fetches the Rust site on GitHub Pages', async () => {
    const res = await get('/rust/uk/guides/personal/rates/');
    assert.equal(res.status, 200);
    assert.equal(calls.length, 1);
    assert.equal(calls[0].url, `${RUST}uk/guides/personal/rates/`);
    assert.equal(calls[0].init.redirect, 'manual');
    assert.equal(await res.text(), '<!doctype html><p>page</p>');
  });

  test('/rust/ fetches the root of the Rust site', async () => {
    await get('/rust/');
    assert.equal(calls[0].url, RUST);
  });

  test('/go/<rest> fetches the Go site when it is live', async () => {
    const res = await worker.fetch(new Request(`${HOST}/go/en/start/`), env({ GO_SITE_LIVE: 'true' }));
    assert.equal(res.status, 200);
    assert.equal(calls[0].url, `${GO}en/start/`);
  });

  test('/rust and /go redirect 301 to the slash form, keeping the query', async () => {
    for (const name of ['rust', 'go']) {
      const res = await get(`/${name}?a=1`);
      assert.equal(res.status, 301);
      assert.equal(res.headers.get('location'), `${HOST}/${name}/?a=1`);
    }
    assert.equal(calls.length, 0);
  });

  test('a path that only starts with the section name is the hub\'s', async () => {
    const e = env();
    await worker.fetch(new Request(`${HOST}/rustacean`), e);
    await worker.fetch(new Request(`${HOST}/gopher/`), e);
    assert.equal(calls.length, 0);
    assert.deepEqual(e.ASSETS.seen, ['/rustacean', '/gopher/']);
  });

  test('a double slash cannot leave the upstream host', async () => {
    await get('/rust//evil.example/x');
    assert.equal(calls.length, 1);
    assert.ok(calls[0].url.startsWith(RUST), calls[0].url);
  });

  test('dot segments cannot climb out of the site', async () => {
    await get('/rust/%2e%2e/go-monobank-sdk/');
    // The URL parser resolves the dots first, so this is the hub's path, not GitHub's.
    for (const c of calls) assert.ok(c.url.startsWith(RUST), c.url);
  });

  test('/ and /en/ are the hub, served from the assets', async () => {
    const e = env();
    const res = await worker.fetch(new Request(`${HOST}/`), e);
    await worker.fetch(new Request(`${HOST}/en/`), e);
    assert.equal(res.status, 200);
    assert.equal(calls.length, 0);
    assert.deepEqual(e.ASSETS.seen, ['/', '/en/']);
  });
});

describe('query string', () => {
  test('is kept', async () => {
    await get('/rust/search/?q=rates&lang=uk');
    assert.equal(calls[0].url, `${RUST}search/?q=rates&lang=uk`);
  });
});

describe('redirects from upstream', () => {
  function redirectTo(location, status = 301) {
    reply = () => new Response(null, { status, headers: { location } });
  }

  test('an absolute github.io Location maps to this host', async () => {
    redirectTo(`${RUST}uk/start/`);
    const res = await get('/rust/uk/start');
    assert.equal(res.status, 301);
    assert.equal(res.headers.get('location'), `${HOST}/rust/uk/start/`);
  });

  test('a root-relative Location maps to this host', async () => {
    redirectTo('/monobank-rs/en/?x=1#top', 302);
    const res = await get('/rust/en');
    assert.equal(res.status, 302);
    assert.equal(res.headers.get('location'), `${HOST}/rust/en/?x=1#top`);
  });

  test('the site root without its slash maps to the section root', async () => {
    redirectTo('https://olexiyodarchuk.github.io/monobank-rs');
    const res = await get('/rust/');
    assert.equal(res.headers.get('location'), `${HOST}/rust/`);
  });

  test('a Location into the other site maps to its section', async () => {
    redirectTo(`${GO}en/`);
    const res = await get('/rust/go');
    assert.equal(res.headers.get('location'), `${HOST}/go/en/`);
  });

  test('a Location elsewhere on github.io goes to the hub, never to github.io', async () => {
    redirectTo('https://olexiyodarchuk.github.io/another-project/');
    const res = await get('/rust/x');
    assert.equal(res.headers.get('location'), `${HOST}/`);
  });

  test('an http:// github.io Location is mapped too', async () => {
    redirectTo('http://olexiyodarchuk.github.io/monobank-rs/en/');
    const res = await get('/rust/en');
    assert.equal(res.headers.get('location'), `${HOST}/rust/en/`);
  });

  test('a Location on another host is left alone', async () => {
    redirectTo('https://github.com/OlexiyOdarchuk/monobank-rs');
    const res = await get('/rust/repo');
    assert.equal(res.headers.get('location'), 'https://github.com/OlexiyOdarchuk/monobank-rs');
  });
});

describe('status and body pass through', () => {
  test('the site\'s own 404 page', async () => {
    reply = () => new Response('<!doctype html><h1>404</h1>', {
      status: 404,
      headers: { 'content-type': 'text/html; charset=utf-8' },
    });
    const res = await get('/rust/no-such-page/');
    assert.equal(res.status, 404);
    assert.equal(await res.text(), '<!doctype html><h1>404</h1>');
  });

  test('an unreachable upstream is a 502 with headers', async () => {
    globalThis.fetch = async () => {
      throw new TypeError('network');
    };
    const res = await get('/rust/');
    assert.equal(res.status, 502);
    assert.equal(res.headers.get('x-frame-options'), 'DENY');
  });
});

describe('methods', () => {
  for (const method of ['POST', 'PUT', 'DELETE', 'PATCH', 'OPTIONS']) {
    test(`${method} is 405`, async () => {
      const res = await get('/rust/', { method });
      assert.equal(res.status, 405);
      assert.equal(res.headers.get('allow'), 'GET, HEAD');
      assert.equal(calls.length, 0);
    });
  }

  test('HEAD goes upstream as HEAD', async () => {
    reply = () => new Response(null, { status: 200, headers: { 'content-type': 'text/html' } });
    const res = await get('/rust/', { method: 'HEAD' });
    assert.equal(res.status, 200);
    assert.equal(calls[0].init.method, 'HEAD');
  });

  test('405 on the hub and the root files too', async () => {
    for (const path of ['/', '/robots.txt']) {
      const res = await get(path, { method: 'POST', body: 'x' });
      assert.equal(res.status, 405);
    }
  });
});

describe('request headers', () => {
  test('cookies and Authorization are not forwarded', async () => {
    await get('/rust/', {
      headers: {
        cookie: 'session=secret',
        authorization: 'Bearer secret',
        'x-forwarded-for': '203.0.113.7',
        'accept-language': 'uk',
        'if-none-match': '"abc"',
      },
    });
    const sent = new Headers(calls[0].init.headers);
    assert.equal(sent.get('cookie'), null);
    assert.equal(sent.get('authorization'), null);
    assert.equal(sent.get('x-forwarded-for'), null);
    assert.equal(sent.get('accept-language'), 'uk');
    assert.equal(sent.get('if-none-match'), '"abc"');
  });

  test('an upstream Set-Cookie does not reach the visitor', async () => {
    reply = () => new Response('x', { headers: { 'set-cookie': 'a=b', 'content-type': 'text/plain' } });
    const res = await get('/rust/file.txt');
    assert.equal(res.headers.get('set-cookie'), null);
  });
});

describe('GO_SITE_LIVE', () => {
  test('false: /go/ and /go/* redirect 302 to the Go README without calling GitHub Pages', async () => {
    for (const path of ['/go/', '/go/en/start/', '/go/_astro/x.css']) {
      const res = await get(path);
      assert.equal(res.status, 302, path);
      assert.equal(res.headers.get('location'), 'https://github.com/OlexiyOdarchuk/go-monobank-sdk#readme');
      assert.equal(res.headers.get('cache-control'), 'no-store');
    }
    assert.equal(calls.length, 0);
  });

  test('unset counts as false', async () => {
    const e = env();
    delete e.GO_SITE_LIVE;
    const res = await worker.fetch(new Request(`${HOST}/go/`), e);
    assert.equal(res.status, 302);
  });

  test('true: /go/* is proxied', async () => {
    const res = await worker.fetch(new Request(`${HOST}/go/`), env({ GO_SITE_LIVE: 'true' }));
    assert.equal(res.status, 200);
    assert.equal(calls[0].url, GO);
  });
});

describe('robots.txt', () => {
  test('allows all and names the Rust sitemap; Go only when live', async () => {
    const off = await (await get('/robots.txt')).text();
    assert.equal(off, `User-agent: *\nAllow: /\n\nSitemap: ${HOST}/rust/sitemap-index.xml\n`);

    const res = await worker.fetch(new Request(`${HOST}/robots.txt`), env({ GO_SITE_LIVE: 'true' }));
    assert.equal(res.headers.get('content-type'), 'text/plain; charset=utf-8');
    const on = await res.text();
    assert.match(on, /Sitemap: https:\/\/monobank\.ishawyha\.dev\/rust\/sitemap-index\.xml/);
    assert.match(on, /Sitemap: https:\/\/monobank\.ishawyha\.dev\/go\/sitemap-index\.xml/);
    assert.equal(calls.length, 0);
  });
});

describe('llms.txt', () => {
  test('points to the Rust llms.txt; to the Go one only when live', async () => {
    const off = await (await get('/llms.txt')).text();
    assert.match(off, /^# monobank SDKs for Rust and Go\n/);
    assert.match(off, /\n> Unofficial SDKs .* Not made by or affiliated with monobank\.\n/);
    assert.ok(off.includes(`(${HOST}/rust/llms.txt)`));
    assert.ok(!off.includes(`${HOST}/go/llms.txt`));

    const on = await (await worker.fetch(new Request(`${HOST}/llms.txt`), env({ GO_SITE_LIVE: 'true' }))).text();
    assert.ok(on.includes(`(${HOST}/rust/llms.txt)`));
    assert.ok(on.includes(`(${HOST}/go/llms.txt)`));
  });

  test('HEAD has no body', async () => {
    const res = await get('/llms.txt', { method: 'HEAD' });
    assert.equal(res.status, 200);
    assert.equal(await res.text(), '');
  });
});

describe('headers', () => {
  const required = {
    'strict-transport-security': 'max-age=31536000',
    'x-content-type-options': 'nosniff',
    'referrer-policy': 'strict-origin-when-cross-origin',
    'x-frame-options': 'DENY',
  };

  async function every() {
    return [
      await get('/rust/'),
      await get('/'),
      await get('/robots.txt'),
      await get('/llms.txt'),
      await get('/go/'),
      await get('/rust'),
      await get('/rust/', { method: 'POST' }),
    ];
  }

  test('security headers are on every response', async () => {
    for (const res of await every()) {
      for (const [k, v] of Object.entries(required)) assert.equal(res.headers.get(k), v, `${k} on ${res.status}`);
      const csp = res.headers.get('content-security-policy');
      assert.match(csp, /frame-ancestors 'none'/);
      assert.match(csp, /default-src 'self'/);
      assert.match(csp, /'wasm-unsafe-eval'/, 'Pagefind needs WebAssembly');
      assert.match(res.headers.get('permissions-policy'), /camera=\(\)/);
      assert.match(res.headers.get('permissions-policy'), /geolocation=\(\)/);
    }
  });

  test('GitHub\'s noise headers are removed', async () => {
    const res = await get('/rust/');
    for (const h of ['x-github-request-id', 'x-served-by', 'x-cache', 'via']) {
      assert.equal(res.headers.get(h), null, h);
    }
  });
});

describe('caching', () => {
  test('hashed /_astro/ files: a year at the edge and in the browser', async () => {
    reply = () => new Response('body{}', { headers: { 'content-type': 'text/css', 'cache-control': 'max-age=600' } });
    const res = await get('/rust/_astro/index.Bx3k9.css');
    assert.equal(calls[0].init.cf.cacheEverything, true);
    assert.equal(calls[0].init.cf.cacheTtlByStatus['200-299'], 31536000);
    assert.equal(res.headers.get('cache-control'), 'public, max-age=31536000, immutable');
  });

  test('pages: five minutes', async () => {
    const res = await get('/rust/uk/');
    assert.equal(calls[0].init.cf.cacheTtlByStatus['200-299'], 300);
    assert.equal(res.headers.get('cache-control'), 'public, max-age=300');
  });

  test('other files keep the Cache-Control of GitHub Pages', async () => {
    reply = () => new Response('png', { headers: { 'content-type': 'image/png', 'cache-control': 'max-age=600' } });
    const res = await get('/rust/og-rust.png');
    assert.equal(calls[0].init.cf.cacheEverything, true);
    assert.equal(calls[0].init.cf.cacheTtlByStatus, undefined);
    assert.equal(res.headers.get('cache-control'), 'max-age=600');
  });

  test('a 404 from /_astro/ is not marked immutable', async () => {
    reply = () => new Response('nope', { status: 404, headers: { 'content-type': 'text/html' } });
    const res = await get('/rust/_astro/gone.js');
    assert.notEqual(res.headers.get('cache-control'), 'public, max-age=31536000, immutable');
  });
});

describe('addresses', () => {
  test('are https even when the Worker is reached over http', async () => {
    const res = await worker.fetch(new Request('http://monobank.ishawyha.dev/rust'), env());
    assert.equal(res.headers.get('location'), `${HOST}/rust/`);
    const robots = await (await worker.fetch(new Request('http://monobank.ishawyha.dev/robots.txt'), env())).text();
    assert.match(robots, /Sitemap: https:\/\/monobank\.ishawyha\.dev\//);
  });
});

describe('the alias mono.ishawyha.dev', () => {
  test('301 to the same path and query on monobank.ishawyha.dev', async () => {
    for (const path of ['/', '/rust/x?y', '/rust/uk/guides/personal/rates/?q=1&lang=uk', '/en/', '/go/', '/robots.txt', '/llms.txt', '/favicon.ico']) {
      const res = await worker.fetch(new Request(`https://mono.ishawyha.dev${path}`), env());
      assert.equal(res.status, 301, path);
      assert.equal(res.headers.get('location'), `https://monobank.ishawyha.dev${path}`, path);
    }
    assert.equal(calls.length, 0, 'nothing is fetched for the alias');
  });

  test('the method does not matter', async () => {
    for (const method of ['GET', 'HEAD', 'POST', 'PUT', 'DELETE', 'OPTIONS']) {
      const res = await worker.fetch(new Request('https://mono.ishawyha.dev/rust/?a=1', { method }), env());
      assert.equal(res.status, 301, method);
      assert.equal(res.headers.get('location'), 'https://monobank.ishawyha.dev/rust/?a=1', method);
    }
  });

  test('over http too, and with the security headers', async () => {
    const res = await worker.fetch(new Request('http://mono.ishawyha.dev/go/en/'), env());
    assert.equal(res.status, 301);
    assert.equal(res.headers.get('location'), 'https://monobank.ishawyha.dev/go/en/');
    assert.equal(res.headers.get('strict-transport-security'), 'max-age=31536000');
  });

  test('the alias does not leak into the real host\'s own redirects', async () => {
    const res = await get('/rust');
    assert.equal(res.headers.get('location'), `${HOST}/rust/`);
  });
});
