- `monobank-personal`: the crate's tests pass in builds without TLS (no default features,
  `std` alone), and CI runs them there. An HTTP client without TLS refuses an `https`
  relay target before it resolves the name, so two tests of the private-address rule now
  say what each build answers. The library is unchanged.
