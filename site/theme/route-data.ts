// Page-head additions that depend on the page's language or on the build environment.
// Part of the shared theme: the Go site copies it unchanged. Everything else the head
// needs (canonical, hreflang with x-default, og:title, og:description, og:site_name, the
// sitemap link) Starlight already writes from `site`, `locales` and the page's front matter.
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';
import config from 'virtual:starlight/user-config';

/** Open Graph wants language_TERRITORY; Starlight writes the bare language. */
const OG_LOCALE: Record<string, string> = { en: 'en_US', uk: 'uk_UA' };
const ogLocale = (lang: string): string => OG_LOCALE[lang] ?? lang;

export const onRequest = defineRouteMiddleware((context) => {
  const route = context.locals.starlightRoute;
  const lang = route.locale ?? config.defaultLocale.locale ?? 'en';

  // Replace Starlight's `og:locale` rather than add a second one.
  const head = route.head.filter(
    (tag) => !(tag.tag === 'meta' && tag.attrs?.property === 'og:locale'),
  );
  head.push({ tag: 'meta', attrs: { property: 'og:locale', content: ogLocale(lang) } });
  for (const other of Object.keys(config.locales ?? {})) {
    if (other !== lang) {
      head.push({ tag: 'meta', attrs: { property: 'og:locale:alternate', content: ogLocale(other) } });
    }
  }

  // What the preview picture shows, for people who cannot see it.
  const alt = context.locals.t('ogImageAlt');
  head.push({ tag: 'meta', attrs: { property: 'og:image:alt', content: alt } });
  head.push({ tag: 'meta', attrs: { name: 'twitter:image:alt', content: alt } });

  // Search Console ownership. Set the GOOGLE_SITE_VERIFICATION variable of the repository
  // (the workflow passes it to the build); unset or empty, nothing is written.
  const verification = process.env.GOOGLE_SITE_VERIFICATION?.trim();
  if (verification) {
    head.push({ tag: 'meta', attrs: { name: 'google-site-verification', content: verification } });
  }

  route.head = head;
});
