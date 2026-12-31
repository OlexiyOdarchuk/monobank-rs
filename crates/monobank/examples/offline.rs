//! Run with
//! `cargo run -p monobank --features personal,acquiring,installment,business,corporate --example offline`.

// region: imports
use http::Method;
use monobank::{acquiring, installment, personal};
use monobank_testkit::{
    AcquiringWebhookSigner, InstallmentSigner, MockMonobank, PersonalWebhookSigner, fixtures,
};
use serde_json::json;
use std::convert::Infallible;

type Result = std::result::Result<(), Box<dyn std::error::Error>>;
// endregion

#[cfg(not(test))]
#[tokio::main]
async fn main() -> Result {
    personal_event().await?;
    split_payment().await?;
    callback().await?;
    corporate_event().await?;
    business_offline().await
}

// region: personal
#[cfg_attr(test, tokio::test)]
async fn personal_event() -> Result {
    let bank = MockMonobank::start().await;
    let signer = PersonalWebhookSigner::new()?;
    bank.mount_server_key(&signer).await;
    let public = personal::PublicClient::builder()
        .base_url(bank.base_url())
        .build()?;
    let receiver = personal::webhook::Receiver::builder()
        .key_client(public)
        .build()?;

    let now = personal::Timestamp::now().as_second();
    let row = fixtures::statement_item("coffee", now, -4200);
    bank.mount_statements("0", vec![row.clone()]).await?;
    let post = signer.sign(fixtures::statement_event("0", &row).to_string())?;
    receiver
        .handle(&post.headers, &post.body, |event| async move {
            assert_eq!(event.event_type(), "StatementItem");
            Ok::<_, Infallible>(())
        })
        .await?;
    Ok(())
}
// endregion

#[cfg_attr(test, tokio::test)]
async fn split_payment() -> Result {
    // region: split
    use acquiring::invoice::InvoiceRequest;
    use acquiring::order::{BasketItem, MerchantPaymInfo};
    use acquiring::{Currency, Decimal, Money};

    let bank = MockMonobank::start().await;
    let client = acquiring::Client::builder("fake")
        .base_url(bank.base_url())
        .build()?;
    bank.mount_json(
        Method::GET,
        "/api/merchant/split-receiver/list",
        &json!({"list":[{"id":"shop","edrpou":"00000000","name":"Test shop"}]}),
    )
    .await?;
    bank.mount_json(
        Method::POST,
        "/api/merchant/invoice/create",
        &json!({"invoiceId":"sale","pageUrl":"https://example.org/pay"}),
    )
    .await?;

    let shops = client.split_receivers().await?;
    let shop = shops.first().ok_or("missing shop")?;
    let item =
        BasketItem::new("Coffee", Decimal::from(1), 4200, "coffee").split_receiver(shop.id.clone());
    let order = MerchantPaymInfo::new().reference("sale").basket_item(item);
    let request = InvoiceRequest::new(Money::new(4200, Currency::UAH)).merchant_paym_info(order);
    let created = client.create_invoice(&request).await?;
    // endregion

    // region: acquiring
    let signer = AcquiringWebhookSigner::new()?;
    bank.mount_pubkey(&signer).await;
    let paid = fixtures::invoice(created.invoice_id.as_str(), "success", 4200);
    bank.mount_invoice_status(&paid).await?;
    let post = signer.sign(paid.to_string())?;
    let receiver = acquiring::webhook::Receiver::new(client.clone());
    receiver
        .handle(&post.headers, &post.body, |event| async move {
            let id = event
                .as_invoice()
                .map(|invoice| invoice.invoice_id.as_str());
            assert_eq!(id, Some("sale"));
            Ok::<_, Infallible>(())
        })
        .await?;
    // endregion

    // region: receipt
    bank.mount_json(
        Method::GET,
        "/api/merchant/invoice/receipt",
        &json!({"file":"dGVzdA=="}),
    )
    .await?;
    let receipt = client.receipt(&created.invoice_id).await?;
    assert_eq!(receipt.file.as_deref(), Some("dGVzdA=="));
    // endregion
    Ok(())
}

// region: installment
#[cfg_attr(test, tokio::test)]
async fn callback() -> Result {
    let client = installment::Client::new("store", "test-secret");
    let receiver = installment::webhook::Receiver::new(client);
    let signer = InstallmentSigner::new("test-secret");
    let post = signer.sign(fixtures::callback("order").to_string())?;
    receiver
        .handle(&post.headers, &post.body, |state| async move {
            assert_eq!(state.order_id.as_str(), "order");
            Ok::<_, Infallible>(())
        })
        .await?;
    Ok(())
}
// endregion

// region: corporate
#[cfg_attr(test, tokio::test)]
async fn corporate_event() -> Result {
    use monobank::corporate::webhook::{Delivery, HeaderMap, Receiver};

    let bank = MockMonobank::start().await;
    // The company's webhook is signed as the personal one, with the key of /bank/sync.
    let signer = PersonalWebhookSigner::new()?;
    bank.mount_server_key(&signer).await;
    let public = monobank::corporate::PublicClient::builder()
        .base_url(bank.base_url())
        .build()?;
    let receiver = Receiver::builder().corporate().key_client(public).build()?;

    // The bank's test POST when the webhook is set has no body: answered 200 at once.
    let test = receiver.receive(&HeaderMap::new(), b"").await?;
    assert!(matches!(test, Delivery::Duplicate));

    let now = monobank::corporate::Timestamp::now().as_second();
    let row = fixtures::statement_item("tea", now, -3000);
    let post = signer.sign(fixtures::statement_event("client-account", &row).to_string())?;
    receiver
        .handle(&post.headers, &post.body, |event| async move {
            assert_eq!(event.event_type(), "StatementItem");
            Ok::<_, Infallible>(())
        })
        .await?;
    Ok(())
}
// endregion

// region: business
#[cfg_attr(test, tokio::test)]
async fn business_offline() -> Result {
    use monobank::business::webhook::{HeaderMap, Receiver, TokenCredentials, TokenEndpoint};
    use monobank::business::{Client, Secret};

    let bank = MockMonobank::start().await;
    bank.mount_json(
        Method::GET,
        "/ext/v1/accounts",
        &json!([{"iban": "UA000000000000000000000000001", "currency": 980, "balance": 42.0}]),
    )
    .await?;
    let client = Client::builder("fake").base_url(bank.base_url()).build()?;
    assert_eq!(client.accounts().await?.len(), 1);

    // The token endpoint answers the bank's login with a token, no server needed.
    let tokens = TokenEndpoint::new(TokenCredentials::new(
        "shop-webhooks",
        Secret::new("synthetic token secret, 32 bytes or more"),
    ))?;
    let login = json!({
        "client_id": "shop-webhooks",
        "client_secret": "synthetic token secret, 32 bytes or more",
    });
    tokens.issue(&HeaderMap::new(), login.to_string().as_bytes())?;

    // The receiver takes the endpoint's live tokens; an unsigned delivery is refused.
    let receiver = Receiver::new(Secret::new("synthetic signing secret"), move || {
        tokens.active_tokens()
    })?;
    match receiver.receive(&HeaderMap::new(), b"{}").await {
        Err(error) => assert_eq!(error.status().as_u16(), 401),
        Ok(_) => return Err("an unsigned delivery must be refused".into()),
    }
    Ok(())
}
// endregion
