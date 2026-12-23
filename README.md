# monobank-rs

🇺🇦 Українська · [🇬🇧 English](README.en.md)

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

## Що покриває (план на 0.1.0)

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
привʼязки до фреймворку, готові обробники `axum` за feature), повтори, які ніколи не
повторюють неідемпотентний платіж, обмеження частоти, потоки виписок за довгий період,
типізовані `Money`, валюти ISO 4217 і категорії MCC.

Для застосунків на [Laravel for Rust](https://laravel.com/rust/docs) є пакет
[`monobank-laravel`](crates/monobank-laravel): один сервіс-провайдер дає клієнти з `.env`,
вебхуки банку як події й перевірки під час запуску. Читайте
[посібник](https://monobank.ishawyha.dev/rust/guides/laravel/monobank-laravel/).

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

## Як долучитися

Прочитайте [CONTRIBUTING.md](CONTRIBUTING.md) (і [AGENTS.md](AGENTS.md), якщо працюєте з
ШІ-агентом). Issue з міткою `good first issue` добре підходять для початку.

## Ліцензія

На ваш вибір [Apache License, Version 2.0](LICENSE-APACHE) або [MIT](LICENSE-MIT). Якщо
ви явно не вказали інше, кожен внесок, свідомо надісланий для включення в проєкт, як
визначено в Apache-2.0, ліцензується так само подвійно, без додаткових умов.
