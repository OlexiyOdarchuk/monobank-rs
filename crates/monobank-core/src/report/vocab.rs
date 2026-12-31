//! The closed vocabulary of a report: every string a payload holds comes from here, from
//! the JSON names of the SDK's models (checked against `vocabulary.json`), or from the
//! build (version, platform, day). The lists are shared with go-monobank-sdk
//! (`internal/undoc/vocab.go`) and the report Worker (`edge/report/`); where Rust has
//! names of its own (options, platform), both sets are in the Worker's list.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// What kind of undocumented behaviour a report describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A value of a string enum the SDK does not know.
    UnknownValue,
    /// A body that does not decode into the SDK's model.
    Unparsed,
    /// A status, or an error body, the spec does not list.
    UnexpectedStatus,
    /// A key the SDK's model does not read.
    NewField,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::UnknownValue => "unknown-value",
            Self::Unparsed => "unparsed",
            Self::UnexpectedStatus => "unexpected-status",
            Self::NewField => "new-field",
        }
    }
}

/// What the SDK did with the behaviour. The names are the shared ones, Go's handler
/// names included (`OnUnparsed` is the personal receiver's `WebhookEvent::Unparsed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum Action {
    /// The value was kept as `Unknown`, or the new key was skipped.
    DecodedAsUnknown,
    /// The call returned `Error::Decode`.
    ReturnedDecodeError,
    /// The call returned `Error::Api`.
    ReturnedApiError,
    /// The receiver answered 200 and passed the event to the handler as `Unparsed`.
    Answered200ToOnUnparsed,
    /// The receiver answered 200 and passed the event to the handler as `Unknown`.
    Answered200ToOnUnknownType,
    /// The receiver answered 400.
    Answered400,
    /// The receiver answered 500.
    Answered500,
}

impl Action {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::DecodedAsUnknown => "decoded-as-unknown",
            Self::ReturnedDecodeError => "returned-decode-error",
            Self::ReturnedApiError => "returned-api-error",
            Self::Answered200ToOnUnparsed => "answered-200-to-OnUnparsed",
            Self::Answered200ToOnUnknownType => "answered-200-to-OnUnknownType",
            Self::Answered400 => "answered-400",
            Self::Answered500 => "answered-500",
        }
    }

    /// The action as the reason sentence says it (Go's `actionText`).
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::DecodedAsUnknown => "decoded as unknown",
            Self::ReturnedDecodeError => "returned a decode error",
            Self::ReturnedApiError => "returned an API error",
            Self::Answered200ToOnUnparsed => "answered 200 and passed the event to OnUnparsed",
            Self::Answered200ToOnUnknownType => {
                "answered 200 and passed the event to OnUnknownType"
            }
            Self::Answered400 => "answered 400",
            Self::Answered500 => "answered 500",
        }
    }

    /// The answer a webhook action implies, if it implies one.
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn answer(self) -> Option<u16> {
        match self {
            Self::Answered200ToOnUnparsed | Self::Answered200ToOnUnknownType => Some(200),
            Self::Answered400 => Some(400),
            Self::Answered500 => Some(500),
            _ => None,
        }
    }

    /// Whether `kind` may come with this action (Go's `kindActions`).
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn fits(self, kind: Kind) -> bool {
        match kind {
            Kind::UnknownValue => {
                matches!(
                    self,
                    Self::DecodedAsUnknown | Self::Answered200ToOnUnknownType
                )
            }
            Kind::Unparsed => matches!(
                self,
                Self::ReturnedDecodeError
                    | Self::Answered200ToOnUnparsed
                    | Self::Answered400
                    | Self::Answered500
            ),
            Kind::UnexpectedStatus => self == Self::ReturnedApiError,
            Kind::NewField => self == Self::DecodedAsUnknown,
        }
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn webhook_only(self) -> bool {
        self.answer().is_some()
    }

    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn response_only(self) -> bool {
        matches!(self, Self::ReturnedDecodeError | Self::ReturnedApiError)
    }
}

/// A set of JSON types. An expected or a received type is one type; a shape may merge
/// several into a union, written in the order the names sort (`integer|string`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct JsonType(u8);

impl JsonType {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const ARRAY: Self = Self(1);
    pub(crate) const BOOLEAN: Self = Self(1 << 1);
    pub(crate) const INTEGER: Self = Self(1 << 2);
    pub(crate) const NULL: Self = Self(1 << 3);
    pub(crate) const NUMBER: Self = Self(1 << 4);
    pub(crate) const OBJECT: Self = Self(1 << 5);
    pub(crate) const STRING: Self = Self(1 << 6);

    /// The one place the type names are spelled, in the order of the bits.
    pub(crate) const NAMES: [&'static str; 7] = [
        "array", "boolean", "integer", "null", "number", "object", "string",
    ];

    pub(crate) fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) fn is_none(self) -> bool {
        self.0 == 0
    }

    /// Exactly one type.
    pub(crate) fn single(self) -> bool {
        self.0 != 0 && self.0 & (self.0 - 1) == 0 && self.0 < 1 << Self::NAMES.len()
    }

    /// The names joined by `|`, or `""` for none.
    pub(crate) fn name(self) -> String {
        let mut out = String::new();
        for (bit, name) in Self::NAMES.iter().enumerate() {
            if self.0 & (1 << bit) != 0 {
                if !out.is_empty() {
                    out.push('|');
                }
                out.push_str(name);
            }
        }
        out
    }

    /// The type with its article, for the reason sentence (Go's `article`).
    pub(crate) fn article(self) -> String {
        match self {
            Self::ARRAY | Self::INTEGER | Self::OBJECT => format!("an {}", self.name()),
            Self::NULL => "null".to_owned(),
            Self::BOOLEAN => "a boolean".to_owned(),
            t if t.single() => format!("a {}", t.name()),
            _ => "a value of another kind".to_owned(),
        }
    }
}

/// The kinds of webhook. Personal and corporate statement webhooks share one: the
/// receiver cannot tell them apart.
#[cfg_attr(
    not(feature = "autoreport"),
    allow(dead_code, reason = "for the sender's check")
)]
pub(crate) const WEBHOOKS: [&str; 4] = [
    "webhook:statement",
    "webhook:acquiring",
    "webhook:installment",
    "webhook:business",
];

/// The `where` of a request whose route is not in the vocabulary. Its report gives the
/// warn and the link, and is never sent.
pub(crate) const UNLISTED: &str = "endpoint:unlisted";

/// The response headers a report names; others are only counted.
pub(crate) const HEADER_NAMES: [&str; 7] = [
    "Content-Length",
    "Content-Type",
    "Date",
    "Retry-After",
    "Server",
    "Trace-Id",
    "X-Request-Id",
];

/// The rate limit headers corp-api sends start with this (lowercase, as `http` keeps
/// names). A report says whether there were any, not which.
pub(crate) const RATE_LIMIT_PREFIX: &str = "x-rate-limit-";

/// The media types a report names; any other is [`OTHER_CONTENT_TYPE`].
pub(crate) const CONTENT_TYPES: [&str; 8] = [
    "application/json",
    "application/octet-stream",
    "application/pdf",
    "application/xml",
    "text/csv",
    "text/html",
    "text/plain",
    "text/xml",
];

pub(crate) const OTHER_CONTENT_TYPE: &str = "other";

/// The query parameters the SDKs' clients set, this one's and go-monobank-sdk's. A report
/// names a parameter only when it is here.
pub(crate) const QUERY_NAMES: [&str; 29] = [
    "bookingStatus",
    "cancelRef",
    "cardToken",
    "code",
    "cursor",
    "dateFrom",
    "dateTo",
    "direction",
    "email",
    "externalPaymentId",
    "externalReference",
    "from",
    "id",
    "identification",
    "invoiceId",
    "limit",
    "offset",
    "page",
    "pageId",
    "period",
    "qrId",
    "query",
    "requestId",
    "splitReceiverId",
    "status",
    "subscriptionId",
    "to",
    "walletId",
    "withBalance",
];

/// The client options a Rust report may name, by their own names (the Worker's list
/// also has Go's).
pub(crate) const OPTION_NAMES: [&str; 12] = [
    "base-url",
    "client-identity",
    "connect-timeout",
    "http-client",
    "insecure-base-url",
    "max-response-size",
    "proxy",
    "rate-limiter",
    "retry",
    "root-certificate",
    "timeout",
    "user-agent",
];

/// The values of `std::env::consts::OS` a report may give; any other build sends
/// nothing.
#[cfg_attr(
    not(feature = "autoreport"),
    allow(dead_code, reason = "for the sender's check")
)]
pub(crate) const KNOWN_OS: [&str; 16] = [
    "aix",
    "android",
    "dragonfly",
    "freebsd",
    "fuchsia",
    "haiku",
    "illumos",
    "ios",
    "linux",
    "macos",
    "netbsd",
    "openbsd",
    "redox",
    "solaris",
    "wasi",
    "windows",
];

/// The values of `std::env::consts::ARCH` a report may give.
#[cfg_attr(
    not(feature = "autoreport"),
    allow(dead_code, reason = "for the sender's check")
)]
pub(crate) const KNOWN_ARCH: [&str; 16] = [
    "aarch64",
    "arm",
    "loongarch64",
    "mips",
    "mips64",
    "powerpc",
    "powerpc64",
    "riscv32",
    "riscv64",
    "s390x",
    "sparc",
    "sparc64",
    "wasm32",
    "wasm64",
    "x86",
    "x86_64",
];

/// The fields whose unknown values a report says nothing of, not even their class or
/// length: they describe a person. `edge/report/hidden.json` is the Worker's copy.
pub(crate) const HIDDEN_VALUE_FIELDS: [&str; 2] = ["documentType", "gender"];

/// Whether `path` (`accounts[].gender`) is at or inside one of [`HIDDEN_VALUE_FIELDS`].
pub(crate) fn describes_a_person(path: &str) -> bool {
    path.split('.').any(|name| {
        let name = name.trim_end_matches("[]");
        HIDDEN_VALUE_FIELDS
            .iter()
            .any(|hidden| hidden.eq_ignore_ascii_case(name))
    })
}

/// The statuses a webhook answer may have in a report.
#[cfg_attr(
    not(feature = "autoreport"),
    allow(dead_code, reason = "for the sender's check")
)]
pub(crate) const WEBHOOK_ANSWERS: [u16; 3] = [200, 400, 500];

/// The crate's copy of `edge/report/`: the routes (method and path template of the
/// spec) with the crate that sends them and the statuses the spec documents, and the
/// JSON names of both SDKs' models. `scripts/report-vocab.py` writes both copies; a
/// test checks they agree.
const VOCABULARY: &str = include_str!("vocabulary.json");

/// A route of the vocabulary.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct Route {
    /// The crate whose client sends it (`personal`, `acquiring`, ...).
    pub(crate) client: String,
    /// The statuses the spec documents; empty when no spec covers the route.
    pub(crate) statuses: Vec<u16>,
}

#[derive(Debug, serde::Deserialize)]
struct Vocabulary {
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    fields: HashSet<String>,
    routes: HashMap<String, Route>,
    /// Each listed route's models for [`first_look`], found by path, then method: so
    /// the check on every successful call neither allocates nor locks.
    #[serde(skip)]
    looked: HashMap<String, Vec<(String, Looked)>>,
}

/// How long after a look at a place and model, in seconds, the next one is due: a
/// service that runs for weeks must notice a field the bank added later.
pub(crate) const LOOK_EVERY: u64 = 3600;

/// The models one place's answers were looked at with: a slot each, taken on the first
/// look. More than two is not expected; past four the caller tracks them.
#[derive(Debug)]
struct Looked([Slot; 4]);

#[derive(Debug)]
struct Slot {
    model: OnceLock<&'static str>,
    /// The second of the last look, plus one; 0 before the first. 32 bits, as some
    /// targets have no 64-bit atomics. Relaxed: it guards nothing but itself.
    at: AtomicU32,
}

impl Slot {
    fn due(last: u32, now: u64) -> bool {
        last == 0 || now.saturating_sub(u64::from(last - 1)) >= LOOK_EVERY
    }

    /// `now` as it is kept: it stops at the most the slot holds, 136 years on.
    fn kept(now: u64) -> u32 {
        u32::try_from(now).map_or(u32::MAX, |now| now.saturating_add(1))
    }
}

impl Looked {
    const fn new() -> Self {
        Self(
            [const {
                Slot {
                    model: OnceLock::new(),
                    at: AtomicU32::new(0),
                }
            }; 4],
        )
    }

    /// Whether no look with `model` is due at `now`, or none can be taken.
    fn has(&self, model: &'static str, now: u64) -> bool {
        match self.0.iter().find(|slot| slot.model.get() == Some(&model)) {
            Some(slot) => !Slot::due(slot.at.load(Ordering::Relaxed), now),
            None => self.0.iter().all(|slot| slot.model.get().is_some()),
        }
    }

    /// Gives the look with `model` back, so that one is due again.
    fn give_back(&self, model: &'static str) {
        if let Some(slot) = self.0.iter().find(|slot| slot.model.get() == Some(&model)) {
            slot.at.store(0, Ordering::Relaxed);
        }
    }

    /// Takes the look with `model` if one is due at `now`; `None` when the slots are
    /// taken by other models.
    fn look(&self, model: &'static str, now: u64) -> Option<bool> {
        let slot = self
            .0
            .iter()
            .find(|slot| *slot.model.get_or_init(|| model) == model)?;
        let last = slot.at.load(Ordering::Relaxed);
        // Of threads that find it due at once, one takes it.
        Some(
            Slot::due(last, now)
                && slot
                    .at
                    .compare_exchange(last, Slot::kept(now), Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok(),
        )
    }
}

fn vocabulary() -> Option<&'static Vocabulary> {
    static PARSED: OnceLock<Option<Vocabulary>> = OnceLock::new();
    // A file the crate ships and a test reads: it parses. Should it not, nothing is
    // listed, so nothing is sent.
    PARSED
        .get_or_init(|| {
            let mut vocabulary: Vocabulary = serde_json::from_str(VOCABULARY).ok()?;
            for place in vocabulary.routes.keys() {
                if let Some((method, path)) = place.split_once(' ') {
                    vocabulary
                        .looked
                        .entry(path.to_owned())
                        .or_default()
                        .push((method.to_owned(), Looked::new()));
                }
            }
            Some(vocabulary)
        })
        .as_ref()
}

fn webhook_looks(kind: &str) -> Option<&'static Looked> {
    static LOOKED: [Looked; WEBHOOKS.len()] = [const { Looked::new() }; WEBHOOKS.len()];
    let at = WEBHOOKS.iter().position(|w| *w == kind)?;
    LOOKED.get(at)
}

/// Whether the webhook `kind` needs no look for new fields of `model` at `now`.
pub(crate) fn webhook_looked_at(kind: &str, model: &'static str, now: u64) -> bool {
    webhook_looks(kind).is_none_or(|looked| looked.has(model, now))
}

/// Whether a listed route or webhook is looked at now, `now` seconds into the process,
/// for new fields of `model`: `Some(true)` the first time and again [`LOOK_EVERY`]
/// after the last look, else `Some(false)`; `None` for a route the vocabulary does not
/// list, which the caller tracks itself.
pub(crate) fn first_look(
    method: Option<&str>,
    place: &str,
    model: &'static str,
    now: u64,
) -> Option<bool> {
    looks(method, place)?.look(model, now)
}

/// Gives a look of [`first_look`] back; `None` as there.
pub(crate) fn give_back_look(method: Option<&str>, place: &str, model: &'static str) -> Option<()> {
    looks(method, place)?.give_back(model);
    Some(())
}

/// The looks of a listed route or webhook.
fn looks(method: Option<&str>, place: &str) -> Option<&'static Looked> {
    match method {
        None => webhook_looks(place),
        Some(method) => vocabulary()?
            .looked
            .get(place)?
            .iter()
            .find(|(m, _)| m == method)
            .map(|(_, looked)| looked),
    }
}

/// The route `where` (`GET /personal/client-info`), if the vocabulary has it.
pub(crate) fn route(place: &str) -> Option<&'static Route> {
    vocabulary()?.routes.get(place)
}

/// Whether `name` is a JSON name of the SDKs' models.
#[cfg_attr(
    not(feature = "autoreport"),
    allow(dead_code, reason = "for the sender's check")
)]
pub(crate) fn is_field(name: &str) -> bool {
    vocabulary().is_some_and(|v| v.fields.contains(name))
}

/// Whether `place` may be the `where` of a sent report.
#[cfg_attr(
    not(feature = "autoreport"),
    allow(dead_code, reason = "for the sender's check")
)]
pub(crate) fn is_where(place: &str) -> bool {
    WEBHOOKS.contains(&place) || route(place).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_names_and_unions() {
        assert_eq!(JsonType::STRING.name(), "string");
        assert_eq!(JsonType::BOOLEAN.name(), "boolean");
        assert_eq!(
            JsonType::STRING.union(JsonType::INTEGER).name(),
            "integer|string"
        );
        assert_eq!(JsonType::STRING.union(JsonType::NULL).name(), "null|string");
        assert_eq!(JsonType::NONE.name(), "");
        assert!(JsonType::OBJECT.single());
        assert!(!JsonType::NONE.single());
        assert!(!JsonType::STRING.union(JsonType::NULL).single());
        assert_eq!(JsonType::INTEGER.article(), "an integer");
        assert_eq!(JsonType::STRING.article(), "a string");
        assert_eq!(JsonType::NULL.article(), "null");
        assert_eq!(JsonType::BOOLEAN.article(), "a boolean");
        assert_eq!(JsonType::NONE.article(), "a value of another kind");
    }

    #[test]
    fn the_lists_are_sorted_and_the_vocabulary_parses() {
        for list in [
            &HEADER_NAMES[..],
            &CONTENT_TYPES,
            &QUERY_NAMES,
            &OPTION_NAMES,
            &KNOWN_OS,
            &KNOWN_ARCH,
        ] {
            assert!(list.is_sorted(), "{list:?}");
        }
        assert!(vocabulary().is_some());
        assert_eq!(
            route("GET /personal/client-info").map(|r| r.client.as_str()),
            Some("personal")
        );
        assert!(is_field("statementItem"));
        assert!(!is_field("?"));
        assert!(is_where("webhook:statement"));
        assert!(!is_where(UNLISTED));
        assert!(OPTION_NAMES.contains(&"retry"));
    }

    #[test]
    fn the_hidden_fields_are_the_worker_s() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../edge/report/hidden.json");
        let listed: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(listed, HIDDEN_VALUE_FIELDS);
    }

    /// The unofficial endpoints of the jars: no spec, so no statuses.
    #[test]
    fn the_jar_endpoints_are_listed_without_statuses() {
        for place in ["GET /bank/jar/{longJarId}", "POST /api/handler"] {
            let listed = route(place).unwrap();
            assert_eq!(listed.client, "personal", "{place}");
            assert!(listed.statuses.is_empty(), "{place}");
        }
    }

    #[test]
    fn the_crate_copy_matches_the_worker_lists() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../edge/report/");
        let read = |name: &str| std::fs::read_to_string(format!("{root}{name}")).unwrap();
        let vocabulary: serde_json::Value = serde_json::from_str(VOCABULARY).unwrap();
        let fields: serde_json::Value = serde_json::from_str(&read("fields.json")).unwrap();
        assert_eq!(vocabulary["fields"], fields);
        let mut places: Vec<String> = vocabulary["routes"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .chain(WEBHOOKS.iter().map(|w| (*w).to_owned()))
            .collect();
        places.sort();
        let listed: Vec<String> = serde_json::from_str(&read("where.json")).unwrap();
        assert_eq!(places, listed);
    }

    /// Every endpoint the API crates document (`#[doc(alias = "<wire path>")]` next to
    /// its method and path) is in the vocabulary: a missing one would be reported as
    /// `endpoint:unlisted`, which is never sent.
    #[test]
    fn every_documented_endpoint_is_listed() {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        fn is_host(text: &str) -> bool {
            !text.is_empty()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        }
        let crates = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
        let mut files = Vec::new();
        for name in [
            "personal",
            "corporate",
            "business",
            "acquiring",
            "installment",
            "openbanking",
        ] {
            sources(
                std::path::Path::new(&format!("{crates}/monobank-{name}/src")),
                &mut files,
            );
        }
        let mut checked = 0;
        let mut missing = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for (at, _) in text.match_indices("doc(alias = \"/") {
                let rest = &text[at + "doc(alias = \"".len()..];
                let path = &rest[..rest.find('"').unwrap()];
                for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
                    let call = format!("{method} {path}");
                    // As `GET /path`, or with the host, `GET https://host/path`.
                    let named = text.match_indices(path).any(|(i, _)| {
                        let after = text[i + path.len()..].chars().next();
                        let before = &text[..i];
                        after.is_some_and(|c| c.is_whitespace() || c == '`' || c == '?')
                            && (before.ends_with(&format!("{method} "))
                                || before
                                    .rsplit_once(&format!("{method} https://"))
                                    .is_some_and(|(_, host)| is_host(host)))
                    });
                    if named {
                        checked += 1;
                        if route(&call).is_none() {
                            missing.push(call);
                        }
                    }
                }
            }
        }
        assert!(checked > 80, "only {checked} endpoints found");
        assert!(missing.is_empty(), "not in vocabulary.json: {missing:?}");
    }

    #[test]
    fn of_threads_that_find_a_look_due_one_takes_it() {
        const THREADS: usize = 4;
        const ROUNDS: usize = 20_000;
        let looked = Looked::new();
        let round = std::sync::atomic::AtomicUsize::new(0);
        let done = std::sync::atomic::AtomicUsize::new(0);
        let taken = std::sync::atomic::AtomicUsize::new(0);
        let wait = |what: &std::sync::atomic::AtomicUsize, least: usize| {
            let mut spins = 0_u32;
            while what.load(Ordering::SeqCst) < least {
                spins += 1;
                if spins & 1023 == 0 {
                    std::thread::yield_now();
                }
                std::hint::spin_loop();
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    for at in 1..=ROUNDS {
                        wait(&round, at);
                        if looked.look("A", at as u64 * LOOK_EVERY) == Some(true) {
                            taken.fetch_add(1, Ordering::SeqCst);
                        }
                        done.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
            let mut twice = 0;
            for at in 1..=ROUNDS {
                round.store(at, Ordering::SeqCst);
                wait(&done, at * THREADS);
                twice += usize::from(taken.swap(0, Ordering::SeqCst) != 1);
            }
            assert_eq!(twice, 0);
        });
    }

    #[test]
    fn a_listed_place_is_looked_at_on_the_first_answer_and_an_hour_after_the_last_look() {
        // A route and a webhook no other test looks at.
        let route = "/api/merchant/details";
        let look = |model, now| first_look(Some("GET"), route, model, now);
        assert_eq!(look("A", 0), Some(true));
        assert_eq!(look("A", 0), Some(false));
        assert_eq!(look("A", 3599), Some(false));
        assert_eq!(look("A", 3600), Some(true));
        assert_eq!(look("A", 3601), Some(false));
        assert_eq!(look("A", 7199), Some(false));
        assert_eq!(look("A", 7200), Some(true));
        // Another model of the same place has its own hour.
        assert_eq!(look("B", 7201), Some(true));
        assert_eq!(look("B", 7202), Some(false));
        assert_eq!(look("C", 7203), Some(true));
        assert_eq!(look("D", 7204), Some(true));
        assert_eq!(look("E", 7205), None);
        assert_eq!(first_look(Some("POST"), route, "A", 0), None);
        assert_eq!(first_look(Some("GET"), "/personal/PRIVATE", "A", 0), None);
        assert_eq!(first_look(None, "webhook:business", "A", 10), Some(true));
        assert!(webhook_looked_at("webhook:business", "A", 3609));
        assert!(!webhook_looked_at("webhook:business", "A", 3610));
        assert!(!webhook_looked_at("webhook:business", "Z", 11));
        assert_eq!(first_look(None, "webhook:business", "A", 3609), Some(false));
        assert_eq!(first_look(None, "webhook:business", "A", 3610), Some(true));
        assert_eq!(first_look(None, "webhook:other", "A", 0), None);
    }
}
