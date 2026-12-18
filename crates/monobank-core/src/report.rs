//! Reports of what monobank did that the SDK does not describe or handle: a message for
//! the developer and a link that opens the SDK's issue form "Undocumented API
//! behaviour" (`.github/ISSUE_TEMPLATE/undocumented.yml`) with its fields filled in.
//! Nothing is sent: the issue is created only if someone submits that form.
//!
//! The crates make the [`Undocumented`] description; it must never hold a value from a
//! request or an answer (ids, amounts, names, IBANs), because the issue is public. The
//! personal webhook's `UnparsedEvent::report` is the first user.

use std::fmt::{self, Write as _};

/// The page that opens a new issue in the SDK's repository.
const NEW_ISSUE: &str = "https://github.com/OlexiyOdarchuk/monobank-rs/issues/new";

/// The form the link opens; its field ids are those of go-monobank-sdk's form.
const FORM: &str = "undocumented.yml";

/// The longest [`Report::issue_url`], as in go-monobank-sdk: 6 KiB. Browsers, proxies
/// and GitHub take a few KiB of URL; a JSON shape is cut to stay within it.
pub const MAX_ISSUE_URL: usize = 6144;

/// What the SDK saw, described without a value from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undocumented<'a> {
    /// The crate and its version, the form's `sdk`:
    /// `concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"))`.
    pub sdk: &'a str,
    /// What kind of thing it is, the form's `kind`, such as `unparsed-event`.
    pub kind: &'a str,
    /// Where it was seen, the form's `where`, such as `webhook:personal`.
    pub location: &'a str,
    /// The first sentence of the message, such as `monobank sent an event this SDK
    /// could not read`.
    pub headline: &'a str,
    /// A short subject for the title, such as a field path.
    pub subject: &'a str,
    /// What happened, the form's `reason`: such as a field path, what was expected and
    /// what came.
    pub reason: &'a str,
    /// The form's `shape`.
    pub shape: Shape<'a>,
}

/// The form's `shape` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape<'a> {
    /// JSON with every value replaced by its type: cut, with a note, when the link would
    /// be longer than [`MAX_ISSUE_URL`].
    Json(&'a str),
    /// A short text, kept whole, such as `(not JSON: 42 bytes)`.
    Text(&'a str),
}

impl Undocumented<'_> {
    /// The message and the link. Every field but a [`Shape::Json`] is kept whole; that
    /// one is cut until the link fits in [`MAX_ISSUE_URL`].
    #[must_use]
    pub fn report(&self) -> Report {
        let mut shape = match self.shape {
            Shape::Json(text) | Shape::Text(text) => text.to_owned(),
        };
        let cuttable = matches!(self.shape, Shape::Json(_));
        let mut cut = false;
        loop {
            let field = if cut {
                format!("{shape}... (cut to fit the link)")
            } else {
                shape.clone()
            };
            let issue_url = self.link(&field);
            let over = issue_url.len().saturating_sub(MAX_ISSUE_URL);
            if over == 0 || !cuttable || shape.is_empty() {
                let message = format!(
                    "{}: {}.\nPlease report it so we can fix it (nothing is sent \
                     automatically):\n{issue_url}",
                    self.headline, self.reason
                );
                return Report { message, issue_url };
            }
            // A byte of the shape is at most 3 in the link (`%7B`): this cuts at least a
            // third of what is needed; the loop cuts on until it fits.
            let mut keep = shape.len().saturating_sub(over.div_ceil(3));
            while !shape.is_char_boundary(keep) {
                keep = keep.saturating_sub(1);
            }
            shape.truncate(keep);
            cut = true;
        }
    }

    fn link(&self, shape: &str) -> String {
        let title = format!(
            "Undocumented behaviour: {} {} ({})",
            self.kind, self.location, self.subject
        );
        let platform = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
        let mut url = format!("{NEW_ISSUE}?template={FORM}");
        for (name, value) in [
            ("title", title.as_str()),
            ("sdk", self.sdk),
            ("platform", platform.as_str()),
            ("kind", self.kind),
            ("where", self.location),
            ("reason", self.reason),
            ("shape", shape),
        ] {
            url.push('&');
            url.push_str(name);
            url.push('=');
            percent_encode(value, &mut url);
        }
        url
    }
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
        Undocumented {
            sdk: "monobank-personal 1.2.3",
            kind: "unparsed-event",
            location: "webhook:personal",
            headline: "monobank sent an event this SDK could not read",
            subject: "data.amount",
            reason: "data.amount: expected an integer (i64), got a string",
            shape,
        }
    }

    #[test]
    fn the_link_fills_the_form_by_its_field_ids() {
        let report = sample(Shape::Json(r#"{"amount":string}"#)).report();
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
            "Undocumented behaviour: unparsed-event webhook:personal (data.amount)"
        );
        assert_eq!(value("sdk"), "monobank-personal 1.2.3");
        assert_eq!(
            value("platform"),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        );
        assert_eq!(value("kind"), "unparsed-event");
        assert_eq!(value("where"), "webhook:personal");
        assert_eq!(
            value("reason"),
            "data.amount: expected an integer (i64), got a string"
        );
        assert_eq!(value("shape"), r#"{"amount":string}"#);
        assert_eq!(
            report.message(),
            format!(
                "monobank sent an event this SDK could not read: data.amount: expected an \
                 integer (i64), got a string.\nPlease report it so we can fix it (nothing \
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
        let big = format!("[{}]", vec!["{\"amount\":number}"; 2000].join(","));
        let report = sample(Shape::Json(&big)).report();
        let url = report.issue_url();
        assert_eq!(MAX_ISSUE_URL, 6144);
        assert!(url.len() <= MAX_ISSUE_URL, "{}", url.len());
        assert!(
            url.len() > MAX_ISSUE_URL - 100,
            "cut too much: {}",
            url.len()
        );
        let params = params(url);
        let shape = &params.last().unwrap().1;
        assert!(shape.ends_with("... (cut to fit the link)"), "{shape}");
        assert_eq!(
            params[6].1,
            "data.amount: expected an integer (i64), got a string"
        );
        // A text shape is kept whole, and a small JSON one is not cut.
        let report = sample(Shape::Text("(not JSON: 42 bytes)")).report();
        assert_eq!(params_last(report.issue_url()), "(not JSON: 42 bytes)");
        let report = sample(Shape::Json("{}")).report();
        assert_eq!(params_last(report.issue_url()), "{}");
    }

    fn params_last(url: &str) -> String {
        params(url).pop().unwrap().1
    }
}
