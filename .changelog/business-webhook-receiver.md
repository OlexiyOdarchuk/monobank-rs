- `monobank-business` receives corp-api payment webhooks: `webhook::Receiver` checks the
  Bearer token, the time and the HMAC signature and drops redeliveries. A signed body the
  SDK cannot read reaches the handler as `WebhookEvent::Unparsed` instead of being lost.
