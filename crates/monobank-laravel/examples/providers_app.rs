//! The code of the "Corporate and Open Banking in Laravel for Rust" guide on the
//! documentation site: a provider asks a client for access, learns of the answer from the
//! bank's callback, and reads the client's accounts; an Open Banking handler lists the
//! accounts of a consent.
//!
//! ```sh
//! cargo build -p monobank-laravel --example providers_app --features corporate,openbanking
//! ```
//!
//! CI compiles it. It is not run: it needs the company's key file, a QWAC and a public
//! `APP_URL` the bank can reach.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API"
)]

use std::fmt::Write as _;
use std::process::ExitCode;

use laravel::container::Inject;
use laravel::http::Redirect;
use laravel::http::header::HeaderMap;
use laravel::{Application, OrAbort as _};
use monobank::corporate::{AccessRequest, AuthStatus, Permission, RequestId};
use monobank::openbanking::ConsentId;
use monobank::openbanking::consent::ConsentStatus;

/// Where the bank calls once the client agrees.
const CALLBACK_PATH: &str = "/monobank/access";

// region: app
fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/connect-monobank", connect);
                // The bank's call is a `GET`, so the `web` group's CSRF check lets it in.
                route.get(CALLBACK_PATH, access_granted);
                route.get("/openbanking/accounts", openbanking_accounts);
            });
        })
        .run()
}
// endregion

// region: connect
/// Asks the client for access and sends them to the bank's page to agree.
pub async fn connect(mono: Inject<monobank::corporate::Client>) -> laravel::Result<Redirect> {
    // Ask only for permissions monobank gave the company, or the bank answers 400.
    let request = AccessRequest::new()
        .permissions([Permission::Name, Permission::PersonalAccounts])
        .callback(laravel::url::to(CALLBACK_PATH));
    let access = mono.request_access(&request).await?;
    // Keep `access.request_id` with the client's record: it reads their data later.
    Ok(Redirect::to(access.accept_url))
}
// endregion

// region: callback
/// The bank's call with `X-Request-Id` once the client agrees. Nothing signs it, so it is
/// only a hint: ask the bank before reading anything.
pub async fn access_granted(
    mono: Inject<monobank::corporate::Client>,
    headers: HeaderMap,
) -> laravel::Result<String> {
    let request_id = headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(RequestId::new)
        .or_abort(400)?;
    // Look the id up among the requests the app made, and answer 404 for one it did not.
    match mono.access_status(&request_id).await? {
        AuthStatus::Granted(_) => {}
        // Still pending, or declined: the bank sends no notice of a refusal.
        _ => return Ok("not granted".to_owned()),
    }
    let info = mono.client_info(&request_id).await?;
    Ok(format!("{} accounts", info.accounts.len()))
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
