- **Changed behaviour:** once the bank's status is known, it is told although the body of the
  answer broke off or timed out: an error status is `Error::Api` (it was `Error::Transport`).
- **Changed behaviour:** when the bank refuses with a success status, that is, sends an
  `errCode` that is not empty, the call is `Error::Api` with that status, in every API,
  whatever stands beside the code. It was a success with empty fields, or `Error::Decode`: an
  access status with an `errCode` in it is an error, and so is a refused POS refund. An
  acquiring invoice, and the answer to an acquiring call that makes something or moves money,
  with data and an `errCode` of its own (why the payment failed) is read as before. For a call that returns nothing (a delete, a
  cancel, a webhook setting) any other body is a success.
- New `Call::with_code_in_data`, for a call of your own whose answer has an `errCode` beside
  its data.
- Blocking client: a connection reset in the middle of an answer that has no length, or TLS
  closed without its goodbye, is an error, as in the async client. It was taken for the end
  of the answer. On Windows with `native-tls` both clients still take TLS closed so for the
  end of an answer without a length.
- New `Call::empty` makes a call that reads no answer. If the body of its success breaks off
  before a complete JSON value came, it is an error all the same: what is lost may be a refusal.
- **Changed behaviour:** when a call that changes something was answered with success and the
  body was lost, `TransportError::is_timeout()` is false, and the error's text names the
  status and says that the action may have been done. If what came is a complete JSON
  answer, the call succeeds, or is `Error::Api` if it is a refusal (`errCode`).
- The error of a call that changes something also says that the action may have been done when
  no answer came at all: the connection broke, or the time ran out, after the request may have
  been sent. A refused connection says nothing of the kind.
- An HTTP 429 to a call that changes something is a refusal: the bank did not carry the
  request out, and the error does not say that the action may have been done. It does if an
  earlier attempt of the same call may have reached the bank, for any last 4xx.
- **Changed behaviour:** `TransportError::is_connect()` is false if an earlier attempt of a
  call that changes something may have reached the bank, although the last one could not
  connect.
- **Changed behaviour:** a read (`GET`, `HEAD`) whose answer broke off is repeated by the
  usual rule. A call that changes something never is.
- New `max_response_size(bytes)` on the builder of every client: the largest successful
  answer read, 8 MiB by default.
- **Changed behaviour:** the blocking client does not connect directly any more when the
  environment names a SOCKS proxy for the base URL, which it cannot use: `build` fails with
  `Error::InvalidRequest`, and a client made with `new` fails its calls so. Set an `http` or
  `https` proxy on the builder, or add the host to `NO_PROXY`.
- **Changed behaviour:** a base URL on this machine is called directly, past the
  environment's proxies, as in the Go SDK.
- A base URL with port 0 or an empty user part (`https://@host`) is refused, as in the Go SDK.
- `IntervalLimiter`: a call dropped while it waits gives its place up, so the calls behind it
  do not wait for it; the interval is counted from when a call really went; a call no longer
  walks over all keys.
- **Changed behaviour:** a `Retry-After` of 0 or in the past waits 50 ms; a number of any
  length is a long wait, not a missing one; `ApiError::retry_after()` is at most 24 hours; the
  RFC 850 and asctime forms of a date are read.
- Blocking client: a host name that does not resolve and a refused or unreachable host are
  `TransportError::is_connect()`, and are retried for every method, as in the async client.
- The `blocking` feature takes ureq 3.6 only (`~3.6`): the SDK uses parts of ureq that any
  minor may change, so a new one comes with a release of the SDK. A program that needs a
  newer ureq 3 in the same tree waits for that release.
- **Changed behaviour:** `build` refuses a token that is blank or has whitespace at an end
  (acquiring, business, personal); a client made with `new` reports it from the first call.
  The bank answers 403 with no hint.
- The text of `ApiError` ends with the `Trace-Id` when the bank sent one.
- A byte sequence that is not UTF-8, or an unpaired surrogate escape, in a JSON answer is
  read as U+FFFD instead of failing the whole answer; in an error too, which keeps its code
  and description.
- Reports of undocumented behaviour name the `user-agent` and `max-response-size` settings
  among the options set (never their values).
