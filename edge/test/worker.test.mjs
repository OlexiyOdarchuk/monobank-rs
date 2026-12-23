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
  test('never goes upstream, so a random query cannot bypass the cache', async () => {
    for (const path of ['/rust/search/?q=rates&lang=uk', '/rust/_astro/a.js?v=1', '/rust/?utm_source=x']) {
      await get(path);
    }
    assert.deepEqual(calls.map((c) => c.url), [`${RUST}search/`, `${RUST}_astro/a.js`, RUST]);
    for (const c of calls) assert.ok(!c.url.includes('?'), c.url);
  });

  test('/rust?a=1 keeps it in the redirect', async () => {
    const res = await get('/rust?a=1');
    assert.equal(res.headers.get('location'), `${HOST}/rust/?a=1`);
  });

  test('an upstream redirect gets the visitor\'s query back', async () => {
    reply = () => new Response(null, { status: 301, headers: { location: '/monobank-rs/en/' } });
    const res = await get('/rust/en?a=1&b=2');
    assert.equal(calls[0].url, `${RUST}en`);
    assert.equal(res.headers.get('location'), `${HOST}/rust/en/?a=1&b=2`);
  });

  test('before a fragment, and not over a query the redirect brings', async () => {
    reply = () => new Response(null, { status: 302, headers: { location: '/monobank-rs/en/#top' } });
    assert.equal((await get('/rust/en?a=1')).headers.get('location'), `${HOST}/rust/en/?a=1#top`);
    reply = () => new Response(null, { status: 302, headers: { location: '/monobank-rs/en/?own=1' } });
    assert.equal((await get('/rust/en?a=1')).headers.get('location'), `${HOST}/rust/en/?own=1`);
  });

  test('not onto a redirect to another host', async () => {
    reply = () => new Response(null, { status: 302, headers: { location: 'https://github.com/OlexiyOdarchuk/monobank-rs' } });
    assert.equal((await get('/rust/repo?a=1')).headers.get('location'), 'https://github.com/OlexiyOdarchuk/monobank-rs');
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
      },
    });
    const sent = new Headers(calls[0].init.headers);
    assert.equal(sent.get('cookie'), null);
    assert.equal(sent.get('authorization'), null);
    assert.equal(sent.get('x-forwarded-for'), null);
    assert.equal(sent.get('accept-language'), 'uk');
  });

  test('Range and conditional headers stay at the edge: only whole responses are fetched', async () => {
    await get('/rust/og-rust.png', {
      headers: { range: 'bytes=0-99', 'if-none-match': '"abc"', 'if-modified-since': 'Wed, 16 Dec 2026 10:00:00 GMT' },
    });
    const sent = new Headers(calls[0].init.headers);
    assert.equal(sent.get('range'), null);
    assert.equal(sent.get('if-none-match'), null);
    assert.equal(sent.get('if-modified-since'), null);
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

describe('sitemaps', () => {
  test('the hub lists both languages and reciprocal hreflang links', async () => {
    const response = await get('/sitemap.xml');
    assert.equal(response.status, 200);
    assert.equal(response.headers.get('content-type'), 'application/xml; charset=utf-8');
    assert.equal(response.headers.get('cache-control'), 'public, max-age=300');
    const xml = await response.text();
    const expected = [
      '<?xml version="1.0" encoding="UTF-8"?>',
      '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">',
    ];
    for (const path of ['/', '/en/']) {
      expected.push(
        '<url>',
        `<loc>${HOST}${path}</loc>`,
        `<xhtml:link rel="alternate" hreflang="uk" href="${HOST}/"/>`,
        `<xhtml:link rel="alternate" hreflang="en" href="${HOST}/en/"/>`,
        `<xhtml:link rel="alternate" hreflang="x-default" href="${HOST}/"/>`,
        '</url>',
      );
    }
    expected.push('</urlset>');
    assert.equal(xml.trim().replace(/>\s+</g, '><'), expected.join(''));
    assert.equal((await get('/sitemap.xml', { method: 'HEAD' })).body, null);
    assert.equal(calls.length, 0);
  });
});

describe('sitemap host', () => {
  test('follows the host of the request, like robots.txt', async () => {
    const other = 'https://hub.example.test';
    const xml = await (await worker.fetch(new Request(`${other}/sitemap.xml`), env())).text();
    assert.ok(xml.includes(`<loc>${other}/en/</loc>`));
    assert.ok(!xml.includes(HOST));
  });
});

describe('robots.txt', () => {
  test('lists the hub and each live docs index separately', async () => {
    const base = `User-agent: *\nAllow: /\n\nSitemap: ${HOST}/sitemap.xml\nSitemap: ${HOST}/rust/sitemap-index.xml\n`;
    assert.equal(await (await get('/robots.txt')).text(), base);

    const res = await worker.fetch(new Request(`${HOST}/robots.txt`), env({ GO_SITE_LIVE: 'true' }));
    assert.equal(res.headers.get('content-type'), 'text/plain; charset=utf-8');
    assert.equal(await res.text(), base + `Sitemap: ${HOST}/go/sitemap-index.xml\n`);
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
    assert.deepEqual(calls[0].init.cf.cacheTtlByStatus, { 200: 31536000, 404: 60, '500-599': 0 });
    assert.equal(res.headers.get('cache-control'), 'public, max-age=31536000, immutable');
  });

  test('pages: five minutes', async () => {
    const res = await get('/rust/uk/');
    assert.deepEqual(calls[0].init.cf.cacheTtlByStatus, { 200: 300, 301: 300, 302: 300, 307: 300, 308: 300, 404: 60, '500-599': 0 });
    assert.equal(res.headers.get('cache-control'), 'public, max-age=300');
  });

  test('other files keep the Cache-Control of GitHub Pages', async () => {
    reply = () => new Response('png', { headers: { 'content-type': 'image/png', 'cache-control': 'max-age=600' } });
    const res = await get('/rust/og-rust.png');
    assert.equal(calls[0].init.cf.cacheEverything, true);
    assert.equal(calls[0].init.cf.cacheTtlByStatus, undefined);
    assert.equal(res.headers.get('cache-control'), 'max-age=600');
  });

  test('the hub\'s fonts and their licence texts: a week in the browser, nothing asked of GitHub', async () => {
    const e = env();
    const assets = e.ASSETS;
    e.ASSETS = {
      async fetch(request) {
        assets.seen.push(new URL(request.url).pathname);
        const missing = request.url.endsWith('/gone.woff2');
        return new Response(missing ? 'nope' : 'font', {
          status: missing ? 404 : 200,
          headers: { 'content-type': 'font/woff2', 'cache-control': 'public, max-age=0, must-revalidate' },
        });
      },
    };
    const font = await worker.fetch(new Request(`${HOST}/fonts/Geologica-wght400-600.woff2`), e);
    assert.equal(font.status, 200);
    assert.equal(font.headers.get('cache-control'), 'public, max-age=604800');
    assert.equal(await font.text(), 'font');
    const head = await worker.fetch(new Request(`${HOST}/fonts/OFL.txt`, { method: 'HEAD' }), e);
    assert.equal(head.headers.get('cache-control'), 'public, max-age=604800');
    const gone = await worker.fetch(new Request(`${HOST}/fonts/gone.woff2`), e);
    assert.equal(gone.status, 404);
    assert.equal(gone.headers.get('cache-control'), 'public, max-age=0, must-revalidate', 'an error is not kept for a week');
    assert.equal(calls.length, 0);
    // Other hub files keep what the assets binding says, so a new page shows at once.
    const page = await worker.fetch(new Request(`${HOST}/hub.css`), e);
    assert.equal(page.headers.get('cache-control'), 'public, max-age=0, must-revalidate');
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

describe('errors and the hub\'s canonical paths', () => {
  test('the 502 page is never cached', async () => {
    globalThis.fetch = async () => {
      throw new TypeError('network');
    };
    const res = await get('/rust/');
    assert.equal(res.status, 502);
    assert.equal(res.headers.get('cache-control'), 'no-store');
  });

  test('405 is never cached; robots.txt and llms.txt are, for 5 minutes', async () => {
    assert.equal((await get('/rust/', { method: 'POST' })).headers.get('cache-control'), 'no-store');
    assert.equal((await get('/robots.txt')).headers.get('cache-control'), 'public, max-age=300');
    assert.equal((await get('/llms.txt')).headers.get('cache-control'), 'public, max-age=300');
  });

  test('a 304 of a page gets the 5-minute rule too', async () => {
    reply = () => new Response(null, { status: 304, headers: { 'cache-control': 'max-age=600' } });
    const res = await get('/rust/uk/');
    assert.equal(res.headers.get('cache-control'), 'public, max-age=300');
  });

  test('/en, /index.html and /en/index.html redirect 301 to the canonical address', async () => {
    const e = env();
    for (const [from, to] of [['/en', '/en/'], ['/index.html', '/'], ['/en/index.html', '/en/'], ['/en?x=1', '/en/?x=1']]) {
      const res = await worker.fetch(new Request(`${HOST}${from}`), e);
      assert.equal(res.status, 301, from);
      assert.equal(res.headers.get('location'), `${HOST}${to}`, from);
    }
    assert.deepEqual(e.ASSETS.seen, []);
  });
});
