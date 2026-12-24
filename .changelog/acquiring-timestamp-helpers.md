- Acquiring: the date fields kept as text get `*_timestamp()` helpers that read an RFC
  3339 date-time and give `None` for anything else (a plain date, no offset, empty):
  `PosRefund::{create_time,modify_time}_timestamp`, `MonopayKey::expires_at_timestamp`,
  `Subscription::{start_date,end_date,next_charge_date}_timestamp`,
  `SubscriptionListItem::{start_date,created,next_charge_date,end_date}_timestamp` and
  `SubscriptionPayment::charged_at_timestamp`. The fields stay `String`; their docs say
  what the spec v2412 shows.
