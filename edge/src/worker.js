// The edge of https://monobank.ishawyha.dev: one host for the two documentation sites.
//
//   /rust/...   the Rust site (monobank-rs), proxied from GitHub Pages
//   /go/...     the Go site (go-monobank-sdk), proxied from GitHub Pages once GO_SITE_LIVE
//               is "true"; until then a redirect to the Go repository's README
//   /sitemap.xml             both language versions of the hub
//   /robots.txt, /llms.txt   written here, because only the root of a host can serve them
//   POST /report/v1          reports of undocumented API behaviour from the SDKs (report.js)
//   everything else          the hub, static files from ./hub (Workers static assets)
//   mono.ishawyha.dev/...    301 to the same path and query on monobank.ishawyha.dev
//
// Every response gets the same security headers. Plain JavaScript with no dependencies.
// Deployed by hand (edge/README.md).

import { REPORT_PATH, handleReport, hourly } from './report.js';

const SECTIONS = {
  rust: { upstreamVar: 'RUST_UPSTREAM', fallback: 'https://olexiyodarchuk.github.io/monobank-rs/' },
  go: { upstreamVar: 'GO_UPSTREAM', fallback: 'https://olexiyodarchuk.github.io/go-monobank-sdk/' },
};

const GO_README = 'https://github.com/OlexiyOdarchuk/go-monobank-sdk#readme';

// Short names of the host (maintainer, 2026-12-17). Every request on one is sent, with its
// path and query, to the real host: nothing is served twice, so search engines see one site.
const HUB_ORIGIN = 'https://monobank.ishawyha.dev';
const ALIASES = new Map([['mono.ishawyha.dev', HUB_ORIGIN]]);

// Request headers that may go upstream. An allowlist, so cookies, Authorization and
// whatever else a browser or a bot sends for this host never reach GitHub. Range and the
// conditional headers stay out too: the edge fetches and stores only whole responses.
const FORWARDED_REQUEST_HEADERS = ['accept', 'accept-language'];

// Redirect codes GitHub Pages may answer with; kept as long as the page they belong to.
const REDIRECTS = [301, 302, 307, 308];

// Hub paths with a canonical form, answered with a permanent redirect here (the assets
// binding would answer 307).
const CANONICAL = new Map([
  ['/index.html', '/'],
  ['/en', '/en/'],
  ['/en/index.html', '/en/'],
]);

// Response headers of GitHub Pages and its CDN that tell visitors nothing useful.
const NOISE_HEADERS = [
  'set-cookie',
  'via',
  'x-cache',
  'x-cache-hits',
  'x-fastly-request-id',
  'x-github-request-id',
  'x-powered-by',
  'x-origin-cache',
  'x-proxy-cache',
  'x-served-by',
  'x-timer',
];

// Starlight puts small inline scripts (theme before first paint) and inline styles on
// the pages, and Pagefind (search) compiles WebAssembly; the rest is same-origin.
const CSP = [
  "default-src 'self'",
  "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data:",
  "font-src 'self'",
  "connect-src 'self'",
  "worker-src 'self'",
  "manifest-src 'self'",
  "object-src 'none'",
  "base-uri 'self'",
  "form-action 'self'",
  "frame-ancestors 'none'",
  'upgrade-insecure-requests',
].join('; ');

const SECURITY_HEADERS = {
  'strict-transport-security': 'max-age=31536000',
  'x-content-type-options': 'nosniff',
  'referrer-policy': 'strict-origin-when-cross-origin',
  'permissions-policy': [
    'accelerometer=()',
    'camera=()',
    'display-capture=()',
    'geolocation=()',
    'gyroscope=()',
    'hid=()',
    'magnetometer=()',
    'microphone=()',
    'midi=()',
    'payment=()',
    'serial=()',
    'usb=()',
  ].join(', '),
  'x-frame-options': 'DENY',
  'content-security-policy': CSP,
};

const YEAR = 31536000;
const HTML_TTL = 300;
// The hub's fonts are not renamed when their content changes (a new family gets new
// names), so a week, not a year; the assets binding alone says max-age=0, must-revalidate.
const FONT_TTL = 604800;

export default {
  async fetch(request, env, ctx) {
    let response;
    try {
      response = await route(request, env ?? {}, ctx);
    } catch {
      response = new URL(request.url).pathname === REPORT_PATH
        ? text('Reports are not taken right now\n', 503, request, 'no-store')
        : text('The documentation is unreachable right now. Try again in a minute.\n', 502, request, 'no-store');
    }
    return secure(response);
  },

  // The hourly cron (wrangler.toml): opens and updates the issues of the stored reports. An
  // error is left to Cloudflare, which counts the run as failed.
  async scheduled(controller, env) {
    await hourly(env ?? {});
  },
};

async function route(request, env, ctx) {
  const url = new URL(request.url);
  const path = url.pathname;
  // The host is served over HTTPS only (HSTS), so addresses written into redirects,
  // robots.txt and llms.txt are https whatever scheme reached the Worker.
  const origin = `https://${url.host}`;

  // Before the method check: a POST to the alias gets the same answer as a GET.
  const alias = ALIASES.get(url.hostname);
  if (alias) return redirect(`${alias}${path}${url.search}`, 301);

  if (path === REPORT_PATH) return handleReport(request, env, ctx);

  if (request.method !== 'GET' && request.method !== 'HEAD') {
    return new Response('Method not allowed\n', {
      status: 405,
      headers: { allow: 'GET, HEAD', 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' },
    });
  }

  for (const name of Object.keys(SECTIONS)) {
    if (path === `/${name}`) {
      return redirect(`${origin}/${name}/${url.search}`, 301);
    }
    if (path.startsWith(`/${name}/`)) {
      if (name === 'go' && !goLive(env)) {
        return redirect(GO_README, 302, 'no-store');
      }
      return proxy(request, env, name, path.slice(name.length + 2), url, origin);
    }
  }

  if (path === '/sitemap.xml') return hubSitemap(origin, request);
  if (path === '/robots.txt') return text(robots(origin, env), 200, request, 'public, max-age=300');
  if (path === '/llms.txt') return text(llms(origin, env), 200, request, 'public, max-age=300');

  const canonical = CANONICAL.get(path);
  if (canonical) return redirect(`${origin}${canonical}${url.search}`, 301);

  if (!env.ASSETS) return notFound();
  const asset = await env.ASSETS.fetch(request);
  if (path.startsWith('/fonts/') && asset.status === 200) {
    const font = new Response(asset.body, asset);
    font.headers.set('cache-control', `public, max-age=${FONT_TTL}`);
    return font;
  }
  return asset;
}

function goLive(env) {
  return String(env.GO_SITE_LIVE ?? 'false').trim().toLowerCase() === 'true';
}

function upstreamBase(env, name) {
  const section = SECTIONS[name];
  let base = env[section.upstreamVar] || section.fallback;
  if (!base.endsWith('/')) base += '/';
  return new URL(base);
}

async function proxy(request, env, name, rest, url, origin) {
  const base = upstreamBase(env, name);
  // Joined as strings and checked, never resolved with new URL(rest, base): a rest of
  // "/evil.example/x" would otherwise leave the upstream host. The query stays behind:
  // the sites are static, and a query in the upstream address would give every random
  // query its own cache entry. It is put back onto a redirect below.
  const target = new URL(base.href + rest);
  if (target.origin !== base.origin || !target.pathname.startsWith(base.pathname)) {
    return notFound();
  }

  const headers = new Headers();
  for (const h of FORWARDED_REQUEST_HEADERS) {
    const v = request.headers.get(h);
    if (v !== null) headers.set(h, v);
  }

  const policy = cachePolicy(rest);
  const upstream = await fetch(target.href, {
    method: request.method,
    headers,
    redirect: 'manual',
    cf: policy.cf,
  });

  const response = new Response(upstream.body, upstream);

  const location = upstream.headers.get('location');
  if (location !== null) {
    let rewritten = rewriteLocation(location, target, origin, env);
    // The visitor's query goes back onto a redirect within this host (/rust/en?a=1 ->
    // /rust/en/?a=1), unless the redirect brings a query of its own.
    if (url.search && rewritten.startsWith(`${origin}/`) && !new URL(rewritten).search) {
      const at = rewritten.indexOf('#');
      rewritten = at === -1 ? rewritten + url.search : rewritten.slice(0, at) + url.search + rewritten.slice(at);
    }
    response.headers.set('location', rewritten);
  }

  if (upstream.status === 200 && policy.browser) {
    response.headers.set('cache-control', policy.browser);
    response.headers.delete('expires');
  } else if ((upstream.status === 200 || upstream.status === 304) && (policy.page || isHtml(upstream.headers.get('content-type')))) {
    response.headers.set('cache-control', `public, max-age=${HTML_TTL}`);
    response.headers.delete('expires');
  }
  return response;
}

// Astro names the files in /_astro/ by their content hash, so a name never changes
// meaning: a year, immutable. GitHub Pages sends max-age=600 for everything, which is
// right for the rest. Pages (HTML) are kept 5 minutes so a deploy shows up quickly.
function cachePolicy(rest) {
  if (rest.startsWith('_astro/')) {
    return {
      cf: { cacheEverything: true, cacheTtlByStatus: { 200: YEAR, 404: 60, '500-599': 0 } },
      browser: `public, max-age=${YEAR}, immutable`,
      page: false,
    };
  }
  if (looksLikePage(rest)) {
    return {
      cf: {
        cacheEverything: true,
        cacheTtlByStatus: { 200: HTML_TTL, ...Object.fromEntries(REDIRECTS.map((code) => [code, HTML_TTL])), 404: 60, '500-599': 0 },
      },
      browser: null,
      page: true,
    };
  }
  // Everything else follows the Cache-Control GitHub Pages sends.
  return { cf: { cacheEverything: true }, browser: null, page: false };
}

function looksLikePage(rest) {
  const last = rest.slice(rest.lastIndexOf('/') + 1);
  return last === '' || last.endsWith('.html') || !last.includes('.');
}

function isHtml(contentType) {
  return (contentType ?? '').toLowerCase().startsWith('text/html');
}

// Maps a Location from GitHub Pages back onto this host. A visitor is never sent to
// github.io: a place inside one of the two sites maps to /rust/ or /go/, any other
// place on an upstream host maps to the hub, and other hosts (github.com) stay as they are.
function rewriteLocation(location, requested, origin, env) {
  let target;
  try {
    target = new URL(location, requested);
  } catch {
    return `${origin}/`;
  }
  const upstreamHosts = new Set();
  for (const name of Object.keys(SECTIONS)) {
    const base = upstreamBase(env, name);
    upstreamHosts.add(base.host);
    if (target.host !== base.host) continue;
    const bare = base.pathname.slice(0, -1);
    if (target.pathname === bare || target.pathname.startsWith(base.pathname)) {
      const rest = target.pathname.slice(base.pathname.length);
      return `${origin}/${name}/${rest}${target.search}${target.hash}`;
    }
  }
  if (upstreamHosts.has(target.host)) return `${origin}/`;
  return target.href;
}

function hubSitemap(origin, request) {
  const alternates = `<xhtml:link rel="alternate" hreflang="uk" href="${origin}/"/>
    <xhtml:link rel="alternate" hreflang="en" href="${origin}/en/"/>
    <xhtml:link rel="alternate" hreflang="x-default" href="${origin}/"/>`;
  const body = `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
  <url>
    <loc>${origin}/</loc>
    ${alternates}
  </url>
  <url>
    <loc>${origin}/en/</loc>
    ${alternates}
  </url>
</urlset>
`;
  return new Response(request.method === 'HEAD' ? null : body, {
    headers: { 'content-type': 'application/xml; charset=utf-8', 'cache-control': 'public, max-age=300' },
  });
}

function robots(origin, env) {
  // Google rejects a sitemap index that links to another index.
  const lines = [
    'User-agent: *', 'Allow: /', '',
    `Sitemap: ${origin}/sitemap.xml`,
    `Sitemap: ${origin}/rust/sitemap-index.xml`,
  ];
  if (goLive(env)) lines.push(`Sitemap: ${origin}/go/sitemap-index.xml`);
  return `${lines.join('\n')}\n`;
}

function llms(origin, env) {
  const docs = [`- [monobank-rs, the Rust SDK](${origin}/rust/llms.txt): guides with working code, the bank's real limits, and rules for correct integrations`];
  if (goLive(env)) {
    docs.push(`- [go-monobank-sdk, the Go SDK](${origin}/go/llms.txt): the same for Go`);
  }
  return `# monobank SDKs for Rust and Go

> Unofficial SDKs for the monobank APIs (personal, corporate, corp-api, acquiring, Покупка частинами and Open Banking): monobank-rs for Rust and go-monobank-sdk for Go. Not made by or affiliated with monobank.

Each SDK has its own documentation site with an llms.txt of its own. Start there.

## Docs

${docs.join('\n')}

## Optional

- [monobank-rs on GitHub](https://github.com/OlexiyOdarchuk/monobank-rs)
- [go-monobank-sdk on GitHub](https://github.com/OlexiyOdarchuk/go-monobank-sdk)
`;
}

function text(body, status, request, cacheControl) {
  return new Response(request.method === 'HEAD' ? null : body, {
    status,
    headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': cacheControl },
  });
}

function notFound() {
  return new Response('Not found\n', {
    status: 404,
    headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' },
  });
}

function redirect(location, status, cacheControl) {
  const headers = { location };
  if (cacheControl) headers['cache-control'] = cacheControl;
  return new Response(null, { status, headers });
}

function secure(response) {
  // Responses from fetch() and from the assets binding have read-only headers.
  const out = new Response(response.body, response);
  for (const h of NOISE_HEADERS) out.headers.delete(h);
  for (const [k, v] of Object.entries(SECURITY_HEADERS)) out.headers.set(k, v);
  return out;
}
