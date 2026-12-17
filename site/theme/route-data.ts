// Page-head additions that depend on the page's language, on `sites.mjs` or on the build
// environment. Part of the shared theme: the Go site copies it unchanged. Everything else
// the head needs (canonical, hreflang with x-default, og:title, og:description,
// og:site_name, the sitemap link) Starlight already writes from `site`, `locales` and the
// page's front matter.
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';
import config from 'virtual:starlight/user-config';
import { other, pageUrl, sites } from './sites.mjs';

/** Open Graph wants language_TERRITORY; Starlight writes the bare language. */
const OG_LOCALE: Record<string, string> = { en: 'en_US', uk: 'uk_UA' };
const ogLocale = (lang: string): string => OG_LOCALE[lang] ?? lang;

/** Whether the page is the home page of its language: the root's id is empty, English is `en`. */
const isHome = (id: string): boolean => id === '' || Object.keys(config.locales ?? {}).includes(id);

/**
 * What search engines read from the home page: the SDK as a piece of source code, and how
 * it relates to the other SDK. A rewrite says what it is based on; the original only links
 * to the rewrite, because it is not based on it.
 */
function structuredData(locale: string | undefined, lang: string, description: string) {
  const here = sites[sites.current];
  const data: Record<string, unknown> = {
    '@context': 'https://schema.org',
    '@type': 'SoftwareSourceCode',
    name: here.title,
    description,
    url: pageUrl(sites.current, locale),
    inLanguage: lang,
    codeRepository: here.repo,
    programmingLanguage: { '@type': 'ComputerLanguage', name: here.name },
    license: here.license.map((id) => `https://spdx.org/licenses/${id}.html`),
  };
  if (here.basedOn) {
    const original = sites[here.basedOn];
    data.isBasedOn = {
      '@type': 'SoftwareSourceCode',
      name: original.title,
      url: pageUrl(here.basedOn, locale),
      codeRepository: original.repo,
      programmingLanguage: { '@type': 'ComputerLanguage', name: original.name },
    };
  } else {
    data.relatedLink = [pageUrl(other, locale)];
  }
  return data;
}

export const onRequest = defineRouteMiddleware((context) => {
  const route = context.locals.starlightRoute;
  const lang = route.lang;

  // Replace Starlight's `og:locale` rather than add a second one.
  const head = route.head.filter(
    (tag) => !(tag.tag === 'meta' && tag.attrs?.property === 'og:locale'),
  );
  head.push({ tag: 'meta', attrs: { property: 'og:locale', content: ogLocale(lang) } });
  for (const locale of Object.values(config.locales ?? {})) {
    if (locale && locale.lang !== lang) {
      head.push({ tag: 'meta', attrs: { property: 'og:locale:alternate', content: ogLocale(locale.lang) } });
    }
  }

  // The link-preview picture, and what it shows for people who cannot see it. A page
  // can name its own in the front matter (`ogImage: pair`); the rest have the site's.
  const pair = route.entry.data.ogImage === 'pair';
  const picture = pair ? `og-pair-${lang}.png` : `og-${sites.current}.png`;
  const url = `${sites[sites.current].origin}${sites[sites.current].base}${picture}`;
  const alt = context.locals.t(pair ? 'ogImageAltPair' : `ogImageAlt.${sites.current}`);
  head.push({ tag: 'meta', attrs: { property: 'og:image', content: url } });
  head.push({ tag: 'meta', attrs: { name: 'twitter:image', content: url } });
  head.push({ tag: 'meta', attrs: { property: 'og:image:alt', content: alt } });
  head.push({ tag: 'meta', attrs: { name: 'twitter:image:alt', content: alt } });

  if (isHome(route.entry.id)) {
    head.push({
      tag: 'script',
      attrs: { type: 'application/ld+json' },
      content: JSON.stringify(
        structuredData(route.locale, lang, route.entry.data.description ?? ''),
      ).replace(/</g, '\\u003c'),
    });
  }

  // Search Console ownership. Set the GOOGLE_SITE_VERIFICATION variable of the repository
  // (the workflow passes it to the build); unset or empty, nothing is written.
  const verification = process.env.GOOGLE_SITE_VERIFICATION?.trim();
  if (verification) {
    head.push({ tag: 'meta', attrs: { name: 'google-site-verification', content: verification } });
  }

  route.head = head;
});
