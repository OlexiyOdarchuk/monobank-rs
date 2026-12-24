- Docs: the hand-written Laravel for Rust webhook handlers (personal, acquiring and
  installment receivers, the Laravel guide, ARCHITECTURE.md) take the body as `Bytes`,
  whatever its `Content-Type`, so a signed body that is not JSON reaches the receiver,
  and report a 5xx with the variant's name only (`WebhookError::log_name`), so the source
  of a failed key fetch or deduper stays out of the Laravel log.
