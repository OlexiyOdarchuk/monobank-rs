- Acquiring, installment, Open Banking, corporate and business: `Debug` follows one
  rule for personal data (#339). Newly hidden: names of goods (acquiring basket and
  fiscal items, installment products), MonoPay key names, the merchant's code and name
  (`MerchantDetails`, name as its first letter), installment phones (now `Phone(***)`),
  the guarantee letter's payee code, name and account, its bank officer's name and its
  signature and seal, the installment seller's name and code, the Open Banking
  certificate applicant's organisation, phone and ЄДРПОУ code and the issued
  certificate, corporate company descriptions, document names, a signer's company,
  ЄДРПОУ code and post, and business salary registry names. Card numbers show only
  their last four digits (were first six and last four). Every URL shows only its
  origin, including the bank's payment page and app links; a URL of a scheme with no
  origin (`myshop://`, `monobank://`) shows as `scheme://***` (was `null/***`).
  Corporate's `SignatureRequestId` shows only its last four characters.
