//! Every webhook receiver of the SDK on one actix-web server: personal, acquiring,
//! installment and corp-api (business, with its token endpoint).
//! Run with `cargo run -p monobank --example webhooks_actix --features
//! personal,acquiring,installment,business,actix-web`, with the variables below set.
//! It serves http on 127.0.0.1:8080: put an https proxy or a tunnel in front of it.

use actix_web::{App, HttpServer};
use monobank::Secret;

// region: personal
use monobank::personal::webhook::{Receiver as PersonalReceiver, WebhookEvent};

/// Runs once per new event; the receiver has checked its signature.
async fn on_personal(event: WebhookEvent) -> Result<(), std::convert::Infallible> {
    if let Some(event) = event.as_statement_item() {
        println!("a transaction of {} kopiyky", event.statement_item.amount);
    }
    Ok(())
}
// endregion

// region: acquiring
use monobank::acquiring::webhook::{Receiver as AcquiringReceiver, WebhookEvent as AcquiringEvent};

async fn on_invoice(event: AcquiringEvent) -> Result<(), std::convert::Infallible> {
    match event {
        AcquiringEvent::Invoice(invoice) => {
            println!("invoice {} is {}", invoice.invoice_id, invoice.status);
        }
        // Signed, and not readable by this SDK: store `event.body()`.
        AcquiringEvent::Unparsed(event) => eprintln!("{}", event.report()),
        _ => {}
    }
    Ok(())
}
// endregion

// region: installment
use monobank::installment::OrderStateInfo;
use monobank::installment::webhook::Receiver as InstallmentReceiver;

async fn on_order(state: OrderStateInfo) -> Result<(), std::convert::Infallible> {
    println!("order {} is {}", state.order_id, state.state);
    Ok(())
}
// endregion

// region: business
use monobank::business::webhook::{
    Receiver as BusinessReceiver, TokenCredentials, TokenEndpoint, WebhookEvent as Payment,
};

/// Write the event to a durable queue here: the bank waits for the answer.
async fn on_payment(event: Payment) -> std::io::Result<()> {
    if let Payment::Payment(payment) = event {
        println!("a payment, {:?}", payment.kind);
    }
    Ok(())
}
// endregion

fn var(name: &str) -> std::io::Result<String> {
    std::env::var(name).map_err(|_| std::io::Error::other(format!("set {name}")))
}

fn main() -> std::io::Result<()> {
    actix_web::rt::System::new().block_on(serve())
}

async fn serve() -> std::io::Result<()> {
    // region: server
    // The secret path segments: at least 32 characters of `A-Z a-z 0-9 - _`.
    let personal_path = format!(
        "/webhooks/monobank/personal/{}",
        var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?
    );
    let acquiring_path = format!(
        "/webhooks/monobank/acquiring/{}",
        var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")?
    );
    let personal = PersonalReceiver::new();
    let acquiring = AcquiringReceiver::new(monobank::acquiring::Client::new(var(
        "MONO_ACQUIRING_TOKEN",
    )?));
    let installment = InstallmentReceiver::new(monobank::installment::Client::new(
        var("MONOBANK_INSTALLMENT_STORE_ID")?,
        var("MONOBANK_INSTALLMENT_SECRET")?,
    ));
    // The token endpoint the bank asks for an access token, and the receiver that
    // accepts the tokens it issued. The same login and token secret as in the
    // `WebhookSettings` you save.
    let tokens = TokenEndpoint::new(TokenCredentials::new(
        var("MONOBANK_BUSINESS_WEBHOOK_LOGIN")?,
        Secret::new(var("MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET")?),
    ))
    .map_err(std::io::Error::other)?;
    let business = BusinessReceiver::new(
        Secret::new(var("MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET")?),
        {
            let tokens = tokens.clone();
            move || tokens.active_tokens()
        },
    )
    .map_err(std::io::Error::other)?;

    // actix-web builds the app once per worker thread: clone the receivers into it.
    HttpServer::new(move || {
        App::new()
            .service(
                personal
                    .clone()
                    .into_actix_resource(&personal_path, on_personal),
            )
            .service(
                acquiring
                    .clone()
                    .into_actix_resource(&acquiring_path, on_invoice),
            )
            .service(
                installment
                    .clone()
                    .into_actix_resource("/webhooks/monobank/installment", on_order),
            )
            .service(
                tokens
                    .clone()
                    .into_actix_resource("/webhooks/monobank/business/token"),
            )
            .service(
                business
                    .clone()
                    .into_actix_resource("/webhooks/monobank/business", on_payment),
            )
    })
    .bind(("127.0.0.1", 8080))?
    .run()
    .await
    // endregion
}
