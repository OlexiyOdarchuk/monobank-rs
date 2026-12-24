//! Offline check of the payment webhook. No server or bank credentials needed.
//! Run with `cargo run -p monobank --example business_webhook --features business,axum`.

// region: receiver
use monobank::business::Secret;
use monobank::business::webhook::{Receiver, TokenCredentials, TokenEndpoint, WebhookEvent};

/// The token endpoint at `/token` and the payment receiver at `/payments`.
fn webhook_routes<F, Fut>(
    login: &str,
    token_secret: Secret,
    signing_secret: Secret,
    enqueue: F,
) -> monobank::business::Result<axum::Router>
where
    F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = std::io::Result<()>> + Send + 'static,
{
    // The same login and token secret as in the `WebhookSettings` you save.
    let tokens = TokenEndpoint::new(TokenCredentials::new(login, token_secret))?;
    let receiver = Receiver::new(signing_secret, {
        let tokens = tokens.clone();
        move || tokens.active_tokens()
    })?;
    Ok(axum::Router::new()
        .nest("/token", tokens.into_router())
        .nest("/payments", receiver.into_router(enqueue)))
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use monobank::business::webhook::HeaderMap;
    let token_secret = Secret::new("offline demonstration only, 32+ bytes");
    let key = Secret::new("offline demonstration only");
    let _router = webhook_routes(
        "shop-webhooks",
        token_secret.clone(),
        key.clone(),
        |_| async { Err(std::io::Error::other("offline, no queue")) },
    )?;

    let tokens = TokenEndpoint::new(TokenCredentials::new("shop-webhooks", token_secret))?;
    let request = br#"{"client_id":"shop-webhooks","client_secret":"wrong"}"#;
    match tokens.issue(&HeaderMap::new(), request) {
        Err(error) if error.status() == 401 => println!("Wrong token secret refused"),
        _ => return Err("expected HTTP 401".into()),
    }
    let receiver = Receiver::new(key, move || tokens.active_tokens())?;
    match receiver.receive(&HeaderMap::new(), b"{}").await {
        Err(error) if error.status() == 401 => println!("Unsigned delivery rejected"),
        _ => return Err("expected HTTP 401".into()),
    }
    Ok(())
}
