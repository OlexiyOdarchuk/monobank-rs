# monobank-laravel

🇺🇦 Українська · [🇬🇧 English](README.en.md)

monobank для [Laravel for Rust](https://laravel.com/rust/docs) (`laravel-rust` 0.4): один
сервіс-провайдер дає застосунку клієнти monobank, налаштовані з `.env`.

```toml
[dependencies]
monobank-laravel = { version = "0.4", features = ["personal", "acquiring"] }
```

Жоден API не ввімкнено за замовчуванням: перелічіть ті, якими користується застосунок.

```rust
// src/app.rs
Application::configure()
    .with_providers(|providers| {
        providers.add(monobank_laravel::MonobankServiceProvider);
    })
```

У `.env` по змінній на кожен ключ, лише для тих API, якими ви користуєтеся:

| API | Змінні | Клієнт |
|---|---|---|
| особистий | `MONOBANK_PERSONAL_TOKEN` | `monobank::personal::Client` |
| еквайринг | `MONOBANK_ACQUIRING_TOKEN` | `monobank::acquiring::Client` |
| corp-api | `MONOBANK_BUSINESS_TOKEN` | `monobank::business::Client` |
| Покупка частинами | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `monobank::installment::Client` |

Жодна змінна не підміняє іншу. Тестовий токен еквайрингу з <https://api.monobank.ua/> це
ваш особистий токен. Застосунок не запуститься, якщо `MONOBANK_ACQUIRING_TOKEN` дорівнює
`MONOBANK_PERSONAL_TOKEN`: тестовий токен на місці робочого не списує гроші. Щоб
тестувати еквайринг, задайте ним лише `MONOBANK_ACQUIRING_TOKEN`; окрема змінна для
нього буде в задачі
[#94](https://github.com/OlexiyOdarchuk/monobank-rs/issues/94).

Обробник отримує клієнт за типом:

```rust
use laravel::container::Inject;

pub async fn balance(mono: Inject<monobank::personal::Client>) -> laravel::Result<String> {
    let info = mono.client_info().await?;
    Ok(format!("{} рахунків", info.accounts.len()))
}
```

- Клієнт з'являється, лише коли задано всі його змінні; інакше запит, що його просить,
  отримує 500 від Laravel. Будь-який клієнт можна замінити своїм `app.singleton` у
  `with_services`.
- Помилка банку (`monobank::Error`), що дійшла до `?`, дає відповідь 502. Так і для
  відмов самого SDK до надсилання (`Error::InvalidRequest`), хоч це помилки застосунку;
  щоб відповісти на них інакше, розберіть помилку в обробнику. Інший статус задається в
  `with_errors`.
- Змінна, задана без feature свого API, не зупиняє запуск: у журнал іде попередження з
  назвою змінної й feature.
- Застосунок не запускається, якщо змінна задана, але порожня (самі пробіли), задано
  лише одну з пари Покупки частинами або `MONOBANK_ACQUIRING_TOKEN` дорівнює
  `MONOBANK_PERSONAL_TOKEN`. Повідомлення називає змінну й ніколи її значення.
  Під час запуску пакет не звертається до банку.
- Токени зберігаються як `Secret`, тож `Debug` показує `***`.

## Вебхуки

`monobank_laravel::webhooks` додає маршрути вебхуків банку поза групами `web` і `api`
(у групі `web` перевірка CSRF відповіла б банку 403):

```rust
.with_routing(|routing, _| {
    routing.routes(monobank_laravel::webhooks);
})
```

| Feature, по одній на API, жодна не ввімкнена за замовчуванням: `personal`, `acquiring`,
`business`, `installment`; TLS `rustls` (за замовчуванням) або `native-tls`. Потрібен Rust 1.99, як і для
`laravel-rust` 0.4.

Версія пакета йде за мінорною версією `laravel-rust`: `monobank-laravel` 0.4.x працює з
`laravel-rust` 0.4.

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust
SDK для API monobank.
