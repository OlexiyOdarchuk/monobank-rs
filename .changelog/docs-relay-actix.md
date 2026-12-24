- Documentation: the relay page shows a worker that pulls its events with a cursor
  (`examples/relay_pull.rs`, the cursor rules and the step after each answer tested) and
  the statement calls, one per followed account, that catch up after a loss; a new page, "In a web app (axum, actix-web)", shows a client in the
  app's state, the receivers and the relay's API mounted on both frameworks, the
  timeouts and the shutdown order (`examples/web_axum.rs`, `examples/web_actix.rs`). The
  skill's webhook reference names them.
