### Changed

- A signed webhook body in which an object has a key twice, at any depth, is no event in any
  receiver, also when the SDK does not read that key: it reaches the handler as `Unparsed`
  (installment: 400). So far only acquiring did this; business let a repeated `version` through.
  `personal::webhook::parse` and `installment::parse_callback` refuse such a body too.

### Fixed

- The personal and corporate receivers no longer set an unreadable event aside as too old by
  `data.time` when `statementItem` or its `time` came twice: its age is not known.
- The acquiring receiver reads an invoice with a number out of range or very deep nesting in a
  field the SDK does not read, outside `paymentInfo`.
