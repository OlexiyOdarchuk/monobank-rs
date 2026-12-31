- With `autoreport`, fields the SDK does not know are looked for again at most once an
  hour, not once per process, so a long-running service notices a field added later.
- A new field that is `null` is not reported.
- An answer that breaks off gives no report of undocumented behaviour.
- A hidden field is always shown as a string.
- An enum value of white space only is not reported, as an empty one is not.
