//! A server stops while a handler runs whose sender's connection was reset. Real servers
//! and sockets, on axum and actix-web: the handler either finishes or is reported as cut.

#![cfg(all(feature = "installment", feature = "axum", feature = "actix-web"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::convert::Infallible;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use monobank::installment::webhook::Receiver;
use monobank::installment::{Client, OrderStateInfo};
use monobank_testkit::InstallmentSigner;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::sync::Notify;

/// How long the handler works: past the reset and the start of the stop.
const WORK: Duration = Duration::from_millis(1_500);
const LIMIT: Duration = Duration::from_secs(20);

/// A handler that says when it started and whether it came to its end.
#[derive(Clone, Default)]
struct Work {
    started: Arc<Notify>,
    finished: Arc<AtomicBool>,
}

impl Work {
    async fn run(self) -> Result<(), Infallible> {
        self.started.notify_one();
        tokio::time::sleep(WORK).await;
        self.finished.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }
}

fn receiver() -> Receiver {
    Receiver::builder(Client::new("store", "secret"))
        .build()
        .unwrap()
}

/// Sends a signed callback and resets the connection once its handler runs.
async fn send_and_reset(to: SocketAddr, work: &Work) {
    let body = r#"{"order_id":"order-1","state":"IN_PROCESS"}"#;
    let signed = InstallmentSigner::new("secret").sign(body).unwrap();
    let mut request = format!(
        "POST /hook HTTP/1.1\r\nhost: localhost\r\ncontent-length: {}\r\n",
        body.len()
    );
    for (name, value) in &signed.headers {
        write!(request, "{name}: {}\r\n", value.to_str().unwrap()).unwrap();
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut sender = TcpStream::connect(to).await.unwrap();
    sender.write_all(request.as_bytes()).await.unwrap();
    work.started.notified().await;
    // Closed with a reset, not with the usual end of the stream.
    sender.set_zero_linger().unwrap();
    drop(sender);
    // The server sees it.
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// An actix-web server with one worker, in a thread of its own.
fn actix(receiver: Receiver, work: Work) -> (SocketAddr, actix_web::dev::ServerHandle) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (give, take) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        actix_web::rt::System::new().block_on(async move {
            let server = actix_web::HttpServer::new(move || {
                let work = work.clone();
                let hook = receiver
                    .clone()
                    .into_actix_resource("/hook", move |_: OrderStateInfo| work.clone().run());
                actix_web::App::new().service(hook)
            })
            .workers(1)
            .shutdown_timeout(LIMIT.as_secs())
            .disable_signals()
            .listen(listener)
            .unwrap()
            .run();
            give.send(server.handle()).unwrap();
            server.await.unwrap();
        });
    });
    (address, take.recv().unwrap())
}

/// The order the docs give: no new connections, the handlers, then the server.
#[tokio::test(flavor = "multi_thread")]
async fn actix_paused_first_lets_the_handler_finish() {
    let (receiver, work) = (receiver(), Work::default());
    let (address, server) = actix(receiver.clone(), work.clone());
    send_and_reset(address, &work).await;
    server.pause().await;
    assert_eq!(receiver.wait_for_handlers(LIMIT).await, 0);
    assert!(work.finished(), "said to be done, and was cut");
    server.stop(true).await;
    assert_eq!(receiver.wait_for_handlers(LIMIT).await, 0);
}

/// Stopped first, actix-web ends a worker without connections at once, with the handlers
/// that still run there: they are not said to be done.
#[tokio::test(flavor = "multi_thread")]
async fn a_handler_cut_by_a_stopped_actix_server_is_not_done() {
    let (receiver, work) = (receiver(), Work::default());
    let (address, server) = actix(receiver.clone(), work.clone());
    send_and_reset(address, &work).await;
    server.stop(true).await;
    let left = receiver.wait_for_handlers(LIMIT).await;
    assert_eq!(left, usize::from(!work.finished()));
}

#[tokio::test(flavor = "multi_thread")]
async fn axum_stopped_first_leaves_the_handler_to_finish() {
    let (receiver, work) = (receiver(), Work::default());
    let hook = {
        let work = work.clone();
        receiver
            .clone()
            .into_router(move |_: OrderStateInfo| work.clone().run())
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, axum::Router::new().nest("/hook", hook))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    send_and_reset(address, &work).await;
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    assert!(!work.finished(), "the server waited, so this shows nothing");
    assert_eq!(receiver.wait_for_handlers(LIMIT).await, 0);
    assert!(work.finished(), "said to be done, and was cut");
}
