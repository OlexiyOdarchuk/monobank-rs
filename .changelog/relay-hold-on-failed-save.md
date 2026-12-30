- Webhook relay: while a key's revocation or a target's removal is being saved to the
  state file, the key's targets and mailbox (or the removed target) keep queueing but
  send and hand out nothing. If the save fails, the change is undone and what came
  meanwhile is delivered, so a failed save no longer loses events without a gap. A new
  pull of a key being revoked is refused at once; a waiting one gets `403` once the
  revocation is saved, and goes on if the save fails. A target whose URL is replaced
  gets events until the new URL is saved (#352).
