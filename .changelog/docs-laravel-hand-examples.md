- Docs: the hand-written Laravel for Rust webhook handlers (personal, acquiring and
  installment receivers, the Laravel guide, ARCHITECTURE.md) take the body as `Bytes`,
  whatever its `Content-Type`, so a signed body that is not JSON reaches the receiver,
  and report a 5xx with the variant's name only (`WebhookError::log_name`), so the source
  of a failed key fetch or deduper stays out of the Laravel log.
- The hand-written Laravel routes are compiled as `monobank-laravel`'s
  `examples/{personal,acquiring,installment}_by_hand.rs`, and a test keeps the API crates'
  docs showing the same text. A panic in the handler is mapped like a handler error, so its
  message stays out of the Laravel log, and each sample route sets the body limit.
