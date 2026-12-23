- `monobank-laravel`: the corp-api webhook route answers 408 for a body that does not
  arrive whole, as `Receiver::into_router` does, so the bank delivers the event again (it
  was 400).
