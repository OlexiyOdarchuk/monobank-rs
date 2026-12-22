# monobank-business

🇺🇦 Українська · [🇬🇧 English](README.en.md)

corp-api monobank для юридичних осіб і ФОП: рахунки й щоденні залишки, виписки (з потоком
за довгі періоди), платежі, зарплатні контакти, зарплатні відомості (одним викликом або
пакетами до 1000 людей), розрахункові листки та вебхук платежів.
`webhook::Receiver` перевіряє підпис, токен і час події та розрізняє статуси
одного платежу. З feature `axum` доступний `into_router`. Поведінку перевірено
за специфікацією 1.0.2, перевірка з банком ще попереду.

```rust
use monobank_business::Client;

async fn balances() -> monobank_business::Result<()> {
    let client = Client::new("company token");
    for account in client.accounts().await? {
        println!("{:?}: {} {}", account.iban, account.balance, account.currency);
    }
    Ok(())
}
```

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank` з feature
`business`: `monobank::business::Client`.
