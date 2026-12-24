- Webhook relay: while a key's revocation or a target's removal is being saved to the
  state file, the key's targets and mailbox (or the removed target) keep queueing but
  send nothing and answer no pull; a pull waiting on the key is refused at once. If the
  save fails, the change is undone and what came meanwhile is delivered, so a failed save
  no longer loses events without a gap (#352).
