- Open Banking: requests are checked against the spec's forms before sending, with
  `InvalidRequest` and nothing sent: an amount with more than 14 digits before the dot
  or more than 3 after it (`Amount::from_money`, so `CLF` amounts are refused), an
  account currency that is not three capital letters, a `TPP-Redirect-URI` that is not an
  absolute URI, and a `TPP-SCA-Approach-Preference` other than `REDIRECT` or `DECOUPLED`.
