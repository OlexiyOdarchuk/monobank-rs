//! The endpoints of the providers API, written once: the pure forms (gathered in
//! [`calls`](crate::calls)) and the methods of the async and blocking clients that run
//! them. The calls that need the company's key (registration) or a clock (a statement
//! to now) and the statement walk are written by hand below the list.

use monobank_core::__private::AnyJson;
use monobank_core::{
    Answer, ApiError, ApiRequest, Call, DecodeError, Error, Method, Object as OnlyObject, Result,
    RetryClass, RowError, Rows, StatusCode, decode_json, read_json,
};
use monobank_personal::__private::{STATEMENT_ROWS, StatementWalk, check_window};
use monobank_personal::{AccountId, StatementItem};
use serde::Serialize;

use crate::access::{AccessEnd, AccessRequest, AccessRequestCreated, AuthStatus, Grant, RequestId};
use crate::auth::{X_PERMISSIONS, X_REQUEST_ID};
#[cfg(feature = "blocking")]
use crate::blocking;
use crate::check::{self, invalid};
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::client_info::{ClientInfo, MonoIdInfo};
use crate::company::{
    CompanyInfo, CompanyUpdate, GrantRevoked, PubkeyBody, Registration, RegistrationState,
    RegistrationStatus, RenameStatus, Settings, StatusOnly,
};
use crate::errors::is_pending;
use crate::grants::GRANT_ROWS;
use crate::key::CorporateKey;
use crate::prelude::*;
use crate::signature::{SignatureCreated, SignatureRequest, SignatureRequestId, SignatureStatus};
use crate::{GrantCursor, GrantsPage, Timestamp};

pub(crate) const REGISTRATION: &str = "/personal/auth/registration";
pub(crate) const REGISTRATION_STATUS: &str = "/personal/auth/registration/status";
pub(crate) const REGISTRATION_CANCEL: &str = "/personal/auth/registration/cancel";
const AUTH_REQUEST: &str = "/personal/auth/request";
const CLIENT_INFO: &str = "/personal/client-info";
pub(crate) const STATEMENT: &str = "/personal/statement/{account}/{from}/{to}";
const STATEMENT_TO_NOW: &str = "/personal/statement/{account}/{from}";
const GRANTS: &str = "/personal/corp/grants";
const SETTINGS: &str = "/personal/corp/settings";
const WEBHOOK: &str = "/personal/corp/webhook";
const GRANTS_REVOKE: &str = "/personal/corp/grants/revoke";
const RENAME: &str = "/personal/corp/rename";
const RENAME_CANCEL: &str = "/personal/corp/rename/cancel";
const UPDATE: &str = "/personal/corp/update";
const SIGNATURE_CREATE: &str = "/personal/signature/create";
const SIGNATURE_STATUS: &str = "/personal/signature/status";
const SIGNATURE_CANCEL: &str = "/personal/signature/cancel";

// `client_info` and `mono_id` share an endpoint, and an access with both kinds of
// permission gets fields of both answers: each call's report of undocumented fields
// takes the other's as known. `webHookUrl` is in the spec for both and read by neither.
const NOT_IN_CLIENT_INFO: [&str; 14] = [
    "addressOfBirth",
    "addressOfRegistration",
    "birthDay",
    "documentType",
    "email",
    "fName",
    "gender",
    "inn",
    "lName",
    "mName",
    "passportNumber",
    "passportSeries",
    "phoneNumber",
    "webHookUrl",
];
const NOT_IN_MONO_ID_INFO: [&str; 7] = [
    "accounts",
    "isAdult",
    "jars",
    "managedClients",
    "name",
    "permissions",
    "webHookUrl",
];

monobank_core::endpoints! {
    /// The pure forms of the clients' endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod endpoint_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;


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
    pub fn settings(&self) -> Settings {
        ApiRequest::get(SETTINGS)
    }

    /// Lists the company's active grants, newest first.
    ///
    /// `GET /personal/corp/grants`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1grants/get).
    /// One page. For all of them use the clients' `grants_stream` (blocking:
    /// `grants_iter`), which also stops if the bank repeats a cursor; by hand, omit the
    /// cursor on the first call, then pass the previous page's `next_cursor` until it
    /// is `None`. The default limit is 100.
    ///
    /// The bank allows 10 requests a minute per key (`X-Key-Id`) and counts invalid
    /// ones too. Repeated after a temporary failure; each repeat counts towards the 10.
    /// The signature covers the time and path without the query.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] for a limit outside 1..=100 or a blank cursor.
    /// - [`Error::Api`] for 400, 403, 404 or 429.
    /// - [`Error::Decode`]: an answer without `grants`, or with a row that cannot be
    ///   read; [`DecodeError::row`](crate::DecodeError::row) says which, and the walk gives
    ///   the other rows.
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/grants")]
    pub fn grants(&self, limit: Option<u8>, cursor: Option<&GrantCursor>) -> GrantsPage {
        let request = grants_request(limit, cursor)?;
        let page: Call<OnlyObject<GrantsPage>> = Call::json(request).naming_rows(GRANT_ROWS);
        page.map(|OnlyObject(page)| page)
            .with_model_on::<GrantsPage>(StatusCode::OK)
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
    /// fragment; a query is allowed. It is sent as written, so spaces, line breaks,
    /// backslashes and `https:host` are refused too. To remove the webhook, use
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
    pub fn set_webhook(&self, url: &str) -> () {
        check::url(url, "the webhook URL")?;
        webhook(url)?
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
    /// ```
    /// use monobank_corporate::calls;
    ///
    /// # fn main() -> monobank_corporate::Result<()> {
    /// let call = calls::delete_webhook()?;
    /// assert_eq!(call.request().path()?, "/personal/corp/webhook");
    /// assert_eq!(call.request().body_bytes(), Some(&br#"{"webHookUrl":""}"#[..]));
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
    pub fn delete_webhook(&self) -> () {
        webhook("")?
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
    /// - [`Error::Decode`]: the answer shows nothing of the company. As after the next two,
    ///   the change may have been made: read [`settings`](Self::settings).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/update")]
    pub fn update(&self, update: &CompanyUpdate) -> CompanyInfo {
        update.check()?;
        let request = ApiRequest::post(UPDATE).json(&update.body())?;
        Call::new(request, read_update).with_model_on::<CompanyInfo>(StatusCode::OK)
    }

    /// Asks to rename the company. The name is in the agreement, so the owner signs a
    /// new one in the monobank app, then the bank's operator reviews it; until then the
    /// old name stays. Follow it in [`Settings::rename_request`].
    ///
    /// `POST /personal/corp/rename` with `{"name": name}` (new in `v261113`).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1rename/post).
    /// Not repeated.
    ///
    /// `Ok` always has [`CompanyInfo::rename_request`](crate::CompanyInfo::rename_request)
    /// for `name` with a status: normally [`WaitSign`](crate::RenameStatus::WaitSign) or
    /// [`Review`](crate::RenameStatus::Review), never a documented one of a refused request,
    /// whatever its letter case. A status the SDK does not know is
    /// [`Unknown`](crate::RenameStatus::Unknown), and may be a refusal.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `name` is empty or longer than 200 characters;
    ///   nothing is sent.
    /// - [`Error::Api`]: 400 for a name that is the current one or taken, a rename
    ///   already open, or renaming not available (another client signed the
    ///   agreement); 403 ([`KeyRefused`](crate::KeyRefused)); 429.
    /// - [`Error::Decode`]: the answer does not show an open rename request, as the spec says
    ///   it does. If the request it shows is declined, not signed, cancelled, expired or
    ///   failed, the error's text says so, and
    ///   [`Settings::rename_request`](crate::Settings::rename_request) may have the cause.
    ///   If it shows none, one without a status or one for another name, the request may
    ///   have been made: read
    ///   [`settings`](Self::settings).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`]: it may have been made too.
    #[doc(alias = "/personal/corp/rename")]
    pub fn rename(&self, name: &str) -> CompanyInfo {
        check::text(name, "the company name", 200, true)?;
        #[derive(Serialize)]
        struct Body<'a> {
            name: &'a str,
        }
        let request = ApiRequest::post(RENAME).json(&Body { name })?;
        let name = name.to_owned();
        Call::new(request, move |answer: &Answer<'_>| read_rename(answer, &name)).with_model_on::<CompanyInfo>(StatusCode::OK)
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
    /// - [`Error::Decode`]: the answer does not show the request as
    ///   [`Canceled`](crate::RenameStatus::Canceled). As after the next two, it may be
    ///   cancelled: read [`settings`](Self::settings).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/rename/cancel")]
    pub fn cancel_rename(&self) -> CompanyInfo {
        Call::new(ApiRequest::post(RENAME_CANCEL), read_rename_cancelled)
            .with_model_on::<CompanyInfo>(StatusCode::OK)
    }

    /// Revokes a client's access: calls with its request id stop working, and its
    /// webhook events stop. Only an access in force, given to this company.
    /// [`grants`](crate::LinkClient::grants) lists them, but gives only a mask of each
    /// request id: revoking needs the id you stored.
    ///
    /// `POST /personal/corp/grants/revoke` with `{"requestId": id}` (new in
    /// `v261113`). [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1grants~1revoke/post).
    /// Not repeated: after a failure, a repeat would answer `grant is not active` if
    /// the first one worked.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `request_id` is empty or blank; nothing is sent.
    /// - [`Error::Api`]: 400 `grant not found` or `grant is not active`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)); 429.
    /// - [`Error::Decode`]: the answer does not name this access. As after the next two, the
    ///   access may be revoked: ask [`access_status`](Self::access_status).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/corp/grants/revoke")]
    pub fn revoke_grant(&self, request_id: &RequestId) -> GrantRevoked {
        check_request_id(request_id)?;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            request_id: &'a str,
        }
        let request = ApiRequest::post(GRANTS_REVOKE).json(&Body {
            request_id: request_id.as_str(),
        })?;
        let id = request_id.clone();
        Call::new(request, move |answer| read_revoked(answer, &id))
            .with_model_on::<GrantRevoked>(StatusCode::OK)
    }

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
    ///   people; 403 ([`KeyRefused`](crate::KeyRefused)). A 200 with an `errCode` is this
    ///   error too: the request may exist, and its `tokenRequestId`, if the bank sent it,
    ///   is only in [`ApiError::body`](crate::ApiError::body), as it opens the access.
    /// - [`Error::ResponseTooLarge`]: an answer past 64 KiB, a 401 too (it is read as
    ///   an expected status, to tell the pending one from the others).
    /// - [`Error::Transport`], [`Error::Decode`]. A decode error, a blank
    ///   `tokenRequestId` or `acceptUrl` included, may come after the bank made the
    ///   request.
    #[doc(alias = "/personal/auth/request")]
    #[doc(alias = "X-Permissions")]
    #[doc(alias = "X-Callback")]
    pub fn request_access(&self, access: &AccessRequest) -> AccessRequestCreated {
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
        request
    }

    /// Whether the client confirmed an access request.
    ///
    /// `GET /personal/auth/request` with `X-Request-Id`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1auth~1request/get).
    ///
    /// HTTP 401 `X-Request-Id unauthorized` (and `Request is unauthorized yet`, the
    /// text go-monobank-sdk documents from an earlier spec), whatever its case and its
    /// outer or repeated spaces, is [`AuthStatus::Pending`], not an error; every other
    /// 401 is an error, read with [`AccessDenied`](crate::AccessDenied). A 200 is an
    /// object with the end, which may have passed (compare it with the current time), or
    /// `{}` for an access without an end; any other body, and an access status whose fields
    /// can't be read, is [`Error::Decode`]. The bank sends no notice when the client
    /// declines: polling this is how you learn it. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 401 `X-Request-Id rejected`, `expired`, `access period
    ///   expired` ([`AccessDenied`](crate::AccessDenied)): ask again with a new request;
    ///   404 `Request not found` (not confirmed within 24 hours, so deleted); 400 when
    ///   the request belongs to another key; 403 ([`KeyRefused`](crate::KeyRefused)); a
    ///   200 with an `errCode` or an `errorDescription`.
    /// - [`Error::InvalidRequest`]: `request_id` is empty or not a valid header.
    /// - [`Error::ResponseTooLarge`]: an answer past 64 KiB, a 401 too (it is read as
    ///   an expected status, to tell the pending one from the others).
    /// - [`Error::Transport`], [`Error::Decode`].
    #[doc(alias = "/personal/auth/request")]
    #[doc(alias = "RequestStatus")]
    pub fn access_status(&self, request_id: &RequestId) -> AuthStatus {
        // The pending answer is a 401 with a known text: expected, so the parse step
        // tells it from the other 401s, which stay errors. An expected status is read up
        // to `max_body`; an answer of two fields and an error text needs far less than
        // the default, and a 401 should not be read as far as a statement.
        let request = with_request_id(ApiRequest::get(AUTH_REQUEST), request_id)?
            .expect(&[StatusCode::OK, StatusCode::UNAUTHORIZED])
            .max_body(64 * 1024);
        // The 200 is the grant: name it so the async client reports what the model
        // does not read, as for every JSON answer (a 401 is not checked against it).
        Call::new_at(request, read_access_status).with_model_on::<Grant>(StatusCode::OK)
    }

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
    /// - [`Error::MissingData`]: the answer is a monoID one (identity fields, and no
    ///   `permissions`, name, accounts or jars): the access has permission `d` alone.
    ///   Read it with [`mono_id`](crate::LinkClient::mono_id).
    /// - [`Error::InvalidRequest`]: `request_id` is empty or not a valid header.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    ///
    /// For permission `d` use [`mono_id`](crate::LinkClient::mono_id) to read identity data.
    /// Permission `c` (Checkbox) has an undocumented response format.
    #[doc(alias = "/personal/client-info")]
    #[doc(alias = "UserInfo")]
    pub fn client_info(&self, request_id: &RequestId) -> ClientInfo {
        let request = with_request_id(ApiRequest::get(CLIENT_INFO), request_id)?;
        Call::new(request, read_client_info)
            .with_model_on::<ClientInfo>(StatusCode::OK)
            .with_known_fields(&NOT_IN_CLIENT_INFO)
    }

    /// Reads identity data for an access with permission `d` (monoID).
    ///
    /// `GET /personal/client-info` with `X-Request-Id`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1client-info/get).
    /// The bank omits ordinary account data for this permission.
    /// Keep the returned identity data out of logs, including serialized JSON.
    ///
    /// Repeated after a temporary failure. The bank answers HTTP 500 for a client
    /// without a registered address, which looks like one: the default
    /// [`RetryPolicy`](monobank_core::RetryPolicy) repeats it before the error comes.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`] for a missing registered address (500), refused access
    ///   or key (401 or 403), or an unknown request (404).
    /// - [`Error::MissingData`] when the answer has no identity field: the grant has no
    ///   monoID permission. Read it with [`client_info`](crate::LinkClient::client_info).
    /// - [`Error::InvalidRequest`] for an empty or invalid request ID.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/client-info")]
    pub fn mono_id(&self, request_id: &RequestId) -> MonoIdInfo {
        Call::<MonoIdInfo>::json(with_request_id(ApiRequest::get(CLIENT_INFO), request_id)?)
            .with_known_fields(&NOT_IN_MONO_ID_INFO)
            .and_then(MonoIdInfo::with_identity)
    }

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
    ///   A 200 with an `errCode` is this error too: the request may exist, and its
    ///   `requestId`, if the bank sent it, is only in
    ///   [`ApiError::body`](crate::ApiError::body).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`]. A decode
    ///   error, a blank `requestId` or `deeplink` included, may come after the bank made
    ///   the request.
    #[doc(alias = "/personal/signature/create")]
    #[doc(alias = "KepSignRequest")]
    pub fn create_signature(&self, request: &SignatureRequest) -> SignatureCreated {
        request.check()?;
        ApiRequest::post(SIGNATURE_CREATE).json(request)?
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
    /// - [`Error::InvalidRequest`]: `request_id` is empty, or has spaces at its ends or
    ///   control characters; nothing is sent.
    /// - [`Error::Api`]: 404 for an unknown request; 400; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Decode`], also for an answer with another `requestId`.
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/signature/status")]
    #[doc(alias = "KepSignStatus")]
    pub fn signature_status(&self, request_id: &SignatureRequestId) -> SignatureStatus {
        check_id(request_id.as_str(), "the signing request id")?;
        let request = ApiRequest::get(SIGNATURE_STATUS).query("requestId", request_id.as_str());
        let id = request_id.clone();
        Call::new(request, move |answer| read_signature_status(answer, &id))
            .with_model_on::<SignatureStatus>(StatusCode::OK)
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
    /// - [`Error::InvalidRequest`]: `request_id` is empty, or has spaces at its ends or
    ///   control characters; nothing is sent.
    /// - [`Error::Api`]: 400 `requestId not filled`; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/signature/cancel")]
    pub fn cancel_signature(&self, request_id: &SignatureRequestId) -> () {
        check_id(request_id.as_str(), "the signing request id")?;
        let request = ApiRequest::delete(SIGNATURE_CANCEL).query("requestId", request_id.as_str());
        Call::empty(request)
    }
}

/// `GET /personal/corp/grants` with its query, checked.
fn grants_request(limit: Option<u8>, cursor: Option<&GrantCursor>) -> Result<ApiRequest> {
    if limit.is_some_and(|n| !(1..=100).contains(&n)) {
        return Err(invalid("grant limit must be between 1 and 100"));
    }
    if let Some(value) = cursor {
        non_empty(value.as_str(), "grant cursor")?;
    }
    Ok(ApiRequest::get(GRANTS)
        .query_opt("limit", limit.map(|n| n.to_string()))
        .query_opt("cursor", cursor.map(GrantCursor::as_str)))
}

/// A struct also reads from a list, field by field: an answer whose fields may all be
/// missing, such as `[]`, would read as an empty one.
fn require_object(method: Method, route: &'static str, answer: &Answer<'_>) -> Result<Object> {
    decode_json(method, route, answer)
}

type Object = serde_json::Map<String, serde_json::Value>;

/// The error of an answer that can be read and does not show what the call is for.
fn unusable(
    method: Method,
    route: &'static str,
    answer: &Answer<'_>,
    why: &'static str,
) -> DecodeError {
    let why = serde::de::Error::custom(why);
    DecodeError::new(method, route, answer.status(), why, answer.body())
}

/// The answer of `POST /personal/corp/grants/revoke` about the access `id`.
fn read_revoked(answer: &Answer<'_>, id: &RequestId) -> Result<GrantRevoked> {
    require_object(Method::POST, GRANTS_REVOKE, answer)?;
    let revoked: GrantRevoked = decode_json(Method::POST, GRANTS_REVOKE, answer)?;
    if revoked.request_id != *id {
        let why = "the answer is of another access";
        return Err(unusable(Method::POST, GRANTS_REVOKE, answer, why).into());
    }
    Ok(revoked)
}

/// The answer of `POST /personal/corp/update`: the company, so at least one field of the
/// spec's `ProviderInfo` that says something.
fn read_update(answer: &Answer<'_>) -> Result<CompanyInfo> {
    let fields = require_object(Method::POST, UPDATE, answer)?;
    let info: CompanyInfo = decode_json(Method::POST, UPDATE, answer)?;
    // A struct also reads from a list.
    let object = |name| fields.get(name).is_some_and(serde_json::Value::is_object);
    let shown = info.status.is_some()
        || info.description.is_some()
        || info.contact_person.is_some()
        || info.phone.is_some()
        || info.email.is_some()
        || info.can_rename.is_some()
        || info.permissions_pending.is_some()
        || info.permissions_whitelist.is_some()
        || object("permissionRequest")
        || object("renameRequest");
    if !shown {
        let why = "the answer shows nothing of the company";
        return Err(unusable(Method::POST, UPDATE, answer, why).into());
    }
    Ok(info)
}

/// The company and the state of its rename request, which the answer must have.
fn read_rename_request(
    route: &'static str,
    answer: &Answer<'_>,
) -> Result<(CompanyInfo, RenameStatus)> {
    let fields = require_object(Method::POST, route, answer)?;
    let info: CompanyInfo = decode_json(Method::POST, route, answer)?;
    let status = info
        .rename_request
        .as_ref()
        // A struct also reads from a list.
        .filter(|_| {
            fields
                .get("renameRequest")
                .is_some_and(serde_json::Value::is_object)
        })
        .and_then(|request| request.status.clone())
        .filter(|status| !monobank_core::is_blank(status.as_str()));
    match status {
        Some(status) => Ok((info, status)),
        None => {
            let why = "the answer shows no rename request with a status";
            Err(unusable(Method::POST, route, answer, why).into())
        }
    }
}

/// `status` as the spec writes it, whatever the letter case it came in.
fn rename_state(status: RenameStatus) -> RenameStatus {
    [
        RenameStatus::WaitSign,
        RenameStatus::Review,
        RenameStatus::SignRejected,
        RenameStatus::Approved,
        RenameStatus::Declined,
        RenameStatus::Canceled,
        RenameStatus::Expired,
        RenameStatus::Failed,
    ]
    .into_iter()
    .find(|known| known.as_str().eq_ignore_ascii_case(status.as_str().trim()))
    .unwrap_or(status)
}

/// The answer of `POST /personal/corp/rename` to `name`: the company "із відкритим запитом
/// renameRequest" (with an open one). One that is over without a new name is an error, and
/// so is one for another name: the field holds the last request, which may be an old one.
fn read_rename(answer: &Answer<'_>, name: &str) -> Result<CompanyInfo> {
    let (info, status) = read_rename_request(RENAME, answer)?;
    let same = info.rename_request.as_ref().is_some_and(|request| {
        // Spaces the bank may tidy up are not another name.
        request.name.split_whitespace().eq(name.split_whitespace())
    });
    if !same {
        let why = "the answer does not show a rename request for the name asked for";
        return Err(unusable(Method::POST, RENAME, answer, why).into());
    }
    let note = match rename_state(status) {
        RenameStatus::Declined => "the bank declined the rename request",
        RenameStatus::SignRejected => "the owner declined to sign the rename request",
        RenameStatus::Canceled => "the rename request is cancelled",
        RenameStatus::Expired => "the rename request expired without a signature",
        RenameStatus::Failed => "the rename request failed",
        _ => return Ok(info),
    };
    let error = unusable(Method::POST, RENAME, answer, note);
    Err(error.with_note(note).into())
}

/// The answer of `POST /personal/corp/rename/cancel`: "renameRequest.status = canceled".
fn read_rename_cancelled(answer: &Answer<'_>) -> Result<CompanyInfo> {
    let (info, status) = read_rename_request(RENAME_CANCEL, answer)?;
    if rename_state(status) != RenameStatus::Canceled {
        let why = "the answer shows a rename request that is not cancelled";
        return Err(unusable(Method::POST, RENAME_CANCEL, answer, why).into());
    }
    Ok(info)
}

/// The answer of `GET /personal/signature/status` about the request `id`.
fn read_signature_status(answer: &Answer<'_>, id: &SignatureRequestId) -> Result<SignatureStatus> {
    require_object(Method::GET, SIGNATURE_STATUS, answer)?;
    let status: SignatureStatus = decode_json(Method::GET, SIGNATURE_STATUS, answer)?;
    if status.request_id != *id {
        let why = "the answer is of another signing request";
        return Err(unusable(Method::GET, SIGNATURE_STATUS, answer, why).into());
    }
    Ok(status)
}

/// The call of one page in a walk: the same request as `grants`, its rows left for the
/// walk to read one by one.
pub(crate) fn grants_walk_call(
    limit: Option<u8>,
    cursor: Option<&GrantCursor>,
) -> Result<Call<Rows<GrantsPage>>> {
    let request = grants_request(limit, cursor)?;
    let page: Call<Rows<OnlyObject<GrantsPage>>> = Call::json_rows(request, GRANT_ROWS);
    let page = page.map(|rows| rows.map(|OnlyObject(page)| page));
    Ok(page.with_model_on::<GrantsPage>(StatusCode::OK))
}

/// `POST /personal/corp/webhook` with `{"webHookUrl": url}`; the answer's body is not
/// read.
fn webhook(url: &str) -> Result<Call<()>> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a> {
        web_hook_url: &'a str,
    }
    let request = ApiRequest::post(WEBHOOK).json(&Body { web_hook_url: url })?;
    Ok(Call::empty(request))
}

/// The answer to `GET /personal/auth/request`: 200 is the grant, the documented 401
/// texts are [`AuthStatus::Pending`], any other 401 is the error it is.
fn read_access_status(answer: &Answer<'_>, now: Option<Timestamp>) -> Result<AuthStatus> {
    if answer.status() == StatusCode::OK {
        let fields = require_object(Method::GET, AUTH_REQUEST, answer)?;
        let grant: Grant = decode_json(Method::GET, AUTH_REQUEST, answer)?;
        // The spec: `validUntil`, a time, and `prolongStatus`, `waitDecision`; an empty
        // object for an access without an end (here also with a `null` in their place).
        let ends = matches!(grant.valid_until, AccessEnd::At(_));
        let empty = fields.iter().all(|(name, value)| {
            value.is_null() && matches!(name.as_str(), "validUntil" | "prolongStatus")
        });
        if !ends && !empty {
            let why = "an access status whose fields can't be read";
            return Err(unusable(Method::GET, AUTH_REQUEST, answer, why).into());
        }
        return Ok(AuthStatus::Granted(grant));
    }
    let error = ApiError::from_answer(Method::GET, AUTH_REQUEST, AUTH_REQUEST, answer, now);
    if is_pending(&error) {
        Ok(AuthStatus::Pending)
    } else {
        Err(Error::Api(error))
    }
}

/// The answer to `GET /personal/client-info` as a client. With permission `d` alone the
/// bank sends another format (the spec): only the identity fields and `clientId`, which
/// [`ClientInfo`] would read as an empty client.
fn read_client_info(answer: &Answer<'_>) -> Result<ClientInfo> {
    /// The fields the spec marks "monoID only".
    const IDENTITY: [&str; 13] = [
        "addressOfBirth",
        "addressOfRegistration",
        "birthDay",
        "documentType",
        "email",
        "fName",
        "lName",
        "mName",
        "gender",
        "inn",
        "passportNumber",
        "passportSeries",
        "phoneNumber",
    ];
    require_object(Method::GET, CLIENT_INFO, answer)?;
    let info: ClientInfo = decode_json(Method::GET, CLIENT_INFO, answer)?;
    let empty = info.name.is_empty()
        && info.accounts.is_empty()
        && info.jars.is_empty()
        && info.managed_clients.is_empty();
    if !empty {
        return Ok(info);
    }
    let fields = read_json::<AnyJson>(answer.body()).unwrap_or_default();
    if let Some(name) = fields.repeated(&IDENTITY) {
        let error = serde::de::Error::duplicate_field(name);
        let (status, body) = (answer.status(), answer.body());
        return Err(DecodeError::new(Method::GET, CLIENT_INFO, status, error, body).into());
    }
    let has = |name| {
        let value = fields.once(name);
        value.is_some_and(|value| value.plain() != Some(&serde_json::Value::Null))
    };
    if !has("permissions") && IDENTITY.into_iter().any(has) {
        return Err(Error::MissingData(
            "a monoID answer (permission `d`) has no client data: read it with mono_id",
        ));
    }
    Ok(info)
}

// ---- Written by hand: the key, the clock, the walk ---------------------------------

/// Applies to use the API with `key` (its public half goes in `pubkey`): the pure form
/// of `Client::register`, which documents the call.
///
/// `POST /personal/auth/registration`.
/// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration/post).
///
/// Sign it without `X-Key-Id` ([`signature_headers`](crate::calls::signature_headers)
/// leaves it out for this path). An answer with HTTP 200 and status `FAILED` (an
/// application with this key exists already) is returned as an [`ApiError`] with
/// status 200.
///
/// # Errors
///
/// [`Error::InvalidRequest`]: a field breaks the spec's limits (see [`Registration`]);
/// nothing is sent. Reading the answer, a blank `status` is [`Error::Decode`]; the bank
/// may have saved the application.
#[doc(alias = "/personal/auth/registration")]
#[doc(alias = "RegistrationKeyRequest")]
pub fn register(
    registration: &Registration,
    key: &CorporateKey,
) -> Result<Call<RegistrationStatus>> {
    registration.check()?;
    let request = ApiRequest::post(REGISTRATION).json(&registration.body(key.pubkey_field()))?;
    Ok(Call::new_at(request, |answer: &Answer<'_>, now| {
        let status = decode_json::<StatusOnly>(Method::POST, REGISTRATION, answer)?.status;
        if status == RegistrationStatus::Failed {
            // HTTP 200 with a refusal: an error, not a state (go-audit C9).
            return Err(ApiError::from_answer(
                Method::POST,
                REGISTRATION,
                REGISTRATION,
                answer,
                now,
            )
            .into());
        }
        Ok(status)
    })
    // The spec: the application was not saved.
    .with_nothing_done("status", "FAILED")
    .with_model_on::<StatusOnly>(StatusCode::OK))
}

/// The state of the application made with `key`: the pure form of
/// `Client::registration_status`, which documents the call.
///
/// `POST /personal/auth/registration/status` with the key's `pubkey`.
/// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration~1status/post).
/// Signed without `X-Key-Id`; safe to repeat, although it is a `POST`.
///
/// # Errors
///
/// None before sending; the `Result` keeps the shape of the other calls.
#[doc(alias = "/personal/auth/registration/status")]
pub fn registration_status(key: &CorporateKey) -> Result<Call<RegistrationState>> {
    let request = ApiRequest::post(REGISTRATION_STATUS)
        .json(&PubkeyBody {
            pubkey: key.pubkey_field(),
        })?
        // A read: asking twice changes nothing.
        .retry(RetryClass::Safe);
    Ok(Call::json(request))
}

/// Cancels the application made with `key` while it is not decided: the pure form of
/// `Client::cancel_registration`, which documents the call.
///
/// `POST /personal/auth/registration/cancel`.
/// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration~1cancel/post).
/// Signed without `X-Key-Id`. Not safe to repeat.
///
/// # Errors
///
/// None before sending; the `Result` keeps the shape of the other calls.
#[doc(alias = "/personal/auth/registration/cancel")]
pub fn cancel_registration(key: &CorporateKey) -> Result<Call<RegistrationStatus>> {
    let request = ApiRequest::post(REGISTRATION_CANCEL).json(&PubkeyBody {
        pubkey: key.pubkey_field(),
    })?;
    Ok(Call::json(request).map(|answer: StatusOnly| answer.status))
}

/// A client's transactions on an account or jar from `from` to `to`, at most 31 days
/// and 1 hour (2 682 000 s), as one call returns them: the pure form of
/// `Client::statement`, which documents the call.
///
/// `GET /personal/statement/{account}/{from}/{to}` with `X-Request-Id`.
/// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
///
/// `now` stands for the bank's clock: with `to = None` the bank reads `{to}` as now, so
/// the period is checked against it. The rate limiter uses one opaque key for all
/// statement windows of the same access and account.
///
/// # Errors
///
/// [`Error::InvalidRequest`], before anything is sent: `to` (or `now`, with
/// `to = None`) is not after `from` or more than 2 682 000 s after it, or `request_id`
/// is empty or has spaces at its ends.
///
/// ```
/// use monobank_corporate::{AccountId, RequestId, Timestamp, calls};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let now = Timestamp::from_second(1_767_225_600)?;
/// let from = Timestamp::from_second(1_766_000_000)?;
/// let id = RequestId::new("uLkwh3NzFAfEkj7urj5C7AU_");
/// let call = calls::statement(&id, &AccountId::default_account(), from, None, now)?;
/// assert_eq!(call.request().path()?, "/personal/statement/0/1766000000");
/// assert_eq!(
///     call.request().headers().get_str("x-request-id"),
///     Some("uLkwh3NzFAfEkj7urj5C7AU_")
/// );
/// # Ok(())
/// # }
/// ```
#[doc(alias = "/personal/statement/{account}/{from}/{to}")]
pub fn statement(
    request_id: &RequestId,
    account: &AccountId,
    from: Timestamp,
    to: Option<Timestamp>,
    now: Timestamp,
) -> Result<Call<Vec<StatementItem>>> {
    let from = from.as_second();
    check_window(from, to.map(Timestamp::as_second), now.as_second())?;
    let Some(to) = to else {
        let request = ApiRequest::get(STATEMENT_TO_NOW)
            .param("account", account.as_str())
            .param("from", from.to_string())
            .limiter_key(statement_key(request_id, account));
        return Ok(Call::json(with_request_id(request, request_id)?).naming_rows(STATEMENT_ROWS));
    };
    let request = window_request(request_id, account, from, to.as_second());
    Ok(Call::json(with_request_id(request, request_id)?).naming_rows(STATEMENT_ROWS))
}

/// One call for `[from, to]` in Unix seconds, `from < to`, within the bank's limit: a
/// window of the statement stream, its rows read one by one.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) fn statement_window(
    request_id: &RequestId,
    account: &AccountId,
    from: i64,
    to: i64,
) -> Result<Call<Rows<Vec<StatementItem>>>> {
    let request = window_request(request_id, account, from, to);
    let request = with_request_id(request, request_id)?;
    Ok(Call::json_rows(request, STATEMENT_ROWS))
}

fn statement_key(request_id: &RequestId, account: &AccountId) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest as _, Sha256};

    // Keep both ids out of custom limiter logs. A length prefix separates
    // arbitrary ids even when either contains a slash.
    let access = request_id.as_str().as_bytes();
    let digest = Sha256::new()
        .chain_update((access.len() as u64).to_be_bytes())
        .chain_update(access)
        .chain_update(account.as_str().as_bytes())
        .finalize();
    URL_SAFE_NO_PAD.encode(digest)
}

fn window_request(request_id: &RequestId, account: &AccountId, from: i64, to: i64) -> ApiRequest {
    ApiRequest::get(STATEMENT)
        .param("account", account.as_str())
        .param("from", from.to_string())
        .param("to", to.to_string())
        .limiter_key(statement_key(request_id, account))
}

/// A walk over a client's statement without I/O: which call comes next, and which rows
/// of its answer are new. The same machine as
/// [`monobank_personal::calls::StatementPager`] (windows of at most 31 days from `to`
/// back to `from`, a full answer of 500 rows asked again up to its oldest second), with
/// `X-Request-Id` on every call; the clients' `statement_stream` runs it.
///
/// 1. [`next_call`](Self::next_call) gives the [`Call`] to send (sign it like any
///    other), `None` at the end of the range; once, before that `None`,
///    [`Error::PageOverflow`] when 500 rows or more share one second.
/// 2. Its answer goes to [`take`](Self::take), which returns the new rows, newest first;
///    or, to hold one row at a time, each row goes to [`row`](Self::row) and then
///    [`end_answer`](Self::end_answer), which may return a few more new rows.
/// 3. Go back to 1. The spec documents no rate limit for statements.
///
/// When a call fails, send it again (or stop: the rows given out so far are correct):
/// [`next_call`](Self::next_call) gives the same call until an answer to it is taken.
///
/// A 400 `Value field 'to' out of bounds` to a later call means that the walk reached the
/// time before the account was opened: there are no older rows, so stop.
///
/// ```
/// use monobank_corporate::{AccountId, RequestId, Timestamp, calls::StatementPager};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let now = Timestamp::from_second(1_767_225_600)?;
/// let from = Timestamp::from_second(1_764_633_600)?;
/// let id = RequestId::new("uLkwh3NzFAfEkj7urj5C7AU_");
/// let mut pager = StatementPager::new(&id, &AccountId::default_account(), from, None, now)?;
/// while let Some(call) = pager.next_call() {
///     let call = call?;
///     // Sign and send `call.request()`, read the answer with `call.finish(..)`.
///     # let _ = call;
///     let answer = monobank_corporate::Rows::default();
///     for row in pager.take(answer) {
///         match row {
///             Ok(row) => println!("{} {}", row.time, row.amount),
///             // One row is missing, and the walk goes on.
///             Err(error) => eprintln!("{error}"),
///         }
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct StatementPager {
    request_id: RequestId,
    account: AccountId,
    walk: StatementWalk,
    resume_from: Timestamp,
}

impl StatementPager {
    /// A walk over the statement of `account` of the access `request_id`, from `from`
    /// to `to`; `to = None` is `now`, and a `to` more than an hour after `now` is cut to
    /// that hour (the bank refuses a window that starts in the future). `now` is the
    /// caller's clock.
    ///
    /// To go on later, start the next walk at [`resume_from`](Self::resume_from) and skip
    /// the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] when `request_id` is empty, has spaces at its ends or
    /// is not a valid header value; when `from` is at or before 1970-01-01T00:00:00Z; when
    /// `to` is before `from`; when `to = None` and
    /// `from` is after `now`; or when `from` is more than an hour after `now`.
    pub fn new(
        request_id: &RequestId,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Self> {
        // Checked once here, so that every call of the walk can carry it.
        drop(with_request_id(ApiRequest::get(STATEMENT), request_id)?);
        Ok(Self {
            request_id: request_id.clone(),
            account: account.clone(),
            walk: StatementWalk::new(
                from.as_second(),
                to.map(Timestamp::as_second),
                now.as_second(),
            )?,
            resume_from: to.map_or(now, |to| to.min(now)),
        })
    }

    /// Where a later walk goes on once this one is over: its `to`, or its `now` if that is
    /// earlier (later rows were still to come) or `to` was `None`. The next walk reads
    /// that second again, as a row may still come in it: skip the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    #[must_use]
    pub fn resume_from(&self) -> Timestamp {
        self.resume_from
    }

    /// The next call to send, or `None` when the range is read. The same call until its
    /// answer is taken.
    ///
    /// # Errors
    ///
    /// [`Error::PageOverflow`], once, as the end of the walk: 500 rows or more share one
    /// second, so some rows of it may be missing. [`Error::Decode`], once and as the end too,
    /// after a full answer that does not say where the next would start, as rows in it have no
    /// time that can be read.
    pub fn next_call(&mut self) -> Option<Result<Call<Rows<Vec<StatementItem>>>>> {
        Some(self.walk.next_call()?.map(|(from, to)| {
            let request = window_request(&self.request_id, &self.account, from, to)
                .header(X_REQUEST_ID, self.request_id.as_str().to_owned());
            Call::json_rows(request, STATEMENT_ROWS)
        }))
    }

    /// One row of the answer to the last call: `true` if it is new, so give it out.
    /// Ignored (`false`) when no call is waiting for its answer. A row that may be one
    /// given out before, changed since, is held back (`false`) for
    /// [`end_answer`](Self::end_answer).
    ///
    /// Give it a row that cannot be read as well, as an `Err`
    /// ([`calls::statement_row`](crate::calls::statement_row) makes one): it counts towards a
    /// full answer, and without it the walk would skip rows.
    pub fn row(&mut self, row: core::result::Result<&StatementItem, &RowError>) -> bool {
        self.walk.row(row)
    }

    /// The end of the answer whose rows went to [`row`](Self::row): the new rows among
    /// those it held back, to give out too. Almost always none.
    pub fn end_answer(&mut self) -> Vec<StatementItem> {
        self.walk.end_answer()
    }

    /// The answer to the last call, whole: an [`Error::Row`] for each row that cannot be
    /// read, then its new rows, newest first.
    pub fn take(&mut self, answer: Rows<Vec<StatementItem>>) -> Vec<Result<StatementItem>> {
        self.walk.take(answer)
    }
}

/// Adds `X-Request-Id`, which the signature then covers.
pub(crate) fn with_request_id(request: ApiRequest, request_id: &RequestId) -> Result<ApiRequest> {
    check_request_id(request_id)?;
    request.try_header(X_REQUEST_ID, request_id.as_str())
}

fn check_request_id(request_id: &RequestId) -> Result<()> {
    check_id(request_id.as_str(), "the request id")
}

/// An access or signing request id: the bank trims what it is sent.
fn check_id(id: &str, what: &'static str) -> Result<()> {
    non_empty(id, what)?;
    if id.trim() != id || id.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{what} has spaces at its ends or control characters"
        )));
    }
    Ok(())
}

fn non_empty(value: &str, what: &'static str) -> Result<()> {
    if monobank_core::is_blank(value) {
        return Err(invalid(format!("{what} is empty or blank")));
    }
    Ok(())
}
