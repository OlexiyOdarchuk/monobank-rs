# monobank-testkit

[🇺🇦 Українська](README.md) · 🇬🇧 English

Test SDK clients without contacting the bank. Add `monobank-testkit` as a
dev-dependency. Point clients at `MockMonobank::base_url()` and use synthetic data.
The mock serves JSON fixtures, including statement pages of up to 500 items.
Signers produce deliveries for the personal, acquiring and installment receivers.

[Run the offline tests](https://monobank.ishawyha.dev/rust/en/start/testkit/).
