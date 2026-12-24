//! Providers API (corporate): ask a client for access to their data, then read it once
//! they agree. Nothing here moves money; each request is signed with the company's key
//! (registered with monobank, see `monobank::corporate`).
//!
//! First run: it prints a link for the client and the request's id.
//!
//! ```sh
//! MONO_CORPORATE_KEY_FILE=private.pem \
//!   cargo run -p monobank --example corporate_access --features corporate
//! ```
//!
//! After the client has opened the link and agreed, run it again with the id: it prints
//! the kind and currency of each account the client shared and the amounts of last
//! week's transactions of the first one, and nothing that identifies the client (no
//! name, IBAN, card number or description). Keep it that way in your own logs.
//!
//! ```sh
//! MONO_CORPORATE_KEY_FILE=private.pem MONO_CORPORATE_REQUEST_ID=<id> \
//!   cargo run -p monobank --example corporate_access --features corporate
//! ```
//!
//! With `MONO_ALLOW_CORPORATE_REVOKE=yes-revoke-the-access` it then revokes the access: the
//! client has to give it again.

use std::time::Duration;

use futures_util::TryStreamExt as _;
use monobank::corporate::{
    AccessRequest, AuthStatus, Client, CorporateKey, Permission, RequestId, Timestamp,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: client
    let key = CorporateKey::from_pem_file(std::env::var("MONO_CORPORATE_KEY_FILE")?)?;
    let client = Client::new(key);
    // endregion

    // region: request
    let Ok(request_id) = std::env::var("MONO_CORPORATE_REQUEST_ID") else {
        // Ask only for permissions monobank gave the company, or the bank answers 400.
        let access = client
            .request_access(
                &AccessRequest::new().permissions([Permission::Name, Permission::PersonalAccounts]),
            )
            .await?;
        println!("Ask the client to open {}", access.accept_url);
        // Keep the id with the client's record: it reads their data for 90 days.
        println!(
            "Then run again with MONO_CORPORATE_REQUEST_ID={}",
            access.request_id
        );
        return Ok(());
    };
    let request_id = RequestId::new(request_id);
    // endregion

    // region: status
    // The bank sends no notice when the client declines: asking is how you learn it.
    match client.access_status(&request_id).await? {
        AuthStatus::Pending => {
            println!("The client has not agreed yet; run this again later.");
            return Ok(());
        }
        AuthStatus::Granted(_) => {}
        // A later SDK may know more states.
        _ => return Err("an access state this example does not know".into()),
    }
    // endregion

    // region: read
    let info = client.client_info(&request_id).await?;
    for account in &info.accounts {
        println!(
            "{:?} account in {}",
            account.account_type, account.currency_code
        );
    }
    let Some(account) = info.accounts.first() else {
        return Ok(());
    };
    // Any period: the stream splits it into calls of at most 31 days and 500 rows.
    let from = Timestamp::now() - Duration::from_secs(7 * 24 * 3600);
    let rows = client.statement_stream(&request_id, &account.id, from, None);
    let mut rows = std::pin::pin!(rows);
    while let Some(row) = rows.try_next().await? {
        // `amount` is in the account's currency and `currency_code` is the operation's:
        // `amount_in` pairs the amount with the account's, `operation_amount()` gives
        // the other side.
        println!(
            "{} {} (operation: {})",
            row.time,
            row.amount_in(account.currency_code),
            row.operation_amount()
        );
    }
    // endregion

    // region: one_call
    // One call for a period of at most 31 days and 1 hour: the bank's newest 500 rows.
    let day_ago = Timestamp::now() - Duration::from_secs(24 * 3600);
    let rows = client
        .statement(&request_id, &account.id, day_ago, None)
        .await?;
    println!("{} transactions in the last day", rows.len());
    // endregion

    // region: revoke
    // The company ends the access itself: calls with the id stop working, and so do
    // the client's webhook events.
    if std::env::var("MONO_ALLOW_CORPORATE_REVOKE").as_deref() == Ok("yes-revoke-the-access") {
        let revoked = client.revoke_grant(&request_id).await?;
        println!("Revoked; it ends at {:?}", revoked.expires_at);
    }
    // endregion
    Ok(())
}
