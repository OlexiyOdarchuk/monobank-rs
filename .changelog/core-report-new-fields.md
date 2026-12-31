- With `autoreport`, fields the SDK does not know are looked for again at most once an
  hour, not once per process, so a long-running service notices a field added later.
- A new field that is `null` is not reported.
- An answer that breaks off gives no report of undocumented behaviour.
- A hidden field is always shown as a string.
- An enum value of white space only is not reported, as an empty one is not.
- A report of a `ccy` that acquiring cannot read says an integer was expected. A `ccy` of
  0, `null` or blank where the call needs one, and a blank id, status or link, are named
  as missing in the warning. The `UnparsedEvent` reason names a `null` or blank `ccy` and
  a blank field of the other crates as `missing`.
- An answer with the bank's `errCode` that lacks a field gives the error without a
  warning of undocumented behaviour.
- The walk over the charges of a subscription (`subscription_payments_stream`) tells a
  charge by the instant of its `chargedAt`: one written two ways is given once, and one
  whose time is no instant is given every time it comes.
- `errCode` and `errText` at the top of an answer or webhook are not reported as new
  fields, and one answer reports at most 4 new fields; an answer too large to look at
  does not use up the hourly look.
