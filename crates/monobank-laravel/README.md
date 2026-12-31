# monobank-laravel

🇺🇦 Українська · [🇬🇧 English](README.en.md)

monobank для [Laravel for Rust](https://laravel.com/rust/docs): один
сервіс-провайдер дає застосунку клієнти monobank, налаштовані з `.env`.
[Посібник](https://monobank.ishawyha.dev/rust/guides/laravel/monobank-laravel/) на сайті
документації проводить через це крок за кроком.

```toml
[dependencies]
monobank-laravel = { version = "0.7", features = ["personal", "acquiring"] }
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
| еквайринг, тестовий токен | `MONOBANK_ACQUIRING_TEST_TOKEN` | `monobank::acquiring::Client` у `Mode::Test` |
| corp-api | `MONOBANK_BUSINESS_TOKEN` | `monobank::business::Client` |
| Покупка частинами | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `monobank::installment::Client` |
| корпоративний (провайдери) | `MONOBANK_CORPORATE_KEY_FILE` | `monobank::corporate::Client` |
| Open Banking | `MONOBANK_OPENBANKING_CERT_FILE`, `MONOBANK_OPENBANKING_KEY_FILE`, необов'язкові `MONOBANK_OPENBANKING_ENVIRONMENT`, `MONOBANK_OPENBANKING_ROOT_CERT_FILE` | `monobank::openbanking::Client` |

`MONOBANK_USER_AGENT=shop/2.0` (необов'язкова) називає ваш застосунок у `User-Agent`
кожного клієнта: `shop/2.0 monobank-rs/<version>`. Дозволені лише друковані символи ASCII та
пробіли. Банк отримує цей рядок із кожним запитом, тож без секретів і персональних даних.
Якщо змінної немає або вона порожня, у заголовку лише назва SDK; `APP_NAME` для цього не
береться.

Жодна змінна не підміняє іншу. Тестовий токен еквайрингу з <https://api.monobank.ua/> це
ваш особистий токен, і в нього своя змінна, `MONOBANK_ACQUIRING_TEST_TOKEN`: клієнт із неї
збудовано з `Mode::Test`, тож він ще до надсилання відмовляє у викликах, які з тестовим
токеном ідуть не так (спліт-платежі, квитанції). Режим іде разом із ключем, тож немає
прапорця, який можна залишити ввімкненим у робочому середовищі.

- Задайте одну з двох змінних: `MONOBANK_ACQUIRING_TOKEN` (токен мерчанта з бізнес-кабінету)
  або `MONOBANK_ACQUIRING_TEST_TOKEN`. Застосунок не запуститься, якщо задано обидві, і
  якщо `MONOBANK_ACQUIRING_TOKEN` дорівнює `MONOBANK_PERSONAL_TOKEN`: тестовий токен на
  місці робочого не списує гроші. Тестовий токен, що дорівнює особистому, це нормально:
  таким він і є. `MONOBANK_PERSONAL_TOKEN` для еквайрингу не читається ніколи.
- Якщо `MONOBANK_ACQUIRING_TEST_TOKEN` задано, коли `APP_ENV` дорівнює `production` (так
  буде й без `APP_ENV`), під час запуску в журнал іде попередження, а застосунок усе одно
  запускається.
- Маршрут вебхука еквайрингу працює з обома клієнтами: ключ вебхука в банку однаковий для
  тестового й робочого режимів.

Корпоративний ключ і сертифікат Open Banking це файли: змінна містить шлях (абсолютний
або відносно базового шляху застосунку, тобто каталогу, з якого він запускається, або
`APP_BASE_PATH`, як laravel-rust читає власні файли), а застосунок читає файл під час
запуску, не звертаючись до банку.

- `MONOBANK_CORPORATE_KEY_FILE`: приватний ключ компанії secp256k1 у PEM (SEC1 або
  PKCS#8, не зашифрований). Ідентифікатор ключа (`X-Key-Id`) обчислюється з ключа, тож
  змінної для нього немає.
- `MONOBANK_OPENBANKING_CERT_FILE`: ланцюжок сертифікатів QWAC у PEM, перший листовий.
  `MONOBANK_OPENBANKING_KEY_FILE`: приватний ключ листового сертифіката у PEM, не
  зашифрований. Задайте обидва або жодного. Токена немає: банк знає застосунок за
  сертифікатом.
- `MONOBANK_OPENBANKING_ENVIRONMENT`: `production` (якщо не задано) або `stage`, для
  тестового сертифіката із сервісу видачі. `MONOBANK_OPENBANKING_ROOT_CERT_FILE`: файл
  PEM із приватним центром сертифікації, якому довіряти замість системних, для тестового хоста; робочому
  він не потрібен. Жодна з двох не є окремим клієнтом: задані без сертифіката й ключа,
  вони зупиняють запуск.
- Файл, якого немає, що не читається або не є придатним ключем чи сертифікатом, зупиняє
  запуск. Повідомлення називає змінну й шлях, але ніколи вміст файлу.
- Бережіть файли з приватними ключами: `chmod 600`, поза каталогом `public/`, і ніколи не
  додавайте їх у git. На Unix, якщо файл ключа може читати група чи всі інші, застосунок
  запускається, але пише в журнал попередження зі змінною та правами файлу.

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
- З feature `personal` клієнт `monobank::personal::PublicClient` є завжди: токен йому не
  потрібен. Беріть його для курсів валют (банки дає `monobank::personal::jar::JarClient`).
  Маршрут особистого вебхука отримує ним ключ банку, тож ваш власний клієнт (з проксі, з
  іншою базовою адресою), зареєстрований у `with_services` або в провайдері, доданому
  після цього, обслуговує й маршрут. Спрямовуйте його лише на банк або на проксі, якому
  довіряєте: через нього приходить ключ, яким перевіряються події. Обмеження частоти на
  цьому клієнті стосується лише курсів: ключ вебхука приймач отримує повз нього.
- Помилка банку (`monobank::Error`), що дійшла до `?`, дає відповідь 502. Так і для
  відмов самого SDK до надсилання (`Error::InvalidRequest`), хоч це помилки застосунку;
  щоб відповісти на них інакше, розберіть помилку в обробнику. Інший статус задається в
  `with_errors`.
- Змінна, задана без feature свого API, не зупиняє запуск (якщо вона є UTF-8): у журнал іде
  попередження з назвою змінної й feature.
- Застосунок не запускається, якщо значення змінної `MONOBANK_*` у середовищі процесу не є
  UTF-8 (під `APP_ENV=testing` це не перевіряється; якщо `Env` застосунку не схожий на
  середовище процесу, є лише попередження), якщо в `MONOBANK_USER_AGENT` є щось, крім
  друкованих символів ASCII та пробілів, змінна задана, але порожня (самі пробіли), задано
  лише одну з пари Покупки частинами або лише сертифікат чи лише ключ Open Banking, задано
  обидва токени еквайрингу, попередній секрет підпису вебхука business задано без поточного
  або він дорівнює йому, середовище Open Banking не `production` і не `stage` або
  `MONOBANK_ACQUIRING_TOKEN` дорівнює `MONOBANK_PERSONAL_TOKEN`. Повідомлення називає змінну
  й ніколи її значення. Під час запуску пакет не звертається до банку.
- Токени зберігаються як `Secret`, тож `Debug` показує `***`.

## Вебхуки

Маршрути кожного API додає своя функція, у `routing.routes(..)`, поза групами `web` і
`api` (у групі `web` перевірка CSRF відповіла б банку 403):

```rust
.with_routing(|routing, _| {
    routing.routes(monobank_laravel::webhook::acquiring_routes);
})
```

| Feature | Функція | Маршрут | Подія |
|---|---|---|---|
| `personal` | `personal_routes` | `GET`, `POST /webhooks/monobank/personal/<secret>` | `PersonalWebhook` |
| `acquiring` | `acquiring_routes` | `POST /webhooks/monobank/acquiring/<secret>` | `AcquiringWebhook` |
| `installment` | `installment_routes` | `POST /webhooks/monobank/installment` | `InstallmentCallback` |
| `business` | `business_routes` | `POST /webhooks/monobank/business` | `BusinessWebhook` |
| `business` | `business_token_routes` | `POST /webhooks/monobank/business/token` | немає: token endpoint |

`monobank_laravel::webhooks` додає маршрути всіх увімкнених API.

Маршрут corp-api потребує змінної `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET`
(`signingSecret` вебхука) і чинних `access_token` token endpoint. Цей endpoint пакет
обслуговує сам: запишіть `login` і `token_secret` вебхука в
`MONOBANK_BUSINESS_WEBHOOK_LOGIN` і `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (щонайменше
32 байти), додайте `business_token_routes` (або `webhooks`) і дайте банку
`<домен>/webhooks/monobank/business/token` як `token_url`; токени цього маршруту приймає
маршрут corp-api. Поки секрет замінюють, стара пара йде в
`MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN` і `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET`,
а старий `signingSecret`, якщо він теж змінюється, в
`MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET`: приймач пропускає доставки з будь-яким із
двох. Якщо token endpoint у вас свій, зареєструйте натомість `BusinessWebhookTokens` у
`with_services`. Якщо немає ні секрету підпису, ні токенів, `monobank_laravel::webhooks` лишає
цей маршрут вимкненим (404, один рядок `info` у лозі); якщо є лише щось одне, застосунок не
стартує. Маршрут токенів під `webhooks` так само вимкнений без облікових даних token endpoint.

Власний `monobank::business::webhook::Receiver` застосунку теж вмикає маршрут, тож потрібен
слухач `BusinessWebhook`. `hook_url` вебхука складайте з вашого домену та
`monobank_laravel::webhook::BUSINESS_PATH`: `url::route(webhook::business, ())` під
`webhooks` адреси не дає. `BusinessWebhookTokens` реєструйте в `with_services`, функцією
`#[singleton]` або в провайдері, доданому після `MonobankServiceProvider`.

Маршрути особистого API й еквайрингу закінчуються секретним сегментом, тож адресу
вебхука стороннім не вгадати. Створіть по секрету на маршрут, щонайменше 32 символи з
`A-Z a-z 0-9 - _`:

```sh
openssl rand -base64 32 | tr '+/' '-_' | tr -d '='
```

і запишіть їх у `.env`:

```sh
MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET=...
MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET=...
```

Тоді дайте банку повну адресу: `webhook::personal_path(secret)` для `set_webhook`
(маршрут відповідає там 200 і на `GET`), `webhook::acquiring_path(secret)`
як `webHookUrl` кожного рахунку. Обидві повертають шлях як `Secret`, тож `Debug`
показує `***`:

```rust
use laravel::OrAbort;
use monobank_laravel::{MonobankConfig, webhook};

let config = laravel::config();
let secret = config
    .get::<MonobankConfig>()
    .and_then(|monobank| monobank.personal_webhook_path_secret.as_ref())
    .or_abort(500)?;
let path = webhook::personal_path(secret);
mono.set_webhook(&laravel::url::to(path.expose_secret()))
    .await?;
```

- Інший останній сегмент отримує 404, однакову відповідь для будь-якого хибного
  сегмента.
- Застосунок не запуститься, якщо маршрут додано, а його змінної немає або вона не
  такого вигляду, а також якщо змінну задано не такого вигляду, хай навіть маршрут не
  додано (як і для порожнього токена). Повідомлення називає змінну й ніколи її значення. Секрет зберігається
  як `Secret`, а `route:list` показує `{secret}`, не значення.
- laravel-rust записує шлях запиту разом із секретом у кожен рядок журналу,
  написаний під час запиту (`request.path`, у тексті й у JSON): також у звіт про помилку
  5xx, наприклад слухача, що не спрацював, і в журнали слухачів, які виконуються в
  межах запиту. Він є і в рядку доступу (`debug` поза `local`), і в `url.path` спану
  OpenTelemetry. Проксі перед застосунком теж його записує. Звіти про помилки й
  трасування часто йдуть до стороннього сервісу: захищайте все це так само, як `.env`,
  або вирізайте шлях, перш ніж дані покинуть застосунок.
- Щоб змінити адресу, задайте новий секрет і вкажіть банку нову адресу: ще раз
  `set_webhook`, а нові рахунки отримають новий `webHookUrl`. Рахунки, створені раніше,
  і далі надсилають на стару адресу, яка тоді отримує 404.
- Обробник на власному шляху застосунку
  (`route.post("/pay/mono/...", webhook::acquiring).middleware(webhook::body_limit())`)
  стоїть на адресі, яку ви обрали, і секрет там не перевіряється: дайте й цьому шляху
  випадковий останній сегмент.
- Маршрут Покупки частинами лишається `/webhooks/monobank/installment`: свій callback
  банк підписує секретом самого магазину.

Кожну доставку перевіряє приймач свого API: підпис, розмір (до 1 MiB; обмеження стоїть на маршруті й
діє ще до читання тіла), повтори. Нова подія йде слухачам застосунку:

```rust
use laravel::event::{Event, listener};
use monobank::acquiring::invoice::InvoiceStatus;
use monobank_laravel::AcquiringWebhook;

#[listener(queued)]
pub async fn paid(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
    // `None`: підписано банком, але SDK не зміг прочитати. Це не оплата.
    if let Some(invoice) = event.event.as_invoice()
        && invoice.status == InvoiceStatus::Success
    {
        // Знайти замовлення за `invoice_id`, звірити суму й валюту, тоді позначити
        // його оплаченим.
    }
    Ok(())
}
```

- Перш ніж діяти за вебхуком еквайрингу, звірте його `invoiceId`, суму, валюту й
  `reference` з рахунком, який створив ваш застосунок.
- Відповіді банку: 200 (оброблено або повтор; на всіх маршрутах, крім частин,
  також підписане тіло, яке SDK не розібрав, а на маршруті corp-api ще й невідомий SDK тип
  події: слухачі отримують його як `WebhookEvent::Unparsed`), 401 (немає підпису чи він не банку; corp-api: токена немає
  серед ваших), 400 (частини: підписане тіло не є станом замовлення; будь-який маршрут:
  тіло multipart), 408 (тіло, що не дійшло повністю чи йшло довше за `body_timeout`
  сервера), 413, 503 (на маршруті corp-api також: токенів немає, їхній
  пошук у `BusinessWebhookTokens::try_new` повернув помилку, годинник сервера розходиться
  з банківським більш ніж на 300 с чи версія підпису невідома), а 500, якщо слухач
  повернув помилку чи запанікував. Після 500 банк надішле
  подію ще раз, і виконаються всі слухачі, також ті, що вже спрацювали, тож роблять їх
  такими, що їх можна повторити. Маршрут corp-api відмовляє тілом JSON, яке радить
  специфікація: `{"error":"…"}`.
- Слухач із чергою (`queued`) вважається виконаним, щойно його завдання в черзі: пізнішу
  помилку обробляють повтори черги й `failed_jobs`, а не банк. Завдання зберігає подію з
  особистими даними в сховищі черги й у `failed_jobs`.
- Застосунок не запуститься, якщо маршрут додано, а його приймачу бракує клієнта
  (еквайринг і Покупка частинами: їхні змінні або власний клієнт застосунку в
  `with_services`) чи в його події немає слухача: інакше банк отримував би 200, а події
  губилися б.
- Коли типове сховище кешу спільне (`CACHE_STORE=database`, `redis` тощо), оброблені
  події запам'ятовуються в ньому на добу: повтор не виконає слухачів ні на іншому
  екземплярі, ні після розгортання. Сховищу `database` потрібні таблиці кешу
  (`laravel::cache::tables!()`); коли сховище недоступне, банк отримує 503 і надсилає
  подію ще раз. Власний драйвер кешу теж вважається спільним; без блокувань кожен вебхук
  отримує 503. Зі сховищем `failover` усе лежить у першому сховищі списку. Зі сховищем
  `memory` повтори розпізнаються лише в пам'яті процесу.
- Подія, обробку якої обірвали (процес убито), лишається зайнятою не довше 30 с від
  початку: повтор раніше отримує 503, пізніший виконує слухачів спочатку.
- `PersonalWebhook`, `AcquiringWebhook` і `InstallmentCallback` можна віддати слухачу в черзі
  (`#[listener(queued)]`), `BusinessWebhook` не можна.

## Команда

З feature `personal` пакет додає `monobank:webhook [url]`, яка реєструє особистий вебхук у
monobank (`set_webhook`), тож окремий скрипт не потрібен:

```sh
laravel monobank:webhook                                      # APP_URL і змонтований маршрут
laravel monobank:webhook https://shop.example.com/hooks/mono  # власна адреса
```

- Без `url` адреса це `APP_URL` плюс шлях змонтованого маршруту особистого вебхука разом
  із секретом шляху (`MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`). Обробник, змонтований на
  вашому шляху, дає цей шлях.
- Якщо немає особистого клієнта (`MONOBANK_PERSONAL_TOKEN`) або, без `url`, маршрут не
  змонтовано, команда завершується з повідомленням, що саме бракує, і нічого не
  надсилає. Якщо банк відмовив, команда показує причину від банку й завершується зі
  статусом 1.
- Надавайте перевагу формі без `url`: адреса з секретом як аргумент потрапляє в історію
  оболонки та в список процесів (`ps`). Адреса, яку збудувала команда, має бути `https`
  (банк приймає лише їх), тож `APP_URL` слід задати публічною `https`-адресою застосунку;
  інакше команда називає `APP_URL` у повідомленні й нічого не надсилає.
- Вона друкує лише походження адреси (`https://shop.example.com`), ніколи шлях, бо в
  ньому секрет; з повідомлень банку шлях теж прибирається.
- Події можуть почати приходити одразу, як банк прийме адресу, тож під час запуску команди застосунок має
  працювати за `APP_URL` зі змонтованим маршрутом. Специфікація описує ще й запит `GET`
  на адресу перед тим; підтримка monobank 2026-12-23 сказала, що банк його не надсилає.

Feature, по одній на API, жодна не ввімкнена за замовчуванням: `personal`, `acquiring`,
`business`, `installment`, `corporate`, `openbanking`; TLS `rustls` (за замовчуванням) або `native-tls`;
`autoreport` (нижче). Потрібен
Rust 1.99, як і для `laravel-rust`.

Вибирайте однакову мінорну версію `monobank-laravel` і `laravel-rust`.

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust
SDK для API monobank.

Незадокументовану поведінку API (невідоме значення переліку, тіло, яке SDK не може
прочитати, статус помилки, якого немає в специфікації, нове поле) SDK один раз пише в
журнал на рівні `warn` із посиланням на заповнений issue. Увімкніть feature `autoreport` цього пакета
у застосунку, щоб такі звіти надсилалися самі: лише назви й типи JSON, ніколи
не значення. Докладно:
[Звіти про незадокументовану поведінку](https://github.com/OlexiyOdarchuk/monobank-rs#звіти-про-незадокументовану-поведінку).
