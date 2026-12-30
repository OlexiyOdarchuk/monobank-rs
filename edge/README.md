# edge: the Worker in front of monobank.ishawyha.dev

One host serves both documentation sites. A Cloudflare Worker, `monobank-docs`, answers
every request to `https://monobank.ishawyha.dev`:

| Path | What answers |
|---|---|
| `/` and `/en/` | The hub (`hub/`): the picture, the two SDKs, the language switch. Ukrainian at `/`, English at `/en/`. |
| `/rust/…` | The Rust site, fetched from `https://olexiyodarchuk.github.io/monobank-rs/…` (GitHub Pages, built by `.github/workflows/site.yml` with base `/rust/`). |
| `/go/…` | The Go site from `https://olexiyodarchuk.github.io/go-monobank-sdk/…`, once `GO_SITE_LIVE` is `"true"`. Until then a 302 to the Go repository's README. |
| `/rust`, `/go` | 301 to the same path with a slash. |
| `/sitemap.xml` | Both hub pages, with language alternates. |
| `/robots.txt` | Allow all and list the hub sitemap and each live site's sitemap index separately. |
| `/llms.txt` | A short index pointing at `/rust/llms.txt` (and `/go/llms.txt` when live). |
| `/favicon.ico`, `/favicon.svg`, `/favicon-32.png`, `/apple-touch-icon.png` | From `hub/`: the passing picture. Each docs site has its own favicon (Ferris on `/rust/`, the gopher on `/go/`). |
| `POST /report/v1` | Reports of undocumented monobank API behaviour from the two SDKs (see "Reports" below). |

`mono.ishawyha.dev` is a short alias (2026-12-17): the same Worker answers every request
there, whatever the method, with a 301 to the same path and query on
`https://monobank.ishawyha.dev`. Nothing is served on the alias itself.

Every response gets the same security headers (HSTS, `nosniff`, `Referrer-Policy`,
`Permissions-Policy`, `X-Frame-Options: DENY` and a CSP that Starlight and Pagefind work
under: inline scripts and styles, `'wasm-unsafe-eval'` for the search, everything else
`'self'`). Only GET and HEAD are served (405 otherwise), except `POST /report/v1`. Cookies, `Authorization` and every
other request header outside a short allowlist stay at the edge; a redirect from GitHub
Pages is rewritten onto this host, so a visitor never lands on github.io.

Caching: hashed files under `/_astro/` are kept a year (immutable); pages and their
redirects five minutes; everything else as GitHub Pages says (`max-age=600`). The edge
fetches only whole responses: the query string, `Range` and the conditional headers are not
sent upstream, so a random query cannot bypass the cache (the query is put back onto a
redirect). Error answers of the Worker itself (502, 405, 404) are `no-store`. `/en`,
`/index.html` and `/en/index.html` get a 301 to their canonical address. The fonts and
their licence texts under `/fonts/` are kept a week (`max-age=604800`): their names do not
change with their content, so not a year; the rest of the hub is revalidated on every visit.

## Files

| Path | What it is |
|---|---|
| `src/worker.js` | The Worker. Plain JavaScript, no build step, no dependencies. |
| `src/report.js` | `POST /report/v1` and the hourly cron that opens the reports which waited. |
| `report/hidden.json` | The fields that describe a person: an unknown value of theirs comes as its JSON type alone, without class and length (#457). The crate has the same list. |
| `report/where.json`, `report/fields.json` | The closed vocabulary shared with go-monobank-sdk: every `where` (endpoint or webhook kind) and every JSON name a report may hold. monobank-core's tests check its own copy (`crates/monobank-core/src/report/vocabulary.json`) against them; `scripts/report-vocab.py` rebuilds all three after a spec change. |
| `wrangler.toml` | Name, custom domain, static assets (`hub/`), and the variables below. |
| `hub/` | The hub: two HTML pages, a 404 page, one CSS file, `theme.js` (the theme, applied before the first paint) and `hub.js` (the theme button and the copy buttons), the courier icons (`*-bare-light.svg`, `*-bare-dark.svg`, copies from `assets/brand`), the fonts in `hub/fonts/` with their licence texts (copies from `assets/fonts`), link previews. |
| `hub/og-pair-uk.png`, `og-pair-en.png` | Link previews, copied from the site's `site/public/` (rendered there by `npm run make-og`). |
| `hub/theme.js` | Sets `data-theme` on `<html>` before the first paint from the saved choice (`localStorage` key `starlight-theme`: `light` or `dark`; an empty string or nothing means follow the system, the same as the docs) or the system theme. While nothing is saved the page follows the system as it changes. The button in the header (a sun on the light theme, a moon on the dark one, in every page's header including the 404; hidden until `hub.js` has wired it, its place kept meanwhile) calls `monoTheme.toggle()`, which switches to the other theme and saves it explicitly. |
| `hub/favicon.svg`, `favicon-32.png`, `favicon.ico`, `apple-touch-icon.png` | The favicon: the passing picture (Ferris, the card and the gopher) cut square. `favicon.svg` is `assets/brand/passing-air-favicon.svg` (written by `scripts/brand-bare.mjs`): the black card in every browser theme, no plate. The raster files are on a paper-coloured plate, so that the black card does not vanish on a dark tab strip. |
| `scripts/make-favicons.mjs` | Renders the raster icons with headless Chrome and copies the SVG: `node scripts/make-favicons.mjs` from `edge/`, after the picture changes, then commit the files. |
| `scripts/inline-art.mjs` | Pastes `assets/brand/passing-air-bare.svg` into both hub pages. Run it after that picture changes (first `node scripts/brand-bare.mjs` from the repository root, which writes the bare files from the originals). |
| `test/` | `node --test`: the routing, headers and root files (`worker.test.mjs`), the hub pages (`hub.test.mjs`), and the report endpoint (`reports.test.mjs`, against go-monobank-sdk's goldens in `crates/monobank-core/tests/fixtures/reports/`). |

## Variables (`[vars]` in `wrangler.toml`)

| Name | Default | Meaning |
|---|---|---|
| `GO_SITE_LIVE` | `"false"` | `"true"` proxies `/go/`; anything else redirects it to the Go README. |
| `RUST_UPSTREAM` | `https://olexiyodarchuk.github.io/monobank-rs/` | Where `/rust/` comes from. |
| `GO_UPSTREAM` | `https://olexiyodarchuk.github.io/go-monobank-sdk/` | Where `/go/` comes from. |

## Search Console

The hub sitemap and the site indexes each have their own `Sitemap:` line because
[Google rejects nested sitemap indexes](https://support.google.com/webmasters/answer/7451001?hl=en).

When the maintainer supplies the verification code, add the `google-site-verification`
meta tag to the head of both `hub/index.html` and `hub/en/index.html` after the description.
The site build's `GOOGLE_SITE_VERIFICATION` variable applies only to the Rust docs.

## Deploy

The Worker is deployed by hand from this folder. CI only runs the tests
(`.github/workflows/edge.yml`) and holds no Cloudflare credentials.

```sh
cd edge
node --test                  # all green first
wrangler deploy --dry-run    # checks the config, uploads nothing
wrangler deploy
```

On the first deploy wrangler attaches the two custom domains: Cloudflare creates the DNS
records for `monobank.ishawyha.dev` and `mono.ishawyha.dev` and their certificates. It
refuses if a DNS record for either name already exists; delete that record first. `workers_dev` and preview URLs are off,
so the Worker has no other address.

The Rust site must be published to GitHub Pages first (repository variable `DEPLOY_SITE`,
see `site.yml`); until it is, `/rust/` shows GitHub's 404 page.

## Reports

`POST /report/v1` takes the reports that monobank-rs (with its `autoreport` feature) and
go-monobank-sdk send when the bank does something the SDK does not describe (#127). A
report holds names and JSON types only. The Worker:

- rejects the whole report with 400 when any part is outside the closed vocabulary
  (`src/report.js`, `report/*.json`), with 413 over 16 KiB, 415 for a type other than
  `application/json`, and 429 when one sender passes 30 an hour (counted in memory only);
- computes the signature itself, `sha256("v1|kind|where|expected|got|action")`, and keeps
  one entry per `repo|signature` in KV: the checked report, a counter, the SDK versions,
  the issue number, the first and last day. No IP or other identifier is stored;
- opens one issue per signature in the sending SDK's repository, with the labels
  `undocumented behaviour` and `autoreport`, the title and body written from the checked
  parts in the layout of the issue form `undocumented.yml`;
- on a repeat, rewrites the issue's body with the counter and the versions, at most once
  an hour per issue, and never comments;
- opens at most 5 new issues a day across both repositories; a report over the cap waits
  in KV and the hourly cron (`[triggers]` in `wrangler.toml`) opens it on the next UTC
  day. A report GitHub refused or did not answer waits the same way and is tried again
  each hour.

Without the token or the KV binding the endpoint answers 503 and keeps nothing, so a deploy
before these steps is safe.

Keep Workers Logs, Logpush and the other observability features off for this Worker
(`[observability] enabled = false` in `wrangler.toml`, and nothing turned on in the
dashboard): Cloudflare's request logs hold the client's IP address, and the promise is
that no IP of a reporting app is kept anywhere.

### Turn reports on (once)

Steps 1 to 4 are done (2026-12-30): the labels exist, the token is stored and the KV
namespace is in `wrangler.toml`. Steps 5 and 6 turn the reports on. Step 3 is also how the
token is renewed.

1. Create the labels `undocumented behaviour` (if missing) and `autoreport` in both
   repositories, OlexiyOdarchuk/monobank-rs and OlexiyOdarchuk/go-monobank-sdk
   (GitHub would create a missing label, but without its colour and description).
2. Create one fine-grained personal access token on GitHub (Settings, Developer settings,
   Fine-grained tokens): resource owner OlexiyOdarchuk; repository access "Only select
   repositories": `monobank-rs` and `go-monobank-sdk`; repository permissions: Issues
   "Read and write", nothing else (Metadata "Read-only" comes with it). Pick an expiry and
   put a reminder in the calendar to renew it.
3. Store it as the Worker's secret, never in a file:

   ```sh
   cd edge
   wrangler secret put GITHUB_TOKEN     # paste the token when asked
   ```

4. Create the KV namespace and put the printed id in the `[[kv_namespaces]]` block of
   `wrangler.toml` (the id is not a secret):

   ```sh
   wrangler kv namespace create monobank-reports
   ```

5. `node --test && wrangler deploy`.
6. Check: `curl -i -X POST https://monobank.ishawyha.dev/report/v1 -H 'content-type: application/json' -d '{}'`
   answers 400 (with no token or KV it would answer 503).

To stop taking reports, delete the secret (`wrangler secret delete GITHUB_TOKEN`): the
endpoint answers 503 at once. To renew the token, run step 3 again.

## Turn the Go site on

When go-monobank-sdk's site is on GitHub Pages, built with base `/go/`:

1. In `wrangler.toml` set `GO_SITE_LIVE = "true"`.
2. `cd edge && node --test && wrangler deploy`.
3. Open `https://monobank.ishawyha.dev/go/`, `/robots.txt` (a third `Sitemap:` line) and
   `/llms.txt` (a Go line).

Commit the change to `wrangler.toml` in a pull request like any other.

## Roll back

```sh
cd edge
wrangler deployments list    # the versions, newest first
wrangler rollback            # back to the previous version
wrangler rollback <version-id>
```

To switch only the Go site off again, set `GO_SITE_LIVE = "false"` and deploy.

## Work on it locally

```sh
cd edge
wrangler dev                 # http://localhost:8787, proxies the real GitHub Pages sites
```

To try a local build of the site, serve its `dist/` under `/monobank-rs/` (for example
`python3 -m http.server 8090` in a folder where `monobank-rs` links to `site/dist`) and
point the Worker at it:

```sh
wrangler dev --var RUST_UPSTREAM:http://127.0.0.1:8090/monobank-rs/
```
