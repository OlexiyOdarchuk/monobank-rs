//! The one check of a URL's text that has to come before parsing.

use alloc::format;

use crate::error::{Error, Result};

/// Refuses a URL whose text does not have `//` and a host right after the scheme. Call
/// it before parsing: the parser repairs `https:/x`, `https:///x`, `https:x` and
/// `https:\x` into `https://x`, so a part of the path becomes the host, which is then
/// connected to and named in errors and logs.
///
/// Ordinary URLs pass whatever their scheme; the caller checks the scheme and the rest
/// after parsing. `what` names the URL in the message, which never quotes it.
///
/// # Errors
///
/// [`Error::InvalidRequest`].
#[doc(hidden)]
pub fn ensure_explicit_host(url: &str, what: &str) -> Result<()> {
    if has_explicit_host(url) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{what} is not a valid absolute URL: `//` and a host must follow the scheme"
        )))
    }
}

/// The check of a URL the SDK sends on as written, such as a webhook address:
/// [`ensure_explicit_host`], and nothing that the parser would correct or drop, since the
/// bank gets the text and not what was parsed from it.
///
/// # Errors
///
/// [`Error::InvalidRequest`], which never quotes the URL.
#[doc(hidden)]
pub fn ensure_url_as_written(url: &str, what: &str) -> Result<()> {
    ensure_explicit_host(url, what)?;
    let refuse = |rule: &str| Err(Error::invalid(format!("{what} must not have {rule}")));
    // The parser trims these at the ends, drops tabs and line breaks, and encodes a space.
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return refuse("spaces, line breaks or other control characters");
    }
    // Read as `/` by the parser.
    if url.contains('\\') {
        return refuse("backslashes");
    }
    // Never sent in a request.
    if url.contains('#') {
        return refuse("a fragment (`#`)");
    }
    // The authority ends at the first `/` or `?` after `//`. The text is looked at, not the
    // parsed URL: the parser drops an empty user name (`https://@host`).
    let authority = url
        .split_once("//")
        .map(|(_, rest)| rest.split(['/', '?']).next().unwrap_or(rest));
    if authority.is_some_and(|authority| authority.contains('@')) {
        return refuse("a user name or password");
    }
    // A `%` that starts no escape is left to whoever reads the URL next to guess.
    let escapes_end_well = url.split('%').skip(1).all(|after| {
        matches!(after.as_bytes(), [a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
    });
    if !escapes_end_well {
        return refuse("a `%` without two hex digits after it");
    }
    Ok(())
}

/// The scheme ends at the first `:`, as the parser reads it. The parser takes `\` for
/// `/` and drops tabs and line breaks, so none of them may stand where the host starts.
pub(crate) fn has_explicit_host(url: &str) -> bool {
    url.split_once(':')
        .filter(|(scheme, _)| !scheme.is_empty())
        .and_then(|(_, rest)| rest.strip_prefix("//"))
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(['/', '\\', '\t', '\r', '\n']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_must_follow_two_slashes() {
        for bad in [
            "http:/s3cret/x",
            "http:///s3cret/x",
            "http:s3cret/x",
            "https:/s3cret/v1",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
            "https:\\\\s3cret\\x",
            "https:/\\s3cret/x",
            "https://\\s3cret/x",
            // The parser drops tabs and line breaks, wherever they are.
            "https:/\t/s3cret/x",
            "https://\t/s3cret/x",
            "https://\r\n/s3cret/x",
            "blob:https://s3cret/x",
            "mailto:s3cret@e.example",
            "s3cret/x",
            "https://",
            "https:",
            "://s3cret/x",
            "",
        ] {
            let error = ensure_explicit_host(bad, "the base URL").unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{bad:?}");
            for text in [format!("{error}"), format!("{error:?}")] {
                assert!(text.contains("the base URL"), "{text}");
                assert!(!text.contains("s3cret"), "{bad:?}: {text}");
            }
        }
    }

    #[test]
    fn ordinary_urls_pass() {
        for ok in [
            "https://api.monobank.ua",
            "HTTPS://Api.Monobank.ua/",
            "https://h.example:8443/prefix?k=v",
            "https://[2001:db8::1]:8443/x",
            "http://[::1]:9000",
            "http://127.0.0.1",
            "http://localhost:8080/a//b",
            // The parser trims the space and reads the rest as written.
            " https://h.example/x",
            "https://h.example\\x",
        ] {
            assert!(ensure_explicit_host(ok, "u").is_ok(), "{ok}");
        }
    }

    #[test]
    fn a_url_sent_as_written_has_nothing_the_parser_would_change() {
        for bad in [
            "https://ivan@h.example/s3cret",
            "https://ivan:pw@h.example/s3cret",
            "https://@h.example/s3cret",
            "https://ivan@h.example?s3cret",
            "https://h.example/s3cret#part",
            "https://h.example/s3cret#",
            "https://h.example#s3cret",
            "https:h.example/s3cret",
            "https:\\\\h.example\\s3cret",
            "https://h.example\\s3cret",
            "https://h.example/a\\s3cret",
            "https://h.example/s3cret?a=\\",
            " https://h.example/s3cret",
            "https://h.example/s3cret ",
            "https://h.example/s3 cret",
            "https://h.exa mple/s3cret",
            "https://h.example/s3cret\n",
            "https://h.example/s3\rcret",
            "https://h.example/s3\tcret",
            "https://h.exa\nmple/s3cret",
            "https://h.example/s3cret\0",
            "\u{1}https://h.example/s3cret",
            "https://h.example/s3cret\u{a0}",
            "https://h.example/s3\u{2028}cret",
            "https://h.example/s3cret%zz",
            "https://h.example/s3cret%2",
            "https://h.example/s3cret%",
            "https://h.example/s3cret%g0",
            "https://h.example/s3cret%0g",
            "https://h.example/s3cret%%41",
            "https://h.example/s3cret?a=%&b=1",
            "https://h.example/%é0s3cret",
        ] {
            let error = ensure_url_as_written(bad, "the webhook URL").unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{bad:?}");
            for text in [format!("{error}"), format!("{error:?}")] {
                assert!(text.contains("the webhook URL"), "{text}");
                assert!(!text.contains("s3"), "{bad:?}: {text}");
            }
        }
        for ok in [
            "https://h.example",
            "HTTPS://Api.h.example:8443/a//b?x=1&y=%20%23",
            "https://[2001:db8::1]/t",
            "https://h.example/a@b?mail=c@d",
            "https://h.example/%5C",
            "https://h.example/%20%aF%Fa?x=%00",
            "https://приклад.укр/вебхук",
            "http://127.0.0.1:8080/x",
        ] {
            assert!(ensure_url_as_written(ok, "u").is_ok(), "{ok}");
        }
    }
}
