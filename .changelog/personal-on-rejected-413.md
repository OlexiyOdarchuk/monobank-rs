- Personal (and corporate): `Receiver::into_router` now gives a body over
  `max_body_bytes` (413, answered "body too large") and a panic outside the handler, in a
  deduper for one (500), to `on_rejected`, as the acquiring and installment routers do.
