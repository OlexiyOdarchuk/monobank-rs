# Contributing to monobank-rs

monobank-rs is an unofficial async Rust SDK for the public monobank APIs. The
[README](README.en.md) says what it covers; [ARCHITECTURE.md](ARCHITECTURE.md) says how the
code is built and why. AI agents also read [AGENTS.md](AGENTS.md), the short version of
this file.

Report a security problem privately, as [SECURITY.md](SECURITY.md) says, not in an issue.

## The one rule: understand your change

Whoever opens a pull request must understand what they changed. This matters more than
the size of the change, the tools used or how fast it was done.

AI tools (assistants, code generators, agents, review bots) are welcome, on these
conditions:

1. **Say how you used them.** The pull request names the tool and what it did ("wrote
   the first version of the statement stream", "suggested test cases", or "none").
2. **Understand every line.** You can say what each changed line does and why it is
   there rather than some other way. "The tool wrote it" is not an answer.
3. **Check it yourself.** You ran the checks below and saw the behaviour in a test that
   fails without your change. A tool saying it works is not a check.
4. **Explain it in your own words.** A tool may help with wording, not with the
   understanding.
5. **You answer for the licence.** If a tool reproduces someone else's code, the fault
   is the author's.

If an agent wrote the code, say whether a *separate* agent or session reviewed it: the
same agent rereading its own work, or a fork of it, is not an independent review. An
agent's review adds to your own check; it does not replace it.

## Why the rules in AGENTS.md

- **No panics in library code.** A panic in an SDK takes down the caller's service,
  often a payment flow. Errors are values.
- **Spec first.** The SDK follows monobank's published specs. Exact names are copied
  from them; where the spec is wrong or silent, the code says what was observed and
  where.
- **The Go SDK is a witness, not a source to copy.** It shows what the API really does,
  and it also has bugs. A bug found in the code you port is fixed in Rust and named in
  the pull request, so the Go SDK can be fixed too. A bug that leaks secrets or personal
  data, or lets a forged request through, is reported privately (the Go SDK's
  SECURITY.md), not in the pull request.
- **Unknown values do not fail.** Banks add statuses and fields. A new value must reach
  the caller as `Unknown(..)`, not as a decode error at 3 a.m.
- **Nothing private in logs.** Tokens, bodies, query strings, names and IBANs never reach
  `tracing`; logs end up in places with weaker access rules than the bank account.
- **Tests before code for pure logic.** Parsers, validation, money and time rules are
  functions: the same input always gives the same output. A test written after the code
  tends to copy the code's own misreading of the spec and pass anyway, so the expected
  values come from the spec, the docs or the maths first, then the code.
- **Few dependencies.** Each one is code we trust with money and tokens. A dependency
  stays only if it is worth more than the lines it replaces (ARCHITECTURE.md lists why
  each is here).

## Taking an issue

Pick one without an assignee, without an open pull request that says `Fixes #N`, and
without the `blocked` label. `blocked` means the issue builds on others that are not done
yet (they are listed under "Blocked by" on the issue): code written before them does not
fit and cannot be merged. The label goes away by itself when they close.
`good first issue` and `help wanted` are good starts; [plans/roadmap.md](plans/roadmap.md)
shows the order. Comment on the issue that you take it and roughly how long you need; a
maintainer assigns it. Issues labelled `needs decision` wait for the maintainer: propose
your option in the issue with a short why. `feedback wanted` issues collect votes (a 👍 on
the issue) before anyone starts.

## Checks

The commands are in [AGENTS.md](AGENTS.md#commands); CI runs the same, and also spell-checks
the text with [typos](https://github.com/crate-ci/typos) (run `typos` before you push if you
changed docs or comments; `_typos.toml` holds the exceptions). Live tests against the real
API are `#[ignore]` and need your own token:

```sh
MONO_TOKEN=... cargo test -p monobank-personal -- --ignored
```

Never commit a token. `.env` is git-ignored.

If you change a workflow or `.github/dependabot.yml`, CI audits it with
[zizmor](https://docs.zizmor.sh); run `uvx zizmor .` first to see the findings (the
details are in [AGENTS.md](AGENTS.md#commands)).

If you change a parser (a webhook or callback body, a relay request, the reading of an
answer), run its fuzz target for a minute; CI runs each target for 30 seconds on such a
pull request. The command and what to do with a crash are in
[AGENTS.md](AGENTS.md#commands).

## Changelog and review

Write one short Markdown list item in `.changelog/<pr-or-branch>.md` per pull request.
Use the number or replace slashes in the branch name with hyphens. Explain the impact
for users or maintainers and any migration step. The release pull request collects the
fragments in `CHANGELOG.md` ([release guide](RELEASING.md)). Use the
[review checklist](REVIEW.md) for independent review.

## Pull request description

The template has these headings: **What changed**, **Why**, **How it was tested**, **AI
tools**, **What I am unsure about**. Start with "Fixes #N". Keep it to a few hundred
words: a reviewer reads it before the diff.

## Licence

By contributing you agree that your contribution is licensed under MIT OR Apache-2.0,
like the rest of the project.
