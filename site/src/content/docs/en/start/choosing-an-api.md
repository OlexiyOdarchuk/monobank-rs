---
title: "Which monobank API to use"
description: "Which monobank API fits your task: public rates and jars, the personal API, acquiring, providers, corp-api, installments or Open Banking, and what each needs."
sidebar:
  order: 3
  label: "Choosing an API"
counterpart: start/choosing-an-api
---

monobank has several APIs, for different people with different agreements. Pick by what
you want to do, then by what the bank gives you.

| You want to… | Feature and module | You need from the bank |
|---|---|---|
| Show exchange rates, convert amounts | `personal`: `PublicClient` in `monobank::personal` | Nothing |
| Show a jar's balance and goal on a page | `personal`: `jar::JarClient` in `monobank::personal` | Nothing: the jar's share link |
| Read your own accounts, balances and statements | `personal`: `Client` in `monobank::personal` | A personal token from <https://api.monobank.ua/> |
| Get your own transactions pushed to a URL | `personal`: `Client::set_webhook` | The same token, and an `https` address the bank can reach |
| Accept card payments in a shop or on a site: invoices, refunds, holds, receipts | `acquiring`: `monobank::acquiring` | An acquiring agreement; a merchant token (a test token is in the merchant portal) |
| Build a service that works with many monobank customers' accounts, with their consent | `corporate`: `monobank::corporate` | Registration with the bank; a signing key of your own |
| Work with a business account (a legal entity): payments, statements, payroll | `business`: `monobank::business` | A corp-api token |
| Offer installments (Покупка частинами) | `installment`: `monobank::installment` | A store id and its secret |
| Build a PSD2 service as a licensed third party | `openbanking`: `monobank::openbanking` | A qualified certificate (QWAC); mTLS |

A feature is turned on with `cargo add monobank --features <name>`; `personal` is on by
default.

## Rules of thumb for choosing a monobank API

- **Rates and jars need no agreement.** Start there.
- **The personal API is for one person: you.** A token reads only the accounts of the
  person who made it. It is not for a service that serves other people; that is the
  providers API (the `corporate` feature), which needs an agreement with the bank.
- **Acquiring is for money you receive as a seller.** The personal API shows what
  arrived on your card, but it is not a payment API: it creates no invoices and has no
  refunds.
- **Jars are an unofficial endpoint.** The bank has not published the jar endpoints in
  its specs. The SDK reads them, and they can change without notice. See
  [Jar progress](/monobank-rs/en/guides/personal/jars/).
- **Add one crate, `monobank`, and turn on what you use.** It is built from smaller crates
  (`monobank-types`, `monobank-core`, and one per API, such as `monobank-personal` and
  `monobank-acquiring`). You do not add them; they are the reason the reference of each module
  on docs.rs is organised by API.

Each API signs its requests differently: a token header (personal, acquiring,
corp-api), an ECDSA signature (providers), an HMAC (installments), a client certificate
(Open Banking). The SDK does that part. What the bank requires of you is in the right
column.
