- Every API client builder has `user_agent(app)` (monobank-core's blocking transport
  builder too): the `User-Agent` becomes
  `<app> monobank-rs/<version>` (for example `myshop/2.1 monobank-rs/1.0.0`), so the
  bank can tell your application's calls apart. Spaces and tabs around the value are
  dropped; `build` refuses an empty value or one with anything but visible ASCII and
  spaces (a tab inside, a line break or other control character, any non-ASCII
  character), without quoting it. By default the header is `monobank-rs/<version>` as
  before; a `User-Agent` set on one request still wins, and reports of undocumented
  behaviour keep the SDK's own.
