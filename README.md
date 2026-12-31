# monobank-rs

🇺🇦 Українська · [🇬🇧 English](README.en.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/animations/hero-dark.svg">
    <img src="assets/animations/hero-light.svg" alt="Краб Ферріс і гофер Go перекидають одне одному платіжну картку" width="520">
  </picture>
  <br>
  <sub>Ферріс: Karen Rustad Tölva (CC0); гофер: MariaLetta (CC0) за задумом Renée French (CC BY 4.0). <a href="assets/brand/CREDITS.md">Звідки зображення</a>.</sub>
</p>

Неофіційний async SDK на Rust для всіх публічних API [monobank](https://monobank.ua). Не
повʼязаний з monobank / Universal Bank і не схвалений ними.

Документація: <https://monobank.ishawyha.dev/rust/> (посібники з робочим кодом, справжні
ліміти банку, Agent Skill і `llms.txt` для ШІ-асистентів), українською й англійською. Є й
сайт для Go: <https://monobank.ishawyha.dev/go/>.

> **Стан: у розробці.** На crates.io ще нічого не опубліковано. Задум описано в
> [ARCHITECTURE.md](ARCHITECTURE.md), план у [plans/roadmap.md](plans/roadmap.md).

## Вимоги

Для асинхронних викликів потрібен Tokio. Щоб зібрати SDK із типовим TLS-бекендом
`rustls`, потрібен компілятор C для `aws-lc-sys`.

Без Tokio виклики робить блокувальний клієнт, feature `blocking`
([посібник](https://monobank.ishawyha.dev/rust/solutions/blocking/)):
`cargo add monobank --no-default-features --features personal,blocking,rustls`.

## Що покриває

| API | Крейт | Feature крейту `monobank` |
|---|---|---|
| Публічне: курси валют, ключ банку, банки | `monobank-personal` | `personal` (типово) |
| Personal Open API (X-Token) + вебхуки | `monobank-personal` | `personal` (типово) |
| Open API для провайдерів (corporate, ECDSA) + monoКЕП | `monobank-corporate` | `corporate` |
| corp-api для юросіб | `monobank-business` | `business` |
| Еквайринг + вебхуки | `monobank-acquiring` | `acquiring` |
| Покупка частинами | `monobank-installment` | `installment` |
| Open Banking (PSD2, mTLS) | `monobank-openbanking` | `openbanking` |

Окрім самих методів: перевірка підпису вебхуків зі зміною ключа й дедуплікацією (без
привʼязки до фреймворку, готові обробники для `axum` і `actix-web` за feature), повтори, які ніколи не
повторюють неідемпотентний платіж, обмеження частоти, потоки виписок за довгий період,
типізовані `Money`, валюти ISO 4217 і категорії MCC.

Для застосунків на [Laravel for Rust](https://laravel.com/rust/docs) є пакет
[`monobank-laravel`](crates/monobank-laravel): один сервіс-провайдер дає клієнти з `.env`,
вебхуки банку як події й перевірки під час запуску. Читайте
[посібник](https://monobank.ishawyha.dev/rust/guides/laravel/monobank-laravel/).

## Швидкий старт

```toml
[dependencies]
monobank = "1"   # personal; інші API: features = ["acquiring"] тощо
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Кожен API нижче вмикається feature крейту `monobank` (таблиця вище). Фрагменти коду
розраховані на `async fn`, що повертає `Result<(), Box<dyn std::error::Error>>`, як у першому
прикладі. Повні програми лежать у [`crates/monobank/examples`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples): облікові дані беруться зі
змінних середовища, і програми нічого не змінюють, якщо у файлі не сказано інше.

### Курси валют без токена (`personal`)

```rust
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rates = monobank::personal::PublicClient::new().rates().await?;
    println!("{} currency pairs", rates.len());
    Ok(())
}
```

### Ваші рахунки (`personal`)

З особистим токеном з <https://api.monobank.ua>. Банк дозволяє один виклик `client_info` на
хвилину.

```rust
let client = monobank::personal::Client::new(std::env::var("MONO_TOKEN")?);
let info = client.client_info().await?;
println!("{} accounts", info.accounts.len());
```

### Оплата карткою (`acquiring`)

З токеном мерчанта. Тестовий токен не бере справжніх грошей: див.
[тестування еквайрингу](https://monobank.ishawyha.dev/rust/guides/acquiring/testing/).

```rust
use monobank::acquiring::invoice::InvoiceRequest;
use monobank::{Currency, Money};

let client = monobank::acquiring::Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
let invoice = client
    .create_invoice(&InvoiceRequest::new(Money::new(42_00, Currency::UAH)))
    .await?;
println!("pay at {}", invoice.page_url);
```

### Дані клієнта з його згоди (`corporate`)

З ключем компанії, зареєстрованим у monobank. Повна програма:
[`corporate_access`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/corporate_access.rs).

```rust
use monobank::corporate::{AccessRequest, Client, CorporateKey, Permission};

let client = Client::new(CorporateKey::from_pem_file("private.pem")?);
let access = client
    .request_access(&AccessRequest::new().permissions([Permission::PersonalAccounts]))
    .await?;
println!("ask the client to open {}", access.accept_url);
```

### Рахунки компанії (`business`)

З токеном corp-api. Повна програма: [`business_statement`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/business_statement.rs).

```rust
let client = monobank::business::Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
for account in client.accounts().await? {
    match account.currency {
        Some(currency) => println!("{} {currency}", account.balance),
        None => println!("{} (unknown currency)", account.balance),
    }
}
```

### Покупка частинами (`installment`)

Замовлення в пісочниці банку, якій облікові дані не потрібні; дату дає крейт `jiff`
(`cargo add jiff`). Повна програма:
[`installment_order`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/installment_order.rs).

```rust
use jiff::civil::date;
use monobank::installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use monobank::installment::{Client, Currency, Environment, Money, Phone, StoreOrderId};

// The sandbox's public test store; a phone ending in 4 waits for the store to confirm.
let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
    .environment(Environment::Sandbox)
    .build()?;
let price = Money::parse_major("2499.99", Currency::UAH)?;
let order = CreateOrderRequest::new(
    StoreOrderId::new("ORD-1042"),
    Phone::new("+380501234564"),
    price,
    OrderInvoice::new("INV-1042", date(2024, 1, 15), SalesChannel::Internet),
    [3, 6, 10],
    [Product::new("Телевізор", 1, price)],
);
let created = client.create_order(&order).await?;
let state = client.order_state(&created.order_id).await?;
println!("{}", state.state);
```

### Open Banking (`openbanking`)

З кваліфікованим сертифікатом (QWAC); для stage є служба, що видає тестові. Повна програма:
[`openbanking_accounts`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/openbanking_accounts.rs).

```rust
use monobank::openbanking::{Client, ConsentId, Environment};

let client = Client::builder(Environment::Stage)
    .identity(std::fs::read_to_string("qwac.pem")?, std::fs::read_to_string("qwac.key")?)
    .build()?;
let status = client.consent_status(&ConsentId::new("consent id")).await?;
println!("{status}");
```

## Навіщо ще один SDK

API monobank прості, доки не потрапляють у production. Там зʼясовується, що виписка
віддає щонайбільше 500 рядків і не має курсора, що 502 може прийти, коли банк уже
створив ваш платіж, що вебхуки приходять повторно через 60 і 600 секунд, і що
документація про все це іноді мовчить.

Цей SDK бере такі речі на себе, а його документація прямо каже, де офіційна неточна чи
неповна. Під капотом: async на tokio, `reqwest` з rustls, `tracing` для
спостережуваності (тож OpenTelemetry працює через `tracing-opentelemetry`), жодного
`unsafe` і жодних токенів чи персональних даних у логах.

Виріс він із [go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk): досвід,
набутий там, переписаний так, як має виглядати код на Rust, а не перенесений рядок за
рядком.

## Звіти про незадокументовану поведінку

Коли банк робить те, чого SDK не описує (значення переліку, якого SDK не знає, тіло, яке
не вдається прочитати, статус помилки, якого специфікація не дає для цього ендпоінта,
поле, якого немає в моделі), SDK один раз пише це в лог на рівні `warn` (target
`monobank::report`): одне речення про те, що сталося, і посилання, яке відкриває
заповнений issue в цьому репозиторії. Речення й посилання містять ендпоінт, назви полів і
їхні типи JSON; невідоме значення переліку вони показують лише тоді, коли це коротке
просте слово (літери, цифри й `_`, не довше 32 байтів, менше 5 цифр), інакше `?`. Для прихованих полів
(`gender`, `documentType`) і часу, який SDK не може прочитати, значення не показується зовсім.
Перегляньте посилання, перш ніж надіслати issue: саме відкриття нічого не надсилає.
Вимкнути це повідомлення можна лише фільтром вашого логера.

З feature `autoreport` (за замовчуванням вимкнена) SDK ще й надсилає такий звіт на
`https://monobank.ishawyha.dev/report/v1`, а той сам відкриває або оновлює issue:

```toml
monobank = { version = "1", features = ["autoreport"] }
```

Вмикайте її лише в кінцевому застосунку, не в бібліотеці: Cargo об'єднує feature, тож
один крейт, що її вмикає, вмикає її для всієї збірки.

Звіт містить лише назви й типи JSON і ніколи не містить значень: ні токена, ні суми,
ні IBAN, ні імені, ні id, ні тіла. Невідоме значення переліку надсилається як його клас
символів і довжина. Поля `gender` і `documentType` приховані: приховане поле завжди
показується як рядок. Кожна поведінка надсилається раз за процес, щонайбільше 20 звітів на
годину, у фоні з тайм-аутом 5 с, через той самий проксі, що й у клієнта (`.proxy(..)`);
збій ніколи не стає вашою помилкою. Нічого не надсилається (і повідомлення в журналі
каже чому) з:

- версії з pre-release-тегом або `0.0.0` (збірка з git);
- debug-збірки (увімкнено `debug_assertions`, як у `cargo test` і `cargo run`);
- процесу, який запустив cargo (задано `CARGO` або `CARGO_MANIFEST_DIR`), як
  `cargo test --release` і `cargo run --release`;
- клієнта з іншою базовою адресою (`base_url`, `allow_insecure_base_url`), як для
  мок-сервера;
- клієнта, чий HTTP-клієнт налаштовує застосунок (`configure_reqwest_0_13`): там може
  бути проксі, якого SDK не бачить;
- вебхуків бізнес-API і callback-ів Покупки частинами: секрет, яким їх перевіряють,
  задає застосунок, тож подія може бути не від банку.

Ось усе, що йде назовні: `POST` із `Content-Type: application/json`,
`User-Agent: monobank-rs/<версія>` і таким тілом, для нового типу рахунку, якого SDK не
знає:

```json
{
  "v": 1,
  "sdk": "monobank-rs 1.0.0",
  "platform": { "os": "linux", "arch": "x86_64" },
  "date": "2026-12-18",
  "kind": "unknown-value",
  "where": "GET /personal/client-info",
  "options": ["rate-limiter", "retry"],
  "request": { "client": "personal", "query": [], "body": null, "attempt": 1 },
  "webhook": null,
  "response": {
    "status": 200,
    "contentType": "application/json",
    "headers": ["Content-Type", "Date"],
    "otherHeaders": 1,
    "rateLimitHeaders": false,
    "retryAfter": false,
    "body": {
      "clientId": "string",
      "name": "string",
      "accounts": [{ "id": "string", "type": "string", "balance": "integer",
                     "currencyCode": "integer", "iban": "string", "?": ["string"] }],
      "?": "string"
    },
    "bodyCut": false
  },
  "expected": { "enum": true, "path": "accounts[].type", "type": "string" },
  "got": { "class": "camelCase", "length": 7, "type": "string" },
  "action": "decoded-as-unknown"
}
```

Сервер звіряє кожну частину із закритим списком (ендпоінти, JSON-назви SDK, назви типів)
і відхиляє все інше, не зберігає IP і сам пише текст issue. Правила: у
[#127](https://github.com/OlexiyOdarchuk/monobank-rs/issues/127) та `ARCHITECTURE.md`.

## Як долучитися

Прочитайте [CONTRIBUTING.md](CONTRIBUTING.md) (і [AGENTS.md](AGENTS.md), якщо працюєте з
ШІ-агентом). Issue з міткою `good first issue` добре підходять для початку.

## Ліцензія

На ваш вибір [Apache License, Version 2.0](LICENSE-APACHE) або [MIT](LICENSE-MIT). Якщо
ви явно не вказали інше, кожен внесок, свідомо надісланий для включення в проєкт, як
визначено в Apache-2.0, ліцензується так само подвійно, без додаткових умов.
