- Reports of undocumented behaviour: `JarClient::by_long_id` is in the shared list of
  endpoints, so its reports can be sent. An unreadable `GrantInfo::granted_at` is now
  reported, without its text, and a number in place of a time is reported as a number.
  A 400 in a known error format from an endpoint whose spec lists no 4xx is no longer
  reported.
