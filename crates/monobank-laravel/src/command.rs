//! The `monobank:webhook` command.
//!
//! A command struct that the provider adds with `app.commands().add`, not a `#[command]`
//! function found by `app.discover`: discovery rests on linker sections, and a linker
//! may leave out an object file nothing refers to, which drops the command with no error.

use laravel::console::{Console, clap};
use monobank::personal::__private::ensure_explicit_host;
use url::Url;

use crate::config::{MonobankConfig, PERSONAL_WEBHOOK_PATH_SECRET, valid_path_secret};
use crate::provider::mounted;
use crate::webhook;

/// Registers the personal webhook URL with monobank, so the app does not need a script
/// for it. With no URL, builds it from the app's own address and the personal webhook
/// route the app mounted (with its path secret).
///
/// Prints the address's origin, never the path: the path holds the secret. Prefer the
/// form without the URL: an argument ends up in the shell's history and in the process
/// list.
#[derive(clap::Parser)]
#[command(name = "monobank:webhook")]
pub(crate) struct WebhookCommand {
    /// The full URL monobank should call. Without it, the URL is the app's address plus
    /// the path of the personal webhook route.
    url: Option<String>,
}

#[laravel::console::command]
impl WebhookCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        match register(self.url).await {
            Ok(origin) => {
                console.success(format!("The personal webhook is set for {origin}."));
                Ok(0)
            }
            Err(message) => {
                // Not an `Err`: a mistake in the setup is not a failure to report, and the
                // message is already free of the secret.
                console.error(message);
                Ok(1)
            }
        }
    }
}

/// A URL as it was given, and as it reads. The string is kept for what the bank may repeat
/// of it; the parsed form is what is sent and what the origin comes from.
struct Target {
    given: String,
    url: Url,
}

impl Target {
    fn parse(given: String) -> Result<Self, String> {
        // Before parsing, which would make a host of the path in `https:/path`.
        if ensure_explicit_host(&given, "the URL").is_err() {
            return Err(
                "the URL is not an absolute URL: `//` and a host must follow the scheme; \
                 nothing was sent"
                    .to_owned(),
            );
        }
        // `url::Url` reads the way a browser does (a backslash is a slash, the scheme and
        // host are lower-cased), so the origin shown is the one that is sent to.
        match Url::parse(&given) {
            Ok(url) => Ok(Self { given, url }),
            // `ParseError` says what is wrong, never what was given.
            Err(error) => Err(format!(
                "the URL is not an absolute URL ({error}); nothing was sent"
            )),
        }
    }

    /// `https://host:port` of the URL: the part that is safe to show.
    fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }
}

/// Sets the webhook and returns the address's origin, or says what is wrong. Every
/// message is free of the URL's path, which holds the secret.
async fn register(given: Option<String>) -> Result<String, String> {
    let target = match given {
        Some(url) if url.trim().is_empty() => {
            return Err("the URL is empty: give a full URL, or leave it out".to_owned());
        }
        Some(url) => Target::parse(url)?,
        None => derived_url()?,
    };
    let client = laravel::resolve::<monobank::personal::Client>()
        .await
        .map_err(|error| {
            format!(
                "there is no personal client: set {} (or register a \
                 monobank::personal::Client in with_services); nothing was sent ({error})",
                crate::config::PERSONAL_TOKEN
            )
        })?;
    match client.set_webhook(target.url.as_str()).await {
        Ok(()) => Ok(target.origin()),
        Err(error) => Err(redact(
            &format!("monobank did not set the webhook: {error}"),
            &target,
        )),
    }
}

/// The URL of the personal webhook route: `APP_URL` and the path the app mounted. A route
/// at the path secret takes the path from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`; a
/// handler the app mounted at its own path gives its path. The bank takes only `https`,
/// so another scheme (`APP_URL` is `http://localhost` unless it is set) is refused here,
/// before anything is sent.
fn derived_url() -> Result<Target, String> {
    let given = if mounted(webhook::personal_at_secret_path) {
        let config = laravel::config();
        let secret = config
            .get::<MonobankConfig>()
            .and_then(|monobank| monobank.personal_webhook_path_secret.as_ref())
            .filter(|secret| valid_path_secret(secret.expose_secret()))
            .ok_or_else(|| {
                format!(
                    "{PERSONAL_WEBHOOK_PATH_SECRET} is not set to a path secret, which the \
                     mounted personal webhook route needs; nothing was sent"
                )
            })?;
        laravel::url::to(webhook::personal_path(secret).expose_secret())
    } else if mounted(webhook::personal) {
        laravel::url::route(webhook::personal, ()).map_err(|_| {
            "the personal webhook handler is mounted at more than one path: give the URL \
             as an argument; nothing was sent"
                .to_owned()
        })?
    } else {
        return Err("the personal webhook route is not mounted: add \
             `routing.routes(monobank_laravel::webhook::personal_routes)` to the app, or give \
             the URL as an argument; nothing was sent"
            .to_owned());
    };
    let target = Target::parse(given).map_err(|_| {
        "APP_URL does not give an absolute URL: set it to the public https address of the \
         app; nothing was sent"
            .to_owned()
    })?;
    if target.url.scheme() != "https" {
        return Err(format!(
            "APP_URL is {}, and monobank takes only https addresses: set APP_URL to the \
             public https address of the app, or give the URL as an argument; nothing was \
             sent",
            target.origin()
        ));
    }
    Ok(target)
}

/// Segments at least this long may be a secret, so they are hidden wherever the bank
/// repeats them. The route's own words (`webhooks`, `monobank`, `personal`) are shorter;
/// a path secret is at least 32 characters.
const LONGEST_PLAIN_SEGMENT: usize = 16;

/// `message` without what follows the URL's origin, which the bank may repeat in its
/// answer: the URL itself, its path, query, fragment and user name and password, and any
/// long segment of them, which may be the secret on its own.
fn redact(message: &str, target: &Target) -> String {
    let url = &target.url;
    let after_origin = [
        Some(url.path()).filter(|path| *path != "/"),
        url.query(),
        url.fragment(),
        Some(url.username()),
        url.password(),
    ];
    let after_origin: Vec<&str> = after_origin
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    if after_origin.is_empty() {
        return message.to_owned();
    }
    let mut hidden = vec![target.given.as_str(), url.as_str()];
    hidden.extend(&after_origin);
    // The whole given text and the whole parsed one are hidden above (the bank may repeat
    // either: a backslash of the first is a slash in the second). Here the long segments
    // of what follows the origin, one by one.
    hidden.extend(
        after_origin
            .iter()
            .flat_map(|part| part.split(['/', '\\', '?', '&', '=', '#', '@', ':']))
            .filter(|part| part.len() >= LONGEST_PLAIN_SEGMENT),
    );
    // Longest first, so a part of a longer match is not replaced before it.
    hidden.sort_by_key(|part| std::cmp::Reverse(part.len()));
    hidden
        .into_iter()
        .fold(message.to_owned(), |message, part| {
            message.replace(part, "***")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(url: &str) -> Target {
        Target::parse(url.to_owned()).unwrap()
    }

    #[test]
    fn origin_is_scheme_host_and_port() {
        assert_eq!(
            target("https://shop.example.com").origin(),
            "https://shop.example.com"
        );
        assert_eq!(
            target("https://shop.example.com/webhooks/monobank/personal/abc").origin(),
            "https://shop.example.com"
        );
        assert_eq!(
            target("https://shop.example.com:8443?x=1").origin(),
            "https://shop.example.com:8443"
        );
        assert_eq!(
            target("http://127.0.0.1:9/x").origin(),
            "http://127.0.0.1:9"
        );
        // The host is lower-cased and a default port goes, as in what is sent.
        assert_eq!(
            target("HTTPS://Shop.Example.COM:443/x").origin(),
            "https://shop.example.com"
        );
    }

    /// `Url` reads a backslash as a slash, so the path never leaks into the origin; a
    /// scanner for `/` would have shown the whole URL.
    #[test]
    fn origin_never_holds_a_path_however_it_is_written() {
        for url in [
            r"https://shop.example.com\webhooks\monobank\personal\SECRET-segment-0123456789",
            "https://user:pass@shop.example.com/webhooks/SECRET-segment-0123456789",
            "https://shop.example.com#SECRET-segment-0123456789",
            "https://shop.example.com?k=SECRET-segment-0123456789",
            "https://shop.example.com:8443@shop.example.com/SECRET-segment-0123456789",
        ] {
            let origin = target(url).origin();
            assert!(!origin.contains("SECRET"), "{url}: {origin}");
            assert!(!origin.contains("pass"), "{url}: {origin}");
            assert!(!origin.contains("webhooks"), "{url}: {origin}");
        }
    }

    #[test]
    fn a_url_that_is_not_absolute_is_refused_without_quoting_it() {
        let error = Target::parse("SECRET-segment-0123456789".to_owned())
            .err()
            .unwrap();
        assert!(!error.contains("SECRET"), "{error}");
        assert!(error.contains("nothing was sent"), "{error}");
    }

    #[test]
    fn a_url_without_two_slashes_is_refused_without_quoting_it() {
        for url in [
            "http:/s3cret/x",
            "http:///s3cret/x",
            "http:s3cret/x",
            "https:/s3cret/v1",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
        ] {
            let error = Target::parse(url.to_owned()).err().unwrap();
            assert!(!error.contains("s3cret"), "{url}: {error}");
            assert!(error.contains("nothing was sent"), "{url}: {error}");
        }
        assert_eq!(target("http://[::1]:9/x").origin(), "http://[::1]:9");
    }

    #[test]
    fn redact_hides_the_path_and_its_long_segments() {
        let url = "https://shop.example.com/webhooks/monobank/personal/SECRET-segment-0123456789";
        let bank_says = [
            format!("webhook {url} did not answer"),
            "bad path /webhooks/monobank/personal/SECRET-segment-0123456789".to_owned(),
            "bad segment SECRET-segment-0123456789".to_owned(),
        ];
        for message in bank_says {
            let shown = redact(&message, &target(url));
            assert!(!shown.contains("SECRET"), "{shown}");
        }
        // The origin and the words of the message stay, also those of the route.
        let shown = redact(
            "POST /personal/webhook refused https://shop.example.com",
            &target(url),
        );
        assert_eq!(
            shown,
            "POST /personal/webhook refused https://shop.example.com"
        );
        // A URL with no path has nothing to hide.
        assert_eq!(
            redact(
                "refused https://shop.example.com",
                &target("https://shop.example.com")
            ),
            "refused https://shop.example.com"
        );
    }

    #[test]
    fn redact_hides_what_a_backslash_or_user_info_would_leave() {
        let given = r"https://hook:PASSWORD-0123456789@shop.example.com\a\SECRET-segment-0123456789?token=QUERY-value-0123456789#FRAGMENT-0123456789";
        let target = target(given);
        for bank_says in [
            format!("refused {given}"),
            format!("refused {}", target.url),
            "refused PASSWORD-0123456789".to_owned(),
            "refused /a/SECRET-segment-0123456789".to_owned(),
            "refused QUERY-value-0123456789".to_owned(),
            "refused FRAGMENT-0123456789".to_owned(),
        ] {
            let shown = redact(&bank_says, &target);
            for word in ["SECRET", "PASSWORD", "QUERY", "FRAGMENT"] {
                assert!(!shown.contains(word), "{shown}");
            }
        }
    }
}
