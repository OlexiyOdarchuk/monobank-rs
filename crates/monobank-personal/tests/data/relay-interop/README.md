# Files for tests of two SDKs

monobank-rs and go-monobank-sdk both implement the webhook relay (protocol `relay/1`,
`plans/webhook-relay.md`). These files were written by a relay, so that the tests of either
SDK can check that it reads what the other one writes. Each SDK has a directory:

| Directory | Written by |
|---|---|
| `go/` | go-monobank-sdk, commit `5d237466`; a copy of its `webhook/relay/testdata/interop/go` |
| `rust/` | monobank-rs, the branch of #458; go-monobank-sdk keeps a copy |

Everything in them is made up: the ids, the names, the events, the `example.com` addresses.
The keys were made for these files only. No private key and no relay key is stored, only the
public key and the SHA-256 digests that the formats hold.

## `state.json`

The relay's state file, exactly as the relay wrote it. The times are in January 2000.

- Keys: with every field set (a scope with every filter field, 3 targets, used, and the
  latest `expiresAt`); with nothing set; one that pulled events; one that expired in 2000,
  which a relay drops at start together with its target. The latest `expiresAt` in `go/` is
  253402300799, from before the maximum was 253402207200, so it is read as the maximum.
- Targets: of keys, of the account token and the admin with a slot and without one, adopted;
  two paused, one with a last success, one that is failing; one target for each filter field.
  A target set in code (`static`) was there too, and is never in the file.

In a target `slot` is left out when it is false, and in a filter each field that is not set.
Every other field is always written, `null` where a time is not set.

To load all of it without a target being held back, use an admin secret, an account check and
an ingress address other than the targets', such as `https://relay.example.com/mono/hook`.

## `deliveries.json`

Requests as a target got them, and the answer to a pull. Bodies are base64 of the exact
bytes. `publicKey` is in the form of `serverPubKey` of the bank's `/bank/sync` (base64 of the
uncompressed secp256k1 point), and `X-Sign` is the ECDSA signature of the body's SHA-256, `r`
and `s` in 32 bytes each.

- `deliveries`: `one relay` has `X-Mono-Relay-Hops: 1`; `two relays` passed two of them, one
  behind the other, and has `2`; the third has a fractional amount, so neither SDK reads it as
  an event (`parses` is false), but it is signed and relayed all the same.
- `pulled`: the answer of `GET /relay/v1/events/next` with the event of `one relay`.

The events are old by now: set the receiver's limit of an event's age high, or turn it off.

## Writing them again

A file here stands for what a released or merged version writes, so do not write over it when
the format changes: add a new file next to it. To write both into a directory:

```sh
RELAY_INTEROP_OUT=/some/directory cargo test -p monobank-personal --all-features write_interop -- --ignored
```

`src/webhook/relay/api/tests/interop.rs` and `tests/relay_interop.rs` have the code. The ids
and keys differ in every run.
