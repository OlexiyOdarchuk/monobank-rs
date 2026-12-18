//! The `monobank:webhook` command.

use laravel::console::{Console, command};

use crate::config::{MonobankConfig, PERSONAL_WEBHOOK_PATH_SECRET, valid_path_secret};
use crate::provider::mounted;
use crate::webhook;

/// Registers the personal webhook URL with monobank, so the app does not need a script
/// for it. With no URL, builds it from the app's own address and the personal webhook
/// route the app mounted (with its path secret).
///
/// Prints the address's origin, never the path: the path holds the secret.
#[command("monobank:webhook")]
pub(crate) async fn monobank_webhook(
    /// The full URL monobank should call. Without it, the URL is the app's address plus
    /// the path of the personal webhook route.
    url: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    match register(url).await {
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

/// Sets the webhook and returns the address's origin, or says what is wrong. Every
/// message is free of the URL's path, which holds the secret.
async fn register(given: Option<String>) -> Result<String, String> {
    let url = match given {
        Some(url) if url.trim().is_empty() => {
            return Err("the URL is empty: give a full URL, or leave it out".to_owned());
        }
        Some(url) => url,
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
    match client.set_webhook(&url).await {
        Ok(()) => Ok(origin(&url).to_owned()),
        Err(error) => Err(redact(
            &format!("monobank did not set the webhook: {error}"),
            &url,
        )),
    }
}

/// The URL of the personal webhook route: `APP_URL` and the path the app mounted. A route
/// at the path secret takes the path from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`; a
/// handler the app mounted at its own path gives its path.
fn derived_url() -> Result<String, String> {
    if mounted(webhook::personal_at_secret_path) {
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
        return Ok(laravel::url::to(
            webhook::personal_path(secret).expose_secret(),
        ));
    }
    if mounted(webhook::personal) {
        return laravel::url::route(webhook::personal, ()).map_err(|_| {
            "the personal webhook handler is mounted at more than one path: give the URL \
             as an argument; nothing was sent"
                .to_owned()
        });
    }
    Err("the personal webhook route is not mounted: add \
         `routing.routes(monobank_laravel::webhook::personal_routes)` to the app, or give \
         the URL as an argument; nothing was sent"
        .to_owned())
}

/// `https://host` of a URL: the part that is safe to show.
fn origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |at| at + 3);
    let end = url[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |at| after_scheme + at);
    url.get(..end).unwrap_or_default()
}

/// Segments at least this long may be a secret, so they are hidden wherever the bank
/// repeats them. The route's own words (`webhooks`, `monobank`, `personal`) are shorter;
/// a path secret is at least 32 characters.
const LONGEST_PLAIN_SEGMENT: usize = 16;

/// `message` without the URL's path and query, which the bank may repeat in its answer,
/// and without any long segment of it, which may be the secret on its own.
fn redact(message: &str, url: &str) -> String {
    let rest = url.get(origin(url).len()..).unwrap_or_default();
    if rest.is_empty() {
        return message.to_owned();
    }
    let mut hidden = vec![url, rest];
    hidden.extend(
        rest.split(['/', '?', '&', '=', '#'])
            .filter(|part| part.len() >= LONGEST_PLAIN_SEGMENT),
    );
    // Longest first, so a part of a longer match is not replaced before it.
    hidden.sort_by_key(|part| std::cmp::Reverse(part.len()));
    hidden
        .into_iter()
        .filter(|part| !part.is_empty() && *part != "/")
        .fold(message.to_owned(), |message, part| {
            message.replace(part, "***")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_is_scheme_and_host() {
        assert_eq!(
            origin("https://shop.example.com"),
            "https://shop.example.com"
        );
        assert_eq!(
            origin("https://shop.example.com/webhooks/monobank/personal/abc"),
            "https://shop.example.com"
        );
        assert_eq!(
            origin("https://shop.example.com:8443?x=1"),
            "https://shop.example.com:8443"
        );
        assert_eq!(origin("http://127.0.0.1:9/x"), "http://127.0.0.1:9");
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
            let shown = redact(&message, url);
            assert!(!shown.contains("SECRET"), "{shown}");
        }
        // The origin and the words of the message stay, also those of the route.
        let shown = redact(
            "POST /personal/webhook refused https://shop.example.com",
            url,
        );
        assert_eq!(
            shown,
            "POST /personal/webhook refused https://shop.example.com"
        );
        // A URL with no path has nothing to hide.
        assert_eq!(
            redact(
                "refused https://shop.example.com",
                "https://shop.example.com"
            ),
            "refused https://shop.example.com"
        );
    }
}
