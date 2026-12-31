//! Every endpoint of this crate as a [`Call`]: the request to send and the step that
//! reads its answer, without I/O.
//!
//! [`Client`](crate::LinkClient) runs these same calls; a front-end of your own (a
//! blocking HTTP client, a device) can run them too. It sends [`Call::request`] to the
//! [`Environment`](crate::Environment)'s host, signed as the API wants (the
//! `store-id` header, and `signature`: base64 of the HMAC-SHA256 of the exact body
//! bytes with the store's secret), repeats it as [`RetryPolicy`](crate::RetryPolicy)
//! decides, and hands the last answer to [`Call::finish`]. After an attempt that may have
//! reached the bank (a timeout, a broken answer, a 5xx), the answer to a repeat goes to
//! [`Call::finish_repeated`] instead.
//!
//! ```
//! use monobank_installment::{OrderId, calls};
//!
//! # fn main() -> monobank_installment::Result<()> {
//! let call = calls::order_state(&OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"))?;
//! assert_eq!(call.request().route(), "/api/order/state");
//! assert_eq!(
//!     call.request().body_bytes(),
//!     Some(br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#.as_slice())
//! );
//! # Ok(())
//! # }
//! ```

pub use monobank_core::Call;

pub use crate::guarantee::guarantee_calls::*;
pub use crate::guarantee::pdf_calls::guarantee_letter_pdf;
pub use crate::order::order_calls::*;
pub use crate::qr::qr_calls::*;
pub use crate::report::report_calls::*;
pub use crate::validate::validate_calls::*;
