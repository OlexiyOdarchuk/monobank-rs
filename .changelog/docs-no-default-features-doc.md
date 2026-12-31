- Docs: `cargo doc` of `monobank-core`, `monobank-personal` and `monobank-business` no
  longer warns about broken links when a feature is off; a link to an item that needs a
  feature goes to the docs built with every feature. CI now builds each crate's docs
  with no features and with its defaults.
