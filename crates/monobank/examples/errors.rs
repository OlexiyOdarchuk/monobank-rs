//! What to do after a failed call.
//!
//! ```sh
//! cargo run -p monobank --features acquiring,business --example errors
//! cargo test -p monobank --features acquiring,business --example errors
//! ```
//!
//! Makes one call to the public rates endpoint and shows what it would do on each kind
//! of failure. The text of an error never holds a token, a request body or personal
//! data, so printing it is safe. The bank's error codes of acquiring and corp-api are
//! matched in plain functions, tested without the bank.

use std::time::Duration;

use monobank::personal::PublicClient;
use monobank::{Error, RetryPolicy};

// region: next_step
/// What a program should do after a call that only reads failed, once the SDK has done its
/// own retries. A call that changes something may have been done: look first (`refund_next`).
enum Next {
    /// Try again, but not sooner than this.
    WaitAndRetry(Duration),
    /// Do not call the bank from this address for now: more calls make a block longer.
    StopCalling,
    /// The token is wrong or revoked: a person must get a new one.
    FixCredentials,
    /// Something a repeat will not fix (a bug, a changed answer): look at the error.
    Report,
}

fn next_step(error: &Error) -> Next {
    match error {
        // The bank's edge blocked the address (an HTML 403), usually for about a day.
        Error::Api(e) if e.is_edge_block() => Next::StopCalling,
        // 429, or the code `TMR`. Wait what the bank asked; the personal API asks nothing,
        // and its window is 60 seconds.
        Error::Api(e) if e.is_rate_limited() => {
            Next::WaitAndRetry(e.retry_after().unwrap_or(Duration::from_secs(60)))
        }
        Error::Api(e) if e.is_unauthorized() || e.is_forbidden() => Next::FixCredentials,
        // No answer at all: the network, or TLS. The SDK repeated what is safe to repeat.
        Error::Transport(_) => Next::WaitAndRetry(Duration::from_secs(10)),
        // `Error` may get new variants: anything else is a case for a person.
        _ => Next::Report,
    }
}
// endregion

// region: acquiring_codes
use monobank::acquiring::error_code as acquiring_code;

/// What a shop does after a refund (`cancel_invoice`) failed.
#[derive(Debug, PartialEq, Eq)]
enum RefundNext {
    /// The refund may have been done. Read the invoice before repeating.
    ReadInvoiceFirst,
    /// A wrong amount, or the payment is refunded already: the code does not say which. Read
    /// the invoice's `cancel_list`; never take this answer for a refund.
    CheckAmount,
    /// The bank does not refund this payment.
    NotRefundable,
    /// Too many requests: wait, then try again.
    Wait,
    /// The merchant token is wrong.
    FixToken,
    /// Anything else: show the bank's description to a person.
    Report,
}

/// The decision from whether the refund may have been done, the status and the bank's
/// `errCode`, the parts worth branching on.
fn refund_next(may_be_done: bool, status: u16, code: Option<&str>) -> RefundNext {
    match code {
        // The one 5xx that says that nothing was refunded.
        Some(acquiring_code::CANCEL_NOT_AVAILABLE) if status == 500 => RefundNext::NotRefundable,
        // Whatever the code says: an `errCode` in a 2xx leaves the refund open too.
        _ if may_be_done => RefundNext::ReadInvoiceFirst,
        Some(acquiring_code::WRONG_CANCEL_AMOUNT) => RefundNext::CheckAmount,
        Some(acquiring_code::TOO_MANY_REQUESTS) => RefundNext::Wait,
        Some(acquiring_code::FORBIDDEN) => RefundNext::FixToken,
        // The list of codes is open: the status alone still says enough here.
        _ if status == 429 => RefundNext::Wait,
        _ if status == 403 => RefundNext::FixToken,
        _ => RefundNext::Report,
    }
}

fn after_refund(error: &Error) -> RefundNext {
    let may_be_done = error.may_have_been_done();
    match error {
        Error::Api(api) => refund_next(may_be_done, api.status().as_u16(), api.code()),
        // No answer, or one that could not be read.
        _ if may_be_done => RefundNext::ReadInvoiceFirst,
        _ => RefundNext::Report,
    }
}
// endregion

// region: business_codes
use monobank::business::error_code as business_code;

/// What to tell the person who set up the corp-api webhook, when `save_webhook` failed
/// because the bank could not get a token from your token endpoint.
fn token_endpoint_problem(error: &Error) -> Option<&'static str> {
    let Error::Api(api) = error else { return None };
    match api.code()? {
        business_code::WEBHOOK_TOKEN_UNAUTHORIZED => Some(
            "the token endpoint refused the bank: check the login and secret saved with the webhook",
        ),
        business_code::WEBHOOK_TOKEN_INVALID_RESPONSE => {
            Some("the token endpoint answered without access_token")
        }
        business_code::WEBHOOK_TOKEN_UNREACHABLE => {
            Some("the bank could not reach the token endpoint, or it answered too late")
        }
        _ => None,
    }
}
// endregion

// Also built with the tests, so the items only `main` uses count as used.
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: policy
    // The defaults are 3 attempts, 500 ms base delay, 30 s cap. Spelled out here; change
    // what your program needs. `RetryPolicy::none()` turns the SDK's retries off.
    let client = PublicClient::builder()
        .retry(
            RetryPolicy::default()
                .max_attempts(3)
                .base_delay(Duration::from_millis(500))
                .max_delay(Duration::from_secs(30)),
        )
        .build()?;
    // endregion

    match client.rates().await {
        Ok(rates) => println!("{} rates", rates.len()),
        Err(error) => {
            // The bank's own message is for the person who made the request, and is often
            // in Ukrainian: show it, but branch on the status and code, not on the text.
            eprintln!("monobank call failed: {error}");
            match next_step(&error) {
                Next::WaitAndRetry(wait) => eprintln!("try again in {wait:?}"),
                Next::StopCalling => eprintln!("stop calling from this address"),
                Next::FixCredentials => eprintln!("get a new token"),
                Next::Report => eprintln!("report this"),
            }
            // The same error through the acquiring and corp-api rules, for the record.
            eprintln!("as a refund: {:?}", after_refund(&error));
            if let Some(problem) = token_endpoint_problem(&error) {
                eprintln!("{problem}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values from the codes' docs (`acquiring::error_code`): WRONG_CANCEL_AMOUNT
    // is 400 "a refund of a wrong amount, or of a payment already refunded",
    // CANCEL_NOT_AVAILABLE 500 "this payment cannot be refunded", TMR 429, FORBIDDEN 403.
    #[test]
    fn refund_codes() {
        assert_eq!(
            refund_next(false, 400, Some("WRONG_CANCEL_AMOUNT")),
            RefundNext::CheckAmount
        );
        assert_eq!(
            refund_next(true, 500, Some("CANCEL_NOT_AVAILABLE")),
            RefundNext::NotRefundable
        );
        assert_eq!(refund_next(false, 429, Some("TMR")), RefundNext::Wait);
        assert_eq!(
            refund_next(false, 403, Some("FORBIDDEN")),
            RefundNext::FixToken
        );
    }

    #[test]
    fn refund_status_without_a_known_code() {
        assert_eq!(refund_next(false, 429, None), RefundNext::Wait);
        assert_eq!(
            refund_next(false, 403, Some("SOMETHING_NEW")),
            RefundNext::FixToken
        );
        assert_eq!(
            refund_next(false, 400, Some("BAD_REQUEST")),
            RefundNext::Report
        );
    }

    // A second refund could pay the buyer twice. A 4xx is open after an earlier attempt that
    // may have arrived.
    #[test]
    fn an_open_refund_is_looked_up_first() {
        for (status, code) in [
            (200, Some("TMR")),
            (200, Some("WRONG_CANCEL_AMOUNT")),
            (200, Some("CANCEL_NOT_AVAILABLE")),
            (200, None),
            (202, None),
            (408, None),
            (408, Some("TMR")),
            (500, None),
            (500, Some("INTERNAL_ERROR")),
            (503, Some("TMR")),
            (400, Some("WRONG_CANCEL_AMOUNT")),
            (429, None),
        ] {
            assert_eq!(
                refund_next(true, status, code),
                RefundNext::ReadInvoiceFirst,
                "{status} {code:?}"
            );
        }
    }

    #[test]
    fn a_local_error_has_no_bank_code() {
        let error = Error::InsecureUrl("http://example.org".into());
        assert_eq!(after_refund(&error), RefundNext::Report);
        assert_eq!(token_endpoint_problem(&error), None);
    }
}
