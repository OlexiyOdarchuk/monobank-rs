# monobank-acquiring

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Еквайринг monobank: рахунки на оплату, холди, повернення, оплата карткою, квитанції та
фіскальні чеки, виписка мерчанта, QR-каси, збережені картки з Apple Pay і Google Pay,
підписки, ключі monopay і підпис замовлень кнопки monopay, розділені платежі, термінали
в смартфоні (T2P) і повернення на POS; а довкола них: приймач вебхуків, що перевіряє
підпис банку й відсіює повторні доставки (з роутером axum за feature `axum` і ресурсом actix-web за feature `actix-web`), очікування,
поки рахунок завершиться, кошик, звірений із сумою, звірка виписки з вашими записами і що
означає невдале списання підписки.

Підпис замовлень кнопки monopay (`monopay::MonopaySigningKey`) зроблено за опублікованим
алгоритмом, але з живим банком його ще не перевірено.

Окрім асинхронного клієнта (tokio) є блокуючий (`blocking::Client`, feature `blocking`,
без tokio) і чисті виклики `calls`, що будують запит і читають відповідь без
вводу-виводу: для власного транспорту чи пристрою. Без feature `std` крейт збирається як
`no_std` з `alloc`.

Типові features: `std`, `tokio` і `rustls`. Якщо їх вимкнути, назвіть клієнт і його TLS:
сама `native-tls` клієнта не дає, а `blocking` потребує `rustls` або `native-tls`. Збірка
без tokio потребує вимкнених типових features.

```toml
# Асинхронний клієнт, TLS через бібліотеку платформи:
monobank-acquiring = { version = "1", default-features = false, features = ["tokio", "native-tls"] }
# Блокуючий клієнт, без tokio:
monobank-acquiring = { version = "1", default-features = false, features = ["blocking", "rustls"] }
```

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

Чайові та співробітники (`EmployeeId`, `Employee`, `employees()`,
`InvoiceRequest::tips_employee`, `TipsInfo`, `Invoice::tips_info` і `tips()`) позначені
`#[deprecated]`: у чинній документації банку (специфікація `v2412` і портал) їх більше
немає. На 2026-12-23 банк ще відповідав на `GET /api/merchant/employee/list`, але вони
можуть перестати працювати.

Незадокументовану поведінку API (невідоме значення переліку, тіло, яке SDK не може
прочитати, статус помилки, якого немає в специфікації, нове поле) SDK один раз пише в
журнал на рівні `warn` із посиланням на заповнений issue. Увімкніть feature `autoreport`
у кінцевому застосунку, щоб такі звіти надсилалися самі: лише назви й типи JSON, ніколи
не значення. Докладно:
[Звіти про незадокументовану поведінку](https://github.com/OlexiyOdarchuk/monobank-rs#звіти-про-незадокументовану-поведінку).
