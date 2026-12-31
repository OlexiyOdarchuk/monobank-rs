//! The bank's answers as the SDK reads them: `Call::finish` (the status check, then the
//! error-body reader of monobank-core or the model's decoding) for the models of a few
//! endpoints, on any status, headers and body. No panic; an error's `Display` does not
//! panic, and an `ApiError` keeps at most 4 KiB of the body: cut at 4096 bytes, then
//! read as UTF-8 with each bad byte as U+FFFD (3 bytes), so at most 3 × 4096 bytes.

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use monobank_core::{Answer, ApiRequest, Call, Error, Headers, StatusCode};

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    model: u8,
    status: u16,
    headers: Vec<(String, String)>,
    body: &'a [u8],
    /// Seconds since the epoch, for a `Retry-After` given as a date.
    now: Option<i32>,
}

fn check<T: serde::de::DeserializeOwned + std::fmt::Debug + 'static>(
    route: &'static str,
    answer: &Answer<'_>,
    now: Option<jiff::Timestamp>,
) {
    match Call::<T>::json(ApiRequest::get(route)).finish(answer, now) {
        Ok(model) => {
            let _ = format!("{model:?}");
        }
        Err(error) => {
            let _ = error.to_string();
            let _ = format!("{error:?}");
            if let Error::Api(api) = &error {
                assert!(
                    api.body().len() <= 3 * 4096,
                    "the body kept is {} bytes",
                    api.body().len()
                );
                let _ = (api.description(), api.code(), api.retry_after());
                let _ = (
                    api.is_rate_limited(),
                    api.is_edge_block(),
                    api.is_vpn_blocked(),
                );
            }
        }
    }
}

fuzz_target!(|input: Input<'_>| {
    let Ok(status) = StatusCode::from_u16(input.status) else {
        return;
    };
    let mut headers = Headers::default();
    for (name, value) in input.headers.into_iter().take(16) {
        headers.append(name, value);
    }
    // Give the remaining-count parser a successful body even when the input is not JSON.
    if let Ok(text) = std::str::from_utf8(input.body) {
        let mut limits = Headers::new();
        limits.append("x-rate-limit-remaining", text.to_owned());
        let call = monobank_business::calls::accounts().unwrap();
        let result = monobank_business::calls::with_metadata(call)
            .finish(&Answer::new(StatusCode::OK, &limits, b"[]"), None)
            .unwrap();
        if let Some(count) = result.rate_limit_remaining {
            assert_eq!(text.trim().parse::<u64>(), Ok(count));
        }
    }
    let answer = Answer::new(status, &headers, input.body);
    let now = input
        .now
        .and_then(|seconds| jiff::Timestamp::from_second(i64::from(seconds)).ok());
    match input.model % 8 {
        0 => check::<monobank_personal::ClientInfo>("/personal/client-info", &answer, now),
        1 => check::<Vec<monobank_personal::StatementItem>>(
            "/personal/statement/{account}/{from}/{to}",
            &answer,
            now,
        ),
        2 => check::<Vec<monobank_personal::Rate>>("/bank/currency", &answer, now),
        3 => check::<monobank_acquiring::invoice::Invoice>(
            "/api/merchant/invoice/status",
            &answer,
            now,
        ),
        4 => check::<monobank_installment::OrderStateInfo>("/api/order/state", &answer, now),
        6 => check::<monobank_corporate::GrantsPage>("/personal/corp/grants", &answer, now),
        7 => check::<monobank_corporate::MonoIdInfo>("/personal/client-info", &answer, now),
        _ => check::<Vec<monobank_business::Account>>("/v1/accounts", &answer, now),
    }
});
