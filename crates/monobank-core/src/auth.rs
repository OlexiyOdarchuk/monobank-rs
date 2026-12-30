//! How a request gets its credentials.

use alloc::borrow::Cow;
use alloc::format;
use alloc::vec::Vec;
use core::fmt;

use crate::error::{Error, Result};
use crate::secret::Secret;
use crate::wire::{HeaderName, HeaderValue, Headers, Method};

/// Adds credentials to a request: a token header, a signature, a request id.
///
/// Each API crate has its own authorizer and passes it to its front-end (the async
/// `Transport`, the blocking one, a device). The front-end calls it right
/// before **every attempt**, retries included, so a signature that covers the time
/// (corporate `X-Time`) is fresh each time. It is synchronous because signing is CPU
/// work. A header that must stay the same across retries (Open Banking's
/// `X-Request-ID`) belongs in the request's own headers instead.
#[doc(hidden)]
pub trait Authorizer: Send + Sync {
    /// Sets the credential headers of `request`.
    ///
    /// # Errors
    ///
    /// Whatever stops the request from being signed, usually
    /// [`Error::InvalidRequest`]. The request is then not sent.
    fn authorize(&self, request: &mut SignableRequest<'_>) -> Result<()>;
}

/// What an [`Authorizer`] sees of a request: everything a signature can cover, and the
/// headers to put it in.
#[doc(hidden)]
pub struct SignableRequest<'a> {
    method: &'a Method,
    path: &'a str,
    query: Option<&'a str>,
    body: &'a [u8],
    headers: &'a mut Headers,
}

impl fmt::Debug for SignableRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The body holds personal data, the path and the query ids: only their sizes. Of
        // the headers only the names, as `ApiRequest` shows them.
        let headers: Vec<&str> = self.headers.iter().map(|(name, _)| name).collect();
        f.debug_struct("SignableRequest")
            .field("method", self.method)
            .field("path_len", &self.path.len())
            .field("query_len", &self.query.map_or(0, str::len))
            .field("body_len", &self.body.len())
            .field("headers", &headers)
            .finish()
    }
}

impl<'a> SignableRequest<'a> {
    /// A request to sign. The transport builds it; API crates build one to test their
    /// authorizer.
    #[must_use]
    pub fn new(
        method: &'a Method,
        path: &'a str,
        query: Option<&'a str>,
        body: &'a [u8],
        headers: &'a mut Headers,
    ) -> Self {
        Self {
            method,
            path,
            query,
            body,
            headers,
        }
    }

    /// The HTTP method.
    #[must_use]
    pub fn method(&self) -> &Method {
        self.method
    }

    /// The path as sent, percent-encoded, without the query string and without the
    /// path of a base URL (a proxy prefix): the path the bank's API defines.
    #[must_use]
    pub fn path(&self) -> &str {
        self.path
    }

    /// The query string as sent (percent-encoded, without `?`), if there is one.
    #[must_use]
    pub fn query(&self) -> Option<&str> {
        self.query
    }

    /// The path followed by `?` and the query string, if there is one.
    #[must_use]
    pub fn path_and_query(&self) -> Cow<'a, str> {
        match self.query {
            Some(q) => Cow::Owned(format!("{}?{q}", self.path)),
            None => Cow::Borrowed(self.path),
        }
    }

    /// The exact body bytes that will be sent (empty if there is no body).
    #[must_use]
    pub fn body(&self) -> &[u8] {
        self.body
    }

    /// The headers so far.
    #[must_use]
    pub fn headers(&self) -> &Headers {
        self.headers
    }

    /// The headers, to add credentials to. Mark secret values with
    /// [`HeaderValue::set_sensitive`].
    pub fn headers_mut(&mut self) -> &mut Headers {
        self.headers
    }
}

/// No credentials: the public endpoints (rates, the bank's key, jars).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAuth;

impl Authorizer for NoAuth {
    fn authorize(&self, _request: &mut SignableRequest<'_>) -> Result<()> {
        Ok(())
    }
}

/// A token in the `X-Token` header: the personal API, corp-api and acquiring.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct TokenAuth {
    token: Secret,
}

impl TokenAuth {
    /// The `X-Token` header of the personal API, corp-api and acquiring.
    pub const HEADER: HeaderName = HeaderName::from_static("x-token");

    /// Sends `token` as `X-Token`.
    #[must_use]
    pub fn new(token: Secret) -> Self {
        Self { token }
    }
}

impl Authorizer for TokenAuth {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> Result<()> {
        // The bank answers an empty token with a vague 403; say what is wrong instead.
        if self.token.is_empty() {
            return Err(Error::invalid("the API token is empty"));
        }
        let mut value = HeaderValue::from_str(self.token.expose_secret()).map_err(|_| {
            Error::invalid("the API token contains characters not allowed in an HTTP header")
        })?;
        // Keeps the token out of HTTP/2 header compression tables and out of the
        // `Debug` of the headers.
        value.set_sensitive(true);
        request.headers_mut().insert(Self::HEADER, value);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(auth: &dyn Authorizer) -> Result<Headers> {
        let mut headers = Headers::new();
        let mut req = SignableRequest::new(&Method::GET, "/a", Some("b=1"), b"", &mut headers);
        assert_eq!(req.path_and_query(), "/a?b=1");
        auth.authorize(&mut req)?;
        Ok(headers)
    }

    #[test]
    fn debug_shows_sizes_and_header_names_only() {
        let mut headers = Headers::new();
        headers.insert("X-Request-Id", "req-s3cret");
        let request = SignableRequest::new(
            &Method::GET,
            "/personal/statement/acc-s3cret/1",
            Some("k=s3cret"),
            b"s3cret",
            &mut headers,
        );
        let debug = format!("{request:?}").to_lowercase();
        assert!(debug.contains("x-request-id"), "{debug}");
        assert!(
            !debug.contains("s3cret") && !debug.contains("/personal"),
            "{debug}"
        );
    }

    #[test]
    fn token_auth_sets_a_sensitive_header() {
        let headers = sign(&TokenAuth::new(Secret::from("secret-value-123"))).unwrap();
        let value = headers.get("X-Token").unwrap();
        assert_eq!(value, "secret-value-123");
        assert!(value.is_sensitive());
        assert!(!format!("{headers:?}").contains("secret-value-123"));
    }

    #[test]
    fn token_auth_rejects_bad_tokens() {
        assert!(matches!(
            sign(&TokenAuth::new(Secret::from(""))),
            Err(Error::InvalidRequest(_))
        ));
        assert!(matches!(
            sign(&TokenAuth::new(Secret::from("a\nb"))),
            Err(Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn debug_leaves_out_body_and_query() {
        let mut headers = Headers::new();
        let req = SignableRequest::new(
            &Method::POST,
            "/a",
            Some("iban=UA21"),
            b"{\"inn\":\"1234567890\"}",
            &mut headers,
        );
        let debug = format!("{req:?}");
        assert!(
            !debug.contains("1234567890") && !debug.contains("UA21"),
            "{debug}"
        );
        assert!(debug.contains("body_len: 20"), "{debug}");
    }

    #[test]
    fn no_auth_adds_nothing() {
        assert!(sign(&NoAuth).unwrap().is_empty());
    }
}
