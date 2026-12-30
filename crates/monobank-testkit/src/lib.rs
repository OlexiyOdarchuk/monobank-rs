//! Local HTTP responses and signed deliveries for testing with the real SDK clients.
//!
//! Use only synthetic data, including tokens. The mock does not enforce authorization
//! or rate limits. It keeps fixed answers for the life of the server.
//!
//! ## Personal · accounts, rates and a signed statement item
//!
//! ```
//! use monobank_personal::{Client, PublicClient, Timestamp};
//! use monobank_testkit::{MockMonobank, PersonalWebhookSigner, fixtures};
//! use serde_json::json;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bank = MockMonobank::start().await;
//! bank.mount_client_info(&fixtures::client_info("test")).await;
//! bank.mount_rates(&json!([{
//!     "currencyCodeA": 840, "currencyCodeB": 980, "date": 1700000000,
//!     "rateBuy": 40, "rateSell": 41
//! }])).await;
//! let client = Client::builder("fake").base_url(bank.base_url()).build()?;
//! assert_eq!(client.client_info().await?.client_id.as_str(), "test");
//! let public = PublicClient::builder().base_url(bank.base_url()).build()?;
//! assert_eq!(public.rates().await?.len(), 1);
//! let signer = PersonalWebhookSigner::new()?;
//! bank.mount_server_key(&signer).await;
//! let receiver = monobank_personal::webhook::Receiver::builder()
//!     .key_client(public)
//!     .build()?;
//! let row = fixtures::statement_item("coffee", Timestamp::now().as_second(), -4200);
//! let event = fixtures::statement_event("0", &row);
//! let post = signer.sign(event.to_string())?;
//! assert_eq!(post.headers["content-type"], "application/json");
//! receiver
//!     .handle(&post.headers, &post.body, |event| async move {
//!         assert_eq!(event.event_type(), "StatementItem");
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Acquiring · invoice status and a signed notification
//!
//! ```
//! use monobank_acquiring::{Client as Merchant, InvoiceId};
//! use monobank_testkit::{MockMonobank, AcquiringWebhookSigner, fixtures};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bank = MockMonobank::start().await;
//! let signer = AcquiringWebhookSigner::new()?;
//! bank.mount_pubkey(&signer).await;
//! let body = fixtures::invoice("paid", "success", 4200);
//! bank.mount_invoice_status(&fixtures::invoice("open", "created", 1200))
//!     .await?;
//! bank.mount_invoice_status(&body).await?;
//! let client = Merchant::builder("fake")
//!     .base_url(bank.base_url())
//!     .build()?;
//! let id = InvoiceId::new("paid");
//! assert_eq!(client.invoice_status(&id).await?.invoice_id, id);
//! let receiver = monobank_acquiring::webhook::Receiver::new(client);
//! let post = signer.sign(body.to_string())?;
//! receiver
//!     .handle(&post.headers, &post.body, |event| async move {
//!         assert_eq!(event.as_invoice().map(|invoice| &invoice.invoice_id), Some(&id));
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Installment · a signed callback
//!
//! ```
//! use monobank_testkit::{InstallmentSigner, fixtures};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let client = monobank_installment::Client::new("store", "test-secret");
//! let receiver = monobank_installment::webhook::Receiver::new(client);
//! let post =
//!     InstallmentSigner::new("test-secret").sign(fixtures::callback("order").to_string())?;
//! assert!(receiver.receive(&post.headers, b"{}").await.is_err());
//! receiver
//!     .handle(&post.headers, &post.body, |event| async move {
//!         assert_eq!(event.order_id.as_str(), "order");
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await?;
//! # Ok(())
//! # }
//! ```

pub mod fixtures;
mod server;
mod sign;

pub use server::MockMonobank;
pub use sign::{AcquiringWebhookSigner, InstallmentSigner, PersonalWebhookSigner, SignedBody};

fn invalid(message: &'static str) -> monobank_core::Error {
    monobank_core::InvalidRequest::new(message).into()
}
