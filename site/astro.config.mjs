// @ts-check
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import starlightLinksValidator from 'starlight-links-validator';
import starlightLlmsTxt from 'starlight-llms-txt';
import { sites } from './theme/sites.mjs';

const here = sites[sites.current];

export default defineConfig({
  site: here.origin,
  base: here.base,
  trailingSlash: 'always',
  integrations: [
    starlight({
      title: 'monobank-rs',
      description:
        'An unofficial async Rust SDK for the monobank APIs: guides, the bank\'s real limits, and an Agent Skill for AI assistants.',
      logo: { src: './src/assets/brand/rust-courier.svg', alt: '', replacesTitle: false },
      favicon: '/pictures/rust-courier.svg',
      defaultLocale: 'en',
      locales: {
        en: { label: 'English', lang: 'en' },
        uk: { label: 'Українська', lang: 'uk' },
      },
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/OlexiyOdarchuk/monobank-rs' },
      ],
      editLink: { baseUrl: 'https://github.com/OlexiyOdarchuk/monobank-rs/edit/main/site/' },
      customCss: ['./theme/tokens.css', './theme/starlight.css'],
      routeMiddleware: './theme/route-data.ts',
      components: {
        SiteTitle: './theme/SiteTitle.astro',
        LanguageSelect: './theme/LanguageLink.astro',
      },
      expressiveCode: {
        // One dark theme in both modes: a code block is a "card" on the page.
        themes: ['github-dark'],
        useStarlightUiThemeColors: false,
        styleOverrides: {
          codeBackground: 'var(--mono-code-bg)',
          borderColor: 'var(--mono-code-border)',
          borderRadius: '0.5rem',
          codeFontFamily: 'var(--sl-font-mono)',
          codeFontSize: '0.875rem',
          codeLineHeight: '1.65',
          frames: {
            editorTabBarBackground: 'var(--mono-code-bg)',
            editorActiveTabBackground: 'var(--mono-code-bg)',
            editorActiveTabBorderColor: 'var(--mono-code-border)',
            editorActiveTabIndicatorTopColor: 'var(--mono-chip)',
            editorTabBarBorderBottomColor: 'var(--mono-code-border)',
            frameBoxShadowCssValue: 'none',
          },
        },
      },
      head: [
        { tag: 'meta', attrs: { property: 'og:image', content: `${here.origin}${here.base}og-${sites.current}.png` } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
        { tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
        { tag: 'meta', attrs: { name: 'twitter:image', content: `${here.origin}${here.base}og-${sites.current}.png` } },
      ],
      sidebar: [
        {
          label: 'Start',
          translations: { uk: 'Початок' },
          items: [{ autogenerate: { directory: 'start' } }],
        },
        {
          label: 'Personal API guides',
          translations: { uk: 'Посібники: особисте API' },
          items: [{ autogenerate: { directory: 'guides/personal' } }],
        },
        {
          label: 'Recommended solutions',
          translations: { uk: 'Рекомендовані рішення' },
          items: [{ autogenerate: { directory: 'solutions' } }],
        },
        {
          label: 'AI assistants',
          translations: { uk: 'ШІ-асистенти' },
          items: [{ slug: 'use-with-ai' }],
        },
        {
          label: 'About',
          translations: { uk: 'Про проєкт' },
          items: [{ slug: 'rust-and-go' }, { slug: 'about' }],
        },
      ],
      plugins: [
        starlightLinksValidator({
          errorOnInconsistentLocale: true,
          // Generated files, not pages.
          exclude: [
            `${here.base}llms.txt`,
            `${here.base}llms-full.txt`,
            `${here.base}llms-small.txt`,
            `${here.base}monobank-skill.zip`,
          ],
        }),
        starlightLlmsTxt({
          projectName: 'monobank-rs',
          description:
            'An unofficial async Rust SDK for the monobank APIs (personal, corporate, corp-api, acquiring, installment, Open Banking). Guides with working code, the bank\'s real limits, and rules for writing correct integrations. Not made by or affiliated with monobank.',
          details:
            'The pages are in English; the site also has a Ukrainian version under /uk/. The API reference of every item is generated from the code and lives on docs.rs. An Agent Skill with the same rules is in the repository, in skills/monobank.',
          optionalLinks: [
            {
              label: 'Agent Skill (rules and examples for assistants)',
              url: 'https://github.com/OlexiyOdarchuk/monobank-rs/tree/main/skills/monobank',
            },
            {
              label: 'Architecture of the SDK',
              url: 'https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/ARCHITECTURE.md',
            },
            { label: 'Repository', url: 'https://github.com/OlexiyOdarchuk/monobank-rs' },
          ],
          promote: ['en/index', 'en/start/**', 'en/guides/**', 'en/solutions/**'],
          demote: ['en/about'],
          exclude: ['en/about', 'en/rust-and-go'],
        }),
      ],
    }),
  ],
});
