- The relay's `unknown field "<name>"` text escapes the same characters as the bank-error
  text: besides controls and line separators, now also invisible and direction marks
  (U+200B, U+202E, U+FEFF...) and interlinear annotations, as `\uXXXX`, a surrogate pair
  beyond the BMP. One predicate in core serves both; the set is go-monobank-sdk's too.
