# monobank-personal

🇺🇦 Українська · [🇬🇧 English](README.en.md)

API monobank для фізичних осіб: публічні запити, що не потребують токена (курси валют,
публічний ключ банку, банки), і персональне API з токеном (рахунки, виписки, платежі, встановлення
вебхука) з приймачем його вебхук-подій (feature `axum` дає готовий роутер, feature `actix-web` готовий ресурс actix-web).

Щоб створювати платежі, увімкніть їх для токена на <https://api.monobank.ua/>.
`Client::create_payment` надсилає запит на підтвердження у застосунку. Клієнт має
три хвилини. Стан перевіряйте через `payment_status`. До підтвердження можна викликати
`cancel_payment`. SDK не повторює надіслані платіжні запити автоматично.

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank`.

Використовуйте персональний токен лише для власних рахунків. Банк може заблокувати
сервіс, який збирає чужі токени. Для доступу до рахунків клієнтів за їхньою згодою
використовуйте API для провайдерів (`monobank-corporate`).

```rust,no_run
use monobank_personal::jar::{JarClient, LongJarId};
use monobank_personal::{Currency, Money, PublicClient};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Exchange rates: no token needed. The bank updates them at most once in 5 minutes,
    // so keep them that long.
    let rates = PublicClient::new().rates().await?;
    let hryvnias = rates.convert(Money::new(100_00, Currency::USD), Currency::UAH)?;
    println!("100 USD = {hryvnias}");

    // A public jar by its long id (unofficial endpoint).
    let jar = JarClient::new()
        .by_long_id(&LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g"))
        .await?;
    if let Some(amount) = jar.amount() {
        println!("{}: {amount}", jar.title);
    }
    Ok(())
}
```

| Завдання | Клієнт | Виклик |
|---|---|---|
| Курси валют | `PublicClient` | `rates()`, потім `Rates::convert` |
| Публічний ключ банку | `PublicClient` | `server_key()` |
| Баланс і мета банки | `jar::JarClient` | `by_long_id()`, `by_short_id()` |
| Посилання на банку з готовою сумою й коментарем | `jar::JarPayLink` | `ShortJarId::pay_link()`, потім `to_url()` |
| Ваші рахунки й банки (токен) | `Client` | `client_info()` |
| Виписка до 31 доби (токен) | `Client` | `statement()` |
| Виписка за будь-який період (токен) | `Client` | `statement_stream()` |
| Платежі клієнта (токен) | `Client` | `create_payment()`, `payment_status()`, `cancel_payment()` |
| Куди банк надсилає події (токен) | `Client` | `set_webhook()`, `delete_webhook()` |
| Передати події іншим програмам, кожній зі своїм фільтром | `webhook::Receiver` | `relay_to()` (модуль `webhook::relay`) |
| Обробляти події лише своїх рахунків чи банок | `webhook::Receiver` | `accounts()` |

Вебхук обслуговуйте на шляху із секретною частиною: `/webhooks/monobank/personal/<секрет>`,
секрет із `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`, щонайменше 32 символи з
`A-Z a-z 0-9 - _` (наприклад, `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`).

Банк дозволяє один виклик `client_info` і один виклик виписки на 60 с; `statement_stream`
чекає 60 с між власними викликами.

Запити до банок не описані в опублікованих специфікаціях банку й можуть змінитися без
попередження.

Features: `rustls` (типово) або `native-tls` для TLS. `tokio` (типово) дає асинхронні клієнти й
приймач вебхуків; `blocking` дає блокувальні клієнти на ureq (`blocking::Client`,
`blocking::PublicClient`, `blocking::JarClient`) без tokio і reqwest:
`default-features = false, features = ["blocking", "rustls"]`. Щоб прибрати rustls, типові
features треба вимкнути, а разом із rustls зникають `std` і `tokio`, тож із `native-tls`
увімкніть також `tokio` або `blocking`:
`default-features = false, features = ["native-tls", "tokio"]`. Без `std` (типово увімкнений)
крейт збирається як `no_std` + `alloc` для пристроїв: моделі, чисті виклики `calls`, перевірка
підпису й розбір вебхука.

Ліцензія: MIT OR Apache-2.0.

Незадокументовану поведінку API (невідоме значення переліку, тіло, яке SDK не може
прочитати, статус помилки, якого немає в специфікації, нове поле) SDK один раз пише в
журнал на рівні `warn` із посиланням на заповнений issue. Увімкніть feature `autoreport`
у кінцевому застосунку, щоб такі звіти надсилалися самі: лише назви й типи JSON, ніколи
не значення. Докладно:
[Звіти про незадокументовану поведінку](https://github.com/OlexiyOdarchuk/monobank-rs#звіти-про-незадокументовану-поведінку).
