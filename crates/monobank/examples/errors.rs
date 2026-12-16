//! What to do after a failed call.
//!
//! ```sh
//! cargo run -p monobank --example errors
//! ```
//!
//! Makes one call to the public rates endpoint and shows what it would do on each kind
//! of failure. The text of an error never holds a token, a request body or personal
//! data, so printing it is safe.

use std::time::Duration;

use monobank::personal::PublicClient;
use monobank::{Error, RetryPolicy};

// region: next_step
/// What a program should do after a call failed, once the SDK has done its own retries.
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
        }
    }
    Ok(())
}
