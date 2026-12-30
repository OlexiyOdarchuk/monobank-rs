#![no_std]
#![no_main]

extern crate alloc;
mod poll;
use alloc::{string::String, vec};
use embassy_executor::Spawner;
use embassy_net::{Runner, Stack, StackResources, dns::DnsQueryType, tcp::TcpSocket};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::ErrorKind;
use esp_bootloader_esp_idf::partitions::{PartitionType, read_partition_table};
use esp_hal::{
    flash::Flash,
    rng::Rng,
    timer::timg::{MwdtStage, TimerGroup},
};
use esp_nvs::{Key, Nvs, mem_flash::MemFlash};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, Interface, WifiController, sta::StationConfig,
};
use mono_tracker::cursor::Cursor;
use monobank_embassy::{
    Client, StatementSummary,
    core_sdk::{RetryPolicy, Secret, TokenAuth},
    personal::{AccountId, Timestamp, calls},
    tls::{Tcp, Tls},
};
use sequential_storage::{
    cache::Cache,
    map::{MapConfig, MapStorage},
};
use static_cell::StaticCell;

esp_bootloader_esp_idf::esp_app_desc!();

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

struct Network {
    stack: Stack<'static>,
    rx: [u8; 4096],
    tx: [u8; 2048],
}

impl Tcp for Network {
    type Socket<'a> = TcpSocket<'a>;
    async fn open(&mut self, host: &str) -> Result<Self::Socket<'_>, ErrorKind> {
        let addresses = self
            .stack
            .dns_query(host, DnsQueryType::A)
            .await
            .map_err(|_| ErrorKind::Other)?;
        let address = addresses.first().ok_or(ErrorKind::Other)?;
        let mut socket = TcpSocket::new(self.stack, &mut self.rx, &mut self.tx);
        socket
            .connect((*address, 443))
            .await
            .map_err(|_| ErrorKind::Other)?;
        Ok(socket)
    }
}

#[embassy_executor::task]
async fn network(mut runner: Runner<'static, Interface>) {
    runner.run().await;
}

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    let _ = run(spawner).await;
    // Fail closed on provisioning or storage errors. Never print credentials.
    core::future::pending::<()>().await;
}

async fn run(spawner: Spawner) -> Option<()> {
    let p = esp_hal::init(Default::default());
    esp_alloc::heap_allocator!(size: 128 * 1024);
    let group = TimerGroup::new(p.TIMG0);
    esp_rtos::start(group.timer0);
    if !esp_hal::efuse::flash_encryption() {
        return None;
    }
    let mut flash = Flash::new(p.FLASH, Default::default()).ok()?;
    let mut buf = [0u8; 4096];
    let table = read_partition_table(&mut flash, &mut buf).ok()?;
    let credentials = table.iter().find(|p| p.label_as_str() == "mono_nvs")?;
    let journal = table.iter().find(|p| p.label_as_str() == "mono_cursor")?;
    // Only write to the application-defined cursor partition, even if a label is reused.
    if !matches!(
        credentials.partition_type(),
        PartitionType::Custom {
            raw_type: 0x40,
            raw_subtype: 1
        }
    ) || !matches!(
        journal.partition_type(),
        PartitionType::Custom {
            raw_type: 0x40,
            raw_subtype: 2
        }
    ) || credentials.len() != 12288
        || journal.len() != 8192
        || journal.is_encrypted()
        || journal.is_read_only()
    {
        return None;
    }
    let (ssid, password, token) = {
        // The entire read-only NVS image is hardware-encrypted, including its headers.
        let mut partition = credentials.as_encrypted_flash_region(&mut flash).ok()?;
        let mut bytes = vec![0; 12288];
        partition.read(0, &mut bytes).ok()?;
        let mut nvs = Nvs::new(0, bytes.len(), MemFlash::from_bytes(bytes)).ok()?;
        let ns = Key::from_str("mono");
        (
            nvs.get::<String>(&ns, &Key::from_str("ssid")).ok()?,
            nvs.get::<String>(&ns, &Key::from_str("password")).ok()?,
            nvs.get::<String>(&ns, &Key::from_str("token")).ok()?,
        )
    };
    if token.trim().is_empty() {
        return None;
    }
    let region = journal.as_flash_region(&mut flash).ok()?;
    let mut storage = MapStorage::<u8, _, _>::new(
        embassy_embedded_hal::adapter::BlockingAsync::new(region),
        MapConfig::new(0..8192),
        Cache::new_uncached(),
    );
    let mut scratch = [0u8; 1100];
    let saved = storage
        .fetch_item::<&[u8]>(&mut scratch, &1)
        .await
        .ok()?
        .map(Cursor::decode)
        .transpose()
        .ok()?;

    let mut wifi = WifiController::new(p.WIFI, Default::default()).ok()?;
    wifi.set_config(&Config::Station(
        StationConfig::default()
            .with_ssid(ssid.as_str().try_into().ok()?)
            .with_authentication(AuthenticationMethodConfig::Wpa2Personal(
                password.as_str().try_into().ok()?,
            )),
    ))
    .ok()?;
    let rng = Rng::new();
    let mut seed = [0; 32];
    rng.read(&mut seed);
    static RESOURCES: StaticCell<StackResources<4>> = StaticCell::new();
    let (stack, runner) = embassy_net::new(
        Interface::station(),
        embassy_net::Config::dhcpv4(Default::default()),
        RESOURCES.init(StackResources::new()),
        u64::from(rng.random()),
    );
    spawner.spawn(network(runner).ok()?);
    let mut watchdog = group.wdt;
    watchdog.enable();
    watchdog.set_timeout(MwdtStage::Stage0, esp_hal::time::Duration::from_secs(60));
    wifi.connect_async().await.ok()?;
    stack.wait_config_up().await;
    watchdog.feed();
    let tcp = Network {
        stack,
        rx: [0; 4096],
        tx: [0; 2048],
    };
    let mut client = Client::new("api.monobank.ua", Tls::new(tcp, seed)).retry(RetryPolicy::none());
    let epoch = client
        .execute(calls::server_key().ok()?)
        .await
        .ok()?
        .server_time
        .as_second();
    let boot = Instant::now();
    let mut client = client.authorize(TokenAuth::new(Secret::new(token)));
    let mut window = poll::PollWindow::default();
    let mut cursor = saved.unwrap_or_else(|| Cursor::new(epoch - 60));
    loop {
        watchdog.feed();
        let now =
            Timestamp::from_second(epoch + i64::try_from(boot.elapsed().as_secs()).ok()?).ok()?;
        let from = Timestamp::from_second(window.start(cursor.from(), now.as_second())).ok()?;
        let call = calls::statement(&AccountId::default_account(), from, None, now).ok()?;
        let mut next = cursor.clone();
        let mut count = 0;
        let result = client
            .execute_rows_as::<StatementSummary>(call, |row| {
                count += 1;
                let time = row.time.as_second();
                if cursor.is_new(time, row.id.as_str()) {
                    // Update an idempotent display here. A failed poll can replay these rows.
                    next.observe(time, row.id.as_str());
                }
            })
            .await;
        // A full newest-first page can have older, unseen rows. Never skip them.
        if window.record(now.as_second(), result.is_ok(), count)
            && let Some(bytes) = next.checkpoint().ok()?
        {
            storage
                .store_item(&mut scratch, &1, &bytes.as_slice())
                .await
                .ok()?;
            cursor = next;
        }
        for _ in 0..3 {
            watchdog.feed();
            Timer::after(Duration::from_secs(20)).await;
        }
    }
}
