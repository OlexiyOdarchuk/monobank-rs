# Documentation site

Status: draft for the maintainer, 2026-12-16.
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
  token from the merchant portal), first call in five minutes.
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

- Rust: files under `examples/` (and the facade crate's doctests); the site pulls named
  regions out of them at build time (`// region: name` … `// endregion`). A page cannot
  show code that does not build.
- Go: `Example*` functions and files under `examples/`, pulled in the same way.
- Short snippets inline are allowed only where nothing can go wrong (one call).

## Generated parts

- **Endpoint map**: Rust's side comes from the `#[doc(alias = "<wire path>")]` every API
  call already carries (rustdoc JSON, nightly, or a small source scan); Go's side from
  its own marker. A script writes one JSON file per repository; each site reads both, so
  both maps show both languages. A missing entry in either is a CI warning.
- **llms.txt**: `llms.txt`, `llms-full.txt` and `llms-small.txt` built from the site
  (starlight-llms-txt), so assistants read the guides as text. Replaces the hand-written
  `llms.txt` in #15.

## Technology

- **Starlight** (Astro): static pages with next to no JavaScript, built-in full-text
  search (Pagefind, runs in the browser, no service), built-in i18n, dark mode, good
  accessibility, Markdown/MDX content. VitePress is the choice for Vue teams and Fumadocs
  for Next.js apps; neither fits better here.
- Plugins: `starlight-links-validator` (broken internal links fail the build),
  `starlight-llms-txt`. Nothing else without a line in this note saying why.
- Location: `site/` in each repository, with its own `package.json` and lock file; Node
  version pinned. The Rust workspace does not depend on it.
- Deployment: GitHub Actions builds on every pull request touching `site/`, `examples/`
  or crate docs (build and link check only), and deploys to GitHub Pages from `main`.
  Addresses: `https://olexiyodarchuk.github.io/monobank-rs/` and
  `https://olexiyodarchuk.github.io/go-monobank-sdk/`.

## Languages

English and Ukrainian from the start, through Starlight's i18n:

- One content tree per language (`site/src/content/docs/en/…`, `…/uk/…`) with the same
  file names, so a page and its translation are found by path. Interface strings (menus,
  buttons, "edit this page") come from Starlight's translation files plus ours in
  `site/src/content/i18n/{en,uk}.json`; no language text inside components.
- English is the source. A page missing in Ukrainian falls back to English with
  Starlight's notice, so a guide can ship before its translation.
- Code in examples stays English (identifiers, comments); prose around it is translated.
- A small check lists pages whose translation is older than the source (by git date), so
  drift is visible; it does not fail the build.

## One look, two sites

- The same theme (colours, fonts, logo position, header) and the same section structure
  in both repositories. The theme lives in `site/theme/` (CSS custom properties plus two
  small components: the language switch and the "other language" link). The Rust
  repository is the source; the Go copy carries a comment naming the Rust commit it was
  copied from. A shared npm package is not worth it for two copies.
- Header: a switch "Rust | Go" that goes to the same page in the other site when it
  exists (a `counterpart` field in a page's front matter), else to the other site's home.
- Every guide that exists in both links to its twin; the endpoint map links both ways.

## Icon and look

One composition for both, with a story: the Rust crab and the Go gopher (each under its
own licence: Ferris CC0; the Go gopher CC BY 3.0 by Renée French, credited on the site)
with a black payment card that says "mono". The word is set in our own type, not the
bank's logotype; no monobank logo, cat or other trademark artwork, because the SDK is
unofficial. Concepts are drawn locally for the maintainer to choose; the chosen one gives
the favicon, the header logo and the social preview image for both sites.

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
   llms.txt, Introduction, Quick start, Choosing an API, the personal guides for what is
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
- Address: the default `github.io` paths, or a custom domain later.
