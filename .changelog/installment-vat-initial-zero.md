- `monobank-installment` sends a VAT (`nds`, order and return) and an initial payment
  (`ext_initial_sum`) of 0 UAH instead of refusing them: the spec gives these fields no
  minimum. A negative amount or another currency is still refused.
