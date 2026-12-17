//! The error codes of corp-api (`errorCode` in an error answer) that the spec names, to
//! compare with [`ApiError::code`](crate::ApiError::code).
//!
//! The list is open: the bank may send a code that is not here (most error answers in
//! the spec show none), and [`ApiError::code`](crate::ApiError::code) gives it as is.
//!
//! ```
//! use monobank_business::Error;
//! use monobank_business::error_code;
//!
//! fn not_with_the_bank_yet(err: &Error) -> bool {
//!     matches!(err, Error::Api(api) if api.code() == Some(error_code::REGISTRY_NOT_PROCESSED))
//! }
//! # let _ = not_with_the_bank_yet;
//! ```

/// 400: a field is missing or empty, a URL is not HTTPS, a value has the wrong form.
pub const VALIDATION_ERROR: &str = "VALIDATION_ERROR";
/// 400: the body is not valid JSON, or the request is wrong otherwise.
pub const BAD_REQUEST: &str = "BAD_REQUEST";
/// 400: a salary registry's type does not take an additional purpose, and a recipient
/// has one; the whole registry or batch is refused.
pub const SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED: &str = "SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED";
/// 400: a recipient search names neither `registryId` nor `registryReference`.
pub const REGISTRY_IDENTIFIER_REQUIRED: &str = "REGISTRY_IDENTIFIER_REQUIRED";
/// 400: a recipient search names neither a tax number nor a document.
pub const RECIPIENT_IDENTIFIER_REQUIRED: &str = "RECIPIENT_IDENTIFIER_REQUIRED";
/// 400: a recipient search names both a tax number and a document.
pub const INCORRECT_RECIPIENT_IDENTIFIERS: &str = "INCORRECT_RECIPIENT_IDENTIFIERS";
/// 400: a recipient search has a document number without its type, or the type
/// without the number.
pub const INCOMPLETE_DOCUMENT: &str = "INCOMPLETE_DOCUMENT";
/// 404: no such registry, another company's, or deleted.
pub const REGISTRY_NOT_FOUND: &str = "REGISTRY_NOT_FOUND";
/// 404: nobody with this tax number or document in the registry.
pub const RECIPIENT_NOT_FOUND: &str = "RECIPIENT_NOT_FOUND";
/// 409: the registry is not with the bank yet: loading, being edited, waiting for a
/// signature, or never sent.
pub const REGISTRY_NOT_PROCESSED: &str = "REGISTRY_NOT_PROCESSED";
/// 400: the webhook's token endpoint answered 401 or 403.
pub const WEBHOOK_TOKEN_UNAUTHORIZED: &str = "WEBHOOK_TOKEN_UNAUTHORIZED";
/// 400: the webhook's token endpoint answered 2xx without `access_token`.
pub const WEBHOOK_TOKEN_INVALID_RESPONSE: &str = "WEBHOOK_TOKEN_INVALID_RESPONSE";
/// 400: the webhook's token endpoint could not be reached, did not answer in time, or
/// answered another status.
pub const WEBHOOK_TOKEN_UNREACHABLE: &str = "WEBHOOK_TOKEN_UNREACHABLE";
