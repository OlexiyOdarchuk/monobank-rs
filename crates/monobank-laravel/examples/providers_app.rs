//! The code of the "Corporate and Open Banking in Laravel for Rust" guide on the
//! documentation site: a provider asks a client for access, learns of the answer from the
//! bank's callback, and reads the client's accounts; an Open Banking handler lists the
//! accounts of a consent.
//!
//! ```sh
//! cargo build -p monobank-laravel --example providers_app --features corporate,openbanking
//! ```
//!
//! CI compiles it and runs its test. The app is not run: it needs the company's key file,
//! a QWAC and a public `APP_URL` the bank can reach.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API"
)]

use std::fmt::Write as _;
use std::process::ExitCode;

use laravel::Application;
use laravel::OrAbort as _;
use laravel::config::Section;
use laravel::container::Inject;
use laravel::http::Redirect;
use laravel::http::header::HeaderMap;
use monobank::Secret;
use monobank::corporate::{AccessRequest, AuthStatus, Permission, RequestId};
use monobank::openbanking::ConsentId;
use monobank::openbanking::consent::ConsentStatus;

// region: config
/// The app's own config section: the secret last segment of the callback's path. Nothing
/// signs the bank's callback, so an address nobody can guess is what keeps strangers out.
#[derive(Clone, Debug, Section)]
pub struct AccessCallback {
    /// At least 32 characters of `A-Z a-z 0-9 - _`, for example from
    /// `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`.
    #[env("ACCESS_CALLBACK_SECRET")]
    pub secret: Option<Secret>,
}

impl AccessCallback {
    /// `/monobank/access/<secret>`, or `None` when the secret is unset or too weak to hide
    /// the address. A `Secret`, so `Debug` and logs show `***`.
    #[must_use]
    pub fn path(&self) -> Option<Secret> {
        let secret = self.secret.as_ref()?.expose_secret();
        let unguessable = secret.len() >= 32
            && secret
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        unguessable.then(|| Secret::from(format!("/monobank/access/{secret}")))
    }
}
// endregion

// region: app
fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_routing(|routing, config| {
            // With no usable secret the callback route is left out, and `connect` answers 500.
            let callback = config
                .get::<AccessCallback>()
                .and_then(AccessCallback::path);
            routing.web(move |route| {
                route.post("/connect-monobank", connect);
                // The bank's call is a `GET`, so the `web` group's CSRF check lets it in.
                if let Some(path) = &callback {
                    route.get(path.expose_secret(), access_granted);
                }
                route.get("/openbanking/accounts", openbanking_accounts);
            });
        })
        .run()
}
// endregion

// region: connect
/// Asks the client for access and sends them to the bank's page to agree.
pub async fn connect(mono: Inject<monobank::corporate::Client>) -> laravel::Result<Redirect> {
    let config = laravel::config();
    let callback = config
        .get::<AccessCallback>()
        .and_then(AccessCallback::path)
        .or_abort(500)?;
    // Ask only for permissions monobank gave the company, or the bank answers 400.
    let request = AccessRequest::new()
        .permissions([Permission::Name, Permission::PersonalAccounts])
        .callback(laravel::url::to(callback.expose_secret()));
    let access = mono.request_access(&request).await?;
    // Keep `access.request_id` with the client's record: it reads their data later.
    Ok(Redirect::to(access.accept_url))
}
// endregion

// region: callback
/// The bank's call with `X-Request-Id` once the client agrees. Nothing signs it, so it is
/// only a hint: the id must be one the app asked for, and the bank is asked before
/// anything is read. The answer is a bare 200, with nothing about the client in it.
pub async fn access_granted(
    mono: Inject<monobank::corporate::Client>,
    headers: HeaderMap,
) -> laravel::Result<()> {
    let request_id = headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(RequestId::new)
        .or_abort(400)?;
    if !is_ours(&request_id) {
        return Err(laravel::abort(404));
    }
    // Still pending, or declined (the bank sends no notice of a refusal): nothing to do.
    if let AuthStatus::Granted(_) = mono.access_status(&request_id).await? {
        let info = mono.client_info(&request_id).await?;
        // Save the client's accounts with their record, or queue that work.
        let _ = info.accounts;
    }
    Ok(())
}

/// Whether `connect` made this request: look the id up where it was kept with the client's
/// record. Until that lookup is written, every id is refused.
fn is_ours(request_id: &RequestId) -> bool {
    let _ = request_id;
    false
}
// endregion

// region: openbanking
/// The accounts and balances of a consent the customer agreed to.
pub async fn openbanking_accounts(
    mono: Inject<monobank::openbanking::Client>,
) -> laravel::Result<String> {
    // The consent of the signed-in customer, from your database; a fixed one here.
    let consent = ConsentId::new("consent-of-the-signed-in-customer");
    if mono.consent_status(&consent).await? != ConsentStatus::Valid {
        return Ok("ask the customer for a new consent".to_owned());
    }
    let mut page = String::new();
    for account in mono.accounts_with_balances(&consent).await? {
        for balance in &account.balances {
            writeln!(
                page,
                "{} {} {}",
                balance.balance_type,
                balance.balance_amount.amount,
                balance.balance_amount.currency
            )
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        }
    }
    Ok(page)
}
// endregion

#[cfg(test)]
mod tests {
    use super::*;

    fn callback(secret: Option<&str>) -> AccessCallback {
        AccessCallback {
            secret: secret.map(Secret::from),
        }
    }

    #[test]
    fn the_path_needs_a_long_url_safe_secret() {
        let good = "abcdefghijklmnopqrstuvwxyz-_0123";
        assert_eq!(
            callback(Some(good))
                .path()
                .map(|path| path.expose_secret().to_owned()),
            Some(format!("/monobank/access/{good}"))
        );
        // Unset, one character short, and a `/` or `%` that would change the path.
        assert!(callback(None).path().is_none());
        assert!(callback(Some(&good[1..])).path().is_none());
        assert!(
            callback(Some("abcdefghijklmnopqrstuvwxyz/_0123"))
                .path()
                .is_none()
        );
        assert!(
            callback(Some("abcdefghijklmnopqrstuvwxyz%_0123"))
                .path()
                .is_none()
        );
    }
}
