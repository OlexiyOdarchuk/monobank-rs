//! What the async and the blocking client add to every call of [`calls`](crate::calls).

use monobank_core::{Authorizer, Error, HeaderValue, InvalidRequest, Result, SignableRequest};

use crate::common::RequestId;

/// The request id header.
const REQUEST_ID: &str = "x-request-id";

/// Puts one call's `X-Request-ID` on each attempt of it. The id is chosen once per
/// call, so a repeat after a temporary failure carries the same one, as the spec wants
/// for one logical request; the bank has no other way to tell a repeat from a new call.
pub(crate) struct RequestIdHeader(HeaderValue);

impl RequestIdHeader {
    /// The header of one call: `pinned` (from `with_request_id`), which must be a UUID,
    /// or a new random one.
    pub(crate) fn for_call(pinned: Option<&RequestId>) -> Result<Self> {
        let id = match pinned {
            Some(id) if id.is_uuid() => id.clone(),
            Some(_) => {
                return Err(InvalidRequest::new("the X-Request-ID must be a UUID").into());
            }
            None => RequestId::random()?,
        };
        Ok(Self(HeaderValue::from_str(id.as_str())?))
    }
}

impl Authorizer for RequestIdHeader {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> Result<()> {
        request.headers_mut().insert(REQUEST_ID, self.0.clone());
        Ok(())
    }
}

/// What a call that creates something (the bank client's `POST`s) returns for `error`.
/// An answer that began and broke off or stalled reached the client after the bank had
/// the request: a transport error there, a timeout among them, looks like something to
/// send again, which could make a second payment.
pub(crate) fn unknown_outcome(error: Error) -> Error {
    match error {
        Error::Transport(e) if e.is_body() => Error::MissingData(
            "the answer broke off or timed out, so whether the bank did what was asked \
             is unknown; check before sending the request again",
        ),
        other => other,
    }
}
