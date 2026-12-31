- `monobank-personal`: a public `calls` module holds every endpoint as a `Call` (the request
  and the step that reads its answer, without I/O), for a front-end of your own;
  `calls::StatementPager` walks a statement of any length without I/O, taking an answer
  whole or one row at a time. The async clients run the same calls and keep their
  signatures; `statement_stream` runs the pager (#164).
