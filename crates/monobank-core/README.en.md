# monobank-core

[🇺🇦 Українська](README.md) · 🇬🇧 English

HTTP transport, errors, authentication, retries, rate limits and webhook building blocks of the monobank SDK.

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
