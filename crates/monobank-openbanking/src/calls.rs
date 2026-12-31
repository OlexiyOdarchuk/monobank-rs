//! Every call of the API without I/O: the request to send and the step that reads its
//! answer, for a front-end of your own (a device, another HTTP client).
//!
//! Each function builds a [`Call`]; it checks its arguments and sends nothing. A
//! front-end sends [`Call::request`](monobank_core::Call::request) and hands the
//! answer to [`Call::finish`](monobank_core::Call::finish). The async client
//! (`tokio` feature) and the blocking one (`blocking`) run these same calls.
//!
//! After an attempt that may have reached the bank (a timeout, a broken answer, a 5xx), the
//! answer to a repeat goes to
//! [`Call::finish_repeated`](monobank_core::Call::finish_repeated) instead: a consent
//! revoked or a payment cancelled by that attempt then answers 404, which is a success.
//!
//! A function refuses the arguments its `# Errors` names, with one exception: an id that
//! goes into the path (an account, a consent, a payment, an authorisation) is checked
//! when the path is built. [`ApiRequest::path`](monobank_core::ApiRequest::path) and
//! `path_and_query` fail with [`Error::InvalidRequest`](crate::Error::InvalidRequest)
//! for a blank one, so a request with it is never sent.
//!
//! What a front-end adds itself:
//!
//! - **The client certificate.** The bank knows the TPP by the QWAC its TLS connection
//!   presents (mutual TLS). The calls carry no credential: your connector must present
//!   the certificate. The SDK's own TLS (the `rustls` and `native-tls` features) is for
//!   its clients; on a device in 1.0, the connector you use does mTLS.
//! - **`X-Request-ID`**, a UUID the spec requires on every call, the same for the
//!   repeats of one call: [`request_id_headers`] gives the header for a
//!   [`RequestId`].
//! - **The base URL**, [`Environment::base_url`](crate::Environment::base_url), before
//!   the path ([`ApiRequest::path_and_query`](monobank_core::ApiRequest::path_and_query)).
//!
//! The account calls take the customer's address (`PSU-IP-Address`) as an argument;
//! the clients pin it on a view instead. [`TransactionsPager`] walks a statement page
//! by page.
//!
//! ```
//! use monobank_openbanking::calls;
//! use monobank_openbanking::{ConsentId, RequestId};
//!
//! # fn run() -> monobank_openbanking::Result<()> {
//! let call = calls::consent_status(&ConsentId::new("2409105jHHToBoHe3Lqw"))?;
//! let extra = calls::request_id_headers(&RequestId::new("7f2d1c3e-9a4b-4c5d-8e6f-0a1b2c3d4e5f"))?;
//! assert_eq!(call.request().path_and_query()?, "/v2/consents/account-access/2409105jHHToBoHe3Lqw/status");
//! assert_eq!(extra.get_str("x-request-id"), Some("7f2d1c3e-9a4b-4c5d-8e6f-0a1b2c3d4e5f"));
//! # Ok(())
//! # }
//! ```

use monobank_core::{HeaderValue, Headers, InvalidRequest, Result};

pub use monobank_core::Call;

pub use crate::account::TransactionsPager;
pub use crate::account::account_calls::*;
pub use crate::certificate::desk_calls::*;
pub use crate::consent::consent_calls::*;
pub use crate::payment::payment_calls::*;

use crate::common::RequestId;

/// The `X-Request-ID` header of one call, for a front-end of your own: send it with
/// every attempt of that call, and a new id with the next call.
///
/// # Errors
///
/// [`Error::InvalidRequest`](crate::Error::InvalidRequest) if `id` is not a UUID
/// (`8-4-4-4-12` hexadecimal digits).
pub fn request_id_headers(id: &RequestId) -> Result<Headers> {
    if !id.is_uuid() {
        return Err(InvalidRequest::new("the X-Request-ID must be a UUID").into());
    }
    let mut headers = Headers::new();
    headers.insert("x-request-id", HeaderValue::from_str(id.as_str())?);
    Ok(headers)
}
