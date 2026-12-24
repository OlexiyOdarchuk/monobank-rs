- `Debug` of `monobank_personal::jar::Jar` and `JarPage` (the public jar reads) hides the
  title (`title`, `name`) and the description, the owner's own text, as the private
  `client_info::Jar` does; for the description it shows only whether there is one. Ids
  and amounts are still shown.
