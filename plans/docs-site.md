# Documentation site

Status: approved by the maintainer, 2026-12-16. This note describes how things are now;
what changed while building is in the last section.
Rust: this repository. Go: the same plan in go-monobank-sdk, with the same look and
structure; the two sites link to each other.

## What and why

rustdoc on docs.rs answers "what does this method take and return". It does not
answer the questions people (and their AI assistants) come with: how do I accept a card
payment, how do I get notified of a jar top-up, which limits will bite me, what do I do
when the bank answers 429, how do I test without a real account. Today those answers are
scattered over crate docs, ARCHITECTURE.md and the issues, or exist only in the Go
SDK's README.

The site is professional documentation in the usual sense: a quick start, a guide for
every use case with complete working code, recommended solutions for the hard parts
(webhooks, limits, retries, money, security), explanations of how the bank's APIs really
behave, and a reference that ties every monobank endpoint to its method in Rust and Go.
In English and Ukrainian, searchable, on GitHub Pages.

Out of scope: copying the method reference out of rustdoc (it is generated from the code
and never drifts; the site links to it), versioned docs before 1.0 (the site documents
the latest release), a hosted search service, analytics.

## Structure

Four kinds of page, kept apart so each does one job (the Diátaxis split):

### Start

- **Introduction**: what the SDK covers, which crate for what, unofficial status, how it
  relates to the Go SDK.
- **Quick start**: install, get a token (personal: api.monobank.ua; acquiring: the test
  token is the personal token from api.monobank.ua), first call in five minutes.
- **Choosing an API**: personal vs corporate vs corp-api vs acquiring vs installment vs
  Open Banking, as a table of "you want to … → use …", with what each needs from the
  bank (token, contract, certificate).

### Guides (one per use case, each a complete task with working code)

Personal:
- Read accounts and balances.
- Download a statement for a period (the stream, the 60 s limit, 31-day windows).
- Currency rates and conversion.
- Receive transaction webhooks (with axum; with any other framework).
- Show a jar's progress on a website, without a token.
- Share one account's webhook with several programs (the relay, when built).

Acquiring:
- Accept a payment: invoice, payment page, redirect, webhook.
- Holds: authorise now, capture or cancel later.
- Refunds, full and partial.
- Save a card and charge it later (wallets, tokens).
- Receipts and fiscalisation.
- Reconcile payments with your orders.
- Test everything with the test token.

Other APIs: corporate providers (registration, signing, user authorisation), corp-api
for business accounts, Покупка частинами, Open Banking (mTLS, consents). Each gets the
guides its issue lists once the crate is merged.

Recipes (end-to-end, small, real): a Telegram notifier for incoming payments, a donation
page fed by a jar, a shop checkout, a budget app syncing statements.

### Recommended solutions (cross-cutting)

- Errors and retries: what each error means, what the SDK already retries, what you
  should do.
- Rate limits: per-endpoint limits as observed, the limiter, sharing a client.
- Money and currencies: minor units, `Money`, never floats.
- Webhooks in production: signatures, duplicates, redelivery schedule, replay, behind a
  proxy, persistence.
- Security and privacy: where tokens live, what the SDK never logs, masking in `Debug`,
  webhook URL secrets.
- Testing: `monobank-testkit`, mock servers, signed fake webhooks.
- HTTP client, timeouts, TLS backends, tracing.
- Using it from a web framework (axum, actix-web, Loco and others): sharing the client in
  app state, background jobs.

### Explanation and reference

- How the bank's APIs really behave: quirks found in practice and where the official
  spec is wrong (for example `currencyCode` in a statement is the operation's currency),
  each with the date it was checked.
- Endpoint map: every monobank endpoint (method and path) → Rust method (docs.rs link) →
  Go method (pkg.go.dev link) → the bank's official page. Generated, not hand-kept (see
  below).
- Error codes from the bank and how they map to the SDK's errors.
- Protocols the SDK defines, such as `relay/1`, as their normative pages.
- Architecture (summary of ARCHITECTURE.md for users), changelog, contributing.

## Examples never rot

Every code block longer than a few lines on the site is a file in the repository that CI
compiles and, where it needs no bank, runs:

- Rust: files under `crates/monobank/examples/` (and the facade crate's doctests); the site pulls named
  regions out of them at build time (`// region: name` … `// endregion`). A page cannot
  show code that does not build.
- Go: `Example*` functions and files under `examples/`, pulled in the same way.
- Short snippets inline are allowed only where nothing can go wrong (one call).

## Generated parts

- **Endpoint map**: Rust's side comes from the `#[doc(alias = "<wire path>")]` every API
  call already carries (rustdoc JSON, nightly, or a small source scan); Go's side from
  its own marker. A script writes one JSON file per repository; each site reads both, so
  both maps show both languages. A missing entry in either is a CI warning. The Rust
  file is published with the site at
  <https://monobank.ishawyha.dev/rust/endpoints-rust.json>.
- **llms.txt**: `llms.txt`, `llms-full.txt` and `llms-small.txt` built from the English pages
  of the site (`site/scripts/build-llms.mjs`), so assistants read the guides as text.
  Replaces the hand-written `llms.txt` in #15.

## For AI assistants

Many people will write their monobank integration with an assistant (Claude Code, Codex,
Cursor, Copilot). An assistant that guesses from memory writes outdated or wrong code
(floats for money, no signature check, the token in logs). Both SDKs ship what an
assistant needs, in the forms assistants already read, all generated from or checked
against the same sources as the site:

- **An Agent Skill**: `skills/monobank/SKILL.md` in each repository (the open Agent
  Skills format: a folder with `SKILL.md` and its front matter, read by Claude Code,
  Codex and others). It holds the rules that matter (money in minor units, verify every
  webhook, never log tokens, limits per endpoint, which crate or package for which task)
  and points to `references/` files, one per API, with the essential calls and complete
  examples. Short enough to load whole; the references load when needed.
- **Install in one line**, shown on the site's "Use with AI" page and in the README:
  a command that copies the skill folder into the project (`.claude/skills/monobank/`
  or `.agents/skills/monobank/`), and a link to download it as a zip. The skill's
  version matches the library's; the page says how to update it.
- **llms.txt** on the site (above), for assistants that read the web.
- **A snippet for the user's `AGENTS.md`**: five lines pointing the assistant at the
  skill and at the site, for tools that do not load skills.
- Kept honest: the skill's examples are extracted from the same compiled `examples/`
  as the site, and a check fails when the skill names a method that does not exist.

Go ships the same skill for its own API (same rules, Go examples), so a project in
either language gets the same guidance. Later, if wanted: a small MCP server that
answers "how do I …" from the docs; not now.

## Technology

- **Starlight** (Astro): static pages with next to no JavaScript, built-in full-text
  search (Pagefind, runs in the browser, no service), built-in i18n, dark mode, good
  accessibility, Markdown/MDX content. VitePress is the choice for Vue teams and Fumadocs
  for Next.js apps; neither fits better here.
- Plugin: `starlight-links-validator` (broken internal links fail the build). Nothing else
  without a line in this note saying why.
- Location: `site/` in each repository, with its own `package.json` and lock file; Node
  version pinned. The Rust workspace does not depend on it.
- Deployment: GitHub Actions builds on every pull request touching `site/`, `examples/`
  or crate docs (build and link check only), and deploys to GitHub Pages from `main`.
  Addresses: `https://monobank.ishawyha.dev/rust/` and `https://monobank.ishawyha.dev/go/`
  (decided 2026-12-16, see the last section), with `mono.ishawyha.dev` redirecting there
  (2026-12-17).

## Languages

English and Ukrainian from the start, through Starlight's i18n:

- One content tree per language with the same file names, so a page and its translation
  are found by path. The bank is Ukrainian, so **Ukrainian is the default and the site root**
  (Starlight's `root` locale, `site/src/content/docs/…`) and English is under `en/`
  (`site/src/content/docs/en/…`). Interface strings (menus, buttons, "edit this page") come
  from Starlight's translation files plus ours in `site/src/content/i18n/{en,uk}.json`; no
  language text inside components. (Decided 2026-12-16; the first draft had English as the
  source and Ukrainian under `uk/`.)
- A page missing in one language falls back to the default with Starlight's notice, so a
  guide can ship before its translation.
- Code in examples stays English (identifiers, comments); prose around it is translated.
- `llms.txt`, the Agent Skill, rustdoc, `AGENTS.md` and `ARCHITECTURE.md` stay English: they
  are for assistants and for docs.rs. `llms.txt` is built from the English pages
  (`site/scripts/build-llms.mjs`), whatever the default language is.
- A small check (`site/scripts/check-translations.mjs`) lists pages where one language was
  changed in git after the other, in either direction, and pages that exist in one language
  only, so drift is visible; it warns and does not fail the build.

## One look, two sites

- The same theme (colours, fonts, logo position, header) and the same section structure
  in both repositories. The theme lives in `site/theme/` (CSS custom properties plus two
  small components: the language switch and the "other language" link). The Rust
  repository is the source; the Go copy carries a comment naming the Rust commit it was
  copied from. A shared npm package is not worth it for two copies.
- Header: a switch "Rust | Go" that goes to the same page in the other site when it
  exists (a `counterpart` field in a page's front matter), else to the other site's home.
- Every guide that exists in both links to its twin; the endpoint map links both ways.
- Tables stay Markdown tables. The build puts each in a box (`site/theme/tables.mjs`; the
  build fails on a bare one) that scrolls a wide table instead of the page. The box is a
  named region and a Tab stop only while it scrolls (`site/theme/MarkdownContent.astro`).

## Icon and look

Existing characters, not redrawn: Ferris from rustacean.net (CC0) and gophers from
MariaLetta/free-gophers-pack (CC0, after the Go gopher by Renée French, credited on the
site). Each holds a black payment card that says "mono": Ferris grips it with its own
claws turned up; the gophers hold it where the pack's drawings hold a banknote or a
parcel. Our own additions are only the card, a signal and motion lines. The word is set
in our own type, not the bank's logotype; no monobank logo, cat or other trademark
artwork, because the SDK is unofficial. The chosen composition gives the favicon (a
simplified crop), the header logo and the social preview image for both sites.

## What happens to `plans/`

`plans/` keeps only what is not built yet: the roadmap and design notes that agents and
the Go side work from. When a feature is merged, its note is folded into the site (what
users need), ARCHITECTURE.md (what contributors need) and the crate docs, and the note is
deleted in the same pull request. A protocol (such as `relay/1`) moves to the site as its
normative page, because others implement it.

## Failure behaviour

| What | Result |
|---|---|
| A broken internal link | The pull request's build fails |
| An example stops compiling | CI fails (examples are workspace code) |
| Deployment fails | The site stays on the last good version; the job is red |
| A translation is missing | English page with a notice |
| A translation is outdated | Listed by the drift check; not a failure |
| docs.rs has no release yet | Endpoint map links point at the latest published version; unreleased calls are marked "unreleased" |

## Order (Rust)

1. Site skeleton: Starlight, i18n en/uk, theme, Pages deployment, link check,
   llms.txt, the Agent Skill with its install page, Introduction, Quick start, Choosing an API, the personal guides for what is
   merged (rates, jars, statements, client info), Errors and retries, Rate limits, Money.
2. Endpoint map generator (Rust side), then the Go side joins.
3. A guide page becomes part of each later crate issue's acceptance criteria: a crate
   is not done until its guides exist in English (Ukrainian may follow).
4. #15 is reduced to the facade and examples; its `monobank::guide` modules and
   hand-written `llms.txt` are replaced by the site.

Go: the same steps, with the theme copied from the Rust site after step 1.

## Decisions for the maintainer

- Guides as part of each crate's acceptance criteria (step 3), or as separate issues.
- #15 changed as in step 4.
- Address: decided 2026-12-16, one host with a path per SDK (see the last section).

## What changed while building step 1 (2026-12-16)

Facts that turned out different from the plan; the decisions above are otherwise as written.

- **Examples live in `crates/monobank/examples/`**, written against the facade as users
  write them (`use monobank::personal::...`), with `[[example]] required-features` entries
  so a build without the feature skips them. Cargo compiles them with the existing CI jobs.
- **Deployment is off until 0.1.0** (maintainer, 2026-12-16). `site.yml` builds and checks
  on pull requests and on pushes to `main`; its `deploy` job runs only when the repository
  variable `DEPLOY_SITE` is `true`. Turn on deployment at 0.1.0: set the variable and set
  Pages' source to "GitHub Actions".
- **Pages are written as for 0.1.0** (maintainer, 2026-12-16): installation is
  `cargo add monobank`, and there is no "not yet published" wording anywhere.
- **No remark plugin.** Astro 7 renders Markdown with its own processor, which does not
  take remark plugins without an extra package, so a page includes code with the
  `<Example example="crate/file#region" />` component (`site/src/components/Example.astro`,
  `site/lib/regions.mjs`). Pages that include code are `.mdx`.
- **Links in content are absolute with the base** (`/rust/en/...`), because the link
  validator checks them against the built pages (`errorOnInconsistentLocale`) and refuses
  relative ones. Pages that both sites have (`rust-and-go`, the home page) build their links
  from `sites.mjs` in JSX instead.
- **`counterpart`**: a page names its Go twin in front matter (`counterpart: guides/personal/rates`);
  the Rust | Go switch links to the same path on the Go site, or to its home page if there is
  no `counterpart`. The Go site must use the same slugs.
- **`llms*.txt` carry the English pages only** (maintainer, 2026-12-16), written by
  `site/scripts/build-llms.mjs` from the page sources. The `starlight-llms-txt` plugin cannot
  do this once Ukrainian is the default language (it takes the default language's pages), and
  its text called the pages "the official documentation"; the script is about 130 lines, drops
  the plugin from the lock file and says the pages are not the bank's documentation.
- **The pictures are copied from `assets/brand/` at build time** by `site/scripts/prepare.mjs`.
  The link previews are four committed PNGs rendered by `npm run make-og` with headless
  Chrome: `og-rust.png` and `og-go.png` (the courier with its signal and motion lines; the
  site uses `og-<sites.current>.png`) and `og-pair-uk.png`, `og-pair-en.png` for the "Rust and
  Go" page (the passing picture, the same on both sites). No `sharp`.
- **Search** (maintainer, 2026-12-16): each page has its own search-minded title and
  description, the home pages have JSON-LD, `og:locale` is `en_US`/`uk_UA`, and
  `site/theme/route-data.ts` adds the language-dependent tags and an optional
  `google-site-verification` from the repository variable `GOOGLE_SITE_VERIFICATION`.
  `robots.txt` is served at the host root by the edge Worker and lists both sitemaps; the
  sitemap is also submitted in Search Console. See ARCHITECTURE.md, "Search and link
  previews".
- **Ukrainian is the default language** (maintainer, 2026-12-16): the site root is Ukrainian
  (Starlight's `root` locale), English is under `en/`. The READMEs follow: `README.md` is
  Ukrainian and `README.en.md` English, in the root and in every crate, each with a language
  line. Rustdoc, `llms.txt`, the skill, `AGENTS.md` and `ARCHITECTURE.md` stay English (docs.rs
  has one language; assistants read English best). ARCHITECTURE.md, "Languages".
- **Address** (maintainer, 2026-12-16): one host, `https://monobank.ishawyha.dev`, the Rust
  site under `/rust/` and the Go site under `/go/`. A Cloudflare Worker on the host (a
  separate change) serves a shared hub page and `robots.txt` at `/` and proxies `/rust/*` and
  `/go/*` to the GitHub Pages builds of the two repositories, so the pages work only behind
  it. The addresses are in `site/theme/sites.mjs`; the Go repository copies the folder and
  changes only `current`. The shared "Rust and Go" page and its link-preview picture are the
  same on both sites; since 2026-12-17 it presents the two SDKs as equals, and
  `<Only site="...">` only puts the current site first in the list.
- **Short alias** (maintainer, 2026-12-17): `mono.ishawyha.dev` is a second custom domain of
  the same Worker. Every request there, whatever the method, gets a 301 to the same path and
  query on `https://monobank.ishawyha.dev` (`robots.txt` and `llms.txt` included); nothing is
  served on the alias, so search engines see one site. The Worker is `edge/`
  (`edge/README.md`); it is deployed by hand with wrangler.
- **The skill is checked by `scripts/check-skill.mjs`** and packed as `monobank-skill.zip` by
  the site build.
- **No plate behind the pictures** (maintainer, 2026-12-17): the site uses the bare variants
  of `assets/brand/` (black card on the light theme, white card on the dark one) for the
  logo, the home page and the "Rust and Go" page; the favicon is the bare courier cut to a
  square, with a white card when the browser is dark. See ARCHITECTURE.md, "Site and Agent
  Skill".
- **Sidebar** (2026-12-17): Start, Personal API, In production (errors, limits, money), AI
  assistants, Rust and Go, About: the order in which people use the SDK. The group the plan
  calls "Recommended solutions" is labelled "In production" / «Для продакшну».
- **Guides start from a program**: each names its file in `crates/monobank/examples/` and the
  command that runs it, then explains it in parts. The jar payment guide's example,
  `jar_payments`, has tests of its order logic (`test = true`).
