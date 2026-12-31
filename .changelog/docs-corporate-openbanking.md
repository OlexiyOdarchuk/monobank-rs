- Documentation: new guides for the providers API's company calls (apply, follow the
  application, settings, contacts, rename, webhook; `examples/corporate_provider.rs`, its
  state advice tested) and monoКЕП signing (`examples/corporate_signature.rs`), and for an
  Open Banking payment the customer confirms (`examples/openbanking_payment.rs`, a
  production payment only with `MONO_ALLOW_PAYMENT=yes-send-real-money`). "Access to a
  client" adds one statement call and revoking an access; "Consent and balances" adds
  transactions and revoking the consent (the example's consent now also asks for
  `Transactions`). New skill references: `corporate.md`, `openbanking.md`.
