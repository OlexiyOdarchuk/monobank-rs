//! A request refused while its body is read, before any signature is checked: too large,
//! broken off, too slow. Nothing of it reaches the answer, the logs or the hook, on axum
//! and actix-web: a marker stands in its headers, in its body and in the text of the
//! error the connection broke with, which frameworks put into their own error texts.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![cfg(all(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business",
    feature = "axum",
    feature = "actix-web"
))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::convert::Infallible;
use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use futures_util::{Stream, StreamExt as _, stream};
use monobank::Secret;
use tower::ServiceExt as _;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

const MARKER: &str = "MARKER-7f3a";
const LIMIT: usize = 64;

/// Every span, field and event as text, at every level, the libraries' too.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<String>>);

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        attrs.record(&mut Line(&mut self.0.lock().unwrap()));
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut Line(&mut self.0.lock().unwrap()));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        event.record(&mut Line(&mut self.0.lock().unwrap()));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[derive(Clone, Copy, Debug)]
enum Refusal {
    /// `Content-Length` says so.
    TooLargeByHeader,
    TooLarge,
    BrokenOff,
    TooSlow,
}

impl Refusal {
    const ALL: [Self; 4] = [
        Self::TooLargeByHeader,
        Self::TooLarge,
        Self::BrokenOff,
        Self::TooSlow,
    ];

    /// The answer: a status and a text of the SDK's own, the same for every receiver;
    /// the business one puts it into JSON.
    fn answer(self, business: bool) -> (u16, String) {
        let (status, text) = match self {
            Self::TooLargeByHeader | Self::TooLarge => (413, "body too large"),
            Self::BrokenOff | Self::TooSlow => (408, "the body did not arrive whole"),
        };
        if business {
            return (status, format!("{{\"error\":\"{text}\"}}\n"));
        }
        (status, text.to_owned())
    }

    fn body(self) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
        let chunk = |text: String| Ok(Bytes::from(text));
        match self {
            Self::TooLargeByHeader | Self::TooLarge => {
                stream::iter([chunk(MARKER.repeat(LIMIT))]).boxed()
            }
            Self::BrokenOff => {
                stream::iter([chunk(MARKER.to_owned()), Err(std::io::Error::other(MARKER))]).boxed()
            }
            Self::TooSlow => stream::iter([chunk(MARKER.to_owned())])
                .chain(stream::pending())
                .boxed(),
        }
    }

    /// Every receiver checks the form of the signature header before the body (the
    /// business one its token and other headers too), so here they have the right form.
    fn headers(self, business: bool) -> Vec<(&'static str, String)> {
        let mut headers: Vec<_> = [
            "x-key-id",
            "authorization",
            "x-bank-event-id",
            "x-bank-signature",
            "content-type",
            "user-agent",
            MARKER_HEADER,
        ]
        .map(|name| (name, MARKER.to_owned()))
        .into();
        // DER with r = s = 1, which the personal and acquiring receivers both read, and
        // 32 bytes for the installment one.
        headers.push(("x-sign", "MAYCAQECAQE=".to_owned()));
        headers.push(("signature", format!("{}=", "A".repeat(43))));
        if business {
            headers.retain(|(name, _)| !name.starts_with("x-bank-") && *name != "authorization");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let id = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
            headers.extend([
                ("authorization", "Bearer token".to_owned()),
                ("x-bank-signature-version", "1".to_owned()),
                ("x-bank-event-id", id.to_owned()),
                ("x-bank-delivery-id", id.to_owned()),
                ("x-bank-event-type", "payment.incoming".to_owned()),
                ("x-bank-timestamp", now.to_string()),
                ("x-bank-signature", "ab".repeat(32)),
            ]);
        }
        if matches!(self, Self::TooLargeByHeader) {
            headers.push(("content-length", (MARKER.len() * LIMIT).to_string()));
        }
        headers
    }
}

const MARKER_HEADER: &str = "marker-7f3a";

async fn axum_answer(router: axum::Router, refusal: Refusal, business: bool) -> (u16, String) {
    let mut request = http::Request::post("/");
    for (name, value) in refusal.headers(business) {
        request = request.header(name, value);
    }
    let body = axum::body::Body::from_stream(refusal.body());
    let response = router.oneshot(request.body(body).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let headers = format!("{:?}", parts.headers);
    assert!(!headers.contains(MARKER), "{headers}");
    let body = axum::body::to_bytes(body, 10_000).await.unwrap();
    (
        parts.status.as_u16(),
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

async fn actix_answer(
    resource: actix_web::Resource,
    refusal: Refusal,
    business: bool,
) -> (u16, String) {
    use actix_web::dev::Payload;
    use actix_web::error::PayloadError;
    use actix_web::test::{TestRequest, call_service, init_service, read_body};
    let app = init_service(actix_web::App::new().service(resource)).await;
    let request = refusal
        .headers(business)
        .into_iter()
        .fold(TestRequest::post().uri("/hook"), |request, header| {
            request.append_header(header)
        });
    let payload: Payload = Payload::Stream {
        payload: Box::pin(refusal.body().map(|chunk| chunk.map_err(PayloadError::Io))),
    };
    let (request, _) = request.to_request().replace_payload(payload);
    let response = call_service(&app, request).await;
    let headers = format!("{:?}", response.headers());
    assert!(!headers.contains(MARKER), "{headers}");
    let status = response.status().as_u16();
    let body = read_body(response).await;
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// Checks one receiver: `$builder` with the limit and a hook, on both frameworks.
macro_rules! check {
    ($logs:expr, $name:literal, $builder:expr) => {
        for refusal in Refusal::ALL {
            for framework in ["axum", "actix-web"] {
                let business = $name == "business";
                let case = format!("{} {framework} {refusal:?}", $name);
                let hooked = Arc::new(Mutex::new(Vec::new()));
                let hook = Arc::clone(&hooked);
                let receiver = $builder
                    .max_body_bytes(LIMIT)
                    .on_rejected(move |error: &monobank::webhook::WebhookError| {
                        hook.lock().unwrap().push(format!("{error} {error:?}"));
                    })
                    .build()
                    .unwrap();
                let handler = |_| async { Ok::<_, Infallible>(()) };
                let (status, text) = if framework == "axum" {
                    axum_answer(receiver.into_router(handler), refusal, business).await
                } else {
                    let resource = receiver.into_actix_resource("/hook", handler);
                    actix_answer(resource, refusal, business).await
                };
                assert_eq!((status, text), refusal.answer(business), "{case}");
                let hooked = hooked.lock().unwrap().clone();
                assert_eq!(hooked.len(), 1, "{case}: {hooked:?}");
                assert!(!hooked[0].contains(MARKER), "{case}: {hooked:?}");
                let logs = std::mem::take(&mut *$logs.0.lock().unwrap());
                assert!(logs.contains(&format!("status={status}")), "{case}: {logs}");
                assert!(!logs.contains(MARKER), "{case}: {logs}");
            }
        }
    };
}

#[tokio::test(start_paused = true)]
async fn nothing_of_a_refused_request_comes_out() {
    let logs = Capture::default();
    let _guard = tracing::subscriber::set_default(logs.clone());

    check!(
        logs,
        "personal",
        monobank::personal::webhook::Receiver::builder()
    );
    check!(
        logs,
        "acquiring",
        monobank::acquiring::webhook::Receiver::builder(monobank::acquiring::Client::new("token"))
    );
    check!(
        logs,
        "installment",
        monobank::installment::webhook::Receiver::builder(monobank::installment::Client::new(
            "store", "secret"
        ))
    );
    check!(
        logs,
        "business",
        monobank::business::webhook::Receiver::builder(Secret::new("signing"), || Some(
            Secret::new("token")
        ))
    );
}
