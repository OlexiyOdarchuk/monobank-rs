//! The code of the "Personal API in Laravel for Rust" guide on the documentation site: a
//! handler that shows the balances, and a listener for the transaction webhook that keeps
//! each transaction once.
//!
//! ```sh
//! cargo build -p monobank-laravel --example personal_app --features personal
//! ```
//!
//! CI compiles it. It is not run: it would start a web server that needs a `.env` with a
//! token.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API: the macros of #[listener] make items of their own"
)]

use std::fmt::Write as _;
use std::process::ExitCode;

use laravel::Application;
use laravel::container::Inject;
use laravel::event::{Event, listener};
use monobank::personal::webhook::WebhookEvent;
use monobank_laravel::PersonalWebhook;

// region: app
fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_routing(|routing, _| {
            // `GET` and `POST /webhooks/monobank/personal/<secret>`, outside the `web` group.
            routing.routes(monobank_laravel::webhooks);
            routing.web(|route| {
                route.get("/balance", balance);
            });
        })
        .run()
}
// endregion

// region: balance
/// The balance of every account. The bank answers a second `client-info` within 60 s
/// with 429, so cache the answer if the page is busy.
pub async fn balance(mono: Inject<monobank::personal::Client>) -> laravel::Result<String> {
    let info = mono.client_info().await?;
    let mut page = String::new();
    for account in &info.accounts {
        // `Money`: whole minor units with the account's currency. `None` when the bank left
        // either out, which is not zero.
        let balance = account
            .balance()
            .map_or_else(|| "?".to_owned(), |balance| balance.to_string());
        writeln!(page, "{:?}: {balance}", account.account_type)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
    }
    Ok(page)
}
// endregion

// region: listener
/// A transaction, a type the SDK does not know yet, or a body it could not read. Short work
/// only: the bank waits 5 s, then sends the event again (see the queued listener of the
/// main guide for slow work).
#[listener]
pub async fn transaction(event: Event<PersonalWebhook>) -> laravel::Result<()> {
    match &event.event {
        WebhookEvent::StatementItem(statement) => {
            let row = &statement.statement_item;
            // Keep it under (account, id) with "insert, and do nothing on conflict": the
            // same transaction can come again, also after a restart.
            let _key = (statement.account.as_str(), row.id.as_str());
            // `amount` is in the account's currency; the operation's is
            // `operation_amount()`. Do not log them: they are personal data.
        }
        // Store these too and look into them: the SDK met something it does not describe.
        WebhookEvent::Unknown(_) | WebhookEvent::Unparsed(_) => {}
        // A later SDK may know more kinds of event.
        _ => {}
    }
    Ok(())
}
// endregion
