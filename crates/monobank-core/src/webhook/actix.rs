//! actix-web glue (feature `actix-web`): `WebhookError` as an actix-web error, and what
//! the API crates' actix-web resources share. actix-web 4 is built on `http` 0.2, the
//! receivers on `http` 1, so the request's headers are converted here, value by value.

use actix_web::http::header::CONTENT_LENGTH;
use actix_web::web::{Bytes, Payload};
use actix_web::{HttpRequest, HttpResponse, ResponseError};

use super::WebhookError;

impl ResponseError for WebhookError {
    fn status_code(&self) -> actix_web::http::StatusCode {
        actix_status(self.status())
    }

    fn error_response(&self) -> HttpResponse {
        // The same fixed text as axum's answer: nothing from the request goes back to
        // the sender.
        HttpResponse::build(self.status_code())
            .content_type("text/plain; charset=utf-8")
            .body(self.answer_text())
    }
}

/// An `http` 1 status as actix-web's (`http` 0.2). Every status a receiver answers
/// with exists in both, so the fallback is never taken.
fn actix_status(status: http::StatusCode) -> actix_web::http::StatusCode {
    actix_web::http::StatusCode::from_u16(status.as_u16())
        .unwrap_or(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR)
}

/// The request's headers as the receivers take them (`http` 1), every value of every
/// name, in order, with its sensitivity. `None` if one does not convert, which cannot
/// happen: both `http` versions accept the same bytes in names and values. A caller
/// answers it as a malformed request rather than drop the header, since a receiver
/// that refuses a repeated header (business) must see every copy.
#[doc(hidden)]
#[must_use]
pub fn request_headers(request: &HttpRequest) -> Option<http::HeaderMap> {
    let source = request.headers();
    let mut headers = http::HeaderMap::with_capacity(source.len());
    for (name, value) in source {
        let name = http::HeaderName::from_bytes(name.as_str().as_bytes()).ok()?;
        let mut converted = http::HeaderValue::from_bytes(value.as_bytes()).ok()?;
        converted.set_sensitive(value.is_sensitive());
        headers.append(name, converted);
    }
    Some(headers)
}

/// The request's method as `http` 1's. `None` if it does not convert, which cannot
/// happen for the same reason as in [`request_headers`].
#[doc(hidden)]
#[must_use]
pub fn request_method(request: &HttpRequest) -> Option<http::Method> {
    http::Method::from_bytes(request.method().as_str().as_bytes()).ok()
}

/// An answer made with `http` 1 types as actix-web's: the status, every header value
/// in order, the body. A header that does not convert (it cannot: both `http` versions
/// accept the same bytes) makes it a 500 rather than an answer with a header missing.
#[doc(hidden)]
#[must_use]
pub fn response(answer: http::Response<Bytes>) -> HttpResponse {
    let (parts, body) = answer.into_parts();
    let mut response = HttpResponse::with_body(actix_status(parts.status), body);
    let headers = response.headers_mut();
    for (name, value) in &parts.headers {
        let name = actix_web::http::header::HeaderName::from_bytes(name.as_str().as_bytes());
        let value = actix_web::http::header::HeaderValue::from_bytes(value.as_bytes());
        let (Ok(name), Ok(value)) = (name, value) else {
            return HttpResponse::InternalServerError().finish();
        };
        headers.append(name, value);
    }
    response.map_into_boxed_body()
}

/// Why [`read_body`] has no body.
#[doc(hidden)]
#[derive(Debug)]
pub enum BodyError {
    /// Longer than the limit, by its `Content-Length` or by what came.
    TooLarge,
    /// The body did not arrive whole: the connection broke off, or the stream failed.
    Broken(actix_web::Error),
}

/// Reads the body up to `limit` bytes. A `Content-Length` over the limit is refused
/// before any of the body is read.
///
/// # Errors
/// [`BodyError::TooLarge`] over the limit, [`BodyError::Broken`] for a body that did
/// not arrive whole.
#[doc(hidden)]
pub async fn read_body(
    request: &HttpRequest,
    payload: Payload,
    limit: usize,
) -> Result<Bytes, BodyError> {
    let declared = request
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if declared.is_some_and(|length| length > u64::try_from(limit).unwrap_or(u64::MAX)) {
        return Err(BodyError::TooLarge);
    }
    match payload.to_bytes_limited(limit).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(error)) => Err(BodyError::Broken(error)),
        Err(_) => Err(BodyError::TooLarge),
    }
}

/// The answer to a delivery the receiver accepted: 200 with no body, as axum's.
#[doc(hidden)]
#[must_use]
pub fn accepted() -> HttpResponse {
    HttpResponse::Ok().finish()
}

/// The answer to a method the resource does not serve: 405 with `Allow`, as axum's
/// method router answers (actix-web's own 405 has no `Allow`). `allow` is axum's
/// spelling: `"GET,HEAD,POST"` or `"POST"`.
#[doc(hidden)]
#[must_use]
pub fn not_allowed(allow: &'static str) -> actix_web::Route {
    actix_web::web::to(move || async move {
        HttpResponse::MethodNotAllowed()
            .insert_header((actix_web::http::header::ALLOW, allow))
            .finish()
    })
}

/// The answer to a request whose headers [`request_headers`] could not convert.
#[doc(hidden)]
#[must_use]
pub fn malformed_headers() -> HttpResponse {
    HttpResponse::BadRequest()
        .content_type("text/plain; charset=utf-8")
        .body("malformed header")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use actix_web::test::TestRequest;

    use super::*;

    #[test]
    fn every_value_of_every_header_is_kept() {
        let request = TestRequest::post()
            .append_header(("X-Sign", "abc"))
            .append_header(("authorization", "Bearer one"))
            .append_header(("authorization", "Bearer two"))
            .append_header(("X-Bank-Event-Type", "payment.created"))
            .to_http_request();
        let headers = request_headers(&request).unwrap();
        assert_eq!(headers.len(), 4);
        assert_eq!(headers.get("x-sign").unwrap(), "abc");
        let tokens: Vec<_> = headers.get_all("authorization").iter().collect();
        assert_eq!(tokens, ["Bearer one", "Bearer two"]);
        assert_eq!(headers.get("x-bank-event-type").unwrap(), "payment.created");
    }

    #[test]
    fn values_are_kept_byte_for_byte() {
        // obs-text (bytes over 0x7F) and a tab are valid in a header value; a value is
        // not trimmed or re-encoded on the way.
        let value = actix_web::http::header::HeaderValue::from_bytes(b"a\tb \xD0\x86 ").unwrap();
        let request = TestRequest::post()
            .insert_header(("x-key-id", value))
            .to_http_request();
        let headers = request_headers(&request).unwrap();
        assert_eq!(
            headers.get("x-key-id").unwrap().as_bytes(),
            b"a\tb \xD0\x86 "
        );
    }

    #[test]
    fn the_answer_is_the_status_and_a_fixed_text() {
        let error = WebhookError::TooLarge { limit: 10 };
        assert_eq!(error.status_code().as_u16(), 413);
        let response = error.error_response();
        assert_eq!(response.status().as_u16(), 413);
        let content_type = response.headers().get("content-type").unwrap();
        assert_eq!(content_type, "text/plain; charset=utf-8");
        assert_eq!(
            WebhookError::IncompleteBody.status_code().as_u16(),
            408,
            "the business answer to a body that broke off"
        );
    }
}
