//! Secrets, masked personal data and a secret webhook path. Runs offline.
//!
//! ```sh
//! MONO_TOKEN=... MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET=... \
//!     cargo run -p monobank --example security
//! cargo test -p monobank --example security
//! ```
//!
//! The program prints only what is safe to print: masked `Debug` output and whether
//! the path secret is good enough. It never prints the token or the path.
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (security and privacy).

use monobank::Secret;
use monobank::personal::{Client, ClientInfo};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Synthetic client info, in the form the bank sends (`GET /personal/client-info`).
const SAMPLE_CLIENT_INFO: &str = r#"{"clientId":"synthetic","name":"Synthetic Person",
    "accounts":[{"id":"acc-1","sendId":"send-1","balance":10000,"creditLimit":0,
    "type":"black","currencyCode":980,"cashbackType":"UAH",
    "maskedPan":["537541******1234"],"iban":"UA000000000000000000000000001"}],"jars":[]}"#;

// region: path
/// Why a webhook path secret was refused. It never holds the secret itself.
#[derive(Debug, PartialEq, Eq)]
enum PathSecretError {
    TooShort,
    NotUrlSafe,
}

impl std::fmt::Display for PathSecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooShort => "the webhook path secret needs at least 32 characters",
            Self::NotUrlSafe => "the webhook path secret takes only A-Z a-z 0-9 - _",
        })
    }
}

impl std::error::Error for PathSecretError {}

/// The path to serve a webhook at, `/webhooks/monobank/<api>/<secret>`: the secret in
/// the path, not the query, at least 32 characters of `A-Z a-z 0-9 - _`.
fn webhook_path(api: &str, secret: &Secret) -> std::result::Result<String, PathSecretError> {
    let secret = secret.expose_secret();
    if !secret
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(PathSecretError::NotUrlSafe);
    }
    // Every byte is ASCII now, so the length in bytes is the length in characters.
    if secret.len() < 32 {
        return Err(PathSecretError::TooShort);
    }
    Ok(format!("/webhooks/monobank/{api}/{secret}"))
}
// endregion

fn main() -> Result {
    // region: secret
    // Read once, straight into `Secret`: `Debug` prints `***`, and there is no
    // `Display`, so `{}` does not compile. `expose_secret` is the one way to the text.
    let token = Secret::from(std::env::var("MONO_TOKEN").unwrap_or_default());
    println!("token: {token:?}");
    let client = Client::new(token);
    // The client's `Debug` leaves the token out too.
    println!("{client:?}");
    // endregion

    // region: masking
    let info: ClientInfo = serde_json::from_str(SAMPLE_CLIENT_INFO)?;
    // The name shows its first letter, the IBAN and the card number are masked: safe
    // in `tracing::debug!(?info)`.
    println!("{info:?}");
    // endregion

    match std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET") {
        Ok(secret) => match webhook_path("personal", &Secret::from(secret)) {
            // The path is a secret too: say that it is ready, never what it is.
            Ok(_path) => println!("webhook path is ready"),
            Err(error) => println!("{error}"),
        },
        Err(_) => println!("set MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET to check a path"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // From the SDK's docs (acquiring's and personal's webhook modules): the secret is at
    // least 32 characters of `A-Z a-z 0-9 - _`, in the path, not the query.

    fn path(secret: &str) -> std::result::Result<String, PathSecretError> {
        webhook_path("personal", &Secret::from(secret))
    }

    #[test]
    fn thirty_two_url_safe_characters_make_a_path() {
        let secret = "abcdefghijklmnopqrstuvwxyzAB-_09";
        assert_eq!(secret.len(), 32);
        assert_eq!(
            path(secret).unwrap(),
            format!("/webhooks/monobank/personal/{secret}")
        );
    }

    #[test]
    fn fewer_than_thirty_two_is_too_short() {
        assert_eq!(path(&"a".repeat(31)), Err(PathSecretError::TooShort));
        assert_eq!(path(""), Err(PathSecretError::TooShort));
    }

    #[test]
    fn only_url_safe_characters() {
        let long = "a".repeat(40);
        for bad in ["/", "+", "=", "?", " ", ".", "%", "\u{0444}"] {
            let secret = format!("{long}{bad}");
            assert_eq!(path(&secret), Err(PathSecretError::NotUrlSafe), "{bad:?}");
        }
    }

    #[test]
    fn non_ascii_letters_are_not_allowed_characters() {
        // 16 two-byte letters are 32 bytes, but none is an allowed character.
        assert_eq!(
            path(&"\u{0444}".repeat(16)),
            Err(PathSecretError::NotUrlSafe)
        );
    }

    #[test]
    fn the_error_never_holds_the_secret() {
        let secret = format!("{}/", "s3cr3t".repeat(6));
        let error = path(&secret).unwrap_err();
        assert!(!error.to_string().contains("s3cr3t"));
        assert!(!format!("{error:?}").contains("s3cr3t"));
    }

    #[test]
    fn secrets_and_clients_do_not_show_the_token() {
        let token = Secret::from("synthetic-token-value");
        assert_eq!(format!("{token:?}"), "***");
        let client = Client::new(token);
        assert!(!format!("{client:?}").contains("synthetic-token-value"));
    }

    #[test]
    fn client_info_masks_personal_data() {
        let info: ClientInfo = serde_json::from_str(SAMPLE_CLIENT_INFO).unwrap();
        let shown = format!("{info:?}");
        assert!(!shown.contains("Synthetic Person"), "{shown}");
        assert!(!shown.contains("UA000000000000000000000000001"), "{shown}");
        assert!(!shown.contains("537541******1234"), "{shown}");
    }
}
