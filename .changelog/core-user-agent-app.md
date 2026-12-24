- Every client builder has `user_agent(app)`: the `User-Agent` becomes
  `<app> monobank-rs/<version>` (for example `myshop/2.1 monobank-rs/1.0.0`), so the
  bank can tell your application's calls apart. `build` refuses an empty value or one
  with a line break or control character, without quoting it. By default the header is
  `monobank-rs/<version>` as before; reports of undocumented behaviour keep it.
