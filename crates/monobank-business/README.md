# monobank-business

🇺🇦 Українська · [🇬🇧 English](README.en.md)

corp-api monobank для юридичних осіб і ФОП: рахунки й щоденні залишки, виписки (з потоком
за довгі періоди), платежі, зарплатні контакти, зарплатні відомості (одним викликом або
пакетами до 1000 людей), розрахункові листки та вебхук платежів.
`webhook::Receiver` перевіряє підпис, токен і час події та розрізняє статуси
одного платежу. З feature `axum` доступний `into_router`, з feature `actix-web`
`into_actix_resource`. З feature `blocking` є блокувальний клієнт
`blocking::Client` (ureq; без tokio і reqwest, якщо вказати
`default-features = false, features = ["blocking", "rustls"]`), а без типових features (`std`, `tokio`, `rustls`)
крейт стає `no_std` + `alloc`: моделі, чисті виклики `calls` і `calls::StatementPager`
для пристрою. Поведінку перевірено
за специфікацією 1.0.2, перевірка з банком ще попереду.

Щоб отримати залишок ліміту запитів, викличте
`client.execute_with_metadata(calls::accounts()?).await?`. У полі `value` буде
відповідь, а в `rate_limit_remaining` — значення `X-Rate-Limit-Remaining`
або `None`, якщо заголовок відсутній, повторюється чи має хибне значення.
Помилка залишку не містить, а потоки виписки й контактів його не повертають.
У блокувальному клієнті пропустіть `.await`.

```rust
use monobank_business::Client;

async fn balances() -> monobank_business::Result<()> {
    let client = Client::new("company token");
    for account in client.accounts().await? {
        match account.currency {
            Some(currency) => println!("{:?}: {} {currency}", account.iban, account.balance),
            None => println!("{:?}: {} (unknown currency)", account.iban, account.balance),
        }
    }
    Ok(())
}
```

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank` з feature
`business`: `monobank::business::Client`.

Незадокументовану поведінку API (невідоме значення переліку, тіло, яке SDK не може
прочитати, статус помилки, якого немає в специфікації, нове поле) SDK один раз пише в
журнал на рівні `warn` із посиланням на заповнений issue. Увімкніть feature `autoreport`
у кінцевому застосунку, щоб такі звіти надсилалися самі: лише назви й типи JSON, ніколи
не значення. Так робить лише асинхронний клієнт, блокувальний нічого не повідомляє. Докладно:
[Звіти про незадокументовану поведінку](https://github.com/OlexiyOdarchuk/monobank-rs#звіти-про-незадокументовану-поведінку).
