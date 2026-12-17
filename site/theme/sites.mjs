// The two sister sites. The Rust repository is the source of this folder; go-monobank-sdk
// copies it and changes only `current` (and the accent in tokens.css, and the texts that
// are about the SDK itself).
//
// One host, two paths (decided 2026-12-16): https://monobank.ishawyha.dev/rust/ and /go/.
// An edge Worker on that host serves the shared hub page and robots.txt at `/` and proxies
// each path to the GitHub Pages build of its repository, so the pages work only behind it.
// Every address the site writes (canonical, hreflang, sitemap, og:image, JSON-LD, the
// Rust | Go switch, llms.txt) is built from the values below.
import { localeFolder } from './locales.mjs';

export const sites = {
  current: 'rust',
  rust: {
    name: 'Rust',
    title: 'monobank-rs',
    origin: 'https://monobank.ishawyha.dev',
    base: '/rust/',
    repo: 'https://github.com/OlexiyOdarchuk/monobank-rs',
    // The SDK this one is a rewrite of; `null` if it is based on none.
    basedOn: 'go',
    // SPDX identifiers: a dual licence is two entries.
    license: ['MIT', 'Apache-2.0'],
  },
  go: {
    name: 'Go',
    title: 'go-monobank-sdk',
    origin: 'https://monobank.ishawyha.dev',
    base: '/go/',
    repo: 'https://github.com/OlexiyOdarchuk/go-monobank-sdk',
    basedOn: null,
    license: ['MIT'],
  },
};

/** The other site: the one the switch leads to. */
export const other = sites.current === 'rust' ? 'go' : 'rust';

/**
 * The address of a page on one of the sites. `locale` is Starlight's: `undefined` (or
 * `'root'`) for the default language, `'en'` for English. `path` is below the language
 * folder, without a leading slash: `guides/personal/rates`.
 */
export function pageUrl(key, locale, path = '') {
  const site = sites[key];
  const tail = path ? `${path.replace(/^\/+|\/+$/g, '')}/` : '';
  return `${site.origin}${site.base}${localeFolder(locale)}${tail}`;
}

/**
 * A link from the current site to a page of one site, for the switch: just the path when
 * both sites are on the same host (they are, under `/rust/` and `/go/`), so the link stays
 * on the host it was opened on; the full address otherwise.
 */
export function linkTo(key, locale, path = '') {
  const url = pageUrl(key, locale, path);
  const here = sites[sites.current];
  return sites[key].origin === here.origin ? url.slice(here.origin.length) : url;
}

/**
 * The path of a page of the current site, for links in pages that both sites have:
 * `sitePath('use-with-ai')` in a Ukrainian page, `sitePath('use-with-ai', 'en')` in an
 * English one. The base is the site's own, so the same page works on the other site.
 */
export function sitePath(slug, locale) {
  return `${sites[sites.current].base}${localeFolder(locale)}${slug.replace(/^\/+|\/+$/g, '')}/`;
}
