//! One undocumented behaviour as a v1 report: the payload the Worker accepts, its
//! signature, and the local warn with its issue link. The payload, the signature and
//! the texts follow go-monobank-sdk (`internal/undoc/report.go` and `link.go`), so the
//! same API change gives the same signature in both SDKs; its golden snapshots are the
//! tests' reference.

use std::fmt::Write as _;

use http::HeaderMap;
use sha2::{Digest as _, Sha256};

use super::class;
use super::probe::Mismatch;
use super::shape::Shape;
use super::vocab::{self, Action, JsonType, Kind};
use super::{FORM, NEW_ISSUE, percent_encode};

/// A payload's largest size. The body shapes are cut to fit, the response's first.
pub(crate) const MAX_PAYLOAD: usize = 16 * 1024;

/// The longest link (as for the legacy link): 6 KiB.
const MAX_LINK: usize = super::MAX_ISSUE_URL;

/// The counts a report gives are clamped to these: a larger count says nothing more.
const MAX_ATTEMPT: u32 = 100;
const MAX_OTHER_HEADERS: usize = 10_000;

/// The README section that lists what a report holds and what `autoreport` sends.
pub(crate) const README: &str = "https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports";

/// What a report says about the build and the day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Env {
    /// `monobank-rs <version>`.
    pub(crate) sdk: String,
    pub(crate) os: &'static str,
    pub(crate) arch: &'static str,
    /// The UTC day, `YYYY-MM-DD`.
    pub(crate) date: String,
}

impl Env {
    pub(crate) fn current() -> Self {
        // RFC 3339 in UTC (`2026-12-18T10:00:00Z`): the day is its first ten bytes.
        let now = jiff::Timestamp::now().to_string();
        let date = now.get(..10).unwrap_or_default().to_owned();
        Self {
            sdk: super::SDK.to_owned(),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            date,
        }
    }
}

/// Where the SDK saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place<'a> {
    /// A call: the method and the route (path template of the spec).
    Request { method: &'a str, route: &'a str },
    /// A webhook delivery, by its kind (`webhook:statement`).
    Webhook(&'static str),
}

/// How a report would leave this process: through the proxy the client sends through,
/// and whether the client's settings hold reports back (an overridden base URL, a
/// custom HTTP client). Built by the transport; webhooks take their client's.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct Via {
    pub(crate) proxy: Option<reqwest::Proxy>,
    /// Why reports of this client are never sent, if they are not.
    pub(crate) held: Option<&'static str>,
    /// The client may talk to a webhook relay in the bank's place: it is the personal
    /// API's, and the application set the base URL.
    pub(crate) relay: bool,
}

/// Whether the application set the base URL: the answers may not be the bank's.
fn own_base_url(options: &[&'static str]) -> bool {
    options
        .iter()
        .any(|o| *o == "base-url" || *o == "insecure-base-url")
}

impl Via {
    /// No proxy, nothing held: a receiver without a client.
    pub const DIRECT: Self = Self {
        proxy: None,
        held: None,
        relay: false,
    };

    /// This way, held back because the key or secret that the receiver checks with came
    /// from the application: whoever knows it signs what they like, a test server too, so
    /// an odd event is not known to be the bank's.
    #[must_use]
    pub fn with_key_of_the_app(mut self) -> Self {
        // A reason of the client's own says more.
        self.held = self.held.or(Some(
            "the receiver's secret comes from the application, so the event may not be the bank's",
        ));
        self
    }

    /// The way for a client set up with `options` and `proxy`; `personal` for the personal
    /// API's, the only one a relay answers.
    pub(crate) fn of(
        options: &[&'static str],
        proxy: Option<reqwest::Proxy>,
        personal: bool,
    ) -> Self {
        let held = if own_base_url(options) {
            Some("the client's base URL is overridden")
        } else if options.contains(&"http-client") {
            Some("the client's HTTP client is adjusted by the app")
        } else {
            None
        };
        Self {
            proxy,
            held,
            relay: personal && own_base_url(options),
        }
    }
}

impl std::fmt::Debug for Via {
    // The proxy's URL may hold a password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Via")
            .field("proxy", &self.proxy.is_some())
            .field("held", &self.held)
            .finish()
    }
}

#[cfg(test)]
thread_local! {
    static RENDERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many payloads this thread has written, for the tests to count.
#[cfg(test)]
pub(crate) fn rendered() -> usize {
    RENDERED.with(std::cell::Cell::get)
}

/// What the SDK saw when it noticed the behaviour. A report takes from it only names
/// from the fixed lists, the JSON types of the bodies, the status, the answer and the
/// attempt: never a value.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seen<'a> {
    pub(crate) place: Place<'a>,
    /// The client options that were set, by their names.
    pub(crate) options: &'a [&'static str],
    /// The attempt the answer came to, from 1.
    pub(crate) attempt: u32,
    /// The names of the query parameters sent.
    pub(crate) query: &'a [&'static str],
    /// The shape of the request's JSON body.
    pub(crate) request_body: Option<&'a Shape>,
    /// The answer's status; ignored for a webhook.
    pub(crate) status: u16,
    /// The answer's headers, or the webhook request's.
    pub(crate) headers: &'a HeaderMap,
    /// What the receiver answered a webhook; ignored for a call.
    pub(crate) answer: u16,
    /// How the report would be sent.
    pub(crate) via: &'a Via,
}

/// The parts that differ by kind.
#[derive(Debug, Clone)]
pub(crate) enum What {
    /// An enum value the SDK does not know, at a path.
    UnknownValue { path: String, value: String },
    /// A body that does not decode; the probe's mismatch, if it found one.
    Unparsed(Option<Mismatch>),
    /// A status or an error body the spec does not list; the body's JSON type.
    UnexpectedStatus(JsonType),
    /// A key the model does not read: its path (ending in `?`) and its value's type.
    NewField { path: String, got: JsonType },
}

/// One undocumented behaviour, built from typed parts. It holds the names and JSON
/// types the payload carries, and the unknown value the local link may show.
#[derive(Debug, Clone)]
pub(crate) struct Behaviour {
    pub(crate) kind: Kind,
    pub(crate) place: String,
    pub(crate) action: Action,
    pub(crate) env: Env,
    webhook: bool,

    pub(crate) client: String,
    pub(crate) options: Vec<&'static str>,
    attempt: u32,
    pub(crate) query: Vec<&'static str>,
    pub(crate) request_body: Option<Shape>,

    status: u16,
    answer: u16,
    content_type: &'static str,
    pub(crate) headers: Vec<&'static str>,
    other_headers: usize,
    rate_limit: bool,
    retry_after: bool,
    pub(crate) response_body: Option<Shape>,
    response_cut: bool,

    pub(crate) path: String,
    pub(crate) expected: JsonType,
    pub(crate) is_enum: bool,
    in_map: bool,
    missing: bool,
    hidden: bool,
    pub(crate) got: JsonType,
    /// For `unknown-value`: the value when it may be shown, else `?`. Empty otherwise.
    pub(crate) value: String,
    length: usize,
    class: &'static str,

    /// The payload, cut to [`MAX_PAYLOAD`] when the shapes allow it.
    payload: String,
    response_depth: usize,
    request_depth: usize,
    /// How it would be sent; not part of the payload.
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "read by the sender")
    )]
    pub(crate) via: Via,
}

impl Behaviour {
    /// The report of `what`, seen as `seen`, with the response body's shape.
    #[cfg(test)]
    pub(crate) fn new(
        env: Env,
        what: What,
        action: Action,
        seen: &Seen<'_>,
        response_body: Option<Shape>,
        response_cut: bool,
    ) -> Self {
        Self::draft(env, what, action, seen).with_body(response_body, response_cut)
    }

    /// A report without the answer's shape and without its payload: enough for the
    /// signature, so that one already given is not built again.
    pub(crate) fn draft(env: Env, what: What, action: Action, seen: &Seen<'_>) -> Self {
        let (place, webhook) = match seen.place {
            Place::Request { method, route } => {
                let place = format!("{method} {route}");
                if vocab::route(&place).is_some() {
                    (place, false)
                } else {
                    (vocab::UNLISTED.to_owned(), false)
                }
            }
            Place::Webhook(kind) => (kind.to_owned(), true),
        };
        let client = vocab::route(&place)
            .map(|route| route.client.clone())
            .unwrap_or_default();
        let mut options: Vec<&'static str> = seen
            .options
            .iter()
            .filter_map(|o| vocab::OPTION_NAMES.iter().find(|n| *n == o).copied())
            .collect();
        options.sort_unstable();
        options.dedup();
        let mut query: Vec<&'static str> = seen
            .query
            .iter()
            .filter_map(|q| vocab::QUERY_NAMES.iter().find(|n| *n == q).copied())
            .collect();
        query.sort_unstable();
        query.dedup();
        let facts = HeaderFacts::of(seen.headers);
        let kind = match what {
            What::UnknownValue { .. } => Kind::UnknownValue,
            What::Unparsed(_) => Kind::Unparsed,
            What::UnexpectedStatus(_) => Kind::UnexpectedStatus,
            What::NewField { .. } => Kind::NewField,
        };
        let mut report = Self {
            kind,
            place,
            action,
            env,
            webhook,
            client,
            options,
            attempt: seen.attempt.clamp(1, MAX_ATTEMPT),
            query,
            via: seen.via.clone(),
            request_body: seen.request_body.cloned(),
            status: seen.status,
            answer: seen.answer,
            content_type: facts.content_type,
            headers: facts.names,
            other_headers: facts.other.min(MAX_OTHER_HEADERS),
            rate_limit: facts.rate_limit,
            retry_after: facts.retry_after,
            response_body: None,
            response_cut: false,
            path: String::new(),
            expected: JsonType::NONE,
            is_enum: false,
            in_map: false,
            missing: false,
            hidden: false,
            got: JsonType::NONE,
            value: String::new(),
            length: 0,
            class: "",
            payload: String::new(),
            response_depth: 0,
            request_depth: 0,
        };
        match what {
            What::UnknownValue { path, value } => {
                // A field that describes a person: nothing about its value is kept.
                let hidden = vocab::describes_a_person(&path);
                report.path = path;
                report.expected = JsonType::STRING;
                report.is_enum = true;
                report.got = JsonType::STRING;
                if !hidden {
                    report.length = class::enum_length(&value);
                    report.class = class::enum_class(&value);
                    report.value = if class::shown(&value) {
                        value
                    } else {
                        "?".to_owned()
                    };
                }
            }
            What::Unparsed(mismatch) => {
                // Without a mismatch nothing says which field differs: such a report
                // is warned about, and fails validation.
                if let Some(m) = mismatch {
                    report.path = m.path;
                    report.expected = m.expected;
                    report.got = m.got;
                    report.is_enum = m.is_enum;
                    report.in_map = m.in_map;
                    report.missing = m.missing;
                    report.hidden = m.hidden || vocab::describes_a_person(&report.path);
                }
            }
            What::UnexpectedStatus(got) => {
                report.expected = JsonType::OBJECT;
                report.got = got;
            }
            What::NewField { path, got } => {
                report.path = path;
                report.expected = JsonType::OBJECT;
                report.got = got;
            }
        }
        report
    }

    /// The draft with the answer's shape, its payload written.
    pub(crate) fn with_body(mut self, body: Option<Shape>, cut: bool) -> Self {
        self.response_body = body;
        self.response_cut = cut;
        self.fit();
        self
    }

    /// The same report for a value that came as `got`, not as a string.
    pub(crate) fn came_as(mut self, got: JsonType) -> Self {
        // A hidden field always shows as a string.
        if !vocab::describes_a_person(&self.path) {
            self.got = got;
        }
        if !self.payload.is_empty() {
            self.fit();
        }
        self
    }

    /// The same report with the unknown value left out of the link and the warn too
    /// (the payload never has it).
    pub(crate) fn without_value(mut self) -> Self {
        if !self.value.is_empty() {
            "?".clone_into(&mut self.value);
        }
        self
    }

    /// Whether the report is about a hidden field, which its path may not say.
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn is_hidden(&self) -> bool {
        self.hidden || vocab::describes_a_person(&self.path)
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn is_webhook(&self) -> bool {
        self.webhook
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn status(&self) -> u16 {
        self.status
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn answer(&self) -> u16 {
        self.answer
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn attempt(&self) -> u32 {
        self.attempt
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn other_headers(&self) -> usize {
        self.other_headers
    }
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn class(&self) -> &'static str {
        self.class
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn length(&self) -> usize {
        self.length
    }

    /// The payload, compact JSON.
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender")
    )]
    pub(crate) fn payload(&self) -> &str {
        &self.payload
    }

    /// Renders the payload, cutting the response's body shape and then the request's
    /// until it fits [`MAX_PAYLOAD`].
    fn fit(&mut self) {
        #[cfg(test)]
        RENDERED.with(|rendered| rendered.set(rendered.get() + 1));
        self.response_depth = self.response_body.as_ref().map_or(0, Shape::depth) + 1;
        self.request_depth = self.request_body.as_ref().map_or(0, Shape::depth) + 1;
        loop {
            self.payload = self.wire(self.response_depth, self.request_depth);
            if self.payload.len() <= MAX_PAYLOAD {
                return;
            } else if self.response_depth > 0 {
                self.response_depth -= 1;
            } else if self.request_depth > 0 {
                self.request_depth -= 1;
            } else {
                return;
            }
        }
    }

    /// The payload with the body shapes written to these depths, in the field order of
    /// the shared example.
    fn wire(&self, response_depth: usize, request_depth: usize) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str("{\"v\":1,\"sdk\":");
        string(&self.env.sdk, &mut out);
        out.push_str(",\"platform\":{\"os\":");
        string(self.env.os, &mut out);
        out.push_str(",\"arch\":");
        string(self.env.arch, &mut out);
        out.push_str("},\"date\":");
        string(&self.env.date, &mut out);
        out.push_str(",\"kind\":");
        string(self.kind.as_str(), &mut out);
        out.push_str(",\"where\":");
        string(&self.place, &mut out);
        out.push_str(",\"options\":");
        list(&self.options, &mut out);
        out.push_str(",\"request\":");
        if self.webhook {
            out.push_str("null,\"webhook\":");
            self.webhook_part(&mut out);
        } else {
            self.request_part(request_depth, &mut out);
            out.push_str(",\"webhook\":null");
        }
        out.push_str(",\"response\":");
        self.response_part(response_depth, &mut out);
        out.push_str(",\"expected\":");
        out.push_str(&self.expected_json());
        out.push_str(",\"got\":");
        out.push_str(&self.got_json());
        out.push_str(",\"action\":");
        string(self.action.as_str(), &mut out);
        out.push('}');
        out
    }

    fn request_part(&self, depth: usize, out: &mut String) {
        out.push_str("{\"client\":");
        string(&self.client, out);
        out.push_str(",\"query\":");
        list(&self.query, out);
        out.push_str(",\"body\":");
        shape(self.request_body.as_ref(), depth, out);
        let _ = write!(out, ",\"attempt\":{}}}", self.attempt);
    }

    fn webhook_part(&self, out: &mut String) {
        let _ = write!(
            out,
            "{{\"signature\":\"valid\",\"answer\":{}}}",
            self.answer
        );
    }

    fn response_part(&self, depth: usize, out: &mut String) {
        out.push_str("{\"status\":");
        if self.webhook {
            out.push_str("null");
        } else {
            let _ = write!(out, "{}", self.status);
        }
        out.push_str(",\"contentType\":");
        string(self.content_type, out);
        out.push_str(",\"headers\":");
        list(&self.headers, out);
        let _ = write!(
            out,
            ",\"otherHeaders\":{},\"rateLimitHeaders\":{},\"retryAfter\":{},\"body\":",
            self.other_headers, self.rate_limit, self.retry_after
        );
        shape(self.response_body.as_ref(), depth, out);
        let body_depth = self.response_body.as_ref().map_or(0, Shape::depth);
        let cut = self.response_cut || depth <= body_depth;
        let _ = write!(out, ",\"bodyCut\":{cut}}}");
    }

    /// The expected part, canonical: keys in sorted order, `enum` only when true.
    fn expected_json(&self) -> String {
        let mut out = String::from("{");
        if self.is_enum {
            out.push_str("\"enum\":true,");
        }
        out.push_str("\"path\":");
        string(&self.path, &mut out);
        out.push_str(",\"type\":");
        string(&self.expected.name(), &mut out);
        out.push('}');
        out
    }

    /// The got part, canonical: for an unknown value its class and length, never the
    /// value; for a field that describes a person its type alone.
    fn got_json(&self) -> String {
        let mut out = String::from("{");
        if !self.class.is_empty() {
            out.push_str("\"class\":");
            string(self.class, &mut out);
            let _ = write!(out, ",\"length\":{},", self.length);
        }
        out.push_str("\"type\":");
        string(&self.got.name(), &mut out);
        out.push('}');
        out
    }

    /// The hex SHA-256 of `v1|kind|where|expected|got|action`, with expected and got as
    /// canonical JSON: the same in every process and build, and in Go, that sees the
    /// same behaviour. The day, the version, the platform, the options, the headers,
    /// the attempt and the shapes are left out.
    pub(crate) fn signature(&self) -> String {
        let text = format!(
            "v1|{}|{}|{}|{}|{}",
            self.kind.as_str(),
            self.place,
            self.expected_json(),
            self.got_json(),
            self.action.as_str()
        );
        let digest = Sha256::digest(text.as_bytes());
        let mut hex = String::with_capacity(64);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    /// The issue's title: `Undocumented behaviour: <kind> <where>`, then ` (<path>)` when
    /// the path is at most 100 bytes of names joined by `.`, with no element and no
    /// unknown key.
    pub(crate) fn title(&self) -> String {
        let title = format!(
            "Undocumented behaviour: {} {}",
            self.kind.as_str(),
            self.place
        );
        let path = &self.path;
        let plain = !path.is_empty()
            && path.len() <= 100
            && path.split('.').all(|seg| {
                !seg.is_empty()
                    && seg.len() <= 64
                    && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            });
        if plain {
            format!("{title} ({path})")
        } else {
            title
        }
    }

    /// One sentence on what happened (Go's `Reason`), such as `GET
    /// /personal/client-info answered 200, and accounts[].type was "newCard", which the
    /// SDK does not know; decoded as unknown.`
    pub(crate) fn reason(&self) -> String {
        let mut out = if self.place == vocab::UNLISTED {
            "An endpoint the SDK does not list".to_owned()
        } else {
            self.place.clone()
        };
        if self.webhook {
            out.push_str(" delivered an event");
        } else {
            let _ = write!(out, " answered {}", self.status);
        }
        let path = if self.path.is_empty() {
            "the body"
        } else {
            self.path.as_str()
        };
        match self.kind {
            Kind::UnknownValue => {
                let _ = write!(out, ", and {path} was ");
                if self.value == "?" || self.value.is_empty() {
                    out.push_str("a value");
                } else {
                    let _ = write!(out, "\"{}\"", self.value);
                }
                out.push_str(", which the SDK does not know");
            }
            Kind::Unparsed => {
                if self.missing {
                    let _ = write!(out, ", and {path} was missing");
                } else if self.got.is_none() && self.response_body.is_none() {
                    out.push_str(", and the body is not JSON the SDK can read");
                } else if self.got.is_none() {
                    out.push_str(", and the SDK could not tell which field differs");
                } else {
                    let place = if self.in_map {
                        format!("a value in {path}")
                    } else {
                        path.to_owned()
                    };
                    if self.hidden {
                        // Its type is not told, so neither is what was expected.
                        let _ = write!(
                            out,
                            ", and {place} was a value, which the SDK could not read"
                        );
                    } else {
                        let _ = write!(
                            out,
                            ", and {place} was {} where the SDK expects {}",
                            self.got.article(),
                            self.expected.article()
                        );
                    }
                }
            }
            Kind::UnexpectedStatus => {
                out.push_str(", a status or an error body the SDK does not expect");
            }
            Kind::NewField => {
                let object = path.trim_end_matches('?').trim_end_matches('.');
                let object = if object.is_empty() {
                    "the body"
                } else {
                    object
                };
                let _ = write!(
                    out,
                    ", and {object} had a field the SDK does not know, holding {}",
                    self.got.article()
                );
            }
        }
        let _ = write!(out, "; {}.", self.action.text());
        out
    }

    /// The form's `shape` field: one JSON object with the request (or the webhook), the
    /// response, and the expected and got parts, each on a line. The got part shows the
    /// unknown value itself when it may be shown.
    fn link_shape(&self, response_depth: usize, request_depth: usize) -> String {
        let mut out = String::from("{\n");
        if self.webhook {
            out.push_str("  \"webhook\": ");
            self.webhook_part(&mut out);
        } else {
            out.push_str("  \"request\": ");
            self.request_part(request_depth, &mut out);
        }
        out.push_str(",\n  \"response\": ");
        self.response_part(response_depth, &mut out);
        out.push_str(",\n  \"expected\": ");
        out.push_str(&self.expected_json());
        out.push_str(",\n  \"got\": {\"type\":");
        string(&self.got.name(), &mut out);
        if !self.value.is_empty() {
            out.push_str(",\"value\":");
            string(&self.value, &mut out);
        }
        out.push_str("}\n}");
        out
    }

    /// The link that opens the issue form filled in, at most 6 KiB: the response's body
    /// shape is cut first, then the request's, then the shape is left out. Opening it
    /// sends nothing.
    pub(crate) fn issue_url(&self) -> String {
        let (mut response, mut request) = (self.response_depth, self.request_depth);
        loop {
            let link = self.link(&self.link_shape(response, request));
            if link.len() <= MAX_LINK {
                return link;
            } else if response > 0 {
                response -= 1;
            } else if request > 0 {
                request -= 1;
            } else {
                return self.link("");
            }
        }
    }

    fn link(&self, shape: &str) -> String {
        let platform = format!("{} {}", self.env.os, self.env.arch);
        let reason = self.reason();
        let title = self.title();
        let mut url = format!("{NEW_ISSUE}?template={FORM}");
        for (name, value) in [
            ("title", title.as_str()),
            ("sdk", self.env.sdk.as_str()),
            ("platform", platform.as_str()),
            ("kind", self.kind.as_str()),
            ("where", self.place.as_str()),
            ("reason", reason.as_str()),
            ("shape", shape),
        ] {
            url.push('&');
            url.push_str(name);
            url.push('=');
            percent_encode(value, &mut url);
        }
        url
    }

    /// The text of the warn: the reason, the link, and what `autoreport` does.
    pub(crate) fn warn(&self, sending: Sending) -> String {
        let reason = self.reason();
        let url = self.issue_url();
        let hint = match sending {
            Sending::On => format!(
                "The `autoreport` feature is on, so the SDK may send this report, within its \
                 limits (names and types only, no values), see {README}."
            ),
            Sending::Held(why) => format!(
                "The `autoreport` feature is on, but this report is not sent: {why} ({README})."
            ),
            Sending::Off => format!(
                "Turn on the `autoreport` feature to send such reports automatically: it \
                 sends only the shape, no values ({README})."
            ),
        };
        let nothing = if sending == Sending::On {
            ""
        } else {
            " (nothing has been sent)"
        };
        format!(
            "monobank did something this SDK does not describe: {reason}\nReport it \
             here{nothing}:\n{url}\n{hint}"
        )
    }
}

/// Whether a report is sent, for the warn's last line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sending {
    /// Without the `autoreport` feature.
    #[cfg_attr(
        feature = "autoreport",
        allow(dead_code, reason = "the warn without the sender's")
    )]
    Off,
    /// With it, and this report goes out.
    On,
    /// With it, but this report is held back, for this reason.
    #[cfg_attr(not(feature = "autoreport"), allow(dead_code, reason = "the sender's"))]
    Held(&'static str),
}

/// What a report takes from the headers.
struct HeaderFacts {
    content_type: &'static str,
    names: Vec<&'static str>,
    other: usize,
    rate_limit: bool,
    retry_after: bool,
}

impl HeaderFacts {
    fn of(headers: &HeaderMap) -> Self {
        let content_type = headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| {
                let media = v.split(';').next().unwrap_or_default().trim();
                let media = media.to_ascii_lowercase();
                vocab::CONTENT_TYPES.iter().find(|t| **t == media).copied()
            })
            .unwrap_or(vocab::OTHER_CONTENT_TYPE);
        let mut names = Vec::new();
        let mut other = 0;
        let mut rate_limit = false;
        let mut retry_after = false;
        // Each name once, as Go counts the keys of its header map.
        for name in headers.keys() {
            let name = name.as_str();
            match vocab::HEADER_NAMES
                .iter()
                .find(|known| known.eq_ignore_ascii_case(name))
            {
                Some(known) => names.push(*known),
                None => other += 1,
            }
            rate_limit |= name.starts_with(vocab::RATE_LIMIT_PREFIX);
            retry_after |= name == "retry-after" || name == "x-rate-limit-retry-after-seconds";
        }
        names.sort_unstable();
        names.dedup();
        Self {
            content_type,
            names,
            other,
            rate_limit,
            retry_after,
        }
    }
}

fn string(text: &str, out: &mut String) {
    match serde_json::to_string(text) {
        Ok(quoted) => out.push_str(&quoted),
        Err(_) => out.push_str("\"\""),
    }
}

fn list(items: &[&str], out: &mut String) {
    out.push('[');
    for (at, item) in items.iter().enumerate() {
        if at > 0 {
            out.push(',');
        }
        string(item, out);
    }
    out.push(']');
}

fn shape(shape: Option<&Shape>, depth: usize, out: &mut String) {
    match shape {
        Some(shape) => shape.write(out, depth),
        None => out.push_str("null"),
    }
}
