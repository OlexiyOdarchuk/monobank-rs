//! Reports of what monobank did that the SDK does not describe or handle: a message for
//! the developer and a link that opens the SDK's issue form "Undocumented API
//! behaviour" (`.github/ISSUE_TEMPLATE/undocumented.yml`) with its fields filled in.
//! Nothing is sent: the issue is created only if someone submits that form.
//!
//! The SDK's crates make the description (`Undocumented`, internal); it must never hold
//! a value from a request or an answer (ids, amounts, names, IBANs), because the issue
//! is public. Apps get the [`Report`], such as from the personal webhook's
//! `UnparsedEvent::report`.

use std::fmt::{self, Write as _};

/// The page that opens a new issue in the SDK's repository.
const NEW_ISSUE: &str = "https://github.com/OlexiyOdarchuk/monobank-rs/issues/new";

/// The form the link opens; its field ids are those of go-monobank-sdk's form.
const FORM: &str = "undocumented.yml";

/// The longest [`Report::issue_url`], as in go-monobank-sdk: 6 KiB. Browsers, proxies
/// and GitHub take a few KiB of URL; a JSON shape is cut to stay within it.
pub const MAX_ISSUE_URL: usize = 6144;

/// The form's `sdk` for every report: the SDK and its (workspace) version, never a
/// crate's name.
pub const SDK: &str = concat!("monobank-rs ", env!("CARGO_PKG_VERSION"));

/// The form's `kind` for a body the SDK could not parse. The kinds are shared with
/// go-monobank-sdk; the others will be `unexpected-status` and `new-field` (#127).
pub const KIND_UNPARSED: &str = "unparsed";

/// The form's `kind` for a value the SDK does not know, such as a business webhook's
/// `X-Bank-Event-Type`. The report says how the value is written, never the value.
pub const KIND_UNKNOWN_VALUE: &str = "unknown-value";

/// What the SDK saw, described without a value from it. Internal to the SDK's crates
/// (hidden from the docs, may change in any release): apps get a [`Report`] from them,
/// such as `UnparsedEvent::report`. Made with [`Undocumented::new`];
/// more parts may come (the request, the answer), so it cannot be built by its fields.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
#[doc(hidden)]
pub struct Undocumented<'a> {
    /// What kind of thing it is, the form's `kind`, such as [`KIND_UNPARSED`].
    pub kind: &'a str,
    /// Where it was seen, the form's `where`, such as `webhook:statement`.
    pub location: &'a str,
    /// The first sentence of the message, such as `monobank sent an event this SDK
    /// could not read`.
    pub headline: &'a str,
    /// A short subject for the title: the field path. The title shows it in
    /// parentheses only when it is a path of JSON names, see [`is_path`]; anything else
    /// (`body`, empty) is left out.
    pub subject: &'a str,
    /// What happened, the form's `reason`: the field path, the JSON type expected and
    /// the one that came. No model type names.
    pub reason: &'a str,
    /// The form's `shape`.
    pub shape: Shape<'a>,
}

/// The form's `shape` field. Internal, as [`Undocumented`] is.
#[derive(Clone, Copy)]
#[non_exhaustive]
#[doc(hidden)]
pub enum Shape<'a> {
    /// JSON with a JSON type name as every leaf (`{"amount":"string"}`), written by the
    /// function for at most the given number of bytes. It must stay valid JSON when it
    /// has to stop early, and say so inside the JSON (a member or an element that says
    /// it was cut). The report asks for less until the link fits in [`MAX_ISSUE_URL`].
    Json(&'a dyn Fn(usize) -> String),
    /// A short text, kept whole, such as `(not JSON: 42 bytes)`.
    Text(&'a str),
}

impl fmt::Debug for Shape<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(_) => f.write_str("Json(..)"),
            Self::Text(text) => f.debug_tuple("Text").field(text).finish(),
        }
    }
}

impl<'a> Undocumented<'a> {
    /// A description from its parts; see the fields.
    #[must_use]
    pub fn new(
        kind: &'a str,
        location: &'a str,
        headline: &'a str,
        subject: &'a str,
        reason: &'a str,
        shape: Shape<'a>,
    ) -> Self {
        Self {
            kind,
            location,
            headline,
            subject,
            reason,
            shape,
        }
    }

    /// The message and the link. The link never grows past [`MAX_ISSUE_URL`]: the
    /// shape gets fewer bytes first; if that is not enough (long text), the shape's
    /// text, the subject, the place, the kind and last the reason are cut in that
    /// order, with `...`. The message keeps the reason whole.
    #[must_use]
    pub fn report(&self) -> Report {
        let mut budget = MAX_ISSUE_URL;
        let mut text = match self.shape {
            Shape::Json(_) => String::new(),
            Shape::Text(text) => text.to_owned(),
        };
        // In the order they are cut; the reason, the most useful, last.
        let mut fields = [self.subject, self.location, self.kind, self.reason].map(str::to_owned);
        loop {
            let shape = match self.shape {
                Shape::Json(write) => write(budget),
                Shape::Text(_) => text.clone(),
            };
            let [subject, location, kind, reason] = &fields;
            let issue_url = link(kind, location, subject, reason, &shape);
            let over = issue_url.len().saturating_sub(MAX_ISSUE_URL);
            // A byte is at most 3 in the link (`%7B`): this cuts at least a third of
            // what is needed; the loop goes on until it fits.
            let less = over.div_ceil(3);
            let cut = if over == 0 {
                false
            } else if matches!(self.shape, Shape::Json(_)) && budget > 0 {
                // From what was written, not from the room it had, so the writer runs
                // a few times only.
                budget = budget.min(shape.len()).saturating_sub(less);
                true
            } else {
                std::iter::once(&mut text)
                    .chain(fields.iter_mut())
                    .find(|field| !field.is_empty())
                    .map(|field| shorten(field, less))
                    .is_some()
            };
            if !cut {
                let message = format!(
                    "{}: {}.\nPlease report it so we can fix it (nothing is sent \
                     automatically):\n{issue_url}",
                    self.headline, self.reason
                );
                return Report { message, issue_url };
            }
        }
    }
}

/// Whether `subject` may be shown in the title, as go-monobank-sdk checks it: at
/// most 100 bytes of ASCII names (letters, digits, `_`, `-`) joined by `.`, no array
/// positions. A header's name (`X-Bank-Event-Type`) is one. The caller passes only
/// names the SDK knows (`body` is not one).
#[doc(hidden)]
#[must_use]
pub fn is_path(subject: &str) -> bool {
    subject.len() <= 100
        && subject != "body"
        && subject.split('.').all(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

/// Makes `text` at least `less` bytes (and at least one) shorter: cut on a char
/// boundary and ended with `...`, or empty.
fn shorten(text: &mut String, less: usize) {
    let mut keep = text.len().saturating_sub(less.max(1) + 3);
    while !text.is_char_boundary(keep) {
        keep = keep.saturating_sub(1);
    }
    text.truncate(keep);
    if !text.is_empty() {
        text.push_str("...");
    }
}

/// The link that opens the form with these fields.
fn link(kind: &str, location: &str, subject: &str, reason: &str, shape: &str) -> String {
    let title = if is_path(subject) {
        format!("Undocumented behaviour: {kind} {location} ({subject})")
    } else {
        format!("Undocumented behaviour: {kind} {location}")
    };
    let platform = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let mut url = format!("{NEW_ISSUE}?template={FORM}");
    for (name, value) in [
        ("title", title.as_str()),
        ("sdk", SDK),
        ("platform", platform.as_str()),
        ("kind", kind),
        ("where", location),
        ("reason", reason),
        ("shape", shape),
    ] {
        url.push('&');
        url.push_str(name);
        url.push('=');
        percent_encode(value, &mut url);
    }
    url
}

/// Percent-encodes everything but RFC 3986's unreserved characters, so the text is one
/// query value whatever it holds.
fn percent_encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` never fails.
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

/// A message for the developer asking to report what the SDK saw, and a link that opens
/// a prefilled issue. Neither holds a value from the request or the answer. `Display`
/// is the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    message: String,
    issue_url: String,
}

impl Report {
    /// The text to show or log: what happened, a request to report it, and the link.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The link that opens the issue form with its fields filled in, percent-encoded,
    /// at most [`MAX_ISSUE_URL`] bytes.
    #[must_use]
    pub fn issue_url(&self) -> &str {
        &self.issue_url
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The link's query as names and decoded values, checked to be percent-encoded.
    fn params(url: &str) -> Vec<(String, String)> {
        let query = url
            .strip_prefix(NEW_ISSUE)
            .unwrap()
            .strip_prefix('?')
            .unwrap();
        query
            .split('&')
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap();
                assert!(
                    value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)),
                    "{name}={value}"
                );
                let mut bytes = Vec::new();
                let mut rest = value.as_bytes();
                while let Some((&byte, tail)) = rest.split_first() {
                    if byte == b'%' {
                        let hex = std::str::from_utf8(&tail[..2]).unwrap();
                        bytes.push(u8::from_str_radix(hex, 16).unwrap());
                        rest = &tail[2..];
                    } else {
                        bytes.push(byte);
                        rest = tail;
                    }
                }
                (name.to_owned(), String::from_utf8(bytes).unwrap())
            })
            .collect()
    }

    fn sample(shape: Shape<'_>) -> Undocumented<'_> {
        Undocumented::new(
            KIND_UNPARSED,
            "webhook:statement",
            "monobank sent an event this SDK could not read",
            "data.amount",
            "data.amount: expected an integer, got a string",
            shape,
        )
    }

    /// A shape of `count` members, valid JSON within `budget`.
    fn members(count: usize) -> impl Fn(usize) -> String {
        move |budget| {
            let mut out = String::from("{");
            for at in 0..count {
                if at > 0 {
                    out.push(',');
                }
                if out.len() + 40 > budget {
                    out.push_str(r#""...":"cut to fit the link"}"#);
                    return out;
                }
                out.push_str(r#""amount":"number""#);
            }
            out.push('}');
            out
        }
    }

    #[test]
    fn the_link_fills_the_form_by_its_field_ids() {
        let report = sample(Shape::Json(&members(1))).report();
        let params = params(report.issue_url());
        let names: Vec<&str> = params.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "template", "title", "sdk", "platform", "kind", "where", "reason", "shape"
            ]
        );
        let value = |name: &str| {
            params
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
                .unwrap()
        };
        assert_eq!(value("template"), "undocumented.yml");
        assert_eq!(
            value("title"),
            "Undocumented behaviour: unparsed webhook:statement (data.amount)"
        );
        assert_eq!(
            value("sdk"),
            concat!("monobank-rs ", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            value("platform"),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        );
        assert_eq!(value("kind"), "unparsed");
        assert_eq!(value("where"), "webhook:statement");
        assert_eq!(
            value("reason"),
            "data.amount: expected an integer, got a string"
        );
        assert_eq!(value("shape"), r#"{"amount":"number"}"#);
        assert_eq!(
            report.message(),
            format!(
                "monobank sent an event this SDK could not read: data.amount: expected an \
                 integer, got a string.\nPlease report it so we can fix it (nothing \
                 is sent automatically):\n{}",
                report.issue_url()
            )
        );
        assert_eq!(report.to_string(), report.message());
        // The form has those ids.
        let form = include_str!("../../../.github/ISSUE_TEMPLATE/undocumented.yml");
        for id in ["sdk", "platform", "kind", "where", "reason", "shape"] {
            // By line: a Windows checkout has CRLF.
            assert!(
                form.lines().any(|line| line.trim() == format!("id: {id}")),
                "{id}"
            );
        }
    }

    #[test]
    fn only_a_json_shape_is_cut_to_fit_6_kib() {
        let write = members(2000);
        let report = sample(Shape::Json(&write)).report();
        let url = report.issue_url();
        assert_eq!(MAX_ISSUE_URL, 6144);
        assert!(url.len() <= MAX_ISSUE_URL, "{}", url.len());
        assert!(
            url.len() > MAX_ISSUE_URL - 200,
            "cut too much: {}",
            url.len()
        );
        let shape = params_last(url);
        assert!(
            shape.ends_with(r#","...":"cut to fit the link"}"#),
            "{shape}"
        );
        let _: serde_json::Value = serde_json::from_str(&shape).unwrap();
        assert_eq!(
            params(url)[6].1,
            "data.amount: expected an integer, got a string"
        );
        // A text shape is kept whole, and a small JSON one is not cut.
        let report = sample(Shape::Text("(not JSON: 42 bytes)")).report();
        assert_eq!(params_last(report.issue_url()), "(not JSON: 42 bytes)");
        let report = sample(Shape::Json(&members(2))).report();
        assert_eq!(
            params_last(report.issue_url()),
            r#"{"amount":"number","amount":"number"}"#
        );
    }

    #[test]
    fn the_link_never_passes_6_kib() {
        let long = "data.amount: ".to_owned() + &"й".repeat(4000);
        let text = "ї".repeat(3000);
        let write = members(2000);
        for shape in [Shape::Json(&write), Shape::Text(&text)] {
            let mut undocumented = sample(shape);
            undocumented.reason = &long;
            undocumented.subject = &long;
            let report = undocumented.report();
            let url = report.issue_url();
            assert!(url.len() <= MAX_ISSUE_URL, "{}", url.len());
            assert!(url.len() > MAX_ISSUE_URL - 100, "{}", url.len());
            // Cut on a char boundary: every value decodes as UTF-8.
            let params = params(url);
            assert!(params[6].1.ends_with("..."), "{}", params[6].1);
            assert!(report.message().contains(&long));
        }
    }

    #[test]
    fn only_a_path_goes_in_the_title() {
        // A header's name is a subject too, as go-monobank-sdk shows it (business
        // webhooks: an `X-Bank-Event-Type` the SDK does not know).
        assert_eq!(KIND_UNKNOWN_VALUE, "unknown-value");
        for path in [
            "data",
            "data.statementItem.amount",
            "a_b",
            "X-Bank-Event-Type",
        ] {
            assert!(is_path(path), "{path}");
        }
        let long = "a".repeat(101);
        for other in [
            "",
            "body",
            "data.",
            ".a",
            "a[]",
            "a[0]",
            "data.list[1].a",
            "a b",
            "й",
            "data.?",
            "[1]",
            &long,
        ] {
            assert!(!is_path(other), "{other}");
        }
        let mut undocumented = sample(Shape::Text("(not JSON: 3 bytes)"));
        undocumented.subject = "body";
        let report = undocumented.report();
        assert_eq!(
            params(report.issue_url())[1].1,
            "Undocumented behaviour: unparsed webhook:statement"
        );
    }

    fn params_last(url: &str) -> String {
        params(url).pop().unwrap().1
    }
}
