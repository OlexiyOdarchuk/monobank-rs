//! The error codes of acquiring (`errCode` in an error answer), from the table on
//! the docs' "Помилки" page, to compare with [`ApiError::code`](crate::ApiError::code).
//!
//! The list is open: the bank may send a code that is not here, and
//! [`ApiError::code`](crate::ApiError::code) gives it as is.
//!
//! A code can have more than one meaning. [`WRONG_CANCEL_AMOUNT`] is a payment already
//! refunded, and also a plain wrong amount, so it never shows that the money went back: the
//! invoice does.
//!
//! ```
//! use monobank_acquiring::invoice::{CancelStatus, Invoice};
//! use monobank_acquiring::{Error, error_code};
//!
//! /// The bank refused the refund: read the invoice (`invoice_status`) before you decide.
//! fn read_the_invoice(err: &Error) -> bool {
//!     matches!(err, Error::Api(api) if api.code() == Some(error_code::WRONG_CANCEL_AMOUNT))
//! }
//!
//! /// Whether the invoice shows the refund you sent with this `ext_ref` as made.
//! fn is_refunded(invoice: &Invoice, ext_ref: &str) -> bool {
//!     invoice.cancel_list.iter().any(|refund| {
//!         refund.ext_ref.as_deref() == Some(ext_ref) && refund.status == CancelStatus::Success
//!     })
//! }
//! # let _ = (read_the_invoice, is_refunded);
//! ```

/// 400: the request is wrong.
pub const BAD_REQUEST: &str = "BAD_REQUEST";
/// 400: the same as [`BAD_REQUEST`]; on `subscription/remove` also "this subscription
/// already has a charge".
pub const BAD_REQUEST_1001: &str = "1001";
/// 400: a field of `merchantPaymInfo` is wrong.
pub const INVALID_MERCHANT_PAYM_INFO: &str = "INVALID_MERCHANT_PAYM_INFO";
/// 400: the amount on a QR cash desk is being paid and cannot be reset.
pub const ORDER_IN_PROGRESS: &str = "ORDER_IN_PROGRESS";
/// 400: a hold was paid but not finalized yet.
pub const HOLD_INVOICE_NOT_FINALIZED: &str = "HOLD_INVOICE_NOT_FINALIZED";
/// 400: a refund of a wrong amount, or of a payment already refunded. Not a proof of a
/// refund: read the invoice's [`cancel_list`](crate::invoice::Invoice::cancel_list).
pub const WRONG_CANCEL_AMOUNT: &str = "WRONG_CANCEL_AMOUNT";
/// 400: the card token was not found.
pub const TOKEN_NOT_FOUND: &str = "TOKEN_NOT_FOUND";
/// 403: the token (`X-Token`) is wrong.
pub const FORBIDDEN: &str = "FORBIDDEN";
/// 404: nothing was found by a field of the request.
///
/// [`ApiError::is_not_found`](crate::ApiError::is_not_found) goes by the status 404 alone:
/// a code without it, in a 400 or in a 200 answer, is not taken for "does not exist", since
/// the docs give these two codes only with 404. Compare
/// [`ApiError::code`](crate::ApiError::code) with this one and [`NOT_FOUND_1004`] if you
/// want to count those too.
pub const NOT_FOUND: &str = "NOT_FOUND";
/// 404: the same as [`NOT_FOUND`].
pub const NOT_FOUND_1004: &str = "1004";
/// 405: a wrong HTTP method.
pub const METHOD_NOT_ALLOWED: &str = "METHOD_NOT_ALLOWED";
/// 429: too many requests ([`ApiError::is_rate_limited`](crate::ApiError::is_rate_limited)).
pub const TOO_MANY_REQUESTS: &str = "TMR";
/// 500: an unexpected failure at the bank.
pub const INTERNAL_ERROR: &str = "INTERNAL_ERROR";
/// 500: this payment cannot be refunded.
pub const CANCEL_NOT_AVAILABLE: &str = "CANCEL_NOT_AVAILABLE";
/// A Google Pay token could not be decrypted (the Google Pay guide, with no HTTP
/// status; Google's test tokens give it).
pub const EXTERNAL_ERROR: &str = "EXTERNAL_ERROR";
