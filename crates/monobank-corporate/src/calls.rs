//! Every endpoint of this crate as a [`Call`]: the request to send and the step that
//! reads its answer, without I/O.
//!
//! The async and blocking clients run these same calls; a front-end of your own (a
//! device) can run them too. It sends [`Call::request`] to `https://api.monobank.ua`,
//! signed on every attempt with [`signature_headers`] at that attempt's time, repeats
//! it as [`RetryPolicy`](crate::RetryPolicy) decides, and hands the last answer to
//! [`Call::finish`]. After an attempt that may have reached the bank (a timeout, a broken
//! answer, a 5xx), the answer to a repeat goes to [`Call::finish_repeated`] instead.
//!
//! ```
//! use monobank_corporate::calls;
//!
//! # fn main() -> monobank_corporate::Result<()> {
//! let call = calls::settings()?;
//! assert_eq!(call.request().path_and_query()?, "/personal/corp/settings");
//! # Ok(())
//! # }
//! ```
//!
//! What needs the company's key takes it as an argument ([`register`],
//! [`registration_status`], [`cancel_registration`]), and what needs a clock takes the
//! time ([`statement`] takes `now`, [`signature_headers`] the signing time), so the same
//! input always gives the same call. The statement walk is [`StatementPager`], the walk
//! over the pages of grants [`GrantsPager`].
//!
//! A provider's signing key on a device carries the same risk as a personal token, or
//! worse: it reads the data of every client who gave access, and asks clients to sign
//! documents. Keep it out of the firmware image and of git, in an encrypted partition,
//! with flash encryption and secure boot on; if the device is lost, make a new key with
//! a new application.

pub use monobank_core::Call;

pub use crate::endpoints::endpoint_calls::*;
pub use crate::endpoints::{
    StatementPager, cancel_registration, register, registration_status, statement,
};
pub use crate::grants::{GrantsAnswer, GrantsPager};

use monobank_core::{ApiRequest, Headers, Result};

use crate::Timestamp;
use crate::auth::sign_into;
use crate::key::CorporateKey;

/// The headers that sign `request` with `key` at `time`: `X-Key-Id` (left out for the
/// registration calls, as the spec lists none there), `X-Time` and `X-Sign`. Add them
/// to the request's own headers before each attempt, a repeat included: the bank
/// refuses an `X-Time` more than 10 minutes off its clock.
///
/// `X-Sign` is base64 of a DER ECDSA signature (secp256k1, deterministic per RFC 6979)
/// of SHA-256 over `X-Time` + the request's `X-Request-Id` or `X-Permissions` (when it
/// has one) + its path, without the host and the query, with no separators. The same
/// request, key and time always give the same headers. `X-Sign` is marked sensitive,
/// so the `Debug` of the headers does not show it.
///
/// # Errors
///
/// [`Error::InvalidRequest`](crate::Error::InvalidRequest): the request's path cannot
/// be built (a parameter is missing), or its `X-Request-Id` or `X-Permissions` is not
/// visible ASCII.
///
/// ```
/// use monobank_corporate::{CorporateKey, Timestamp, calls};
///
/// # fn run(key: &CorporateKey) -> Result<(), Box<dyn std::error::Error>> {
/// let call = calls::settings()?;
/// let now = Timestamp::from_second(1_797_499_417)?;
/// let headers = calls::signature_headers(key, call.request(), now)?;
/// assert_eq!(headers.get_str("x-time"), Some("1797499417"));
/// assert_eq!(headers.get_str("x-key-id"), Some(key.key_id().as_str()));
/// # Ok(())
/// # }
/// ```
#[doc(alias = "X-Sign")]
#[doc(alias = "X-Time")]
pub fn signature_headers(
    key: &CorporateKey,
    request: &ApiRequest,
    time: Timestamp,
) -> Result<Headers> {
    let path = request.path()?;
    // The actor is read from the request's own headers; the signature goes into a set
    // of its own, so the caller decides how to merge them.
    let mut headers = request.headers().into_owned();
    sign_into(key, &path, time.as_second(), &mut headers)?;
    let mut signed = Headers::new();
    for name in [
        crate::auth::X_KEY_ID,
        crate::auth::X_TIME,
        crate::auth::X_SIGN,
    ] {
        if let Some(value) = headers.remove(name.as_str()) {
            signed.insert(name, value);
        }
    }
    Ok(signed)
}
