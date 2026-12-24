- `monobank-business`: a public `calls` module holds every endpoint as a `Call` (the request
  and the step that reads its answer, without I/O), for a front-end of your own;
  `calls::StatementPager` walks a statement of any length without I/O. The async client
  runs the same calls and keeps its signatures; `statement_stream` runs the pager (#168).
