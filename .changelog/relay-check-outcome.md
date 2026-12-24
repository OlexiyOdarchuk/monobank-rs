- The personal webhook relay's account-token check keeps the bank's answer when the
  client goes away during the call: the bank call runs on a task of its own, so the
  answer, the token's wait after a 429, 5xx or timeout, and the relay-wide pause count
  for the next checks, and a refusal counts as a failed credential of the client's
  address. Before, the call was cancelled with the request and the next check of a
  remembered token called the bank again at once (#223).
