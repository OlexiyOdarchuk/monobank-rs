---
title: "Which monobank API to use"
description: "Which monobank API fits your task: rates and jars, the personal API, acquiring, providers, corp-api, installments or Open Banking, and what each needs."
sidebar:
  order: 3
  label: "Choosing an API"
counterpart: start/choosing-an-api
---

monobank has several APIs, for different tasks and on different terms. Find the row with
your task first, then check what you need to get from the bank for it.

| Task | Feature and module | What you need from the bank |
|---|---|---|
| Show exchange rates, convert an amount ([guide](/rust/en/guides/personal/rates/)) | `personal`: `PublicClient` in `monobank::personal` | Nothing |
| Show on a website how much a jar has raised ([guide](/rust/en/guides/personal/jars/)) | `personal`: `jar::JarClient` in `monobank::personal` | Nothing but the jar's link |
| Take payments into a jar and confirm each by a code in the comment ([guide](/rust/en/guides/personal/jar-payments/)) | `personal`: `jar::JarPayLink` and `Client` | The jar owner's personal token |
| Read your own accounts, balance and statements ([guide](/rust/en/guides/personal/client-info/)) | `personal`: `Client` in `monobank::personal` | A personal token from <https://api.monobank.ua/> |
| Get your new transactions pushed to your own server ([guide](/rust/en/guides/personal/webhooks/)) | `personal`: `Client::set_webhook` | The same token and an `https` address reachable from the internet |
| Ask the token's owner to pay from their card ([guide](/rust/en/guides/personal/payments/)) | `personal`: `Client::create_payment` | The same token, with payments turned on |
| Take card payments in a shop or on a website: [invoices](/rust/en/guides/acquiring/accept-payment/), [refunds](/rust/en/guides/acquiring/refunds/), [holds](/rust/en/guides/acquiring/holds/), [receipts](/rust/en/guides/acquiring/receipts/) | `acquiring`: `monobank::acquiring` | An acquiring contract and a merchant token (the test token is the personal token from <https://api.monobank.ua/>, see [Testing acquiring](/rust/en/guides/acquiring/testing/)) |
| A service that works with the accounts of many monobank clients, with their consent ([guide](/rust/en/guides/corporate/client-access/)), or asks them to sign a document with monoКЕП ([guide](/rust/en/guides/corporate/signature/)) | `corporate`: `monobank::corporate` | Registration with the bank ([guide](/rust/en/guides/corporate/provider/)) and your own signing key |
| A company's business account: [statements](/rust/en/guides/business/statement/), [payments](/rust/en/guides/business/payments/), [payroll](/rust/en/guides/business/salary/), [payslips](/rust/en/guides/business/payslips/), [the payment webhook](/rust/en/guides/business/webhook/) | `business`: `monobank::business` | A corp-api token |
| Installments (Покупка частинами) on a website ([guide](/rust/en/guides/installment/order/)) or at the till by QR code ([guide](/rust/en/guides/installment/qr-cart/)) | `installment`: `monobank::installment` | A store id and its secret |
| A PSD2 service as a licensed third party: [accounts](/rust/en/guides/openbanking/accounts/), [payments](/rust/en/guides/openbanking/payment/) | `openbanking`: `monobank::openbanking` | A qualified certificate (QWAC) and mTLS |

Turn a feature on with `cargo add monobank --features <name>`; `personal` is on by default.

For an app on Laravel for Rust there is the `monobank-laravel` crate. Its features have the
same names, but none of the APIs is on by default. The package builds the clients, and
webhooks arrive as events. See
[monobank in Laravel for Rust](/rust/en/guides/laravel/monobank-laravel/).

## Getting the choice right

- **Rates and jars need no contract with the bank.** They are an easy place to start.
- **The personal API is for the token's owner only.** A token sees only the accounts of
  the person who made it. A service that works with other people's accounts uses the
  providers API (feature `corporate`), which needs a contract with the bank.
- **Selling goods or services? You need acquiring.** The personal API shows what came in
  to a card, but it does not create invoices and cannot refund. Jars are for fundraising;
  for a charity event, fair or auction they are enough, see
  [Payments into a jar](/rust/en/guides/personal/jar-payments/).
- **The jar endpoints are unofficial.** They are not in the bank's specs. The SDK uses
  them, but the bank can change them without notice. See
  [Jars](/rust/en/guides/personal/jars/).
- **Add one crate, `monobank`, and turn on the features you need.** It is built from
  smaller crates (`monobank-types`, `monobank-core` and one per API, such as
  `monobank-personal` and `monobank-acquiring`). You do not add them yourself; they are
  why the reference on docs.rs is laid out by API.

Each API authenticates its requests in its own way: a token header (personal, acquiring,
corp-api), an ECDSA signature (providers), HMAC (Покупка частинами), a client certificate
(Open Banking). The SDK does the signing; all you bring is what the right-hand column of
the table says.

## Registering as a provider

The following details are unofficial reports from the developer chat, reviewed on
2026-12-17. Confirm the current terms with the bank.

- The form «Заява про приєднання до Корпоративного API» is for the
  [providers API](https://api.monobank.ua/docs/corporate.html) (`monobank-corporate`).
  A business managing its own account uses corp-api (`monobank-business`).
- One developer reported no connection, monthly or per-request fee.
- Signing required a Ukrainian sole proprietor (ФОП) or legal entity. Foreign apps
  were waiting for a new provider agreement.
