- The workspace no longer turns on default features of `jiff` and `serde_json`; each crate
  asks for what it uses, so a crate can later build without `std`. Default builds are unchanged.
