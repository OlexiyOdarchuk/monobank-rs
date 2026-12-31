//! The check a report passes before it is sent: every string from the closed vocabulary
//! the Worker accepts (as go-monobank-sdk's `Validate`). The Worker checks again and
//! never trusts the SDK; this keeps the SDK from sending what the Worker would refuse,
//! and from sending anything a bug let through. A report that fails is only warned
//! about.

use super::payload::{Behaviour, MAX_PAYLOAD};
use super::shape::Shape;
use super::vocab::{self, Kind};

/// The crates whose clients make requests.
const CLIENTS: [&str; 6] = [
    "acquiring",
    "business",
    "corporate",
    "installment",
    "openbanking",
    "personal",
];

/// Why a report may not be sent: the part's name, never its value.
pub(crate) fn check(report: &Behaviour) -> Result<(), &'static str> {
    if report.payload().len() > MAX_PAYLOAD {
        return Err("payload");
    }
    if !release(&report.env.sdk) {
        return Err("sdk");
    }
    if !vocab::KNOWN_OS.contains(&report.env.os) {
        return Err("platform");
    }
    if !vocab::KNOWN_ARCH.contains(&report.env.arch) {
        return Err("platform");
    }
    if !plain_date(&report.env.date) {
        return Err("date");
    }
    if report.place == vocab::UNLISTED || !vocab::is_where(&report.place) {
        return Err("where");
    }
    let action = report.action;
    if report.is_webhook() && action.response_only()
        || !report.is_webhook() && action.webhook_only()
    {
        return Err("action");
    }
    if !action.fits(report.kind) {
        return Err("action");
    }
    if !sorted_from(&report.options, &vocab::OPTION_NAMES) {
        return Err("options");
    }
    if report.is_webhook() {
        let answer = report.answer();
        if !vocab::WEBHOOK_ANSWERS.contains(&answer)
            || action.answer().is_some_and(|want| want != answer)
        {
            return Err("webhook");
        }
    } else {
        if !CLIENTS.contains(&report.client.as_str()) {
            return Err("request");
        }
        if !sorted_from(&report.query, &vocab::QUERY_NAMES) {
            return Err("request");
        }
        if !(1..=100).contains(&report.attempt()) {
            return Err("request");
        }
        if !report.request_body.as_ref().is_none_or(shape_allowed) {
            return Err("request");
        }
        if !(100..=599).contains(&report.status()) {
            return Err("response");
        }
    }
    if !sorted_from(&report.headers, &vocab::HEADER_NAMES) || report.other_headers() > 10_000 {
        return Err("response");
    }
    if !report.response_body.as_ref().is_none_or(shape_allowed) {
        return Err("response");
    }
    if !valid_path(&report.path, report.kind) {
        return Err("expected");
    }
    if !report.expected.single() {
        return Err("expected");
    }
    match report.kind {
        Kind::UnknownValue if !report.is_enum || report.expected != vocab::JsonType::STRING => {
            return Err("expected");
        }
        Kind::NewField if report.expected != vocab::JsonType::OBJECT => {
            return Err("expected");
        }
        _ => {}
    }
    if !report.got.single() || report.is_hidden() && report.got != vocab::JsonType::STRING {
        return Err("got");
    }
    // An unknown value has its class and length, but for a field that describes a
    // person, which has neither.
    if report.kind == Kind::UnknownValue
        && (report.class().is_empty() != vocab::describes_a_person(&report.path)
            || report.length() > super::class::MAX_ENUM_LENGTH)
    {
        return Err("got");
    }
    Ok(())
}

/// Whether `sdk` is `monobank-rs` of a release: plain semver, not 0.0.0, the workspace's
/// version between releases (a build from git, Go's "(devel)").
pub(crate) fn release(sdk: &str) -> bool {
    sdk.strip_prefix("monobank-rs ")
        .is_some_and(|version| plain_semver(version) && version != "0.0.0")
}

/// A release version: three numbers of at most 4 digits without leading zeros, no
/// pre-release tag and no build metadata, as the Worker takes it. A build of anything
/// else only warns.
pub(crate) fn plain_semver(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            (1..=4).contains(&part.len())
                && part.bytes().all(|b| b.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'))
        })
}

fn plain_date(date: &str) -> bool {
    date.parse::<jiff::civil::Date>().is_ok() && date.len() == 10
}

/// Distinct names from `list`, in sorted order.
fn sorted_from(names: &[&str], list: &[&str]) -> bool {
    names.iter().all(|name| list.contains(name))
        && names.windows(2).all(|pair| matches!(pair, [a, b] if a < b))
}

/// Every key of the shape is a name of the vocabulary or `?`.
fn shape_allowed(shape: &Shape) -> bool {
    shape.all_keys(&|key| key == "?" || vocab::is_field(key)) && shape.hidden_as_strings()
}

/// A path of the models' names joined by `.`, with `[]` after a name (or alone at the
/// start) for an element. `?` only as the last segment of a new field's path, which
/// must end with it.
fn valid_path(path: &str, kind: Kind) -> bool {
    if path.is_empty() {
        return kind != Kind::NewField;
    }
    if path.len() > 512 {
        return false;
    }
    let parts: Vec<&str> = path.split('.').collect();
    let last = parts.len() - 1;
    for (at, part) in parts.iter().enumerate() {
        let mut base = *part;
        while let Some(rest) = base.strip_suffix("[]") {
            base = rest;
        }
        // Nothing inside a hidden field is named.
        if at != last && vocab::describes_a_person(base) {
            return false;
        }
        let ok = match base {
            "?" => at == last && kind == Kind::NewField && base == *part,
            "" => at == 0 && !part.is_empty(),
            name => {
                name.len() <= 64
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && vocab::is_field(name)
            }
        };
        if !ok {
            return false;
        }
    }
    kind != Kind::NewField || parts.last() == Some(&"?")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_release_is_sent() {
        for version in ["1.0.0", "0.1.0", "10.20.30", "9999.9999.9999"] {
            assert!(plain_semver(version), "{version}");
        }
        for version in [
            "1.0.0-rc.1",
            "1.0.0+build",
            "01.0.0",
            "1.0",
            "1.0.0.0",
            "",
            "v1.0.0",
            "10000.0.0",
            "1.10000.0",
            "1.0.10000",
        ] {
            assert!(!plain_semver(version), "{version}");
        }
    }

    #[test]
    fn paths_are_names_with_an_unknown_key_last_for_a_new_field() {
        assert!(valid_path("accounts[].type", Kind::UnknownValue));
        assert!(valid_path("[].amount", Kind::Unparsed));
        assert!(valid_path("", Kind::UnexpectedStatus));
        assert!(valid_path("accounts[].?", Kind::NewField));
        assert!(valid_path("?", Kind::NewField));
        assert!(!valid_path("", Kind::NewField));
        assert!(!valid_path("accounts[].type", Kind::NewField));
        assert!(!valid_path("?.name", Kind::NewField));
        assert!(!valid_path("accounts[].?", Kind::Unparsed));
        assert!(!valid_path("accounts[].PRIVATE", Kind::Unparsed));
        assert!(!valid_path("accounts..type", Kind::Unparsed));
        assert!(!valid_path("?[]", Kind::NewField));
    }

    /// A report's path ends at a hidden field, with the lists right after it.
    #[test]
    fn a_path_does_not_go_on_inside_a_hidden_field() {
        for kind in [Kind::Unparsed, Kind::UnknownValue] {
            assert!(valid_path("gender", kind));
            assert!(valid_path("accounts[].documentType[]", kind));
            assert!(!valid_path("gender.type", kind));
            assert!(!valid_path("documentType[].type", kind));
            assert!(!valid_path("accounts.Gender.type", kind));
        }
        assert!(!valid_path("gender.?", Kind::NewField));
    }
}
