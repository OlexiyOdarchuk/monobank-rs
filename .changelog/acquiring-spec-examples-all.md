- Acquiring: every answer with an example in the bank's spec now has a test that
  decodes that example and checks that the model reads all of it (no field skipped, no
  value unknown to the SDK). Tests only; nothing in the public API changes.
