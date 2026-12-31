### Changed

- `subscriptions_stream` and `subscription_payments_stream` of acquiring: a list that gets
  shorter while it is read ends the stream at its last page instead of failing it, and so does
  an empty page with `totalPages: 0`, whatever its `currentPage`. `totalPages: 0` beside rows
  counts as absent.
- They fail when rows come with the number of a page past the last one by `totalPages`, as the
  pages after them would be lost, and after ten pages in a row without a new row while the bank promises more. Equal
  pages fail the stream only if the bank does not number them, so equal charges without a date
  are all given.
