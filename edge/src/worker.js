// The edge of https://monobank.ishawyha.dev: one host for the two documentation sites.
//
//   /rust/...   the Rust site (monobank-rs), proxied from GitHub Pages
//   /go/...     the Go site (go-monobank-sdk), proxied from GitHub Pages once GO_SITE_LIVE
//               is "true"; until then a redirect to the Go repository's README
//   /robots.txt, /llms.txt   written here, because only the root of a host can serve them
//   everything else          the hub, static files from ./hub (Workers static assets)
//   mono.ishawyha.dev/...    301 to the same path and query on monobank.ishawyha.dev
//
// Every response gets the same security headers. Plain JavaScript with no dependencies,
// so `wrangler deploy` uploads this file as it is. Deployed by hand (edge/README.md).

const SECTIONS = {
  rust: { upstreamVar: 'RUST_UPSTREAM', fallback: 'https://olexiyodarchuk.github.io/monobank-rs/' },
  go: { upstreamVar: 'GO_UPSTREAM', fallback: 'https://olexiyodarchuk.github.io/go-monobank-sdk/' },
};

const GO_README = 'https://github.com/OlexiyOdarchuk/go-monobank-sdk#readme';

// Short names of the host (maintainer, 2026-12-17). Every request on one is sent, with its
// path and query, to the real host: nothing is served twice, so search engines see one site.
const ALIASES = {
  'mono.ishawyha.dev': 'https://monobank.ishawyha.dev',
};

// Request headers that may go upstream. An allowlist, so cookies, Authorization and
// whatever else a browser or a bot sends for this host never reach GitHub.
const FORWARDED_REQUEST_HEADERS = [
  'accept',
  'accept-language',
  'if-modified-since',
  'if-none-match',
  'range',
];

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
  "worker-src 'self' blob:",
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

export default {
  async fetch(request, env) {
    let response;
    try {
      response = await route(request, env ?? {});
    } catch {
      response = text('The documentation is unreachable right now. Try again in a minute.\n', 502, request);
    }
    return secure(response);
  },
};

async function route(request, env) {
  const url = new URL(request.url);
  const path = url.pathname;
  // The host is served over HTTPS only (HSTS), so addresses written into redirects,
  // robots.txt and llms.txt are https whatever scheme reached the Worker.
  const origin = `https://${url.host}`;

  // Before the method check: a POST to the alias gets the same answer as a GET.
  const alias = ALIASES[url.hostname];
  if (alias) return redirect(`${alias}${path}${url.search}`, 301);

  if (request.method !== 'GET' && request.method !== 'HEAD') {
    return new Response('Method not allowed\n', {
      status: 405,
      headers: { allow: 'GET, HEAD', 'content-type': 'text/plain; charset=utf-8' },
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

  if (path === '/robots.txt') return text(robots(origin, env), 200, request);
  if (path === '/llms.txt') return text(llms(origin, env), 200, request);

  if (!env.ASSETS) return new Response('Not found\n', { status: 404 });
  return env.ASSETS.fetch(request);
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
  // "/evil.example/x" would otherwise leave the upstream host.
  const target = new URL(base.href + rest + url.search);
  if (target.origin !== base.origin || !target.pathname.startsWith(base.pathname)) {
    return new Response('Not found\n', { status: 404 });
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
    response.headers.set('location', rewriteLocation(location, target, origin, env));
  }

  if (upstream.status === 200 && policy.browser) {
    response.headers.set('cache-control', policy.browser);
    response.headers.delete('expires');
  } else if (upstream.status === 200 && isHtml(upstream.headers.get('content-type'))) {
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
      cf: { cacheEverything: true, cacheTtlByStatus: { '200-299': YEAR, 404: 60, '500-599': 0 } },
      browser: `public, max-age=${YEAR}, immutable`,
    };
  }
  if (looksLikePage(rest)) {
    return {
      cf: { cacheEverything: true, cacheTtlByStatus: { '200-299': HTML_TTL, '300-399': HTML_TTL, 404: 60, '500-599': 0 } },
      browser: null,
    };
  }
  // Everything else follows the Cache-Control GitHub Pages sends.
  return { cf: { cacheEverything: true }, browser: null };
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

function robots(origin, env) {
  const lines = ['User-agent: *', 'Allow: /', '', `Sitemap: ${origin}/rust/sitemap-index.xml`];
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

function text(body, status, request) {
  return new Response(request.method === 'HEAD' ? null : body, {
    status,
    headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'public, max-age=300' },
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
