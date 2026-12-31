- Reports of undocumented behaviour: `JarClient::by_long_id` is in the shared list of
  endpoints, so its reports can be sent. An unreadable `GrantInfo::granted_at` is now
  reported, without its text, and a number in place of a time is reported as a number.
  A 400 in a known error format from an endpoint whose spec lists no 4xx is no longer
  reported.
- Reports of undocumented behaviour: an unexpected status is now noticed on the acquiring
  endpoints only the docs portal documents (subscriptions, the split receivers, POS
  cancel, T2P, monopay keys).
- Reports of undocumented behaviour: an empty enum value is no longer reported, one
  answer or delivery reports at most 4 unknown values not reported before, and the
  warning with `autoreport` says the report may be sent, within its limits.
- Reports of undocumented behaviour say nothing about the value of a `gender` or
  `documentType` inside a map either: these fields describe a person, so nothing about
  their value is reported.
- In reports a hidden field (`gender`, `documentType`) always shows as a string.
- A behaviour already reported no longer costs building the report's shape and text again
  for every answer.
- A body that does not decode and in which no field can be named is read for a report at
  most once a minute, not for every answer.
