//! Exercise the actual TLS connector without a token.
#![cfg(feature = "embedded-tls-0_19")]
use embedded_io_adapters::tokio_1::FromTokio;
use embedded_io_async::ErrorKind;
use monobank_embassy::personal::calls;
use monobank_embassy::{
    Client,
    tls::{Tcp, Tls},
};
use tokio::net::TcpStream;

struct Network;
impl Tcp for Network {
    type Socket<'a> = FromTokio<TcpStream>;
    async fn open(&mut self, host: &str) -> Result<Self::Socket<'_>, ErrorKind> {
        TcpStream::connect((host, 443))
            .await
            .map(FromTokio::new)
            .map_err(|_| ErrorKind::Other)
    }
}

#[test]
#[ignore = "uses the public rates endpoint"]
fn public_rates() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    use std::io::Read;
                    let mut seed = [0; 32];
                    std::fs::File::open("/dev/urandom")
                        .unwrap()
                        .read_exact(&mut seed)
                        .unwrap();
                    let mut client = Client::new("api.monobank.ua", Tls::new(Network, seed));
                    let mut count = 0;
                    client
                        .execute_rows(calls::rates().unwrap(), |_| count += 1)
                        .await
                        .unwrap();
                    assert!(count > 0);
                });
        })
        .unwrap()
        .join()
        .unwrap();
}
