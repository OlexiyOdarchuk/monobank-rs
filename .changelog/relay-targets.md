- Personal webhook relay: programs register targets over HTTP. The relay's API now
  answers the bank's own `POST /personal/webhook` and `GET /personal/client-info`, so any
  monobank SDK pointed at it with a relay key sets, reads and clears its webhook, and
  `/relay/v1/targets` lists, adds, pauses and deletes targets (`TargetStatus` gains `id`
  and `owner`: `TargetId`, `TargetOwner`). Targets registered over HTTP follow the
  address rules of protocol `relay/1`, checked on every connection; new `RelayApi`
  options `allow_private_targets`, `max_targets` (256) and `failure_ttl` (24 h). With a
  state file the targets are kept across restarts.
- `Relay::adopt_existing` puts the relay in front of the account's current webhook, and
  `Relay::bank_webhook_points_here` checks it is still there; errors are `AdoptError`
  (`is_unknown()` when the bank may have switched: call again; `NotSent` when the call
  was not sent at all, for example to a plain `http` ingress, and the target is removed
  again).
- Behaviour change: `relay_api` needs a rule of whose events targets get (a
  `Source::Bank`, `relay_accounts` or `relay_any_account`), or `build()` fails. After
  `Relay::shutdown`, key changes in code return `KeyError::ShuttingDown`.
