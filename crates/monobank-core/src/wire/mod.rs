//! HTTP as the pure layer sees it: the method, the status as a number, headers as
//! name/value pairs. No `http` crate here: it does not build `no_std`. With the `std`
//! feature each type converts to and from its `http` twin.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::error::{Error, InvalidRequest, Result};

/// An HTTP method. Only the ones an API of the bank uses, and a few more.
///
/// With the `std` feature it compares equal to the `http` crate's method of the same
/// name and converts into it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Method(Kind);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Get,
    Head,
    Post,
    Put,
    Delete,
    Patch,
    Options,
}

impl Method {
    /// `GET`.
    pub const GET: Self = Self(Kind::Get);
    /// `HEAD`.
    pub const HEAD: Self = Self(Kind::Head);
    /// `POST`.
    pub const POST: Self = Self(Kind::Post);
    /// `PUT`.
    pub const PUT: Self = Self(Kind::Put);
    /// `DELETE`.
    pub const DELETE: Self = Self(Kind::Delete);
    /// `PATCH`.
    pub const PATCH: Self = Self(Kind::Patch);
    /// `OPTIONS`.
    pub const OPTIONS: Self = Self(Kind::Options);

    /// The name as sent: `GET`, `POST`...
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self.0 {
            Kind::Get => "GET",
            Kind::Head => "HEAD",
            Kind::Post => "POST",
            Kind::Put => "PUT",
            Kind::Delete => "DELETE",
            Kind::Patch => "PATCH",
            Kind::Options => "OPTIONS",
        }
    }
}

impl AsRef<str> for Method {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<str> for Method {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Method {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An HTTP status: a number from 100 to 999.
///
/// Its `Display` is the number and the reason phrase (`404 Not Found`), its `Debug` the
/// number. With the `std` feature it compares equal to the `http` crate's status of the
/// same number and converts both ways.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StatusCode(u16);

impl StatusCode {
    /// The status `code`, if it has three digits (100 to 999), as
    /// `http::StatusCode::from_u16`.
    ///
    /// # Errors
    ///
    /// [`InvalidRequest`] for a number outside 100 to 999.
    pub fn from_u16(code: u16) -> core::result::Result<Self, InvalidRequest> {
        if (100..=999).contains(&code) {
            Ok(Self(code))
        } else {
            Err(InvalidRequest::new(
                "an HTTP status has three digits, 100 to 999",
            ))
        }
    }

    /// The number.
    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self.0
    }

    /// The number as text: `"404"`.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        let start = usize::from(self.0.saturating_sub(100)) * 3;
        STATUS_DIGITS
            .get(start..start + 3)
            .and_then(|digits| core::str::from_utf8(digits).ok())
            .unwrap_or("")
    }

    /// 1xx.
    #[must_use]
    pub const fn is_informational(self) -> bool {
        self.0 >= 100 && self.0 < 200
    }

    /// 2xx.
    #[must_use]
    pub const fn is_success(self) -> bool {
        self.0 >= 200 && self.0 < 300
    }

    /// 3xx.
    #[must_use]
    pub const fn is_redirection(self) -> bool {
        self.0 >= 300 && self.0 < 400
    }

    /// 4xx.
    #[must_use]
    pub const fn is_client_error(self) -> bool {
        self.0 >= 400 && self.0 < 500
    }

    /// 5xx.
    #[must_use]
    pub const fn is_server_error(self) -> bool {
        self.0 >= 500 && self.0 < 600
    }
}

/// "100101102...999": the text of every status, three bytes each, for `as_str`.
static STATUS_DIGITS: [u8; 2700] = {
    let mut table = [0u8; 2700];
    let mut code: usize = 100;
    while code < 1000 {
        let at = (code - 100) * 3;
        // Each is a single decimal digit, so the casts cannot truncate.
        #[allow(clippy::cast_possible_truncation, clippy::indexing_slicing)]
        {
            table[at] = b'0' + (code / 100) as u8;
            table[at + 1] = b'0' + (code / 10 % 10) as u8;
            table[at + 2] = b'0' + (code % 10) as u8;
        }
        code += 1;
    }
    table
};

impl TryFrom<u16> for StatusCode {
    type Error = InvalidRequest;

    fn try_from(code: u16) -> core::result::Result<Self, InvalidRequest> {
        Self::from_u16(code)
    }
}

impl From<StatusCode> for u16 {
    fn from(status: StatusCode) -> Self {
        status.0
    }
}

/// The registered statuses: constants and reason phrases (RFC 9110 and its registry,
/// as the `http` crate names them).
macro_rules! status_codes {
    ($(($code:literal, $name:ident, $reason:literal);)+) => {
        impl StatusCode {
            $(
                #[doc = concat!("`", stringify!($code), " ", $reason, "`.")]
                pub const $name: Self = Self($code);
            )+

            /// The reason phrase of a registered status (`Not Found`), else `None`.
            #[must_use]
            pub const fn canonical_reason(self) -> Option<&'static str> {
                match self.0 {
                    $($code => Some($reason),)+
                    _ => None,
                }
            }
        }
    };
}

status_codes! {
    (100, CONTINUE, "Continue");
    (101, SWITCHING_PROTOCOLS, "Switching Protocols");
    (102, PROCESSING, "Processing");
    (103, EARLY_HINTS, "Early Hints");
    (200, OK, "OK");
    (201, CREATED, "Created");
    (202, ACCEPTED, "Accepted");
    (203, NON_AUTHORITATIVE_INFORMATION, "Non Authoritative Information");
    (204, NO_CONTENT, "No Content");
    (205, RESET_CONTENT, "Reset Content");
    (206, PARTIAL_CONTENT, "Partial Content");
    (207, MULTI_STATUS, "Multi-Status");
    (208, ALREADY_REPORTED, "Already Reported");
    (226, IM_USED, "IM Used");
    (300, MULTIPLE_CHOICES, "Multiple Choices");
    (301, MOVED_PERMANENTLY, "Moved Permanently");
    (302, FOUND, "Found");
    (303, SEE_OTHER, "See Other");
    (304, NOT_MODIFIED, "Not Modified");
    (305, USE_PROXY, "Use Proxy");
    (307, TEMPORARY_REDIRECT, "Temporary Redirect");
    (308, PERMANENT_REDIRECT, "Permanent Redirect");
    (400, BAD_REQUEST, "Bad Request");
    (401, UNAUTHORIZED, "Unauthorized");
    (402, PAYMENT_REQUIRED, "Payment Required");
    (403, FORBIDDEN, "Forbidden");
    (404, NOT_FOUND, "Not Found");
    (405, METHOD_NOT_ALLOWED, "Method Not Allowed");
    (406, NOT_ACCEPTABLE, "Not Acceptable");
    (407, PROXY_AUTHENTICATION_REQUIRED, "Proxy Authentication Required");
    (408, REQUEST_TIMEOUT, "Request Timeout");
    (409, CONFLICT, "Conflict");
    (410, GONE, "Gone");
    (411, LENGTH_REQUIRED, "Length Required");
    (412, PRECONDITION_FAILED, "Precondition Failed");
    (413, PAYLOAD_TOO_LARGE, "Payload Too Large");
    (414, URI_TOO_LONG, "URI Too Long");
    (415, UNSUPPORTED_MEDIA_TYPE, "Unsupported Media Type");
    (416, RANGE_NOT_SATISFIABLE, "Range Not Satisfiable");
    (417, EXPECTATION_FAILED, "Expectation Failed");
    (418, IM_A_TEAPOT, "I'm a teapot");
    (421, MISDIRECTED_REQUEST, "Misdirected Request");
    (422, UNPROCESSABLE_ENTITY, "Unprocessable Entity");
    (423, LOCKED, "Locked");
    (424, FAILED_DEPENDENCY, "Failed Dependency");
    (425, TOO_EARLY, "Too Early");
    (426, UPGRADE_REQUIRED, "Upgrade Required");
    (428, PRECONDITION_REQUIRED, "Precondition Required");
    (429, TOO_MANY_REQUESTS, "Too Many Requests");
    (431, REQUEST_HEADER_FIELDS_TOO_LARGE, "Request Header Fields Too Large");
    (451, UNAVAILABLE_FOR_LEGAL_REASONS, "Unavailable For Legal Reasons");
    (500, INTERNAL_SERVER_ERROR, "Internal Server Error");
    (501, NOT_IMPLEMENTED, "Not Implemented");
    (502, BAD_GATEWAY, "Bad Gateway");
    (503, SERVICE_UNAVAILABLE, "Service Unavailable");
    (504, GATEWAY_TIMEOUT, "Gateway Timeout");
    (505, HTTP_VERSION_NOT_SUPPORTED, "HTTP Version Not Supported");
    (506, VARIANT_ALSO_NEGOTIATES, "Variant Also Negotiates");
    (507, INSUFFICIENT_STORAGE, "Insufficient Storage");
    (508, LOOP_DETECTED, "Loop Detected");
    (510, NOT_EXTENDED, "Not Extended");
    (511, NETWORK_AUTHENTICATION_REQUIRED, "Network Authentication Required");
}

impl fmt::Display for StatusCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}",
            self.0,
            self.canonical_reason().unwrap_or("<unknown status code>")
        )
    }
}

impl fmt::Debug for StatusCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl PartialEq<u16> for StatusCode {
    fn eq(&self, other: &u16) -> bool {
        self.0 == *other
    }
}

impl PartialEq<StatusCode> for u16 {
    fn eq(&self, other: &StatusCode) -> bool {
        *self == other.0
    }
}

/// The name of a header. Not checked until it is put into [`Headers`], which lowercases
/// it and refuses one that is not an RFC 9110 `token`.
///
/// Names that differ only in the case of their letters are equal, as in HTTP.
#[derive(Clone, Debug)]
pub struct HeaderName(Cow<'static, str>);

impl HeaderName {
    /// A name from a literal.
    #[must_use]
    pub const fn from_static(name: &'static str) -> Self {
        Self(Cow::Borrowed(name))
    }

    /// The name as given.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PartialEq for HeaderName {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for HeaderName {}

impl core::hash::Hash for HeaderName {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        for byte in self.0.bytes() {
            state.write_u8(byte.to_ascii_lowercase());
        }
        // As `str` does: a name is not the start of a longer one.
        state.write_u8(0xff);
    }
}

impl From<&'static str> for HeaderName {
    fn from(name: &'static str) -> Self {
        Self::from_static(name)
    }
}

impl From<String> for HeaderName {
    fn from(name: String) -> Self {
        Self(Cow::Owned(name))
    }
}

impl AsRef<str> for HeaderName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// The value of a header: bytes that are visible ASCII, space, tab or above 127
/// (RFC 9110 `field-value`). A value marked [sensitive](Self::set_sensitive) (a token,
/// a signature) is left out of `Debug`.
///
/// Equality and hashing look at the bytes only, not at the flag, as in `http`.
#[derive(Clone)]
pub struct HeaderValue {
    bytes: Cow<'static, [u8]>,
    sensitive: bool,
}

impl HeaderValue {
    /// A value from a literal. Checked when it is put into [`Headers`].
    #[must_use]
    pub const fn from_static(value: &'static str) -> Self {
        Self {
            bytes: Cow::Borrowed(value.as_bytes()),
            sensitive: false,
        }
    }

    /// A value from text.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `value` has a character other than visible ASCII,
    /// space and tab (the rule of `http::HeaderValue::from_str`): a line break, another
    /// control character, or a non-ASCII letter.
    #[allow(clippy::should_implement_trait)] // the name of `http::HeaderValue::from_str`
    pub fn from_str(value: &str) -> Result<Self> {
        if value.bytes().all(is_visible_ascii) {
            Ok(Self {
                bytes: Cow::Owned(value.as_bytes().to_vec()),
                sensitive: false,
            })
        } else {
            Err(Error::invalid(
                "a header value has characters not allowed in a header",
            ))
        }
    }

    /// The value as text, if it is visible ASCII, space and tab only (what the `http`
    /// crate's `to_str` accepts too).
    ///
    /// # Errors
    ///
    /// [`InvalidRequest`] if it has a byte above 127.
    pub fn to_str(&self) -> core::result::Result<&str, InvalidRequest> {
        if self.bytes.iter().all(|&b| is_visible_ascii(b)) {
            core::str::from_utf8(&self.bytes)
                .map_err(|_| InvalidRequest::new("a header value is not text"))
        } else {
            Err(InvalidRequest::new("a header value is not visible ASCII"))
        }
    }

    /// The bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Marks the value as a secret: `Debug` shows `Sensitive`, and the HTTP/2 front-end
    /// keeps it out of its header tables.
    pub fn set_sensitive(&mut self, sensitive: bool) {
        self.sensitive = sensitive;
    }

    /// Whether the value is marked as a secret.
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        self.sensitive
    }
}

impl PartialEq for HeaderValue {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for HeaderValue {}

impl core::hash::Hash for HeaderValue {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.bytes.hash(state);
    }
}

impl fmt::Debug for HeaderValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.sensitive {
            f.write_str("Sensitive")
        } else {
            match self.to_str() {
                Ok(text) => fmt::Debug::fmt(text, f),
                Err(_) => write!(f, "<{} bytes>", self.bytes.len()),
            }
        }
    }
}

impl From<&'static str> for HeaderValue {
    fn from(value: &'static str) -> Self {
        Self::from_static(value)
    }
}

impl From<String> for HeaderValue {
    fn from(value: String) -> Self {
        Self {
            bytes: Cow::Owned(value.into_bytes()),
            sensitive: false,
        }
    }
}

macro_rules! value_from_number {
    ($($t:ty),+) => {$(
        impl From<$t> for HeaderValue {
            fn from(n: $t) -> Self {
                Self::from(alloc::format!("{n}"))
            }
        }
    )+};
}

value_from_number!(u16, u32, u64, usize, i32, i64);

impl PartialEq<str> for HeaderValue {
    fn eq(&self, other: &str) -> bool {
        *self.bytes == *other.as_bytes()
    }
}

impl PartialEq<&str> for HeaderValue {
    fn eq(&self, other: &&str) -> bool {
        *self.bytes == *other.as_bytes()
    }
}

/// Request or answer headers: name/value pairs, names lowercased, compared without
/// regard to case.
///
/// [`insert`](Self::insert) never fails: a name that is not a `token` or a value with a
/// line break is left out, and [`check`](Self::check) reports it. The front-ends check
/// before they send, so a request with a bad header fails with
/// [`Error::InvalidRequest`] and nothing goes out.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<(Cow<'static, str>, HeaderValue)>,
    /// The name of the first header left out, for the error.
    refused: Option<Cow<'static, str>>,
}

impl Headers {
    /// No headers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            refused: None,
        }
    }

    /// Sets `name` to `value`, replacing what it had.
    pub fn insert(&mut self, name: impl Into<HeaderName>, value: impl Into<HeaderValue>) {
        if let Some((name, value)) = self.accept(name.into(), value.into()) {
            self.entries.retain(|(n, _)| *n != name);
            self.entries.push((name, value));
        }
    }

    /// Adds a value for `name`, keeping the ones it had.
    pub fn append(&mut self, name: impl Into<HeaderName>, value: impl Into<HeaderValue>) {
        if let Some(entry) = self.accept(name.into(), value.into()) {
            self.entries.push(entry);
        }
    }

    /// Sets `name` to `value` unless it has a value; returns whether it had one.
    pub fn entry_or_insert(
        &mut self,
        name: impl Into<HeaderName>,
        value: impl Into<HeaderValue>,
    ) -> bool {
        let name = name.into();
        if self.contains_key(name.as_str()) {
            return true;
        }
        self.insert(name, value);
        false
    }

    /// Lowercases and checks a pair; a refused one is remembered for `check`.
    fn accept(
        &mut self,
        name: HeaderName,
        value: HeaderValue,
    ) -> Option<(Cow<'static, str>, HeaderValue)> {
        let name = name.0;
        let name = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(name.to_ascii_lowercase())
        } else {
            name
        };
        if is_valid_name(&name) && is_valid_value(&value.bytes) {
            Some((name, value))
        } else {
            if self.refused.is_none() {
                self.refused = Some(name);
            }
            None
        }
    }

    /// The first value of `name`.
    #[must_use]
    pub fn get(&self, name: impl AsRef<str>) -> Option<&HeaderValue> {
        self.get_all(name).next()
    }

    /// Every value of `name`, in order.
    pub fn get_all<N: AsRef<str>>(&self, name: N) -> impl Iterator<Item = &HeaderValue> {
        self.entries
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name.as_ref()))
            .map(|(_, v)| v)
    }

    /// The first value of `name` as text, if it is visible ASCII.
    #[must_use]
    pub fn get_str(&self, name: impl AsRef<str>) -> Option<&str> {
        self.get(name).and_then(|v| v.to_str().ok())
    }

    /// Whether `name` has a value.
    #[must_use]
    pub fn contains_key(&self, name: impl AsRef<str>) -> bool {
        self.get(name).is_some()
    }

    /// Removes every value of `name`; returns the first.
    pub fn remove(&mut self, name: impl AsRef<str>) -> Option<HeaderValue> {
        let name = name.as_ref();
        let mut first = None;
        let mut kept = Vec::with_capacity(self.entries.len());
        for (n, v) in self.entries.drain(..) {
            if n.eq_ignore_ascii_case(name) {
                if first.is_none() {
                    first = Some(v);
                }
            } else {
                kept.push((n, v));
            }
        }
        self.entries = kept;
        first
    }

    /// The pairs, in the order they were added; names lowercased.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &HeaderValue)> {
        self.entries.iter().map(|(n, v)| (n.as_ref(), v))
    }

    /// How many pairs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// No pairs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether every header put in was accepted. A refused one is remembered for
    /// good, also after another value for the same name is accepted: the code that set
    /// it had a bug, and the request is not sent.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] naming the first header that was left out: its name
    /// is not a `token`, or its value has a line break or another control character.
    pub fn check(&self) -> Result<()> {
        match &self.refused {
            None => Ok(()),
            Some(name) if is_valid_name(name) => Err(Error::invalid(alloc::format!(
                "the value of the {name} header has characters not allowed in a header"
            ))),
            Some(_) => Err(Error::invalid("a header name is not valid")),
        }
    }
}

impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.entries.iter().map(|(n, v)| (n, v)))
            .finish()
    }
}

/// RFC 9110 `tchar`: what a header name is made of.
fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// The `http` crate's limit on a name, kept so both refuse the same names.
const MAX_NAME_LEN: usize = 1 << 16;

fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() < MAX_NAME_LEN && name.bytes().all(is_tchar)
}

/// Visible ASCII, space, tab, and bytes above 127 (`obs-text`): no line breaks, no
/// other control characters.
fn is_valid_value(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| (b >= 32 && b != 127) || b == b'\t')
}

fn is_visible_ascii(b: u8) -> bool {
    (32..127).contains(&b) || b == b'\t'
}

/// Writes `pairs` as `application/x-www-form-urlencoded` (the WHATWG URL standard):
/// ASCII letters, digits and `*-._` as they are, space as `+`, every other byte of the
/// UTF-8 as `%XX`.
pub(crate) fn form_urlencode<'a>(
    pairs: impl Iterator<Item = (&'a str, &'a str)>,
    out: &mut String,
) {
    for (i, (name, value)) in pairs.enumerate() {
        if i > 0 {
            out.push('&');
        }
        form_byte_serialize(name, out);
        out.push('=');
        form_byte_serialize(value, out);
    }
}

fn form_byte_serialize(text: &str, out: &mut String) {
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'*' | b'-' | b'.' | b'_') {
            out.push(char::from(b));
        } else if b == b' ' {
            out.push('+');
        } else {
            push_percent(b, out);
        }
    }
}

/// `%XX` with uppercase hex digits.
pub(crate) fn push_percent(b: u8, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    for nibble in [b >> 4, b & 0x0f] {
        out.push(char::from(
            HEX.get(usize::from(nibble)).copied().unwrap_or(b'0'),
        ));
    }
}

#[cfg(feature = "std")]
mod std_conversions {
    //! The `http` crate's twins: the async front-end speaks to reqwest in them.

    use super::*;

    impl From<Method> for http::Method {
        fn from(method: Method) -> Self {
            match method.0 {
                Kind::Get => Self::GET,
                Kind::Head => Self::HEAD,
                Kind::Post => Self::POST,
                Kind::Put => Self::PUT,
                Kind::Delete => Self::DELETE,
                Kind::Patch => Self::PATCH,
                Kind::Options => Self::OPTIONS,
            }
        }
    }

    impl TryFrom<&http::Method> for Method {
        type Error = InvalidRequest;

        fn try_from(method: &http::Method) -> core::result::Result<Self, InvalidRequest> {
            [
                Method::GET,
                Method::HEAD,
                Method::POST,
                Method::PUT,
                Method::DELETE,
                Method::PATCH,
                Method::OPTIONS,
            ]
            .into_iter()
            .find(|m| m.as_str() == method.as_str())
            .ok_or_else(|| InvalidRequest::new("an HTTP method the SDK does not send"))
        }
    }

    impl PartialEq<http::Method> for Method {
        fn eq(&self, other: &http::Method) -> bool {
            self.as_str() == other.as_str()
        }
    }

    impl PartialEq<Method> for http::Method {
        fn eq(&self, other: &Method) -> bool {
            self.as_str() == other.as_str()
        }
    }

    impl From<http::StatusCode> for StatusCode {
        /// Every status of the `http` crate has three digits, like ours.
        fn from(status: http::StatusCode) -> Self {
            Self(status.as_u16())
        }
    }

    impl From<StatusCode> for http::StatusCode {
        fn from(status: StatusCode) -> Self {
            // Both hold exactly 100 to 999.
            Self::from_u16(status.0).unwrap_or(Self::INTERNAL_SERVER_ERROR)
        }
    }

    impl PartialEq<http::StatusCode> for StatusCode {
        fn eq(&self, other: &http::StatusCode) -> bool {
            self.0 == other.as_u16()
        }
    }

    impl PartialEq<StatusCode> for http::StatusCode {
        fn eq(&self, other: &StatusCode) -> bool {
            self.as_u16() == other.0
        }
    }

    impl From<http::HeaderName> for HeaderName {
        fn from(name: http::HeaderName) -> Self {
            Self(Cow::Owned(String::from(name.as_str())))
        }
    }

    impl From<&http::HeaderName> for HeaderName {
        fn from(name: &http::HeaderName) -> Self {
            Self(Cow::Owned(String::from(name.as_str())))
        }
    }

    impl From<http::HeaderValue> for HeaderValue {
        fn from(value: http::HeaderValue) -> Self {
            Self {
                bytes: Cow::Owned(value.as_bytes().to_vec()),
                sensitive: value.is_sensitive(),
            }
        }
    }

    impl TryFrom<&HeaderValue> for http::HeaderValue {
        type Error = Error;

        fn try_from(value: &HeaderValue) -> Result<Self> {
            let mut out = Self::from_bytes(value.as_bytes()).map_err(|_| {
                Error::invalid("a header value has characters not allowed in a header")
            })?;
            out.set_sensitive(value.is_sensitive());
            Ok(out)
        }
    }

    impl From<&http::HeaderMap> for Headers {
        fn from(map: &http::HeaderMap) -> Self {
            let mut headers = Self::new();
            for (name, value) in map {
                headers.append(name, value.clone());
            }
            headers
        }
    }

    impl TryFrom<&Headers> for http::HeaderMap {
        type Error = Error;

        fn try_from(headers: &Headers) -> Result<Self> {
            headers.check()?;
            let mut map = Self::with_capacity(headers.len());
            for (name, value) in headers.iter() {
                let name = http::HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| Error::invalid("a header name is not valid"))?;
                map.append(name, http::HeaderValue::try_from(value)?);
            }
            Ok(map)
        }
    }
}

#[cfg(test)]
mod tests;
