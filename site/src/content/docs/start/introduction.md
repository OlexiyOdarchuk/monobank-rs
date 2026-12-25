---
title: "Rust SDK для API monobank: що в ньому є"
description: "Що вміє monobank-rs: один крейт із фічею на кожен API monobank, посібники до кожного API й пакет для Laravel for Rust, гроші цілими числами, повтори без дублювання платежів і лімітер запитів."
sidebar:
  order: 1
  label: "Вступ"
counterpart: start/introduction
---

monobank-rs є асинхронним Rust SDK для публічних API [monobank](https://monobank.ua).
SDK **неофіційний**: банк його не створював і не схвалював.

З API банку легко почати, а от у продакшні вилазять подробиці. Виписка за раз віддає не
більше 500 рядків і не має курсора. Відповідь `502` може прийти, коли банк уже створив
платіж. Вебхук, на який ви не відповіли вчасно, приходить ще раз через 60 і через 600
секунд. Більшість лімітів становлять один запит на хвилину на токен, а за надто часті запити
банк блокує IP-адресу приблизно на добу. Документація банку про щось мовчить, а десь
помиляється. SDK бере ці речі на себе, а цей сайт прямо пише, де документація неповна.

## Встановлення

Один крейт, `monobank`. Кожен API банку в ньому має окремий модуль, що вмикається власною фічею:

```sh
cargo add monobank                        # персональний API: курси, банки, рахунки, виписки
cargo add monobank --features acquiring   # те саме й еквайринг
```

| Фіча | Модуль | Що в ньому |
|---|---|---|
| `personal` (типово) | `monobank::personal` | Публічні запити без токена (курси, ключ банку, банки) і персональний API з токеном (рахунки, виписки, вебхук). |
| `acquiring` | `monobank::acquiring` | Еквайринг: рахунки на оплату, холди, повернення, квитанції, збережені картки, підписки тощо. |
| `corporate`, `business`, `installment` | `monobank::corporate`, `monobank::business`, `monobank::installment` | API для провайдерів, corp-api для юросіб, «Покупка частинами». |
| `openbanking` | `monobank::openbanking` | Open Banking (PSD2, взаємний TLS). |
| `rustls` (типово), `native-tls` | | TLS-бібліотека HTTP-клієнта. |
| `axum` | | Готовий обробник вебхуків для axum. |
| `actix-web` | | Готовий обробник вебхуків для actix-web 4. |
| `reqwest-0_13` | | `configure_reqwest_0_13` у кожному будівнику клієнта: налаштувати клієнт reqwest 0.13, який створює SDK. |
| `k256-0_14` | | Перетворення `PublicKey` з `personal` і `corporate` у `k256::PublicKey` (k256 0.14) і назад. |
| `autoreport` | | Надсилати звіти про незадокументовану поведінку API (лише назви й типи JSON) у трекер SDK. Без неї SDK лише пише їх у лог із посиланням. |

Спільне для всіх API лежить у корені крейта: `monobank::{Error, Result, Money, Currency,
Mcc, Secret, RetryPolicy, IntervalLimiter, ...}`, а весь модуль про гроші доступний як
`monobank::types`. Кожен модуль ще й реекспортує все, що потрібно його викликам, тож
програмі з одним API вистачить `use monobank::personal::...`. Потрібен Rust 1.89 або новіший.

Для застосунку на [Laravel for Rust](https://laravel.com/rust/docs) є окремий крейт,
`monobank-laravel`: він створює клієнти зі змінних `MONOBANK_*` і передає вебхуки слухачам
як події. Йому потрібен Rust 1.99 або новіший, див.
[monobank у Laravel for Rust](/rust/guides/laravel/monobank-laravel/).

Не знаєте, який API банку вам потрібен? Гляньте [Який API обрати](/rust/start/choosing-an-api/).

## Посібники

Кожен посібник розв'язує одну задачу, а його код узято з прикладу, який збирає CI.

| API | Посібники |
|---|---|
| Персональний API й публічні запити | [Курси валют](/rust/guides/personal/rates/), [рахунки й баланс](/rust/guides/personal/client-info/), [виписка за період](/rust/guides/personal/statements/), [місяць за категоріями](/rust/guides/personal/month-by-mcc/), [вебхук про операції](/rust/guides/personal/webhooks/), [один вебхук для кількох програм](/rust/guides/personal/webhook-relay/), [платежі з картки](/rust/guides/personal/payments/), [банки](/rust/guides/personal/jars/), [оплата на банку](/rust/guides/personal/jar-payments/) |
| Еквайринг | [Тестування](/rust/guides/acquiring/testing/) |
| Бізнес (corp-api) | [Рахунки й виписка](/rust/guides/business/statement/), [платежі](/rust/guides/business/payments/), [зарплата](/rust/guides/business/salary/), [розрахункові листи](/rust/guides/business/payslips/), [вебхук платежів](/rust/guides/business/webhook/) |
| API провайдерів | [Компанія](/rust/guides/corporate/provider/), [доступ до клієнта](/rust/guides/corporate/client-access/), [підписання документів (monoКЕП)](/rust/guides/corporate/signature/) |
| Покупка частинами | [Замовлення](/rust/guides/installment/order/), [після створення](/rust/guides/installment/lifecycle/), [QR на касі](/rust/guides/installment/qr-cart/), [гарантійні листи й звіт](/rust/guides/installment/guarantee/) |
| Open Banking | [Згода й залишки](/rust/guides/openbanking/accounts/), [платіж](/rust/guides/openbanking/payment/) |
| Laravel for Rust | [monobank у Laravel for Rust](/rust/guides/laravel/monobank-laravel/), [баланс і транзакції](/rust/guides/laravel/personal/), [оплата карткою](/rust/guides/laravel/acquiring/), [вебхуки corp-api](/rust/guides/laravel/business/), [Покупка частинами](/rust/guides/laravel/installment/), [провайдери й Open Banking](/rust/guides/laravel/corporate-and-openbanking/), [власні клієнти](/rust/guides/laravel/own-services/) |

Що важливо для всіх API в продакшні, зібрано в розділі «Для продакшну»:
[помилки й повтори](/rust/solutions/errors-and-retries/),
[ліміти запитів](/rust/solutions/rate-limits/),
[гроші та валюти](/rust/solutions/money-and-currencies/),
[SDK у вебзастосунку](/rust/solutions/web-frameworks/). Як перевірити свій код без банку,
пише [Локальні тести](/rust/start/testkit/), а кожен запит кожного API з посиланням на
документацію банку є на [карті методів](/rust/endpoints/).

## Що SDK робить за вас

- **Один тип помилки** на всі виклики, з методами, що підказують, що робити далі:
  `is_rate_limited()`, `is_unauthorized()`, `is_edge_block()`.
  Докладніше в [Помилки й повтори](/rust/solutions/errors-and-retries/).
- **Повтори, які не дублюють платежів.** SDK повторює запит, лише коли повтор не може
  виконати ту саму дію вдруге.
- **Лімітер на вашому боці**: запит чекає своєї черги, а не отримує `429`.
  Докладніше в [Ліміти запитів](/rust/solutions/rate-limits/).
- **Гроші цілими числами.** `Money` зберігає суму в копійках разом із валютою, рахує з
  перевіркою переповнення й обходиться без float. Докладніше в
  [Гроші та валюти](/rust/solutions/money-and-currencies/).
- **Секрети не потрапляють у логи.** Токен лежить у `Secret`; імена, IBAN і номери карток
  у `Debug` замасковані; у тексті помилки немає ні тіла відповіді, ні рядка запиту.
- **Нові значення від банку не ламають розбір.** Статус чи поле, яке банк додасть завтра,
  прийде як `Unknown(..)`, а не як помилка розбору о третій ночі.

## Довідник на docs.rs

Сайт пояснює, як розв'язати задачу. Довідник по кожному типу й методу генерується з коду,
тому завжди збігається з ним, і на сайті його немає. Він на
[docs.rs](https://docs.rs/monobank), а без інтернету той самий довідник збере
`cargo doc --open`.

## Те саме для Go

Для Go є [go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk) з тим самим
покриттям API. Чим вони схожі й чим відрізняються, розповідає сторінка
[Rust і Go](/rust/rust-and-go/).

## Якщо код пише ШІ-асистент

Дайте асистентові правила, і він не вигадуватиме методів. На сторінці
[ШІ-асистенти](/rust/use-with-ai/) є Agent Skill, фрагмент для `AGENTS.md` і посилання на
`llms.txt`.
