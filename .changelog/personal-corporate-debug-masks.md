- `Debug` of `monobank_personal::client_info::Jar` hides `title` and `description`, the
  owner's own text, as a statement row hides its description and comment; corporate's
  client info reuses this type. `Debug` of `monobank_corporate::ClientInfo` hides
  `is_adult`, as the personal `ClientInfo` does.
