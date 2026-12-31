---
title: "Який API monobank обрати"
description: "Який API monobank під вашу задачу: курси й банки, персональний API, еквайринг, провайдери, corp-api, розстрочка чи Open Banking, і що для них треба."
sidebar:
  order: 3
  label: "Який API обрати"
counterpart: start/choosing-an-api
---

У monobank кілька API для різних задач і з різними умовами. Спершу знайдіть рядок зі своєю
задачею, а потім перевірте, що для неї треба отримати від банку.

| Задача | Фіча й модуль | Що треба від банку |
|---|---|---|
| Показати курси валют, перерахувати суму ([посібник](/rust/guides/personal/rates/)) | `personal`: `PublicClient` у `monobank::personal` | Нічого |
| Показати на сайті, скільки зібрала банка ([посібник](/rust/guides/personal/jars/)) | `personal`: `jar::JarClient` у `monobank::personal` | Нічого, лише посилання на банку |
| Прийняти оплату на банку й підтвердити її за кодом у коментарі ([посібник](/rust/guides/personal/jar-payments/)) | `personal`: `jar::JarPayLink` і `Client` | Персональний токен власника банки |
| Читати свої рахунки, баланс і виписки ([посібник](/rust/guides/personal/client-info/)) | `personal`: `Client` у `monobank::personal` | Персональний токен з <https://api.monobank.ua/> |
| Отримувати свої нові операції на власний сервер ([посібник](/rust/guides/personal/webhooks/)) | `personal`: `Client::set_webhook` | Той самий токен і адреса `https`, доступна з інтернету |
| Попросити власника токена оплатити з його картки ([посібник](/rust/guides/personal/payments/)) | `personal`: `Client::create_payment` | Той самий токен із увімкненими платежами |
| Приймати оплату карткою в магазині чи на сайті: [рахунки на оплату](/rust/guides/acquiring/accept-payment/), [повернення](/rust/guides/acquiring/refunds/), [холди](/rust/guides/acquiring/holds/), [квитанції](/rust/guides/acquiring/receipts/) | `acquiring`: `monobank::acquiring` | Договір еквайрингу й токен мерчанта (для тестів підходить персональний токен з <https://api.monobank.ua/>, див. [Тестування еквайрингу](/rust/guides/acquiring/testing/)) |
| Сервіс, що працює з рахунками багатьох клієнтів monobank з їхньої згоди ([посібник](/rust/guides/corporate/client-access/)) або просить їх підписати документ monoКЕП ([посібник](/rust/guides/corporate/signature/)) | `corporate`: `monobank::corporate` | Реєстрація в банку ([посібник](/rust/guides/corporate/provider/)) і власний ключ підпису |
| Бізнес-рахунок юрособи: [виписки](/rust/guides/business/statement/), [платежі](/rust/guides/business/payments/), [зарплата](/rust/guides/business/salary/), [розрахункові листи](/rust/guides/business/payslips/), [вебхук платежів](/rust/guides/business/webhook/) | `business`: `monobank::business` | Токен corp-api |
| Розстрочка «Покупка частинами» на сайті ([посібник](/rust/guides/installment/order/)) чи на касі за QR-кодом ([посібник](/rust/guides/installment/qr-cart/)) | `installment`: `monobank::installment` | Ідентифікатор магазину і його секрет |
| PSD2-сервіс ліцензованої третьої сторони: [рахунки](/rust/guides/openbanking/accounts/), [платежі](/rust/guides/openbanking/payment/) | `openbanking`: `monobank::openbanking` | Кваліфікований сертифікат (QWAC) і mTLS |

Фічу вмикає `cargo add monobank --features <назва>`; `personal` увімкнена типово.

Для застосунку на Laravel for Rust є крейт `monobank-laravel`. Його фічі мають ті самі назви,
але жоден API в ньому типово не ввімкнено. Клієнти створює пакет, а вебхуки приходять як
події. Див.
[monobank у Laravel for Rust](/rust/guides/laravel/monobank-laravel/).

## Як не помилитися з вибором

- **Курси й банки не потребують договору з банком.** З них зручно почати.
- **Персональний API лише для власника токена.** Токен бачить рахунки тільки того, хто
  його створив. Для сервісу, який працює з рахунками інших людей, є API для провайдерів
  (фіча `corporate`), і для нього потрібен договір із банком.
- **Продаєте товари чи послуги? Вам потрібен еквайринг.** Персональний API показує, що
  надійшло на картку, але рахунків на оплату не створює й повертати гроші не вміє. Банки
  призначені для зборів; для благодійного ярмарку, аукціону чи події їх вистачає, див.
  [Оплата на банку](/rust/guides/personal/jar-payments/).
- **Запити до банок неофіційні.** У специфікаціях банку їх немає. SDK ними користується,
  але банк може змінити їх без попередження. Докладніше в
  [Скільки зібрала банка](/rust/guides/personal/jars/).
- **Додавайте один крейт, `monobank`, і вмикайте потрібні фічі.** Він складається з менших
  крейтів (`monobank-types`, `monobank-core` і по одному на кожен API, як-от
  `monobank-personal` чи `monobank-acquiring`). Додавати їх окремо не треба: завдяки їм
  довідник на docs.rs розкладено за API.

Кожен API автентифікує запити по-своєму: токен у заголовку (персональний, еквайринг,
corp-api), підпис ECDSA (провайдери), HMAC («Покупка частинами»), клієнтський сертифікат
(Open Banking). Підписує запити SDK, а від вас потрібне лише те, що в правій колонці таблиці.

## Як зареєструватися провайдером

Це неофіційні відомості з чату розробників, переглянуті 2026-12-17. Уточніть
чинні умови в банку.

- Форма «Заява про приєднання до Корпоративного API» стосується
  [API для провайдерів](https://api.monobank.ua/docs/corporate.html) (`monobank-corporate`).
  Для власних рахунків компанії є corp-api (`monobank-business`).
- За словами одного розробника, плати за підключення, щомісячної плати та плати за запит немає.
- Для підписання договору потрібен був український ФОП або юридична особа в Україні.
  Іноземні застосунки чекали на новий договір для провайдерів.
