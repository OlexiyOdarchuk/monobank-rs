---
title: Choosing an API
description: "Which of the bank's APIs fits your task, what each one needs from the bank, and which crate has it."
sidebar:
  order: 3
counterpart: start/choosing-an-api
---

monobank has several APIs, for different people with different agreements. Pick by what
you want to do, then by what the bank gives you.

| You want to… | Use | You need from the bank |
|---|---|---|
| Show exchange rates, convert amounts | `PublicClient` in `monobank-personal` | Nothing |
| Show a jar's balance and goal on a page | `jar::JarClient` in `monobank-personal` | Nothing: the jar's share link |
| Read your own accounts, balances and statements | `Client` in `monobank-personal` | A personal token from <https://api.monobank.ua/> |
| Get your own transactions pushed to a URL | `Client::set_webhook` in `monobank-personal` | The same token, and an `https` address the bank can reach |
| Accept card payments in a shop or on a site: invoices, refunds, holds, receipts | `monobank-acquiring` | An acquiring agreement; a merchant token (a test token is in the merchant portal) |
| Build a service that works with many monobank customers' accounts, with their consent | `monobank-corporate` | Registration with the bank; a signing key of your own |
| Work with a business account (a legal entity): payments, statements, payroll | `monobank-business` | A corp-api token |
| Offer installments (Покупка частинами) | `monobank-installment` | A store id and its secret |
| Build a PSD2 service as a licensed third party | `monobank-openbanking` | A qualified certificate (QWAC); mTLS |

## A few rules of thumb

- **Rates and jars need no agreement.** Start there.
- **The personal API is for one person: you.** A token reads only the accounts of the
  person who made it. It is not for a service that serves other people; that is the
  providers API (`monobank-corporate`), which needs an agreement with the bank.
- **Acquiring is for money you receive as a seller.** The personal API shows what
  arrived on your card, but it is not a payment API: it creates no invoices and has no
  refunds.
- **Jars are an unofficial endpoint.** The bank has not published the jar endpoints in
  its specs. The SDK reads them, and they can change without notice. See
  [Jar progress](/monobank-rs/en/guides/personal/jars/).
- **Use the crate of the API you need.** Each crate re-exports the types you meet in its
  calls (`Money`, `Currency`, `Error`). The `monobank` crate gathers them behind features
  when one program uses several APIs.

Each API signs its requests differently: a token header (personal, acquiring,
corp-api), an ECDSA signature (providers), an HMAC (installments), a client certificate
(Open Banking). The SDK does that part. What the bank requires of you is in the right
column.
