- Personal client payments: `StatusReceiver::receiver_type` is `Option`, so a status
  answer whose `receiver` has no `type` still decodes (the spec requires no field there).
