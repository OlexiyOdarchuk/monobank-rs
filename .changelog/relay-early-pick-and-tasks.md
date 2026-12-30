- Webhook relay: an event picks its targets and mailboxes where it is queued, not before
  the account check and the relay record. An event that arrives while a target's URL is
  replaced is queued for exactly one of the two URLs; before, it could be queued for
  neither. What the old URL has queued and not sent is still dropped at the change. If
  nobody wants the event any more, its record is released, so a redelivery is relayed
  (#434).
- Webhook relay: deliveries dropped because a target was removed or paused, or its key was
  revoked or expired, are logged as one `warn` with the target's id and their number, also
  those taken from the queue just before and those whose attempt fails after it (#434).
- Webhook relay: warnings about dropped events are written with no lock held that
  deliveries need, so a slow log does not stop the relay and a `tracing` layer may
  call `Relay::targets` (#434).
- Webhook relay: the first delivery due after a key expired removes the key's targets, so
  their queues are dropped at once; before, each retry was dropped alone and nothing was
  logged. A delivery whose target no longer wants its event is logged at `debug` (#434).
- Webhook relay: the task of a removed target ends once nothing is in flight. Before, each
  removed target that had got an event kept a task and its memory until the relay stopped
  (#427).
