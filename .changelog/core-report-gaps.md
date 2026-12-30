- Reports of undocumented behaviour: `JarClient::by_short_id` answers are now checked;
  an answer that a call turns into an error other than a decode error is not. The
  providers API's `client_info` and `mono_id` are each checked, without taking the
  other's documented fields for new ones, and an access end that is not a time
  (`AccessEnd::Unknown`) is reported, without its text.
- `jar::JarClient::builder()` no longer holds back the reports of `by_short_id` as if the
  address of `send.monobank.ua` had been changed.
