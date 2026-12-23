//! Offline check of the payment webhook. No server or bank credentials needed.
//! Run with `cargo run -p monobank --example business_webhook --features business,axum`.

// region: receiver
use monobank::business::Secret;
use monobank::business::webhook::{Receiver, WebhookEvent};

fn payment_route<F, Fut>(
    signing_secret: Secret,
    active_tokens: impl Fn() -> Vec<Secret> + Send + Sync + 'static,
    enqueue: F,
) -> monobank::business::Result<axum::Router>
where
    F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = std::io::Result<()>> + Send + 'static,
{
    let receiver = Receiver::new(signing_secret, active_tokens)?;
    Ok(axum::Router::new().nest("/payments", receiver.into_router(enqueue)))
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use monobank::business::webhook::HeaderMap;
    let key = Secret::new("offline demonstration only");
    let active_tokens = || vec![Secret::new("example-token")];
    let _router = payment_route(key.clone(), active_tokens, |_| async {
        Err(std::io::Error::other("offline, no queue"))
    })?;
    let receiver = Receiver::new(key, active_tokens)?;
    match receiver.receive(&HeaderMap::new(), b"{}").await {
        Err(error) if error.status() == 401 => println!("Unsigned delivery rejected"),
        _ => return Err("expected HTTP 401".into()),
    }
    Ok(())
}
