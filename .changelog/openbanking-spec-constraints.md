- Open Banking: more request values are checked against the spec before sending, with
  `InvalidRequest` and nothing sent:
  - `TPP-Redirect-URI` is checked as the text that is sent, not as the URL parser reads
    it. A byte past ASCII is refused (percent-encode the path and use punycode for the
    host), as are the characters RFC 3986 forbids (`"` `<` `>` `\` `^` `` ` `` `{` `|`
    `}`, and `[` `]` outside an IP literal host) and a `%` not followed by two hex digits.
    `http` and `https` need `//`, a host without `%` and at most one `@` in the authority
    (`https:///done`, `https:example.com`, `https://e%2Ecom/` and `https://a@b@c/` are
    refused). Other schemes, app redirects such as `myapp:done` included, may have no
    host.
  - An IBAN (of a consent's or payment's account, or of the PSU) must fit the spec's
    pattern `[A-Z]{2}[0-9]{2}[a-zA-Z0-9]{1,30}`.
  - `AccessRight::Unknown` in a new consent and `CreditorIdType::Unknown` in a payment are
    refused: the spec lists closed sets.
- Open Banking: the docs of `Psu` and the guide say to pass the customer's real IPv4
  address, never the server's. A customer seen only over IPv6 cannot create a consent or
  a payment until the bank answers whether it takes IPv6.
- Open Banking: in `Debug` and logs, a redirect URI with an app's own scheme shows as
  `myapp://***` (the scheme only) instead of `null/***`; http(s) still shows its origin.
