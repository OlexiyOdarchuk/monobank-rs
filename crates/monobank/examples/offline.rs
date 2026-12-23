//! Run with `cargo run -p monobank --features personal,acquiring,installment --example offline`.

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
    callback().await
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
    .await;
    bank.mount_json(
        Method::POST,
        "/api/merchant/invoice/create",
        &json!({"invoiceId":"sale","pageUrl":"https://example.org/pay"}),
    )
    .await;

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
        .handle(&post.headers, &post.body, |invoice| async move {
            assert_eq!(invoice.invoice_id.as_str(), "sale");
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
    .await;
    let receipt = client.receipt(&created.invoice_id).await?;
    assert_eq!(receipt.file, "dGVzdA==");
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
