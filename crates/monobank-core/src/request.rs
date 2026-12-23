//! One call to an API, as an API crate describes it to the transport.

use bytes::Bytes;
use http::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use http::{Method, StatusCode};
use url::Url;

use crate::error::{Error, Result};
use crate::id::IdempotencyKey;

/// The most a successful answer may have when the request sets no
/// [`max_body`](ApiRequest::max_body): 8 MiB. Far above the JSON answers known today (a
/// personal statement has at most 500 rows); an endpoint that returns a document raises
/// the limit for itself.
pub(crate) const DEFAULT_MAX_BODY: usize = 8 * 1024 * 1024;

/// Whether a request may be sent again after a temporary failure.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryClass {
    /// Repeating it cannot do the work twice: a read, or an endpoint the API crate
    /// knows to be idempotent (say why next to it).
    ///
    /// `GET` and `HEAD` get it by default; `DELETE` does not. If a 502 comes after the
    /// bank deleted the object, the retry answers 404 ("already cancelled") and the call
    /// fails although it worked. A crate opts a `DELETE` in per endpoint with
    /// `.retry(RetryClass::Safe)`, where a repeat is harmless (the bank answers success
    /// for an object that is already gone), with a comment saying why and a test. A
    /// `GET` that does something besides reading (say, sends a receipt by e-mail) opts
    /// out the other way, with [`Never`](Self::Never).
    Safe,
    /// The bank deduplicates it by this key, sent as `Idempotency-Key`.
    Idempotent(IdempotencyKey),
    /// Retry only a failed connection before sending, excluding timeouts. Once sent,
    /// the request may already have done the work. The default except for `GET` and `HEAD`.
    Never,
}

/// One call: what to send, which statuses mean success, whether it may be repeated.
///
/// The route is the path template of the spec (`/personal/statement/{account}/{from}/{to}`):
/// it names the request in logs, and [`param`](Self::param) fills its placeholders,
/// each value percent-encoded as one path segment.
///
/// Defaults: no body, `200 OK` expected, `GET`/`HEAD` are [`RetryClass::Safe`], other
/// methods (`DELETE` too) [`RetryClass::Never`], an answer of at most 8 MiB.
#[doc(hidden)]
#[derive(Clone)]
#[must_use]
pub struct ApiRequest {
    pub(crate) method: Method,
    pub(crate) route: &'static str,
    pub(crate) params: Vec<(&'static str, String)>,
    pub(crate) query: Vec<(&'static str, String)>,
    pub(crate) body: Option<Bytes>,
    /// The JSON body's shape (field names and types only), for a report of undocumented
    /// behaviour (`crate::report`).
    pub(crate) body_shape: Option<crate::report::BodyShape>,
    pub(crate) headers: HeaderMap,
    pub(crate) retry: RetryClass,
    pub(crate) expect: &'static [StatusCode],
    pub(crate) limiter_key: Option<String>,
    pub(crate) max_body: Option<usize>,
}

impl ApiRequest {
    /// A request to `route`, a path template starting with `/`.
    pub fn new(method: Method, route: &'static str) -> Self {
        // DELETE is not here: when the bank applied it and a proxy answered 502, the retry
        // gets 404 and the caller sees a failure of something that worked.
        let retry = if matches!(method, Method::GET | Method::HEAD) {
            RetryClass::Safe
        } else {
            RetryClass::Never
        };
        Self {
            method,
            route,
            params: Vec::new(),
            query: Vec::new(),
            body: None,
            body_shape: None,
            headers: HeaderMap::new(),
            retry,
            expect: &[StatusCode::OK],
            limiter_key: None,
            max_body: None,
        }
    }

    /// A `GET` request.
    pub fn get(route: &'static str) -> Self {
        Self::new(Method::GET, route)
    }

    /// A `POST` request.
    pub fn post(route: &'static str) -> Self {
        Self::new(Method::POST, route)
    }

    /// A `PUT` request.
    pub fn put(route: &'static str) -> Self {
        Self::new(Method::PUT, route)
    }

    /// A `DELETE` request, sent at most once ([`RetryClass::Never`]): a repeat after a 502
    /// that came when the bank had already deleted the object would answer 404 and turn
    /// a success into an error. Where a repeat is harmless, opt in per endpoint with
    /// `.retry(RetryClass::Safe)`, and say why in a comment next to it (see
    /// [`RetryClass::Safe`]).
    pub fn delete(route: &'static str) -> Self {
        Self::new(Method::DELETE, route)
    }

    /// Fills the placeholder `{name}` of the route with `value`, percent-encoded as one
    /// path segment. An empty value, `.` or `..` is refused when sending: each would
    /// make the path point at another endpoint.
    pub fn param(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.params.push((name, value.into()));
        self
    }

    /// Adds a query parameter (form-encoded).
    pub fn query(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.query.push((name, value.into()));
        self
    }

    /// Adds a query parameter if there is a value.
    pub fn query_opt(self, name: &'static str, value: Option<impl Into<String>>) -> Self {
        match value {
            Some(v) => self.query(name, v),
            None => self,
        }
    }

    /// Sets a JSON body and `Content-Type: application/json`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `body` cannot be serialized (a map with non-string
    /// keys, a failing `Serialize` impl).
    pub fn json<T: serde::Serialize + ?Sized>(self, body: &T) -> Result<Self> {
        let bytes = serde_json::to_vec(body)
            .map_err(|_| Error::invalid("the request body could not be serialized to JSON"))?;
        let mut request = self.body(bytes, HeaderValue::from_static("application/json"));
        request.body_shape = crate::report::shape_of(body);
        Ok(request)
    }

    /// Sets the body as is, with its content type. Signatures cover exactly these
    /// bytes.
    pub fn body(mut self, body: impl Into<Bytes>, content_type: HeaderValue) -> Self {
        self.body = Some(body.into());
        self.body_shape = None;
        self.headers.insert(CONTENT_TYPE, content_type);
        self
    }

    /// Sets a header.
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Sets a header from text, such as an id the caller gave.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `value` has characters a header cannot carry
    /// (line breaks, control characters), or `name` is not a header name.
    pub fn try_header(self, name: &'static str, value: &str) -> Result<Self> {
        let header = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| Error::invalid(format!("{name} is not a valid header name")))?;
        let value = HeaderValue::from_str(value).map_err(|_| {
            Error::invalid(format!(
                "the value of the {name} header has characters not allowed in a header"
            ))
        })?;
        Ok(self.header(header, value))
    }

    /// Overrides whether the request may be repeated.
    pub fn retry(mut self, retry: RetryClass) -> Self {
        self.retry = retry;
        self
    }

    /// Sends `key` as `Idempotency-Key` and lets the request be repeated.
    pub fn idempotency_key(self, key: IdempotencyKey) -> Self {
        self.retry(RetryClass::Idempotent(key))
    }

    /// The statuses that mean success (default: `200 OK`). Any other comes back as
    /// [`Error::Api`].
    pub fn expect(mut self, statuses: &'static [StatusCode]) -> Self {
        self.expect = statuses;
        self
    }

    /// Raises (or lowers) the most a successful answer may have, in bytes. Without it
    /// the limit is 8 MiB, far above the JSON answers known today; an endpoint that
    /// returns a document (installment PDFs) sets what it needs.
    ///
    /// Past the limit the call fails with [`Error::ResponseTooLarge`], without the
    /// rest of the body being read (HTTP/1.1 closes the connection, HTTP/2 resets the
    /// stream). An error answer has its own fixed limit of 64 KiB, whatever this says.
    pub fn max_body(mut self, bytes: usize) -> Self {
        self.max_body = Some(bytes);
        self
    }

    /// What the client's rate limiter counts this request under.
    pub fn limiter_key(mut self, key: impl Into<String>) -> Self {
        self.limiter_key = Some(key.into());
        self
    }

    /// The HTTP method.
    #[must_use]
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// The path template.
    #[must_use]
    pub fn route(&self) -> &'static str {
        self.route
    }

    /// The URL to send to, and the path and query an authorizer signs.
    pub(crate) fn target(&self, base: &Url) -> Result<Target> {
        let path = fill_route(self.route, &self.params)?;
        let mut url = base.clone();
        let prefix = base.path().trim_end_matches('/');
        url.set_path(&format!("{prefix}{path}"));
        if !self.query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(self.query.iter().map(|(k, v)| (*k, v.as_str())));
        }
        let query = url.query().map(str::to_owned);
        Ok(Target { url, path, query })
    }
}

/// Where a request goes.
pub(crate) struct Target {
    pub(crate) url: Url,
    /// The API path, percent-encoded, without a base URL prefix or query.
    pub(crate) path: String,
    pub(crate) query: Option<String>,
}

/// What the bank answered with an expected status.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ApiResponse<T> {
    /// The status, one of the expected ones.
    pub status: StatusCode,
    /// The response headers (Open Banking returns data in them).
    pub headers: HeaderMap,
    /// The decoded body.
    pub body: T,
}

/// Replaces each `{name}` of `route` with its encoded value.
fn fill_route(route: &'static str, params: &[(&'static str, String)]) -> Result<String> {
    if !route.starts_with('/') {
        return Err(Error::invalid(format!(
            "route {route} does not start with /"
        )));
    }
    let mut out = String::with_capacity(route.len() + 32);
    let mut used = 0;
    let mut rest = route;
    while let Some(open) = rest.find('{') {
        let (before, after) = rest.split_at(open);
        out.push_str(before);
        let Some(close) = after.find('}') else {
            return Err(Error::invalid(format!("route {route} has an unclosed {{")));
        };
        let name = after.get(1..close).unwrap_or_default();
        let Some((_, value)) = params.iter().find(|(n, _)| *n == name) else {
            return Err(Error::invalid(format!(
                "route {route} needs the parameter {name}"
            )));
        };
        if value.is_empty() || value == "." || value == ".." {
            return Err(Error::invalid(format!(
                "the parameter {name} of {route} is empty or a dot segment"
            )));
        }
        encode_segment(value, &mut out);
        used += 1;
        rest = after.get(close + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    if used != params.len() {
        return Err(Error::invalid(format!(
            "route {route} got parameters it does not have"
        )));
    }
    Ok(out)
}

/// Percent-encodes what a path segment may not hold as it is (RFC 3986 `pchar`): `/`,
/// `?`, `#`, `%`, space, other ASCII outside `pchar`, controls and non-ASCII, so a value
/// cannot add path segments, a query or a fragment. The rest (unreserved, the
/// sub-delims `! $ & ' ( ) * + , ; =`, and `:` `@`) stays as it is, so for such values
/// the path sent and the decoded path are the same string. That matters for corporate
/// signatures: the spec says the actual path is signed, go-monobank-sdk signs the
/// decoded one, and which form the bank checks is not known.
fn encode_segment(value: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            )
        {
            out.push(char::from(b));
        } else {
            out.push('%');
            for nibble in [b >> 4, b & 0x0f] {
                out.push(char::from(
                    HEX.get(usize::from(nibble)).copied().unwrap_or(b'0'),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn fills_and_encodes_params() {
        let req = ApiRequest::get("/personal/statement/{account}/{from}/{to}")
            .param("account", "a/b c?d#e%")
            .param("from", "100")
            .param("to", "200");
        let t = req.target(&base("https://api.monobank.ua")).unwrap();
        assert_eq!(t.path, "/personal/statement/a%2Fb%20c%3Fd%23e%25/100/200");
        assert_eq!(
            t.url.as_str(),
            "https://api.monobank.ua/personal/statement/a%2Fb%20c%3Fd%23e%25/100/200"
        );
        assert_eq!(t.query, None);
        let t = ApiRequest::get("/x/{id}")
            .param("id", "Є")
            .target(&base("http://h"))
            .unwrap();
        assert_eq!(t.path, "/x/%D0%84");
    }

    #[test]
    fn keeps_pchar_and_encodes_the_rest() {
        let path = |value: &str| {
            ApiRequest::get("/x/{id}")
                .param("id", value)
                .target(&base("https://h"))
                .unwrap()
        };
        // Sub-delims, `:` and `@` are sent as they are, and the URL keeps them too.
        let kept = "aZ09-._~!$&'()*+,;=:@";
        let t = path(kept);
        assert_eq!(t.path, format!("/x/{kept}"));
        assert_eq!(t.url.path(), t.path);
        for (value, sent) in [
            ("a/b", "a%2Fb"),
            ("a?b", "a%3Fb"),
            ("a#b", "a%23b"),
            ("a%b", "a%25b"),
            ("a b", "a%20b"),
            ("a\"b<>`{}|\\^[]", "a%22b%3C%3E%60%7B%7D%7C%5C%5E%5B%5D"),
            ("a\u{7f}\n", "a%7F%0A"),
        ] {
            let t = path(value);
            assert_eq!(t.path, format!("/x/{sent}"), "{value:?}");
            assert_eq!(t.url.path(), t.path, "{value:?}");
        }
    }

    #[test]
    fn keeps_a_base_path_prefix() {
        let req = ApiRequest::get("/bank/currency")
            .query("a", "1 2")
            .query("b", "&");
        let t = req.target(&base("http://127.0.0.1:9000/proxy/")).unwrap();
        assert_eq!(
            t.url.as_str(),
            "http://127.0.0.1:9000/proxy/bank/currency?a=1+2&b=%26"
        );
        assert_eq!(t.path, "/bank/currency");
        assert_eq!(t.query.as_deref(), Some("a=1+2&b=%26"));
    }

    #[test]
    fn refuses_bad_params() {
        let b = base("https://h");
        for value in ["", ".", ".."] {
            let err = ApiRequest::get("/x/{id}").param("id", value).target(&b);
            assert!(matches!(err, Err(Error::InvalidRequest(_))), "{value:?}");
        }
        assert!(ApiRequest::get("/x/{id}").target(&b).is_err());
        assert!(
            ApiRequest::get("/x/{id")
                .param("id", "1")
                .target(&b)
                .is_err()
        );
        assert!(ApiRequest::get("/x").param("id", "1").target(&b).is_err());
        assert!(ApiRequest::get("x").target(&b).is_err());
        // ".." inside a longer value is a plain segment.
        let t = ApiRequest::get("/x/{id}")
            .param("id", "..a")
            .target(&b)
            .unwrap();
        assert_eq!(t.path, "/x/..a");
    }

    #[test]
    fn retry_class_by_method() {
        assert_eq!(ApiRequest::get("/").retry, RetryClass::Safe);
        assert_eq!(ApiRequest::new(Method::HEAD, "/").retry, RetryClass::Safe);
        // A DELETE that a proxy answered with 502 may have been applied.
        assert_eq!(ApiRequest::delete("/").retry, RetryClass::Never);
        assert_eq!(
            ApiRequest::delete("/").retry(RetryClass::Safe).retry,
            RetryClass::Safe
        );
        assert_eq!(ApiRequest::post("/").retry, RetryClass::Never);
        assert_eq!(ApiRequest::put("/").retry, RetryClass::Never);
        let key = IdempotencyKey::new().unwrap();
        let req = ApiRequest::post("/").idempotency_key(key.clone());
        assert_eq!(req.retry, RetryClass::Idempotent(key));
    }

    #[test]
    fn max_body_is_unset_until_a_crate_raises_it() {
        assert_eq!(ApiRequest::get("/").max_body, None);
        assert_eq!(
            ApiRequest::get("/").max_body(1 << 20).max_body,
            Some(1 << 20)
        );
        // 8 MiB: far above the JSON answers known today, far below what could hurt.
        assert_eq!(DEFAULT_MAX_BODY, 8 * 1024 * 1024);
    }

    #[test]
    fn json_body_sets_content_type() {
        let req = ApiRequest::post("/")
            .json(&serde_json::json!({"a": 1}))
            .unwrap();
        assert_eq!(req.body.as_deref(), Some(&b"{\"a\":1}"[..]));
        assert_eq!(req.headers.get(CONTENT_TYPE).unwrap(), "application/json");
        assert!(
            ApiRequest::get("/")
                .try_header("x-request-id", "a\nb")
                .is_err()
        );
    }
}
