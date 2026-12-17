// Checks of the hub pages (edge/hub): the picture is the approved one, and the parts that
// search engines and link previews read are there and point at files that exist.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const edge = join(dirname(fileURLToPath(import.meta.url)), '..');
const hub = join(edge, 'hub');
const svg = readFileSync(join(edge, '..', 'assets', 'brand', 'passing-air-bare.svg'), 'utf8').trim();

const pages = [
  { file: 'index.html', lang: 'uk', url: 'https://monobank.ishawyha.dev/', og: 'og-pair-uk.png', docs: '', unofficial: 'Неофіційні SDK, не пов’язані з monobank.' },
  { file: 'en/index.html', lang: 'en', url: 'https://monobank.ishawyha.dev/en/', og: 'og-pair-en.png', docs: 'en/', unofficial: 'Unofficial, not affiliated with monobank.' },
];

const attr = (html, re) => {
  const m = re.exec(html);
  return m ? m[1] : null;
};

for (const p of pages) {
  describe(`hub/${p.file}`, () => {
    const html = readFileSync(join(hub, p.file), 'utf8');

    test('holds the approved picture, unchanged (node scripts/inline-art.mjs)', () => {
      assert.ok(html.includes(svg), 'assets/brand/passing-air-bare.svg is not pasted as it is');
    });

    test('language, canonical and hreflang', () => {
      assert.match(html, new RegExp(`<html lang="${p.lang}">`));
      assert.equal(attr(html, /<link rel="canonical" href="([^"]+)">/), p.url);
      assert.equal(attr(html, /hreflang="uk" href="([^"]+)"/), 'https://monobank.ishawyha.dev/');
      assert.equal(attr(html, /hreflang="en" href="([^"]+)"/), 'https://monobank.ishawyha.dev/en/');
      assert.equal(attr(html, /hreflang="x-default" href="([^"]+)"/), 'https://monobank.ishawyha.dev/');
    });

    test('title and description name the API and both languages', () => {
      const text = `${attr(html, /<title>([^<]+)<\/title>/)} ${attr(html, /<meta name="description" content="([^"]+)">/)}`;
      for (const word of ['monobank API', 'монобанк API', 'Rust', 'Go']) assert.ok(text.includes(word), word);
      const description = attr(html, /<meta name="description" content="([^"]+)">/);
      assert.ok(description.length >= 120 && description.length <= 170, `description is ${description.length} characters`);
    });

    test('og:image is the pair picture, 1200x630, and the file exists', () => {
      assert.equal(attr(html, /property="og:image" content="([^"]+)"/), `https://monobank.ishawyha.dev/${p.og}`);
      assert.equal(attr(html, /name="twitter:image" content="([^"]+)"/), `https://monobank.ishawyha.dev/${p.og}`);
      const png = readFileSync(join(hub, p.og));
      assert.equal(png.readUInt32BE(16), 1200);
      assert.equal(png.readUInt32BE(20), 630);
    });

    test('JSON-LD WebSite links both SDK pages', () => {
      const json = JSON.parse(attr(html, /<script type="application\/ld\+json">([\s\S]*?)<\/script>/));
      assert.equal(json['@type'], 'WebSite');
      assert.deepEqual(json.hasPart.map((x) => x.url), [
        `https://monobank.ishawyha.dev/rust/${p.docs}`,
        `https://monobank.ishawyha.dev/go/${p.docs}`,
      ]);
    });

    test('links to both sites and says it is unofficial', () => {
      // Each language opens the sites in the same language: Ukrainian at their root,
      // English under en/. The link is stretched over its whole card.
      assert.ok(html.includes(`<a class="open" href="/rust/${p.docs}">`));
      assert.ok(html.includes(`<a class="open" href="/go/${p.docs}">`));
      assert.ok(html.includes('<code>cargo add monobank</code>'));
      assert.ok(html.includes('<code>go get github.com/<wbr>OlexiyOdarchuk/<wbr><span class="nowrap">go-monobank-sdk/v2</span></code>'));
      assert.ok(html.includes(p.unofficial));
    });

    test('every local file it names exists', () => {
      const local = [...html.matchAll(/(?:href|src)="(\/[^"]*)"/g)].map((m) => m[1]);
      for (const path of local) {
        if (path === '/' || path.startsWith('/rust/') || path.startsWith('/go/') || path === '/en/') continue;
        assert.ok(existsSync(join(hub, path)), path);
      }
    });

    test('the language switch names this page as current and links the other', () => {
      const nav = attr(html, /<nav class="langs"[^>]*>([\s\S]*?)<\/nav>/);
      const other = p.lang === 'uk' ? { href: '/en/', lang: 'en' } : { href: '/', lang: 'uk' };
      assert.match(nav, /<span aria-current="page"/);
      assert.ok(nav.includes(`<a href="${other.href}" hreflang="${other.lang}"`));
      assert.ok(nav.indexOf('УКР') < nav.indexOf('EN'), 'УКР comes first on both pages');
    });

    test('screen readers hear the languages\' names and two different copy buttons', () => {
      const nav = attr(html, /<nav class="langs"[^>]*>([\s\S]*?)<\/nav>/);
      assert.ok(nav.includes('<span class="visually-hidden">Українська</span>'));
      assert.ok(nav.includes('<span class="visually-hidden">English</span>'));
      const names = [...html.matchAll(/<button class="copy"[\s\S]*?<span class="visually-hidden">([^<]+)<\/span><\/button>/g)].map((m) => m[1]);
      assert.equal(names.length, 2);
      assert.notEqual(names[0], names[1]);
      assert.ok(names[0].endsWith('monobank-rs') && names[1].endsWith('go-monobank-sdk'), names.join(' | '));
      assert.equal((html.match(/role="status"/g) ?? []).length, 2, 'one live region per card');
    });

    test('loads nothing from other hosts', () => {
      assert.doesNotMatch(html, /<link[^>]+rel="(?:stylesheet|icon|preload|modulepreload)"[^>]+href="(?:https?:)?\/\//);
      assert.doesNotMatch(html, /<(?:script|img|iframe)[^>]+src="(?:https?:)?\/\//);
    });
  });
}

describe('pictures', () => {
  test('the bare variants in assets/brand are up to date (node scripts/brand-bare.mjs)', async () => {
    const { outputs } = await import('../../scripts/brand-bare.mjs');
    for (const [file, content] of Object.entries(outputs())) {
      assert.equal(readFileSync(join(edge, '..', 'assets', 'brand', file), 'utf8'), content, file);
    }
  });

  test('the hub\'s header icons are the same files as in assets/brand', () => {
    for (const file of ['rust-courier-bare-light.svg', 'rust-courier-bare-dark.svg', 'go-courier-bare-light.svg', 'go-courier-bare-dark.svg']) {
      assert.equal(readFileSync(join(hub, file), 'utf8'), readFileSync(join(edge, '..', 'assets', 'brand', file), 'utf8'), file);
    }
  });

  test('the link previews are the site\'s own (site/public/og-pair-*.png)', () => {
    for (const file of ['og-pair-uk.png', 'og-pair-en.png']) {
      assert.ok(readFileSync(join(hub, file)).equals(readFileSync(join(edge, '..', 'site', 'public', file))), file);
    }
  });

  test('hub.css sets every card variable of the picture in both themes', () => {
    const css = readFileSync(join(hub, 'hub.css'), 'utf8');
    const dark = css.slice(css.indexOf('@media (prefers-color-scheme: dark)'));
    for (const name of ['--card-bg', '--card-fg', '--card-edge', '--ink-lines']) {
      assert.match(css, new RegExp(`${name}:`), name);
      assert.match(dark, new RegExp(`${name}:`), `${name} in the dark theme`);
    }
    assert.match(css, /--card-chip:/);
  });
});
