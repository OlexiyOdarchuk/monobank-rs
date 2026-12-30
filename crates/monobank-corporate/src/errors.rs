//! What the bank's 401, 403 and 404 answers of this API mean.

use monobank_core::Error;
use monobank_core::StatusCode;

/// Why the bank refused a client's access (`X-Request-Id`): read from an
/// [`Error`] of [`client_info`](crate::LinkClient::client_info),
/// [`statement`](crate::LinkClient::statement) or
/// [`access_status`](crate::LinkClient::access_status).
///
/// The texts are the spec's (`v261113`). Only [`NotYetGranted`](Self::NotYetGranted)
/// can still change by itself; for the others, create a new access request
/// ([`Client::request_access`](crate::LinkClient::request_access)).
///
#[cfg_attr(feature = "tokio", doc = "```no_run")]
#[cfg_attr(not(feature = "tokio"), doc = "```ignore")]
/// use monobank_corporate::{AccessDenied, Client, RequestId};
///
/// # async fn run(client: Client, id: RequestId) -> monobank_corporate::Result<()> {
/// match client.client_info(&id).await {
///     Ok(info) => println!("{} accounts", info.accounts.len()),
///     Err(error) => match AccessDenied::of(&error) {
///         Some(AccessDenied::Rejected | AccessDenied::AccessPeriodExpired) => {
///             // Ask the client again with a new access request.
///         }
///         _ => return Err(error),
///     },
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccessDenied {
    /// HTTP 401 `X-Request-Id unauthorized`, read whatever its case and spaces: the
    /// client has not confirmed the request yet (it lives 24 hours). [`Client::access_status`](crate::LinkClient::access_status)
    /// returns this as [`AuthStatus::Pending`](crate::AuthStatus::Pending), not as an
    /// error.
    NotYetGranted,
    /// HTTP 401 `X-Request-Id rejected`: the client declined or revoked the access, the
    /// company revoked it, or the client confirmed a newer request with the same
    /// permissions. The bank sends no notice of a refusal: this is how you learn it.
    Rejected,
    /// HTTP 401 `X-Request-Id expired`: the request was not confirmed in time.
    Expired,
    /// HTTP 401 `X-Request-Id access period expired`: the access ended (it lasts 90
    /// days unless the client prolongs it).
    AccessPeriodExpired,
    /// HTTP 401 `Permission denied` (statements): the access does not cover this kind
    /// of account (`s`, `f` or `j`).
    PermissionDenied,
    /// HTTP 404 `Request not found`: no such request, or it was not confirmed within 24
    /// hours and was deleted.
    NotFound,
    /// Another HTTP 401 text.
    Other,
}

/// The pending answer of `v261113`, and the one go-monobank-sdk documents from an
/// earlier spec; both mean "not confirmed yet".
const PENDING: [&str; 2] = ["X-Request-Id unauthorized", "Request is unauthorized yet"];

/// Whether `description` is a pending answer, the whole of it: whatever its case and
/// its outer or repeated spaces.
fn is_pending_text(description: &str) -> bool {
    let words = description.split_whitespace().collect::<Vec<_>>().join(" ");
    PENDING
        .iter()
        .any(|pending| words.eq_ignore_ascii_case(pending))
}

impl AccessDenied {
    /// The reason in `error`, if it is the bank's 401 or its 404 `Request not found`.
    #[must_use]
    pub fn of(error: &Error) -> Option<Self> {
        let api = error.api_error()?;
        let description = api.description().unwrap_or_default();
        match api.status() {
            StatusCode::UNAUTHORIZED => Some(match description {
                d if is_pending_text(d) => Self::NotYetGranted,
                "X-Request-Id rejected" => Self::Rejected,
                "X-Request-Id expired" => Self::Expired,
                "X-Request-Id access period expired" => Self::AccessPeriodExpired,
                "Permission denied" => Self::PermissionDenied,
                _ => Self::Other,
            }),
            StatusCode::NOT_FOUND if description == "Request not found" => Some(Self::NotFound),
            _ => None,
        }
    }
}

/// Whether a 401 is "not confirmed yet": the one answer of `GET /personal/auth/request`
/// that is a state, not an error.
pub(crate) fn is_pending(error: &monobank_core::ApiError) -> bool {
    error.status() == StatusCode::UNAUTHORIZED
        && error
            .description()
            .is_some_and(is_pending_text)
}

/// Why the bank refused the company's key (HTTP 403), read from any call's [`Error`].
///
/// The texts are the spec's (`v261113`) and are the same for every endpoint.
///
/// [`AgreementNotSigned`](Self::AgreementNotSigned) and
/// [`UnknownKey`](Self::UnknownKey) can come for a key whose registration shows
/// `Approved`: monobank staff said in the API developer chat (December 2026) that since
/// 2026-12-05 providers who had not signed the bank's new agreement were refused with
/// these answers, and their webhooks stopped. Signing the agreement in the cabinet at
/// <https://api.monobank.ua/> (as a sole proprietor or a company registered in
/// Ukraine) makes the same key work again; no new key is needed. This is not in the
/// official docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyRefused {
    /// HTTP 403 `Unknown 'X-Key-Id'`: no approved key with this id, or (see above) its
    /// agreement is not signed.
    UnknownKey,
    /// HTTP 403 `Key is not active: agreement is not signed`: sign the agreement in the
    /// cabinet; the key then works again.
    AgreementNotSigned,
    /// HTTP 403 `Invalid header 'X-Sign'`: the signature did not verify. With this SDK
    /// that means the key is not the one registered under the id, or a proxy changed
    /// the path.
    InvalidSignature,
    /// Another HTTP 403 text.
    Other,
}

impl KeyRefused {
    /// The reason in `error`, if it is the bank's 403.
    ///
    /// ```
    /// use monobank_corporate::{Error, KeyRefused};
    ///
    /// fn advice(error: &Error) -> &'static str {
    ///     match KeyRefused::of(error) {
    ///         Some(KeyRefused::AgreementNotSigned) => "sign the agreement at api.monobank.ua",
    ///         Some(_) => "check the key and its id",
    ///         None => "",
    ///     }
    /// }
    /// ```
    #[must_use]
    pub fn of(error: &Error) -> Option<Self> {
        let api = error.api_error()?;
        if api.status() != StatusCode::FORBIDDEN || api.is_edge_block() {
            return None;
        }
        Some(match api.description().unwrap_or_default() {
            "Unknown 'X-Key-Id'" => Self::UnknownKey,
            "Key is not active: agreement is not signed" => Self::AgreementNotSigned,
            "Invalid header 'X-Sign'" => Self::InvalidSignature,
            _ => Self::Other,
        })
    }
}

#[cfg(test)]
mod tests {
    use monobank_core::{Answer, ApiError, Headers, Method};

    use super::*;

    fn error(status: u16, description: &str) -> Error {
        let body = serde_json::json!({ "errorDescription": description }).to_string();
        let headers = Headers::new();
        let answer = Answer::new(
            StatusCode::from_u16(status).unwrap(),
            &headers,
            body.as_bytes(),
        );
        ApiError::from_answer(
            Method::GET,
            "/personal/client-info",
            "/personal/client-info",
            &answer,
            None,
        )
        .into()
    }

    #[test]
    fn access_denials() {
        let of = |status, text| AccessDenied::of(&error(status, text));
        assert_eq!(
            of(401, "X-Request-Id unauthorized"),
            Some(AccessDenied::NotYetGranted)
        );
        assert_eq!(
            of(401, "Request is unauthorized yet"),
            Some(AccessDenied::NotYetGranted)
        );
        assert_eq!(
            of(401, "X-Request-Id rejected"),
            Some(AccessDenied::Rejected)
        );
        assert_eq!(of(401, "X-Request-Id expired"), Some(AccessDenied::Expired));
        assert_eq!(
            of(401, "X-Request-Id access period expired"),
            Some(AccessDenied::AccessPeriodExpired)
        );
        assert_eq!(
            of(401, "Permission denied"),
            Some(AccessDenied::PermissionDenied)
        );
        assert_eq!(of(401, "something new"), Some(AccessDenied::Other));
        assert_eq!(of(404, "Request not found"), Some(AccessDenied::NotFound));
        assert_eq!(of(404, "Invalid query params"), None);
        assert_eq!(of(403, "Unknown 'X-Key-Id'"), None);
    }

    #[test]
    fn only_the_pending_text_is_pending() {
        let pending = |status, text| match error(status, text) {
            Error::Api(api) => is_pending(&api),
            _ => false,
        };
        assert!(pending(401, "X-Request-Id unauthorized"));
        assert!(pending(401, "Request is unauthorized yet"));
        assert!(!pending(401, "X-Request-Id rejected"));
        assert!(!pending(401, "X-Request-Id expired"));
        assert!(!pending(403, "X-Request-Id unauthorized"));
    }

    #[test]
    fn key_refusals() {
        let of = |status, text| KeyRefused::of(&error(status, text));
        assert_eq!(of(403, "Unknown 'X-Key-Id'"), Some(KeyRefused::UnknownKey));
        assert_eq!(
            of(403, "Key is not active: agreement is not signed"),
            Some(KeyRefused::AgreementNotSigned)
        );
        assert_eq!(
            of(403, "Invalid header 'X-Sign'"),
            Some(KeyRefused::InvalidSignature)
        );
        assert_eq!(of(403, "?"), Some(KeyRefused::Other));
        assert_eq!(of(401, "Unknown 'X-Key-Id'"), None);
    }
}
