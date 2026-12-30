//! The client of the providers API: every call, signed with the company's key.

use std::sync::Arc;
use std::time::Duration;

use futures_util::Stream;
use http::StatusCode;
use jiff::Timestamp;
use monobank_core::Method;
use monobank_core::{
    ApiError, ApiRequest, DecodeError, Error, Result, RetryClass, Transport, TransportBuilder,
};
use monobank_personal::__private::{check_window, statement_rows};
use monobank_personal::{AccountId, StatementItem};
use serde::Serialize;

use crate::access::{AccessRequest, AccessRequestCreated, AuthStatus, Grant, RequestId};
use crate::auth::{CorporateAuth, X_PERMISSIONS, X_REQUEST_ID};
use crate::check::{self, invalid};
use crate::client_info::ClientInfo;
use crate::company::{
    CompanyInfo, CompanyUpdate, GrantRevoked, PubkeyBody, Registration, RegistrationState,
    RegistrationStatus, Settings, StatusOnly,
};
use crate::errors::is_pending;
use crate::key::CorporateKey;
use crate::signature::{SignatureCreated, SignatureRequest, SignatureRequestId, SignatureStatus};

/// The API's address (the spec's only server).
pub(crate) const API_BASE_URL: &str = "https://api.monobank.ua";

const REGISTRATION: &str = "/personal/auth/registration";
const REGISTRATION_STATUS: &str = "/personal/auth/registration/status";
const REGISTRATION_CANCEL: &str = "/personal/auth/registration/cancel";
const AUTH_REQUEST: &str = "/personal/auth/request";
const CLIENT_INFO: &str = "/personal/client-info";
const STATEMENT: &str = "/personal/statement/{account}/{from}/{to}";
const STATEMENT_TO_NOW: &str = "/personal/statement/{account}/{from}";
const SETTINGS: &str = "/personal/corp/settings";
const WEBHOOK: &str = "/personal/corp/webhook";
const GRANTS_REVOKE: &str = "/personal/corp/grants/revoke";
const RENAME: &str = "/personal/corp/rename";
const RENAME_CANCEL: &str = "/personal/corp/rename/cancel";
const UPDATE: &str = "/personal/corp/update";
const SIGNATURE_CREATE: &str = "/personal/signature/create";
const SIGNATURE_STATUS: &str = "/personal/signature/status";
const SIGNATURE_CANCEL: &str = "/personal/signature/cancel";

/// A client of the providers API (`api.monobank.ua`, corporate), for one company and
/// its key.
///
/// Every request is signed with the company's [`CorporateKey`]: `X-Key-Id`, `X-Time`
/// (Unix seconds) and `X-Sign`, base64 of a DER ECDSA signature (secp256k1) of
/// SHA-256 over `X-Time` + `X-Request-Id` or `X-Permissions` (when sent) + the path,
/// with no separators. A repeated request is signed again with a new `X-Time`; the
/// bank refuses an `X-Time` more than 10 minutes off its clock (400 `Invalid header
/// 'X-Time'`), so keep the machine's clock synchronised.
///
/// `new` never fails and does no I/O; `builder` changes the defaults. Cheap to clone:
/// clones share the connection pool, the rate limiter and the key. `Debug` shows only
/// the key's id.
///
/// ```no_run
/// use monobank_corporate::{AccessRequest, AuthStatus, Client, CorporateKey, Permission};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let key = CorporateKey::from_pem_file("private.pem")?;
/// let client = Client::new(key);
///
/// let access = client
///     .request_access(&AccessRequest::new().permissions([Permission::PersonalAccounts]))
///     .await?;
/// println!("show the client {}", access.accept_url);
///
/// // Later (the request lives 24 hours):
/// if let AuthStatus::Granted(_) = client.access_status(&access.request_id).await? {
///     let info = client.client_info(&access.request_id).await?;
///     println!("{} accounts", info.accounts.len());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Client {
    transport: Transport,
    auth: CorporateAuth,
    registration_auth: CorporateAuth,
    key: Arc<CorporateKey>,
    statement_pacing: Duration,
}

impl Client {
    /// A client with the defaults: `https://api.monobank.ua`, the SDK's own HTTP client
    /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter, no pacing of statement streams.
    #[must_use]
    pub fn new(key: CorporateKey) -> Self {
        Self::from_parts(Transport::new(API_BASE_URL), key, Duration::ZERO)
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter, the pacing of statement streams.
    ///
    /// ```
    /// use monobank_corporate::{Client, CorporateKey, RetryPolicy};
    ///
    /// # fn run(key: CorporateKey) -> monobank_corporate::Result<()> {
    /// let client = Client::builder(key)
    ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
    ///     .user_agent("myshop/2.1")
    ///     .retry(RetryPolicy::default().max_attempts(2))
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder(key: CorporateKey) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(API_BASE_URL),
            key,
            statement_pacing: Duration::ZERO,
        }
    }

    fn from_parts(transport: Transport, key: CorporateKey, statement_pacing: Duration) -> Self {
        let key = Arc::new(key);
        Self {
            transport,
            auth: CorporateAuth::new(Arc::clone(&key)),
            registration_auth: CorporateAuth::without_key_id(Arc::clone(&key)),
            key,
            statement_pacing,
        }
    }

    /// The company's key.
    #[must_use]
    pub fn key(&self) -> &CorporateKey {
        &self.key
    }

    // ---- Registration -----------------------------------------------------------

    /// Applies to use the API with this client's key (its public half goes in
    /// `pubkey`).
    ///
    /// `POST /personal/auth/registration`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration/post).
    ///
    /// The application is created as [`RegistrationStatus::Draft`]: finish it in the
    /// cabinet at <https://api.monobank.ua/> as the monobank client whose phone it
    /// names, and sign the agreement (as a sole proprietor or a company director).
    /// The bank then reviews it by hand, usually within 3 working days; follow it with
    /// [`registration_status`](Self::registration_status). Applying in the cabinet is
    /// easier (the spec). Sent without `X-Key-Id`: the bank checks the signature with
    /// `pubkey`. Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: a field breaks the spec's limits (see
    ///   [`Registration`]); nothing is sent.
    /// - [`Error::Api`]: 400 for a field the bank refuses, `duplicate by email` (an
    ///   application with this e-mail is under review), `duplicate by name`, `key
    ///   already exist`; 403 `Invalid header 'X-Sign'`; 429 too many requests from the
    ///   IP; 500 for a public key the bank cannot read. Also an answer with HTTP 200
    ///   and status `FAILED` (an application with this key exists already), returned
    ///   as an `ApiError` with status 200.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/registration")]
    #[doc(alias = "RegistrationKeyRequest")]
    pub async fn register(&self, registration: &Registration) -> Result<RegistrationStatus> {
        registration.check()?;
        let request =
            ApiRequest::post(REGISTRATION).json(&registration.body(self.key.pubkey_field()))?;
        let response = self
            .transport
            .execute_bytes(request, &self.registration_auth)
            .await?;
        let status = decode::<StatusOnly>(REGISTRATION, response.status, &response.body)?.status;
        if status == RegistrationStatus::Failed {
            // HTTP 200 with a refusal: an error, not a state (go-audit C9).
            return Err(ApiError::from_response(
                Method::POST,
                REGISTRATION,
                REGISTRATION,
                response.status,
                &response.headers,
                &response.body,
            )
            .into());
        }
        Ok(status)
    }

    /// The state of the application made with this client's key.
    ///
    /// `POST /personal/auth/registration/status` with the key's `pubkey`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration~1status/post).
    ///
    /// Once [`Approved`](RegistrationStatus::Approved), `key_id` is the key's id (the
    /// same as [`CorporateKey::key_id`]). The review is by hand, so polling once an
    /// hour is plenty; stop when [`RegistrationStatus::is_final`]. Sent without
    /// `X-Key-Id`. Repeated after a temporary failure: it only reads, although it is a
    /// `POST`.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 404 `key not found` (no application with this key); 400, 403,
    ///   429, 500 as for [`register`](Self::register).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/registration/status")]
    pub async fn registration_status(&self) -> Result<RegistrationState> {
        let request = ApiRequest::post(REGISTRATION_STATUS)
            .json(&PubkeyBody {
                pubkey: self.key.pubkey_field(),
            })?
            // A read: asking twice changes nothing.
            .retry(RetryClass::Safe);
        Ok(self
            .transport
            .execute(request, &self.registration_auth)
            .await?
            .body)
    }

    /// Cancels the application made with this client's key, while it is not decided
    /// (`Draft`, `WaitSigner`, `WaitSignAs`, `WaitSign`, `New`). Returns
    /// [`RegistrationStatus::Canceled`].
    ///
    /// `POST /personal/auth/registration/cancel` (new in `v261113`).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration~1cancel/post).
    /// Sent without `X-Key-Id`. Not repeated: read
    /// [`registration_status`](Self::registration_status) after a failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 400 when the application cannot be cancelled in its state
    ///   (approved or closed); 404 `key not found`; 403, 429, 500 as for
    ///   [`register`](Self::register).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/registration/cancel")]
    pub async fn cancel_registration(&self) -> Result<RegistrationStatus> {
        let request = ApiRequest::post(REGISTRATION_CANCEL).json(&PubkeyBody {
            pubkey: self.key.pubkey_field(),
        })?;
        let answer: StatusOnly = self
            .transport
            .execute(request, &self.registration_auth)
            .await?
            .body;
        Ok(answer.status)
    }

    // ---- Company ----------------------------------------------------------------

    /// The company: name, permissions it may ask for, the webhook, open requests to
    /// change permissions or the name.
    ///
    /// `GET /personal/corp/settings`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1settings/get).
    /// Repeated after a temporary failure.
    ///
    /// A call of the company, not of a client: it sends no `X-Request-Id` (the spec
    /// `v261113` lists only `X-Key-Id`, `X-Time` and `X-Sign` here), and `X-Sign`
    /// covers `X-Time` and the path.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 403 when the bank refuses the key ([`KeyRefused`]: unknown
    ///   key, agreement not signed, bad signature); 400 for a missing header or an
    ///   `X-Time` off by more than 10 minutes.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    ///
    /// [`KeyRefused`]: crate::KeyRefused
    #[doc(alias = "/personal/corp/settings")]
    #[doc(alias = "SettingsResponse")]
    pub async fn settings(&self) -> Result<Settings> {
        let request = ApiRequest::get(SETTINGS);
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Sets the company's webhook: where the bank POSTs every new transaction of every
    /// client who gave access with `s`, `f` or `j`. A new URL replaces the old one.
    ///
    /// `POST /personal/corp/webhook` with `{"webHookUrl": url}`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1webhook/post).
    ///
    /// Before it answers, the bank sends a test POST without a body to `url` (5 s
    /// timeout); the call fails if that cannot connect or times out. The bank only
    /// needs the connection: the receiver answers that empty POST 200
    /// ([`webhook`](crate::webhook#the-banks-test-post)). Receive the events with
    /// [`webhook::Receiver`](crate::webhook::Receiver). `url` must be `https` (plain
    /// `http` only to this machine), with a host, without user name, password or
    /// fragment; a query is allowed. To remove the webhook, use
    /// [`delete_webhook`](Self::delete_webhook): an empty `url` is refused here. Like
    /// [`settings`](Self::settings), the call sends no `X-Request-Id`. Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`], [`Error::InsecureUrl`]: `url` breaks the rule
    ///   above; nothing is sent.
    /// - [`Error::Api`]: 400 `Invalid value webhook` or `webHookUrl timeout`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`]: the webhook may or may not
    ///   be set; read [`settings`](Self::settings).
    #[doc(alias = "/personal/corp/webhook")]
    #[doc(alias = "webHookUrl")]
    pub async fn set_webhook(&self, url: &str) -> Result<()> {
        check::url(url, "the webhook URL")?;
        self.post_webhook(url).await
    }

    /// Removes the company's webhook: the bank stops sending events of every client
    /// to it, and [`Settings::webhook`](crate::Settings::webhook) is `None` from then
    /// on.
    ///
    /// `POST /personal/corp/webhook` with `{"webHookUrl": ""}`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1webhook/post).
    /// The spec: "Якщо webHookUrl не передано або він порожній — вебхук видаляється".
    /// [`set_webhook`](Self::set_webhook) refuses an empty URL, because it checks that
    /// the URL is `https`; this call sends the empty one on purpose and checks nothing,
    /// as there is no URL. The spec describes the bank's test POST only for setting a
    /// URL. Like [`settings`](Self::settings), the call sends no `X-Request-Id`. Not
    /// repeated.
    ///
    /// ```no_run
    /// # async fn run(client: monobank_corporate::Client) -> monobank_corporate::Result<()> {
    /// client.delete_webhook().await?;
    /// assert_eq!(client.settings().await?.webhook, None);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 403 ([`KeyRefused`](crate::KeyRefused)); 400 for a missing
    ///   header or an `X-Time` off by more than 10 minutes.
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`]: the webhook may or may not
    ///   be removed; read [`settings`](Self::settings).
    #[doc(alias = "/personal/corp/webhook")]
    #[doc(alias = "webHookUrl")]
    pub async fn delete_webhook(&self) -> Result<()> {
        self.post_webhook("").await
    }

    async fn post_webhook(&self, url: &str) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            web_hook_url: &'a str,
        }
        let request = ApiRequest::post(WEBHOOK).json(&Body { web_hook_url: url })?;
        self.transport.execute_bytes(request, &self.auth).await?;
        Ok(())
    }

    /// Changes the company's contact e-mail, phone, logo or permissions.
    ///
    /// `POST /personal/corp/update` (new in `v261113`).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1update/post).
    /// The name has its own call, [`rename`](Self::rename); the key cannot be changed
    /// (a new key needs a new application, and every client must give access again).
    /// Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: nothing to change, an empty permission set, or a
    ///   logo that breaks the spec's limits; nothing is sent. [`CompanyUpdate`] says
    ///   what is checked and why.
    /// - [`Error::Api`]: 400 for an invalid field, an e-mail another application uses,
    ///   or a company not `Approved` or with its key switched off; 403
    ///   ([`KeyRefused`](crate::KeyRefused)); 429.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/update")]
    pub async fn update(&self, update: &CompanyUpdate) -> Result<CompanyInfo> {
        update.check()?;
        let request = ApiRequest::post(UPDATE).json(&update.body())?;
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Asks to rename the company. The name is in the agreement, so the owner signs a
    /// new one in the monobank app, then the bank's operator reviews it; until then the
    /// old name stays. Follow it in [`Settings::rename_request`].
    ///
    /// `POST /personal/corp/rename` with `{"name": name}` (new in `v261113`).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1rename/post).
    /// Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `name` is empty or longer than 200 characters;
    ///   nothing is sent.
    /// - [`Error::Api`]: 400 for a name that is the current one or taken, a rename
    ///   already open, or renaming not available (another client signed the
    ///   agreement); 403 ([`KeyRefused`](crate::KeyRefused)); 429.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/rename")]
    pub async fn rename(&self, name: &str) -> Result<CompanyInfo> {
        check::text(name, "the company name", 200, true)?;
        #[derive(Serialize)]
        struct Body<'a> {
            name: &'a str,
        }
        let request = ApiRequest::post(RENAME).json(&Body { name })?;
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Cancels the open rename request, while it waits for the signature or the
    /// operator.
    ///
    /// `POST /personal/corp/rename/cancel` (new in `v261113`).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1rename~1cancel/post).
    /// A request whose document is still being made cannot be cancelled: the bank says
    /// to try again a second later. Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 400 when there is no rename request to cancel; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/rename/cancel")]
    pub async fn cancel_rename(&self) -> Result<CompanyInfo> {
        let request = ApiRequest::post(RENAME_CANCEL);
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Revokes a client's access: calls with its request id stop working, and its
    /// webhook events stop. Only an access in force, given to this company. The list
    /// of accesses is only in the cabinet.
    ///
    /// `POST /personal/corp/grants/revoke` with `{"requestId": id}` (new in
    /// `v261113`). [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1grants~1revoke/post).
    /// Not repeated: after a failure, a repeat would answer `grant is not active` if
    /// the first one worked.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `request_id` is empty; nothing is sent.
    /// - [`Error::Api`]: 400 `grant not found` or `grant is not active`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)); 429.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/grants/revoke")]
    pub async fn revoke_grant(&self, request_id: &RequestId) -> Result<GrantRevoked> {
        check_request_id(request_id)?;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            request_id: &'a str,
        }
        let request = ApiRequest::post(GRANTS_REVOKE).json(&Body {
            request_id: request_id.as_str(),
        })?;
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    // ---- Access -----------------------------------------------------------------

    /// Asks a client for access to their data: returns the link the client opens to
    /// confirm in the monobank app, and the request's id.
    ///
    /// `POST /personal/auth/request`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1auth~1request/post).
    ///
    /// Headers: `X-Permissions` with the permissions asked for (signed with the
    /// request; none means all of the company's), `X-Callback`, `X-Use-Deeplink`; body
    /// `{"sendIds": [...]}` with permission `j`, else none. A request not confirmed
    /// within 24 hours is deleted; a confirmed access lasts 90 days. Permissions are
    /// fixed per request: for more, ask again. Confirming a new request with the same
    /// permissions closes the old one (401 `X-Request-Id rejected`). Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: see [`AccessRequest`]'s checks; nothing is sent.
    /// - [`Error::InsecureUrl`]: the callback is plain `http` to another machine.
    /// - [`Error::Api`]: 400 for permissions outside the company's, repeated, `i` with
    ///   others, `j` without `sendIds` or the reverse, unknown jars or jars of several
    ///   people; 403 ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/request")]
    #[doc(alias = "X-Permissions")]
    #[doc(alias = "X-Callback")]
    pub async fn request_access(&self, access: &AccessRequest) -> Result<AccessRequestCreated> {
        access.check()?;
        let mut request = ApiRequest::post(AUTH_REQUEST);
        if let Some(permissions) = &access.permissions {
            request = request.try_header(X_PERMISSIONS, &permissions.to_string())?;
        }
        if let Some(callback) = &access.callback {
            request = request.try_header("x-callback", callback)?;
        }
        if let Some(use_deeplink) = access.use_deeplink {
            request = request.try_header(
                "x-use-deeplink",
                if use_deeplink { "true" } else { "false" },
            )?;
        }
        if let Some(body) = access.body() {
            request = request.json(&body)?;
        }
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Whether the client confirmed an access request.
    ///
    /// `GET /personal/auth/request` with `X-Request-Id`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1auth~1request/get).
    ///
    /// HTTP 401 `X-Request-Id unauthorized` (and `Request is unauthorized yet`, the
    /// text go-monobank-sdk documents from an earlier spec) is
    /// [`AuthStatus::Pending`], not an error; every other 401 is an error, read with
    /// [`AccessDenied`](crate::AccessDenied). The bank sends no notice when the client
    /// declines: polling this is how you learn it. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 401 `X-Request-Id rejected`, `expired`, `access period
    ///   expired` ([`AccessDenied`](crate::AccessDenied)): ask again with a new request;
    ///   404 `Request not found` (not confirmed within 24 hours, so deleted); 400 when
    ///   the request belongs to another key; 403 ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::InvalidRequest`]: `request_id` is empty or not a valid header.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/request")]
    #[doc(alias = "RequestStatus")]
    pub async fn access_status(&self, request_id: &RequestId) -> Result<AuthStatus> {
        let request = with_request_id(ApiRequest::get(AUTH_REQUEST), request_id)?;
        match self.transport.execute::<Grant>(request, &self.auth).await {
            Ok(response) => Ok(AuthStatus::Granted(response.body)),
            Err(Error::Api(error)) if is_pending(&error) => Ok(AuthStatus::Pending),
            Err(error) => Err(error),
        }
    }

    // ---- Client data ------------------------------------------------------------

    /// The client of an access: name, accounts, jars, as far as the permissions allow.
    ///
    /// `GET /personal/client-info` with `X-Request-Id`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1client-info/get).
    /// No rate limit is documented. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 401 when the access is not (or no longer) granted
    ///   ([`AccessDenied`](crate::AccessDenied)); 404 `Request not found`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::InvalidRequest`]: `request_id` is empty or not a valid header.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    ///
    /// For an access with the special permissions `d` (monoID) or `c` (Checkbox) the
    /// spec says the bank answers in a format it does not describe, so the call may
    /// fail with [`Error::Decode`].
    #[doc(alias = "/personal/client-info")]
    #[doc(alias = "UserInfo")]
    pub async fn client_info(&self, request_id: &RequestId) -> Result<ClientInfo> {
        let request = with_request_id(ApiRequest::get(CLIENT_INFO), request_id)?;
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// A client's transactions on an account or jar from `from` to `to`, at most 31 days
    /// and 1 hour (2 682 000 s), as one call returns them. For longer periods, or more
    /// than 500 rows, use [`statement_stream`](Self::statement_stream).
    ///
    /// `GET /personal/statement/{account}/{from}/{to}` with `X-Request-Id`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
    ///
    /// - `account`: an id of [`ClientInfo::accounts`] or [`ClientInfo::jars`], or
    ///   `"0"`, the client's default hryvnia account.
    /// - `from`, `to`: both included, in whole seconds. `to = None` leaves `{to}` out,
    ///   which the bank reads as now.
    ///
    /// At most 500 rows, no pagination. Needs `s`, `f` or `j` for the kind of account.
    /// No rate limit is documented. The account id is the limiter key. Repeated after
    /// a temporary failure.
    ///
    /// The client's rate limiter sees only the account as the key of this call, so
    /// `"0"` (the default account) of different accesses shares one `per_key` bucket.
    /// To space accesses apart, give each its own [`Client`] with its own limiter.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `to` (with `None`, this machine's clock) is not
    ///   after `from` or more than 2 682 000 s after it, or `request_id` is empty or has
    ///   spaces at its ends; nothing is sent.
    /// - [`Error::Api`]: 400 `invalid 'account'`, `Value 'from' must be before current
    ///   time`, `Value field 'to' out of bounds` (before the account was opened); 401
    ///   ([`AccessDenied`](crate::AccessDenied), including `Permission denied` for a
    ///   kind of account the access does not cover); 404; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
    pub async fn statement(
        &self,
        request_id: &RequestId,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> Result<Vec<StatementItem>> {
        let from = from.as_second();
        check_window(
            from,
            to.map(Timestamp::as_second),
            Timestamp::now().as_second(),
        )?;
        let Some(to) = to else {
            let request = ApiRequest::get(STATEMENT_TO_NOW)
                .param("account", account.as_str())
                .param("from", from.to_string())
                .limiter_key(account.as_str());
            let request = with_request_id(request, request_id)?;
            return Ok(self.transport.execute(request, &self.auth).await?.body);
        };
        self.statement_window(request_id, account, from, to.as_second())
            .await
    }

    async fn statement_window(
        &self,
        request_id: &RequestId,
        account: &AccountId,
        from: i64,
        to: i64,
    ) -> Result<Vec<StatementItem>> {
        let request = ApiRequest::get(STATEMENT)
            .param("account", account.as_str())
            .param("from", from.to_string())
            .param("to", to.to_string())
            .limiter_key(account.as_str());
        let request = with_request_id(request, request_id)?;
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Every transaction of a client's account or jar from `from` to `to`, over any
    /// period, one at a time, newest first.
    ///
    /// Calls `GET /personal/statement/{account}/{from}/{to}` (see
    /// [`statement`](Self::statement)) as often as needed, the way the personal API's
    /// stream does: windows of at most 31 days, the newest first; when an answer is
    /// full (500 rows) the window is asked again up to its oldest row, and rows already
    /// given are dropped by id. It relies on the bank keeping the newest rows of a full
    /// answer (observed on the personal API; the spec says to repeat with `to` at the
    /// oldest row's time). The order of rows inside an answer is not relied on.
    ///
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
    ///
    /// No rate limit is documented for this API, so the calls are not spaced unless the
    /// client was built with [`statement_pacing`](ClientBuilder::statement_pacing); the
    /// client's rate limiter applies. `to = None` means the moment the stream is first
    /// polled. A `to` more than an hour after that moment is cut to that hour: the walk
    /// starts at `to`, and the bank refuses a window that starts in the future (400
    /// `Value 'from' must be before current time`). If this machine's clock is behind
    /// by more than the hour, newer rows are left out without an error. Nothing is
    /// fetched until it is polled, and dropping it stops it.
    ///
    /// # Errors
    ///
    /// An error is the stream's last item; the rows before it are correct.
    ///
    /// - [`Error::InvalidRequest`]: `to` is before `from`, or `from` is after the end of
    ///   the walk (`to`, now with `to = None`, at most an hour after now).
    /// - [`Error::PageOverflow`]: 500 or more rows share one second, so some rows of
    ///   that second may be missing.
    /// - The errors of [`statement`](Self::statement), from any of its calls.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    /// use jiff::{SignedDuration, Timestamp};
    /// use monobank_corporate::{AccountId, Client, RequestId};
    ///
    /// # async fn run(client: Client, id: RequestId) -> Result<(), Box<dyn std::error::Error>> {
    /// let from = Timestamp::now() - SignedDuration::from_hours(90 * 24);
    /// let rows = client.statement_stream(&id, &AccountId::default_account(), from, None);
    /// let mut rows = std::pin::pin!(rows);
    /// while let Some(row) = rows.try_next().await? {
    ///     println!("{} {}", row.time, row.operation_amount());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
    pub fn statement_stream(
        &self,
        request_id: &RequestId,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> impl Stream<Item = Result<StatementItem>> + Send + 'static {
        let client = self.clone();
        let request_id = request_id.clone();
        let account = account.clone();
        statement_rows(
            from.as_second(),
            to.map(Timestamp::as_second),
            self.statement_pacing,
            move |from, to| {
                let client = client.clone();
                let request_id = request_id.clone();
                let account = account.clone();
                async move {
                    client
                        .statement_window(&request_id, &account, from, to)
                        .await
                }
            },
        )
    }

    // ---- monoКЕП ----------------------------------------------------------------

    /// Asks a client to sign 1 to 10 documents with monoКЕП: returns the deeplink the
    /// client opens in the monobank app. The request lives 3 days.
    ///
    /// `POST /personal/signature/create`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-monoKEP/paths/~1personal~1signature~1create/post).
    /// See [`signature`](crate::signature) for the flow. Not repeated: a second request
    /// for the same document may make signing fail.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`], [`Error::InsecureUrl`]: see
    ///   [`SignatureRequest`]'s checks; nothing is sent.
    /// - [`Error::Api`]: 400 `invalid hashType`, `invalid document type`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)). The spec names a `signingPermission` field
    ///   only in an example of a 400, without a schema, and the SDK does not send it.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/signature/create")]
    #[doc(alias = "KepSignRequest")]
    pub async fn create_signature(&self, request: &SignatureRequest) -> Result<SignatureCreated> {
        request.check()?;
        let request = ApiRequest::post(SIGNATURE_CREATE).json(request)?;
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// The state of a signing request this company made, with the signers and their
    /// signatures once signed.
    ///
    /// `GET /personal/signature/status?requestId=...` (the query is not signed).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-monoKEP/paths/~1personal~1signature~1status/get).
    /// Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `request_id` is empty; nothing is sent.
    /// - [`Error::Api`]: 404 for an unknown request; 400; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/signature/status")]
    #[doc(alias = "KepSignStatus")]
    pub async fn signature_status(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<SignatureStatus> {
        non_empty(request_id.as_str(), "the signing request id")?;
        let request = ApiRequest::get(SIGNATURE_STATUS).query("requestId", request_id.as_str());
        Ok(self.transport.execute(request, &self.auth).await?.body)
    }

    /// Cancels a signing request: its documents become `canceled` and the deeplink
    /// stops working.
    ///
    /// `DELETE /personal/signature/cancel?requestId=...` (the query is not signed).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-monoKEP/paths/~1personal~1signature~1cancel/delete).
    /// Not repeated: the spec does not say what a second cancel answers; read
    /// [`signature_status`](Self::signature_status) after a failure.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `request_id` is empty; nothing is sent.
    /// - [`Error::Api`]: 400 `requestId not filled`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/signature/cancel")]
    pub async fn cancel_signature(&self, request_id: &SignatureRequestId) -> Result<()> {
        non_empty(request_id.as_str(), "the signing request id")?;
        let request = ApiRequest::delete(SIGNATURE_CANCEL).query("requestId", request_id.as_str());
        self.transport.execute_bytes(request, &self.auth).await?;
        Ok(())
    }
}

/// Adds `X-Request-Id`, which the signature then covers.
fn with_request_id(request: ApiRequest, request_id: &RequestId) -> Result<ApiRequest> {
    check_request_id(request_id)?;
    request.try_header(X_REQUEST_ID, request_id.as_str())
}

/// Refuses an id the bank would read differently from what is signed: the server
/// trims spaces around a header value, so `" rid "` would be signed with them and
/// refused (403), and control characters are not valid in a header at all.
fn check_request_id(request_id: &RequestId) -> Result<()> {
    let id = request_id.as_str();
    non_empty(id, "the request id")?;
    if id.trim() != id || id.chars().any(char::is_control) {
        return Err(invalid(
            "the request id has spaces at its ends or control characters",
        ));
    }
    Ok(())
}

fn non_empty(value: &str, what: &'static str) -> Result<()> {
    if value.is_empty() {
        return Err(invalid(format!("{what} is empty")));
    }
    Ok(())
}

/// Decodes a `POST` answer the way the transport does, for a call that had to look at
/// the headers too.
fn decode<T: serde::de::DeserializeOwned>(
    route: &'static str,
    status: StatusCode,
    body: &[u8],
) -> Result<T> {
    serde_json::from_slice(body).map_err(|source| {
        Error::Decode(DecodeError::new(Method::POST, route, status, source, body))
    })
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
/// `http` to another machine. `Debug` shows only the key's id.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    key: CorporateKey,
    statement_pacing: Duration,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(transport);

    /// How long [`Client::statement_stream`] waits between its own calls (default
    /// none: this API documents no rate limit).
    pub fn statement_pacing(mut self, pacing: Duration) -> Self {
        self.statement_pacing = pacing;
        self
    }

    /// Makes the client. Its HTTP client is built on the first call, or here with
    /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or
    ///   `https` URL, or has a path (`https://proxy.example/mono`: a proxy must serve
    ///   the API at the root of its host, because the signature covers the path), a
    ///   user name, password, query or fragment.
    /// - [`Error::InsecureUrl`] if the base URL is plain `http` to a host other than
    ///   this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`] if the application name given to
    ///   [`user_agent`](Self::user_agent) is empty or has anything but visible ASCII and
    ///   spaces.
    pub fn build(self) -> Result<Client> {
        let transport = self.transport.build()?;
        // The signature covers the API's path (`/personal/...`). Behind a prefix the
        // path sent is another one, and whether the bank would see it with or without
        // the prefix depends on the proxy, so a prefix is refused rather than guessed.
        if transport
            .base_url()
            .is_some_and(|url| !matches!(url.path(), "" | "/"))
        {
            return Err(invalid(
                "the base URL of the providers API must have no path: requests are signed \
                 over the API's own path",
            ));
        }
        Ok(Client::from_parts(
            transport,
            self.key,
            self.statement_pacing,
        ))
    }
}
