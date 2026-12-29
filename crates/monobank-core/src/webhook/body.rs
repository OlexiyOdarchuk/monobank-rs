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
