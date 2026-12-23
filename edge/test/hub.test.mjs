// Checks of the hub pages (edge/hub): the picture is the approved one, and the parts that
// search engines and link previews read are there and point at files that exist.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';
import worker from '../src/worker.js';

const edge = join(dirname(fileURLToPath(import.meta.url)), '..');
const hub = join(edge, 'hub');
const svg = readFileSync(join(edge, '..', 'assets', 'brand', 'passing-air-bare.svg'), 'utf8').trim();

const pages = [
  { file: 'index.html', lang: 'uk', url: 'https://monobank.ishawyha.dev/', og: 'og-pair-uk.png', docs: '', unofficial: 'Неофіційні SDK, не пов’язані з monobank.', toggle: { dark: 'Увімкнути темну тему', light: 'Увімкнути світлу тему' } },
  { file: 'en/index.html', lang: 'en', url: 'https://monobank.ishawyha.dev/en/', og: 'og-pair-en.png', docs: 'en/', unofficial: 'Unofficial, not affiliated with monobank.', toggle: { dark: 'Switch to dark theme', light: 'Switch to light theme' } },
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

    test('the English page has no Ukrainian in its title or og:title (the Ukrainian name stays in the description and the data)', { skip: p.lang !== 'en' }, () => {
      for (const re of [/<title>([^<]+)<\/title>/, /<meta property="og:title" content="([^"]+)">/]) {
        assert.doesNotMatch(attr(html, re), /[\u0400-\u04FF]/);
      }
      assert.match(attr(html, /<meta name="description" content="([^"]+)">/), /монобанк API/);
      assert.match(html, /"description": "[^"]*монобанк API/);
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
      assert.equal(json['@context'], 'https://schema.org');
      assert.equal(json.inLanguage, p.lang);
      assert.equal(json.url, p.url);
      assert.ok(json.name.trim() && json.description.trim());
      assert.deepEqual(json.hasPart.map((sdk) => sdk.programmingLanguage.name), ['Rust', 'Go']);
      for (const sdk of json.hasPart) {
        assert.equal(sdk['@type'], 'SoftwareSourceCode');
        assert.equal(sdk.codeRepository, `https://github.com/OlexiyOdarchuk/${sdk.name}`);
      }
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

    test('the lead says installments in the page\'s own language', () => {
      const lead = attr(html, /<p class="lead">([^<]+)<\/p>/);
      assert.doesNotMatch(lead, /pay in parts/i);
      if (p.lang === 'en') {
        assert.ok(lead.includes('acquiring, installments and webhooks with signature checks'), lead);
      } else {
        assert.ok(lead.includes('Покупка частинами'), lead);
      }
    });

    test('the visible text has no words of the other language', () => {
      // Visible text: the body without the picture and the tags. The English page holds
      // Cyrillic only in the language switch (УКР, Українська). Its title, description and
      // JSON-LD carry the Ukrainian spelling of the API's name on purpose (people search
      // for it); they are not visible text and are not checked here.
      const body = attr(html, /<body>([\s\S]*)<\/body>/)
        .replace(/<svg[\s\S]*?<\/svg>/g, '')
        .replace(/<nav class="langs"[\s\S]*?<\/nav>/, '');
      const text = body.replace(/<[^>]+>/g, ' ');
      if (p.lang === 'en') {
        assert.doesNotMatch(text, /[\u0400-\u04ff]/, 'Cyrillic in the English page');
      } else {
        // Latin words in the Ukrainian page are names (Rust, Go, SDK, API, monobank, the
        // commands, the credits): no English word of the interface among them.
        assert.doesNotMatch(text, /\b(?:the|and|for|with|every|unofficial|docs|copy|open|page|theme|command)\b/i);
      }
    });

    test('the theme button: one real button next to the language switch, named by its action in the page language, shown by script only', () => {
      const tag = attr(html, /(<button type="button" class="theme-toggle"[^>]*>)/);
      assert.ok(tag, 'a <button type="button" class="theme-toggle"> is missing');
      assert.equal(attr(tag, / id="([^"]+)"/), 'theme-toggle');
      // The name is the action, not the state: the label of the other theme than the one shown.
      assert.equal(attr(tag, / data-to-dark="([^"]+)"/), p.toggle.dark);
      assert.equal(attr(tag, / data-to-light="([^"]+)"/), p.toggle.light);
      assert.equal(attr(tag, / aria-label="([^"]+)"/), p.toggle.dark, 'before hub.js names it, the markup has the label for the light theme');
      assert.doesNotMatch(tag, /aria-pressed|\btitle=/, 'a button that names its action is not a toggle with a state');
      // The icons: the sun and the moon, inline, 20px, in the colour of the text, hidden from
      // assistive technology (the button has its name). No emoji, no image file.
      const button = attr(html, /<button type="button" class="theme-toggle"[^>]*>([\s\S]*?)<\/button>/);
      assert.deepEqual([...button.matchAll(/<svg class="(sun|moon)" viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" focusable="false">/g)].map((m) => m[1]), ['sun', 'moon']);
      assert.doesNotMatch(button.replace(/<svg[\s\S]*?<\/svg>/g, ''), /\S/, 'no visible text, no emoji: the icons only');
      assert.doesNotMatch(button, /<(?:img|use)\b|https?:/);
      assert.ok(button.includes('stroke="currentColor"') && !/#[0-9a-f]{3,6}\b|rgb/i.test(button), 'currentColor only');
      // The same pill row as the language switch: right after it, before the GitHub link.
      assert.match(html, /<\/nav>\s*<button type="button" class="theme-toggle"[\s\S]*?<\/button>\s*<a class="github"/);
      // Not hidden by an attribute that script would have to remove (that would move the
      // header when it goes): hub.css keeps its place once theme.js has run, hub.js reveals it.
      assert.doesNotMatch(tag, / hidden|\bready\b/);
      // The select of the earlier switch is gone.
      assert.doesNotMatch(html, /<select|<option|<label|class="theme"/);
    });

    test('theme.js is a blocking script of this origin in <head>, after the theme-color tags', () => {
      const head = attr(html, /<head>([\s\S]*?)<\/head>/);
      const tag = /<script src="\/theme\.js"([^>]*)><\/script>/.exec(head);
      assert.ok(tag, '/theme.js is not loaded from <head>');
      assert.equal(tag[1].trim(), '', 'no defer, async or module: it has to run before the first paint');
      assert.ok(head.indexOf('name="theme-color"') < tag.index, 'the script updates the theme-color tags, so they come first');
      assert.ok(head.indexOf('<link rel="stylesheet" href="/hub.css">') < tag.index, 'the script waits for nothing, but hub.css is already requested');
      assert.ok(existsSync(join(hub, 'theme.js')));
      // The only inline script is data (JSON-LD), which the browser does not run.
      assert.deepEqual([...html.matchAll(/<script(?![^>]*\bsrc=)([^>]*)>/g)].map((m) => m[1].trim()), ['type="application/ld+json"']);
      // The page's code is two files of its own origin (the Worker's CSP lets them run as it is).
      assert.deepEqual([...html.matchAll(/<script src="([^"]+)"/g)].map((m) => m[1]), ['/theme.js', '/hub.js']);
    });

    test('the header icons are plain images, one per theme, not a <picture> with media sources', () => {
      assert.doesNotMatch(html, /<picture/);
      for (const name of ['rust', 'go']) {
        for (const theme of ['light', 'dark']) {
          assert.match(html, new RegExp(`<img class="on-${theme}" src="/${name}-courier-bare-${theme}\\.svg" alt="" width="\\d+" height="28" loading="lazy">`));
        }
      }
    });

    test('the heading font is preloaded from this origin', () => {
      assert.ok(html.includes('<link rel="preload" href="/fonts/Geologica-wght400-600.woff2" as="font" type="font/woff2" crossorigin>'));
    });

    test('the favicon is the passing picture: SVG, a 32px PNG and an apple-touch-icon', () => {
      assert.ok(html.includes('<link rel="icon" href="/favicon.svg" type="image/svg+xml" sizes="any">'));
      assert.ok(html.includes('<link rel="icon" href="/favicon-32.png" type="image/png" sizes="32x32">'));
      assert.ok(html.includes('<link rel="apple-touch-icon" href="/apple-touch-icon.png">'));
      assert.doesNotMatch(html, /rel="icon" href="\/(?:rust|go)-courier/, 'not one SDK\'s character');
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
    for (const name of ['--card-bg', '--card-fg', '--card-edge', '--ink-lines', '--shadow', '--shadow-opacity']) {
      assert.match(css, new RegExp(`${name}:`), name);
      assert.match(dark, new RegExp(`${name}:`), `${name} in the dark theme`);
    }
    assert.match(css, /--card-chip:/);
  });
});

// --- The theme -----------------------------------------------------------------------------

const readHub = (file) => readFileSync(join(hub, file), 'utf8');
const css = readHub('hub.css');

// The declarations of the first rule whose selector is exactly `selector`, as [name, value].
function rule(selector, raw = css) {
  const source = raw.replace(/\/\*[\s\S]*?\*\//g, '');
  const at = source.indexOf(`${selector} {`);
  assert.notEqual(at, -1, `${selector} is missing`);
  const body = source.slice(source.indexOf('{', at) + 1, source.indexOf('}', at));
  return body.split(';').map((d) => d.trim()).filter(Boolean).map((d) => [d.slice(0, d.indexOf(':')).trim(), d.slice(d.indexOf(':') + 1).trim()]);
}

describe('hub/theme.js', () => {
  // Runs the script against stubs of the few browser parts it touches.
  // `blocked`: true (storage throws on every use) or 'write' (only setItem throws, as in old
  // private modes).
  function load({ stored, system = 'dark', blocked = false } = {}) {
    const store = new Map(stored === undefined ? [] : [['starlight-theme', stored]]);
    const listeners = { media: [], window: {} };
    const metas = [{ content: '' }, { content: '' }];
    const root = { dataset: {} };
    const sandbox = {
      document: { documentElement: root, querySelectorAll: (q) => (q === 'meta[name="theme-color"]' ? metas : []) },
      matchMedia: (q) => {
        assert.equal(q, '(prefers-color-scheme: light)');
        return { get matches() { return sandbox.system === 'light'; }, addEventListener: (type, fn) => listeners.media.push([type, fn]) };
      },
      localStorage: {
        getItem(k) {
          if (blocked === true) throw new Error('blocked');
          return store.has(k) ? store.get(k) : null;
        },
        setItem(k, v) {
          if (blocked) throw new Error('blocked');
          store.set(k, v);
        },
      },
      addEventListener: (type, fn) => { (listeners.window[type] ??= []).push(fn); },
      system,
    };
    sandbox.window = sandbox;
    vm.runInNewContext(readHub('theme.js'), sandbox);
    return { sandbox, store, root, metas, listeners };
  }

  test('applies the saved choice before anything else, and the system theme when there is none', () => {
    assert.equal(load({ stored: 'light', system: 'dark' }).root.dataset.theme, 'light');
    assert.equal(load({ stored: 'dark', system: 'light' }).root.dataset.theme, 'dark');
    assert.equal(load({ system: 'light' }).root.dataset.theme, 'light');
    assert.equal(load({ system: 'dark' }).root.dataset.theme, 'dark');
  });

  test('reads and writes the key and values Starlight uses, so the docs share the choice', () => {
    // Starlight (ThemeSelect.astro, ThemeProvider.astro): key `starlight-theme`; 'light' or
    // 'dark'; "follow the system" is an empty string or nothing (it never writes the word
    // "auto", and its head script would read the word as dark); data-theme on <html> is the
    // resolved 'light' or 'dark'.
    assert.equal(load({ stored: '', system: 'light' }).root.dataset.theme, 'light');
    assert.equal(load({ stored: 'auto', system: 'light' }).root.dataset.theme, 'light');
    assert.equal(load({ stored: 'nonsense', system: 'light' }).root.dataset.theme, 'light');
    const page = load({ system: 'dark' });
    assert.equal(page.sandbox.monoTheme.get(), 'dark');
    assert.equal(page.store.has('starlight-theme'), false, 'nothing is written before a click');
    page.sandbox.monoTheme.toggle();
    assert.equal(page.store.get('starlight-theme'), 'light');
    assert.equal(page.root.dataset.theme, 'light');
    assert.equal(page.sandbox.monoTheme.get(), 'light');
    page.sandbox.monoTheme.toggle();
    assert.equal(page.store.get('starlight-theme'), 'dark');
    assert.equal(page.root.dataset.theme, 'dark');
  });

  test('a click switches to the other theme and stores it, even when that is the system theme', () => {
    for (const [stored, system, next] of [[undefined, 'light', 'dark'], [undefined, 'dark', 'light'], ['', 'dark', 'light'], ['light', 'light', 'dark'], ['dark', 'light', 'light']]) {
      const page = load({ stored, system });
      page.sandbox.monoTheme.toggle();
      assert.equal(page.root.dataset.theme, next, `${stored} on a ${system} system`);
      assert.equal(page.store.get('starlight-theme'), next, 'an explicit choice, not "follow the system"');
    }
  });

  test('while nothing is stored the page follows the system as it changes; after a click it does not', () => {
    for (const stored of [undefined, '']) {
      const auto = load({ stored, system: 'dark' });
      auto.sandbox.system = 'light';
      assert.deepEqual(auto.listeners.media.map(([type]) => type), ['change']);
      for (const [, fn] of auto.listeners.media) fn();
      assert.equal(auto.root.dataset.theme, 'light');
    }
    const fixed = load({ stored: 'dark', system: 'dark' });
    fixed.sandbox.system = 'light';
    for (const [, fn] of fixed.listeners.media) fn();
    assert.equal(fixed.root.dataset.theme, 'dark');
    const clicked = load({ system: 'dark' });
    clicked.sandbox.monoTheme.toggle();
    clicked.sandbox.system = 'light';
    for (const [, fn] of clicked.listeners.media) fn();
    assert.equal(clicked.root.dataset.theme, 'light');
    clicked.sandbox.system = 'dark';
    for (const [, fn] of clicked.listeners.media) fn();
    assert.equal(clicked.root.dataset.theme, 'light', 'the click holds against the system');
  });

  test('a choice made in the docs or another tab is picked up', () => {
    const page = load({ system: 'dark' });
    page.store.set('starlight-theme', 'light');
    for (const fn of page.listeners.window.storage) fn({ key: 'starlight-theme' });
    assert.equal(page.root.dataset.theme, 'light');
    page.store.set('starlight-theme', 'dark');
    for (const fn of page.listeners.window.pageshow) fn({});
    assert.equal(page.root.dataset.theme, 'dark');
  });

  test('the theme-color tags follow the page, not only the system', () => {
    const page = load({ stored: 'light', system: 'dark' });
    assert.deepEqual(page.metas.map((m) => m.content), ['#fbf9f5', '#fbf9f5']);
    page.sandbox.monoTheme.toggle();
    assert.deepEqual(page.metas.map((m) => m.content), ['#141619', '#141619']);
    // The two colours are the page's --bg in each theme.
    assert.equal(rule(':root').find(([n]) => n === '--bg')[1], '#fbf9f5');
    assert.equal(rule(":root[data-theme='dark']").find(([n]) => n === '--bg')[1], '#141619');
  });

  test('blocked storage does not break it: the system theme, and a click that holds for the page', () => {
    const page = load({ blocked: true, system: 'light' });
    assert.equal(page.root.dataset.theme, 'light');
    page.sandbox.monoTheme.toggle();
    assert.equal(page.root.dataset.theme, 'dark');
    assert.equal(page.sandbox.monoTheme.get(), 'dark');
    page.sandbox.monoTheme.toggle();
    assert.equal(page.root.dataset.theme, 'light', 'and back');
    page.sandbox.system = 'dark';
    for (const [, fn] of page.listeners.media) fn();
    assert.equal(page.root.dataset.theme, 'light', 'the click holds against the system');
  });

  test('when only saving fails, the click still holds for the page over what was saved before', () => {
    const page = load({ stored: 'light', system: 'light', blocked: 'write' });
    assert.equal(page.root.dataset.theme, 'light');
    page.sandbox.monoTheme.toggle();
    assert.equal(page.root.dataset.theme, 'dark');
    assert.equal(page.sandbox.monoTheme.get(), 'dark');
    assert.equal(page.store.get('starlight-theme'), 'light', 'nothing was written');
    // A later change of the system theme or a pageshow re-reads the choice, and it stays.
    page.sandbox.system = 'light';
    for (const [, fn] of page.listeners.media) fn();
    for (const fn of page.listeners.window.pageshow) fn({});
    assert.equal(page.root.dataset.theme, 'dark');
    page.sandbox.monoTheme.toggle();
    assert.equal(page.root.dataset.theme, 'light');
    for (const fn of page.listeners.window.pageshow) fn({});
    assert.equal(page.root.dataset.theme, 'light');
  });

  test('is small, and the Worker\'s CSP lets a script of this origin run (it is not loosened)', async () => {
    assert.ok(readHub('theme.js').length < 3000, 'a blocking script stays tiny');
    const response = await worker.fetch(new Request('https://monobank.ishawyha.dev/'), {
      ASSETS: { fetch: async () => new Response('<!doctype html>', { headers: { 'content-type': 'text/html' } }) },
    });
    const csp = Object.fromEntries(response.headers.get('content-security-policy').split('; ').map((d) => [d.split(' ')[0], d.split(' ').slice(1)]));
    assert.ok(csp['script-src'].includes("'self'"));
    assert.deepEqual(csp['script-src'].filter((t) => /[*:]/.test(t)), [], 'no other host in script-src');
    assert.deepEqual(csp['font-src'], ["'self'"]);
  });
});

describe('hub/hub.js: the theme button', () => {
  // Runs the script against a stub of the page: no copy buttons, the theme button, <html>
  // with the theme theme.js has set, and the watcher of data-theme. `monoTheme: false` is a
  // page where theme.js failed to load.
  function load({ theme = 'light', monoTheme, button = true } = {}) {
    const log = [];
    const field = {
      dataset: { toDark: 'to dark', toLight: 'to light' },
      attributes: {},
      handlers: {},
      setAttribute(name, value) {
        this.attributes[name] = value;
        log.push(`${name}=${value}`);
      },
      classList: { add: (name) => log.push(`button.${name}`) },
      addEventListener(type, fn) {
        log.push(`button.${type}`);
        this.handlers[type] = fn;
      },
    };
    const root = { dataset: { theme } };
    const watchers = [];
    const toggles = [];
    const sandbox = {
      document: {
        documentElement: root,
        querySelectorAll: () => [],
        querySelector: (q) => (q === '#theme-toggle' && button ? field : null),
      },
      MutationObserver: class {
        constructor(fn) {
          this.fn = fn;
          watchers.push(this);
        }
        observe(target, options) {
          this.target = target;
          this.options = options;
          log.push('observe');
        }
      },
      // theme.js owns the theme; this stands in for it.
      monoTheme: monoTheme === false ? undefined : { get: () => root.dataset.theme, toggle: () => toggles.push('toggle') },
    };
    sandbox.window = sandbox;
    vm.runInNewContext(readHub('hub.js'), sandbox);
    return { log, field, root, watchers, toggles };
  }

  test('names the action, not the state: the label of the other theme, in the page\'s language', () => {
    assert.equal(load({ theme: 'light' }).field.attributes['aria-label'], 'to dark');
    assert.equal(load({ theme: 'dark' }).field.attributes['aria-label'], 'to light');
  });

  test('keeps the label in step with data-theme, whoever changes it, and reveals the button only once it is wired', () => {
    const page = load({ theme: 'light' });
    assert.equal(page.watchers.length, 1);
    assert.equal(JSON.stringify(page.watchers[0].options), '{"attributes":true,"attributeFilter":["data-theme"]}');
    assert.equal(page.watchers[0].target, page.root, 'the watcher is on <html>');
    // The system theme changed, or another tab saved a choice: only the attribute moves.
    page.root.dataset.theme = 'dark';
    page.watchers[0].fn();
    assert.equal(page.field.attributes['aria-label'], 'to light');
    page.root.dataset.theme = 'light';
    page.watchers[0].fn();
    assert.equal(page.field.attributes['aria-label'], 'to dark');
    const ready = page.log.indexOf('button.ready');
    assert.notEqual(ready, -1);
    for (const step of ['aria-label=to dark', 'button.click', 'observe']) {
      assert.ok(page.log.indexOf(step) !== -1 && page.log.indexOf(step) < ready, `${step} comes before the reveal`);
    }
  });

  test('a click asks theme.js for the other theme; this script saves nothing itself', () => {
    const page = load();
    page.field.handlers.click();
    assert.deepEqual(page.toggles, ['toggle']);
    assert.ok(!page.log.some((entry) => entry.startsWith('aria-pressed')), 'no aria-pressed');
  });

  test('without theme.js (it failed to load) or without the button, nothing is revealed', () => {
    assert.deepEqual(load({ monoTheme: false }).log, []);
    assert.deepEqual(load({ button: false }).log, []);
  });
});

describe('hub/hub.css themes', () => {
  const media = css.slice(css.indexOf('@media (prefers-color-scheme: dark)'));
  const darkMedia = rule(":root:not([data-theme='light'])", media);
  const darkChosen = rule(":root[data-theme='dark']");
  const light = rule(':root');
  const values = (decls) => Object.fromEntries(decls);

  test('the dark values for the system and for the choice are the same lines', () => {
    assert.deepEqual(darkMedia, darkChosen);
  });

  test('"light" needs no copy of the light values: the system block steps aside for it', () => {
    assert.match(css, /@media \(prefers-color-scheme: dark\) \{\s*:root:not\(\[data-theme='light'\]\) \{/);
    assert.match(css, /:root\[data-theme='light'\] \{\s*color-scheme: light;/);
    assert.match(css, /:root\[data-theme='dark'\] \{\s*color-scheme: dark;/);
  });

  test('the picture\'s variables: a black card on light, a white one on dark; the effects white on dark', () => {
    const l = values(light);
    const d = values(darkChosen);
    assert.equal(l['--card-bg'], '#141619');
    assert.equal(l['--card-fg'], '#ffffff');
    assert.equal(d['--card-bg'], '#f7f5f0');
    assert.equal(d['--card-fg'], '#141619');
    assert.equal(d['--ink-lines'], '#ffffff', 'the flight path and the motion lines');
    // A plain colour and a separate opacity: an 8-digit hex colour is not read by older SVG renderers.
    assert.equal(d['--shadow'], '#ffffff', 'the gopher\'s shadow is white');
    assert.equal(d['--shadow-opacity'], '0.3', 'and translucent');
    assert.equal(l['--shadow'], '#000000');
    assert.equal(l['--shadow-opacity'], '1');
    for (const name of ['--card-bg', '--card-fg', '--card-edge', '--ink-lines', '--shadow', '--shadow-opacity']) assert.ok(name in d, name);
  });

  test('the header icons: both are in the page and the theme hides one', () => {
    assert.match(css, /\.couriers \.on-dark \{\s*display: none;/);
    assert.match(css, /:root:not\(\[data-theme='light'\]\) \.couriers \.on-light \{\s*display: none;/);
    assert.match(css, /:root\[data-theme='dark'\] \.couriers \.on-light \{\s*display: none;/);
    assert.match(css, /:root\[data-theme='dark'\] \.couriers \.on-dark \{\s*display: block;/);
  });

  test('the theme button has its place once theme.js has run, and is seen only once hub.js has wired it', () => {
    const value = (selector, name) => rule(selector).find(([n]) => n === name)?.[1];
    // No script: nothing is offered. Script: the place is kept but invisible, so the header
    // does not shift when the button appears, and a button that does nothing is never seen.
    assert.equal(value('.theme-toggle', 'display'), 'none');
    assert.equal(value(':root[data-theme] .theme-toggle', 'display'), 'inline-flex');
    assert.equal(value(':root[data-theme] .theme-toggle', 'visibility'), 'hidden');
    assert.equal(value(':root[data-theme] .theme-toggle.ready', 'visibility'), 'visible');
    assert.doesNotMatch(css.replace(/\/\*[\s\S]*?\*\//g, ''), /\.theme-toggle\.ready\s*\{[^}]*display/, 'showing it must not move anything');
    assert.doesNotMatch(css, /\.theme\b(?!-)|\.theme select|\.theme option/, 'the select\'s rules are gone');
  });

  test('the theme button: a 40px round target, a 20px icon in the text colour, the sun on the light page and the moon on the dark one, a visible focus ring', () => {
    const value = (selector, name) => rule(selector).find(([n]) => n === name)?.[1];
    // At least 40 x 40 CSS pixels, the height of the language switch next to it.
    assert.equal(value('.theme-toggle', 'width'), '2.5rem');
    assert.equal(value('.theme-toggle', 'height'), '2.5rem');
    assert.equal(value('.theme-toggle', 'border-radius'), '999px');
    // The icon's 20px, and its colour is the secondary text token on the pill's fill, which
    // the contrast test below holds to 4.5:1 in both themes (3:1 is all an icon needs).
    assert.equal(value('.theme-toggle svg', 'width'), '1.25rem');
    assert.equal(value('.theme-toggle svg', 'height'), '1.25rem');
    assert.equal(value('.theme-toggle svg', 'fill'), 'currentColor');
    assert.equal(value('.theme-toggle', 'color'), 'var(--text-soft)');
    assert.equal(value('.theme-toggle', 'background'), 'var(--bg-raised)');
    assert.equal(value('.theme-toggle:hover', 'color'), 'var(--text-strong)');
    // The icon shows the theme on the page; JS does not choose it, so there is no flash.
    assert.match(css, /\.theme-toggle \.moon,\s*:root\[data-theme='dark'\] \.theme-toggle \.sun \{\s*display: none;/);
    assert.equal(value(":root[data-theme='dark'] .theme-toggle .moon", 'display'), 'block');
    // The ring is the page's own (2px, the strongest text colour, off the edge); no rule of
    // the button removes it.
    assert.equal(value(':focus-visible', 'outline'), '2px solid var(--text-strong)');
    assert.doesNotMatch(css, /\.theme-toggle[^{]*\{[^}]*outline/);
    // Reduced motion: the colour changes of the button and of the language switch are instant.
    assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{\s*\.choice,\s*\.langs > \*,\s*\.theme-toggle \{\s*transition: none;/);
  });

  // WCAG 2.x contrast of two opaque hex colours.
  const channel = (v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  const luminance = (hex) => {
    const n = parseInt(hex.slice(1, 7), 16);
    return 0.2126 * channel((n >> 16) / 255) + 0.7152 * channel(((n >> 8) & 255) / 255) + 0.0722 * channel((n & 255) / 255);
  };
  const ratio = (a, b) => {
    const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (hi + 0.05) / (lo + 0.05);
  };

  for (const [name, decls] of [['light', light], ['dark', darkChosen]]) {
    test(`text keeps at least 4.5:1 on what it sits on, ${name} theme`, () => {
      // The dark block only overrides, so the rest comes from the light one.
      const v = { ...values(light), ...(name === 'dark' ? values(decls) : {}) };
      const pairs = [
        ['--text-strong', '--bg'], ['--text', '--bg'], ['--text-soft', '--bg'],
        ['--text-strong', '--bg-raised'], ['--text', '--bg-raised'], ['--text-soft', '--bg-raised'],
        ['--rust-text', '--bg-raised'], ['--go-text', '--bg-raised'],
        ['--chip-text', '--chip-bg'], ['--chip-soft', '--chip-bg'],
        ['--bg', '--text-strong'], // the current language: page colour on the dark pill
      ];
      for (const [fg, bg] of pairs) {
        assert.ok(ratio(v[fg], v[bg]) >= 4.5, `${name}: ${fg} ${v[fg]} on ${bg} ${v[bg]} is ${ratio(v[fg], v[bg]).toFixed(2)}`);
      }
      // The picture's lines and the card are shapes: 3:1 against the page.
      for (const fg of ['--ink-lines', '--card-bg']) {
        assert.ok(ratio(v[fg], v['--bg']) >= 3, `${name}: ${fg} on the page is ${ratio(v[fg], v['--bg']).toFixed(2)}`);
      }
    });
  }

  test('type: Geologica for everything and Roboto Mono for code, nothing heavier than 500, no tracking that opens, tabular figures', () => {
    // Geologica is wide and its heavier weights are heavy: 400 for text and headings, 500 for
    // small labels and links (maintainer, 2026-12-17). The shipped file reaches 600, unused.
    const weights = [...css.matchAll(/font-weight:\s*(\d+)/g)].map((m) => Number(m[1]));
    assert.ok(weights.length > 0 && weights.every((w) => w === 400 || w === 500), weights.join(' '));
    assert.ok([...css.matchAll(/font:\s*(\d+)/g)].every((m) => Number(m[1]) === 500));
    // Negative letter-spacing only on the h1, and only from 48rem (40px) up; nothing opens it.
    const negatives = [...css.matchAll(/letter-spacing:\s*(-[^;]+);/g)];
    assert.equal(negatives.length, 2, 'the h1 at two sizes, nothing else');
    for (const m of negatives) assert.ok(/@media \(min-width: (?:48|82)rem\) \{\s*h1 \{\s*$/.test(css.slice(0, m.index)), m[0]);
    assert.deepEqual([...css.matchAll(/letter-spacing:\s*(\d[^;]*|0\.[^;]*);/g)].filter((m) => Number.parseFloat(m[1]) !== 0).map((m) => m[0]), [], 'no positive tracking');
    // The headline and the card titles are 400 or 500: the ones that read lighter.
    assert.equal(rule('h1').find(([n]) => n === 'font-weight')[1], '400');
    assert.match(rule('body').map((d) => d.join(': ')).join('; '), /font-variant-numeric: tabular-nums/);
    assert.match(css, /--font: 'Geologica'/);
    assert.match(css, /--font-mono: 'Roboto Mono'/);
    assert.doesNotMatch(css, /--font-display|Fixel|Plex/, 'one family for text; the old families are gone');
  });

  test('the fonts are self-hosted, swap, and every file named exists', () => {
    const faces = [...css.matchAll(/@font-face \{([\s\S]*?)\n\}/g)].map((m) => m[1]);
    assert.equal(faces.length, 2);
    assert.match(faces[0], /font-family: 'Geologica';[\s\S]*font-weight: 400 600;/, 'one variable file for 400 to 600');
    assert.match(faces[1], /font-family: 'Roboto Mono';[\s\S]*font-weight: 400;/);
    for (const face of faces) {
      assert.match(face, /font-display: swap;/);
      const url = /url\('(\/fonts\/[^']+\.woff2)'\) format\('woff2'\)/.exec(face);
      assert.ok(url, face);
      assert.ok(existsSync(join(hub, url[1])), url[1]);
    }
    assert.doesNotMatch(css, /url\(\s*['"]?(?:https?:)?\/\//, 'no font or image from another host');
    assert.doesNotMatch(css, /@import/);
  });
});

describe('hub/404.html', () => {
  const html = readHub('404.html');

  test('follows the theme, in two languages, and needs nothing from other hosts', () => {
    assert.ok(html.includes('<link rel="icon" href="/favicon.svg" type="image/svg+xml" sizes="any">'));
    assert.ok(html.includes('<link rel="icon" href="/favicon-32.png" type="image/png" sizes="32x32">'));
    assert.ok(html.includes('<link rel="apple-touch-icon" href="/apple-touch-icon.png">'));
    assert.ok(html.includes('<script src="/theme.js"></script>'));
    assert.deepEqual([...html.matchAll(/<script(?![^>]*\bsrc=)/g)], []);
    assert.ok(html.includes('<link rel="preload" href="/fonts/Geologica-wght400-600.woff2" as="font" type="font/woff2" crossorigin>'));
    assert.match(html, /<p class="lead" lang="en">Page not found\./);
    // The two files of the page's own origin, as on the start pages (the Worker's CSP is not loosened).
    assert.deepEqual([...html.matchAll(/<script src="([^"]+)"/g)].map((m) => m[1]), ['/theme.js', '/hub.js']);
    assert.doesNotMatch(html, /<(?:script|img|iframe)[^>]+src="(?:https?:)?\/\//);
  });

  test('has the theme button too, in the page\'s language (Ukrainian), in the header after the name', () => {
    const tag = attr(html, /(<button type="button" class="theme-toggle"[^>]*>)/);
    assert.ok(tag, 'the button is missing');
    assert.equal(attr(tag, / id="([^"]+)"/), 'theme-toggle');
    assert.equal(attr(tag, / aria-label="([^"]+)"/), 'Увімкнути темну тему');
    assert.equal(attr(tag, / data-to-dark="([^"]+)"/), 'Увімкнути темну тему');
    assert.equal(attr(tag, / data-to-light="([^"]+)"/), 'Увімкнути світлу тему');
    assert.match(html, /<a class="mark" href="\/">monobank SDK<\/a>\s*<div class="tools">\s*<button type="button" class="theme-toggle"[\s\S]*?<\/button>\s*<\/div>\s*<\/header>/);
    assert.deepEqual([...html.matchAll(/<svg class="(sun|moon)"/g)].map((m) => m[1]), ['sun', 'moon']);
  });
});

describe('fonts', () => {
  const fonts = join(edge, '..', 'assets', 'fonts');
  const files = {
    'geologica/Geologica-wght400-600.woff2': 'Geologica',
    'roboto-mono/RobotoMono-Regular.woff2': 'Roboto Mono',
  };

  // The OFL asks that the licence text travels with the fonts, so the hub serves it next to them.
  const licences = {
    'geologica/OFL.txt': 'Geologica-OFL.txt',
    'roboto-mono/OFL.txt': 'RobotoMono-OFL.txt',
  };

  test('the hub serves the same files as assets/fonts, and they are woff2', () => {
    for (const path of Object.keys(files)) {
      const name = path.split('/')[1];
      const source = readFileSync(join(fonts, path));
      assert.equal(source.subarray(0, 4).toString('latin1'), 'wOF2', path);
      assert.ok(source.equals(readFileSync(join(hub, 'fonts', name))), `hub/fonts/${name} differs from assets/fonts/${path}`);
    }
  });

  test('each licence text is served next to the fonts, and hub/fonts holds nothing else', () => {
    for (const [path, name] of Object.entries(licences)) {
      assert.ok(readFileSync(join(fonts, path)).equals(readFileSync(join(hub, 'fonts', name))), `hub/fonts/${name} differs from assets/fonts/${path}`);
      assert.match(readFileSync(join(hub, 'fonts', name), 'utf8'), /SIL OPEN FONT LICENSE Version 1\.1/);
    }
    assert.deepEqual(
      readdirSync(join(hub, 'fonts')).sort(),
      [...Object.keys(files).map((p) => p.split('/')[1]), ...Object.values(licences)].sort(),
      'hub/fonts holds only the fonts and their licences',
    );
    assert.deepEqual(readdirSync(fonts).sort(), ['README.md', 'geologica', 'roboto-mono'], 'the families of the earlier choice are gone');
  });

  test('each family comes with its licence text, SIL OFL 1.1 without a Reserved Font Name, and the README says where from and the hash', () => {
    for (const licence of Object.keys(licences)) {
      const text = readFileSync(join(fonts, licence), 'utf8');
      assert.match(text, /SIL OPEN FONT LICENSE Version 1\.1/);
      // A declaration reads "with Reserved Font Name X" in the copyright line; the licence's
      // own definition of the term is not one. Subsetting is allowed only without it.
      assert.doesNotMatch(text.split('-----')[0], /Reserved Font Name/i, `${licence} declares one`);
    }
    assert.match(readFileSync(join(fonts, 'geologica/OFL.txt'), 'utf8'), /^Copyright 2020 The Geologisk Project Authors/);
    assert.match(readFileSync(join(fonts, 'roboto-mono/OFL.txt'), 'utf8'), /^Copyright 2015 The Roboto Mono Project Authors/);
    const readme = readFileSync(join(fonts, 'README.md'), 'utf8');
    for (const word of ['github.com/google/fonts', 'github.com/googlefonts/geologica', 'github.com/googlefonts/robotomono', 'monobank.ua']) assert.ok(readme.includes(word), word);
    for (const path of [...Object.keys(files), ...Object.keys(licences)]) {
      const sha = createHash('sha256').update(readFileSync(join(fonts, path))).digest('hex');
      assert.ok(readme.includes(`\`${sha}\``), `${path}: its SHA-256 is not in assets/fonts/README.md`);
    }
  });

  test('the total stays small (one variable file for the text, one for code)', () => {
    const size = (path) => readFileSync(join(fonts, path)).length;
    assert.ok(size('geologica/Geologica-wght400-600.woff2') < 40_000, 'Geologica');
    assert.ok(size('roboto-mono/RobotoMono-Regular.woff2') < 25_000, 'Roboto Mono');
  });
});

describe('brand effects on the dark theme', () => {
  const brand = (file) => readFileSync(join(edge, '..', 'assets', 'brand', file), 'utf8');

  test('the motion lines, the flight path and the shadow are white in the dark files and unchanged in the light ones', async () => {
    const { themes } = await import('../../scripts/brand-bare.mjs');
    assert.equal(themes.dark['ink-lines'], '#FFFFFF');
    assert.equal(themes.dark.shadow, '#FFFFFF');
    assert.equal(themes.dark['shadow-opacity'], '0.3');
    assert.equal(themes.light['ink-lines'], '#1E2329');
    assert.equal(themes.light.shadow, '#000000');
    assert.equal(themes.light['shadow-opacity'], '1');
    for (const name of ['rust-courier', 'go-courier', 'passing-air']) {
      const dark = brand(`${name}-bare-dark.svg`);
      const light = brand(`${name}-bare-light.svg`);
      assert.doesNotMatch(dark, /#7D838A|#1E2329/i, `${name}: ink for paper left in the dark file`);
      assert.match(dark, /style="stroke:#FFFFFF" stroke-width/, `${name}: white lines`);
      assert.match(light, /style="stroke:#1E2329" stroke-width/, `${name}: dark lines on paper`);
      assert.match(brand(`${name}-bare.svg`), /stroke:var\(--ink-lines,#1E2329\)/, `${name}: the variable file reads --ink-lines`);
    }
    assert.match(brand('passing-air-bare-dark.svg'), /<ellipse cx="321\.182" cy="529\.551" rx="66\.961" ry="7\.9" style="fill:#FFFFFF;fill-opacity:0\.3"\/>/);
    assert.match(brand('passing-air-bare-light.svg'), /<ellipse cx="321\.182" cy="529\.551" rx="66\.961" ry="7\.9" style="fill:#000000;fill-opacity:1"\/>/);
    assert.match(brand('passing-air-bare.svg'), /style="fill:var\(--shadow,#000000\);fill-opacity:var\(--shadow-opacity,1\)"/);
    // No 8-digit hex colour anywhere in the written pictures.
    for (const name of ['passing-air-bare.svg', 'passing-air-bare-dark.svg', 'passing-air-bare-light.svg', 'passing-air-favicon.svg']) {
      assert.doesNotMatch(brand(name), /#[0-9A-Fa-f]{8}\b/, name);
    }
  });
});

describe('the hub favicon', () => {
  const brand = join(edge, '..', 'assets', 'brand');
  const png = (file) => readFileSync(join(hub, file));
  const size = (buffer) => [buffer.readUInt32BE(16), buffer.readUInt32BE(20)];

  test('favicon.svg is the file generated into assets/brand (scripts/brand-bare.mjs, edge/scripts/make-favicons.mjs), a square, with the black card', () => {
    const svg = readFileSync(join(hub, 'favicon.svg'), 'utf8');
    assert.equal(svg, readFileSync(join(brand, 'passing-air-favicon.svg'), 'utf8'));
    const [, , width, height] = /viewBox="(-?[\d.]+) (-?[\d.]+) ([\d.]+) ([\d.]+)"/.exec(svg).slice(1).map(Number);
    assert.equal(width, height, 'a square');
    // The black card in every browser theme (maintainer, 2026-12-17): colours fixed, no
    // variables, nothing that reads the scheme.
    assert.doesNotMatch(svg, /prefers-color-scheme|<style|var\(/);
    assert.ok(svg.includes('style="fill:#141619;stroke:#3A4048"'), 'the black card');
    assert.ok(svg.includes('style="stroke:#1E2329"'), 'the dark lines of the light picture');
    // It is the passing picture: both characters and the card in one file.
    assert.ok(svg.includes('mono</text>'));
    assert.ok(svg.includes('fill:rgb(247,76,0)') || svg.includes('#F74C00'), 'Ferris');
    assert.ok(svg.includes('#61e0ee'), 'the gopher');
  });

  test('the PNG fallbacks are 32 and 180 pixels, the touch icon opaque', () => {
    assert.deepEqual(size(png('favicon-32.png')), [32, 32]);
    assert.deepEqual(size(png('apple-touch-icon.png')), [180, 180]);
    // PNG colour type 2 is RGB (no alpha): iOS fills transparency with black.
    assert.equal(png('apple-touch-icon.png')[25], 2, 'the apple-touch-icon must not be transparent');
  });

  test('favicon.ico holds 16, 32 and 48 pixel PNGs', () => {
    const ico = png('favicon.ico');
    assert.equal(ico.readUInt16LE(0), 0);
    assert.equal(ico.readUInt16LE(2), 1);
    const count = ico.readUInt16LE(4);
    assert.deepEqual([...Array(count).keys()].map((i) => ico.readUInt8(6 + 16 * i)), [16, 32, 48]);
    for (let i = 0; i < count; i++) {
      const length = ico.readUInt32LE(6 + 16 * i + 8);
      const offset = ico.readUInt32LE(6 + 16 * i + 12);
      assert.equal(ico.subarray(offset, offset + 8).toString('latin1', 1, 4), 'PNG');
      assert.deepEqual(size(ico.subarray(offset, offset + length)), [ico.readUInt8(6 + 16 * i), ico.readUInt8(6 + 16 * i)]);
    }
  });
});
