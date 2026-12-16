# monobank-acquiring

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Еквайринг monobank: рахунки на оплату, холди, повернення, оплата карткою, квитанції та
фіскальні чеки, виписка мерчанта, QR-каси, збережені картки з Apple Pay і Google Pay,
підписки, ключі monopay, розділені платежі, термінали в смартфоні (T2P) і повернення на POS.
Перевірки та допоміжні засоби для вебхуків тут ще не готові.

```rust
use monobank_acquiring::invoice::InvoiceRequest;
use monobank_acquiring::{Client, Currency, Money};

async fn pay() -> monobank_acquiring::Result<()> {
    let client = Client::new("merchant token");
    let invoice = client
        .create_invoice(&InvoiceRequest::new(Money::new(42_00, Currency::UAH)))
        .await?;
    println!("pay at {}", invoice.page_url);
    Ok(())
}
```

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank`.
