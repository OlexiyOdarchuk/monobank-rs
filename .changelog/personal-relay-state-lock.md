### Added

- Relay: one process per state file. The relay holds a lock on `<state file>.lock` while it
  uses the state file, because each process saves its own copy, so changes made in one are
  lost. `ReceiverBuilder::build_async` waits up to 30 s for another relay to stop, then
  returns the new `Error::StateFileInUse`; `build` returns it at once. An update whose new
  process must be ready before the old one stops cannot work with a state file: stop the old
  one first (in Kubernetes, the `Recreate` strategy).

### Changed

- Relay: with a `RelayApi::state_file`, `ReceiverBuilder::build` fails at once while another
  process still has the state file, and when the file's directory does not exist. Use
  `build_async` where a restart may start the new process before the old one has stopped.

### Fixed

- Relay: a receiver dropped without `shutdown` lets its idle target tasks end, instead of
  keeping them until the runtime stops.
