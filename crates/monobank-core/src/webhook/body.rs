//! Request body limits shared by the ready webhook routes.

use std::time::Duration;

/// Why a route stopped reading before it could process the request.
#[derive(Debug)]
pub enum BodyError {
    /// The body exceeds the size limit.
    TooLarge,
    /// The stream failed or the whole body took too long.
    Incomplete,
}

/// One deadline for the whole read, even when chunks keep arriving.
///
/// # Errors
/// [`BodyError::Incomplete`] when the deadline expires.
pub async fn within_timeout<F: Future>(limit: Duration, read: F) -> Result<F::Output, BodyError> {
    if limit.is_zero() {
        return Ok(read.await);
    }
    tokio::time::timeout(limit, read)
        .await
        .map_err(|_| BodyError::Incomplete)
}

/// Run axum's extractor inside the deadline so it still uses `DefaultBodyLimit`.
///
/// # Errors
/// [`BodyError::TooLarge`] for a size refusal, [`BodyError::Incomplete`] otherwise.
#[cfg(feature = "axum")]
pub async fn read_axum(
    request: axum::extract::Request,
    timeout: Duration,
) -> Result<bytes::Bytes, BodyError> {
    use axum::extract::FromRequest as _;

    match within_timeout(timeout, bytes::Bytes::from_request(request, &())).await? {
        Ok(body) => Ok(body),
        Err(error) if error.status() == http::StatusCode::PAYLOAD_TOO_LARGE => {
            Err(BodyError::TooLarge)
        }
        Err(_) => Err(BodyError::Incomplete),
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::{Instant, sleep};

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    /// Chunks every 3 s never leave a gap near the limit, yet the read ends at it.
    #[tokio::test(start_paused = true)]
    async fn a_trickle_does_not_extend_the_deadline() {
        let start = Instant::now();
        let mut chunks = 0;
        let read = within_timeout(LIMIT, async {
            loop {
                sleep(Duration::from_secs(3)).await;
                chunks += 1;
            }
        });
        let result: Result<(), BodyError> = read.await;
        assert!(matches!(result, Err(BodyError::Incomplete)));
        assert_eq!(chunks, 3);
        assert_eq!(start.elapsed().as_secs(), 10);
    }

    #[tokio::test(start_paused = true)]
    async fn zero_means_no_limit() {
        let start = Instant::now();
        let hour = Duration::from_secs(3600);
        assert!(within_timeout(Duration::ZERO, sleep(hour)).await.is_ok());
        assert!(start.elapsed() >= hour);
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_that_ends_just_in_time_is_whole() {
        let read = async {
            sleep(LIMIT - Duration::from_millis(1)).await;
            7
        };
        assert!(matches!(within_timeout(LIMIT, read).await, Ok(7)));
    }
}
