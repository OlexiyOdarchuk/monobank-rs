- Webhook relay: an event of an account the relay knows already is relayed however late it
  came, and does not wait for a read of client-info in progress. An event that is not
  relayed because it could not be told in time whose account it names gives one `warn`
  with the reason and without the account. No read of client-info starts when the event's
  time is over, and a read goes on when its event stops waiting. An account stays known
  when a later client-info answer leaves it out. While the relay is stopping, an event
  whose account could not be told is answered 503 instead of 200. A read of client-info is
  one request, without retries, and an answer that lists no accounts no longer marks the
  waiting events' accounts as someone else's.
- Webhook relay: `RelayApi::failure_ttl` removes a target only when, besides having no
  success for that long, at least three different events could not be delivered to it.
  A target paused during an attempt is not removed when that attempt fails.
  Before, two failures with a quiet day between them were enough. The state file's format
  does not change.
