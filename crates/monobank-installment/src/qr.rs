//! The QR cart: put goods behind one of your store's QR codes at the cash desk; the
//! buyer scans it in the monobank app and accepts the installments there.
//!
//! How it differs from [`Client::create_order`], per the docs:
//!
//! - No phone and no numbers of parts: the buyer picks the terms in the app.
//! - The cart's id is the order's id ([`OrderId`]); until the buyer scans the code,
//!   [`Client::order_state`] answers 404 by the docs, and on 2026-12-24 the stage
//!   answered 400 with the message "Order [..] not found". Both are expected.
//! - No [`Client::confirm_order`]: the order is confirmed by itself, and the callback
//!   is `SUCCESS/ACTIVE`, not `WAITING_FOR_STORE_CONFIRM`. Hand over the goods when
//!   [`Client::order_state`] of this cart's id says so too, once per cart: a captured
//!   callback can be posted again.
//! - A cart lives 15 minutes. Not scanned in time: a callback
//!   `FAIL/CONFIRM_TIME_EXPIRED`. Scanned but not accepted in time: no callback at all,
//!   so poll [`Client::order_state`] until a final state.
//! - One cart per QR code (another answers 409), and a `store_order_id` is never
//!   reused, not even after a cancel (409).
//! - [`Client::cancel_qr_cart`] frees the code; if the buyer has already scanned it,
//!   the purchase goes on, and a `SUCCESS/ACTIVE` callback for goods you did not hand
//!   over needs [`Client::return_order`].
//!
//! Testing: the sandbox checks the signature and the request's form only. The stage
//! ([`Environment::Stage`](crate::Environment::Stage), store `COMFY`) is shared by all
//! partners and has the test QR codes `P42U3Z`, `P4XN3F`, `P45P23`, `P4UR6Y`, `P4KTG9`,
//! `P4GL9P`, `P46JZK`, `P453J4`, `P4EXEL`, `P4H8LJ`: on a 409 take another one, cancel
//! only your own carts, and use a new `store_order_id` each time.

use core::fmt;

use monobank_core::{ApiRequest, Call, InvalidRequest, Result, StatusCode};
use serde::{Deserialize, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
// Doc links name `Client::x`; without the async client they go to the blocking client
// or the pure call.
#[cfg(not(feature = "tokio"))]
#[allow(unused_imports, reason = "only doc links use it")]
use crate::LinkClient as Client;
use crate::common::{
    OrderId, QrId, StoreOrderId, UrlOrigin, check_callback_url, not_blank, require_id,
};
use crate::order::Product;
use crate::order::acting;
use crate::prelude::*;

const CART: &str = "/api/v1/qr/cart";
const CANCEL: &str = "/api/v1/qr/cart/cancel";

/// A cart for a QR code: what [`Client::create_qr_cart`] sends. `Debug` hides the
/// names of the goods and shows the callback URL as its origin.
///
/// ```
/// use monobank_installment::order::Product;
/// use monobank_installment::qr::QrCartRequest;
/// use monobank_installment::{Currency, Money, QrId, StoreOrderId};
///
/// let cart = QrCartRequest::new(
///     QrId::new("P42U3Z"),
///     StoreOrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"),
///     [Product::new("Телевізор", 1, Money::new(9999_99, Currency::UAH))],
///     "https://shop.example/installment/callback",
/// );
/// # let _ = cart;
/// ```
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "CreateQrCartRequest")]
pub struct QrCartRequest {
    qr_id: QrId,
    store_order_id: StoreOrderId,
    products: Vec<Product>,
    result_callback: String,
    #[serde(skip)]
    allow_insecure_callback: bool,
}

impl fmt::Debug for QrCartRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrCartRequest")
            .field("qr_id", &self.qr_id)
            .field("store_order_id", &self.store_order_id)
            .field("products", &self.products)
            .field("result_callback", &UrlOrigin(&self.result_callback))
            .field("allow_insecure_callback", &self.allow_insecure_callback)
            .finish()
    }
}

impl QrCartRequest {
    /// Puts `products` (`products`, at least one) behind the QR code `qr` (`qr_id`) as
    /// your order `store_order_id` (`store_order_id`, a UUID, new for every cart); the
    /// bank posts the order's state to `result_callback` (`result_callback`), an `https`
    /// URL (plain `http` only to this machine), sent as written.
    pub fn new(
        qr: QrId,
        store_order_id: StoreOrderId,
        products: impl IntoIterator<Item = Product>,
        result_callback: impl Into<String>,
    ) -> Self {
        Self {
            qr_id: qr,
            store_order_id,
            products: products.into_iter().collect(),
            result_callback: result_callback.into(),
            allow_insecure_callback: false,
        }
    }

    /// Lets `result_callback` be plain `http` to another machine, such as
    /// `http://dev.lan:8080/callback`. Default: `false`, `https` only; this machine
    /// (`localhost`, a loopback IP) needs no permission. Every other check of the URL stays.
    ///
    /// For development only. The bank's callbacks then cross the network unencrypted: the
    /// order's id and state, the message about it and the `signature` header can be read on
    /// the way. The choice is not sent to the bank.
    pub fn allow_insecure_result_callback(mut self, allow: bool) -> Self {
        self.allow_insecure_callback = allow;
        self
    }

    fn check(&self) -> Result<()> {
        require_id(self.qr_id.as_str(), "the QR id is empty")?;
        require_id(self.store_order_id.as_str(), "the store order id is empty")?;
        if !is_uuid(self.store_order_id.as_str()) {
            return Err(InvalidRequest::new(
                "the store order id of a QR cart is not a UUID (8-4-4-4-12 hexadecimal digits, not nil)",
            )
            .into());
        }
        require_id(&self.result_callback, "the result callback URL is empty")?;
        check_callback_url(&self.result_callback, self.allow_insecure_callback)?;
        if self.products.is_empty() {
            return Err(InvalidRequest::new("a QR cart needs at least one product").into());
        }
        self.products.iter().try_for_each(Product::check)
    }
}

/// The textual form of a UUID, as the spec's `format: uuid` and RFC 9562 mean it:
/// 8-4-4-4-12 hexadecimal digits, in either case; no braces, no `urn:uuid:` prefix,
/// hyphens required. The nil UUID (all zeros) is refused too: it is no order's id.
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().any(|b| b != b'0' && b != b'-')
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// A new QR cart, as [`Client::create_qr_cart`] returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "QrCartIdentifierResponse")]
pub struct QrCart {
    /// The cart's id (`id`), which is also the id of the order made when the buyer
    /// scans the code: use it with [`Client::order_state`] and to match callbacks.
    #[serde(deserialize_with = "not_blank")]
    pub id: OrderId,
}

#[derive(Serialize)]
struct CancelBody<'a> {
    qr_id: &'a QrId,
}

monobank_core::endpoints! {
    pub(crate) mod qr_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Puts a cart of goods behind one of your store's QR codes, for the buyer to scan
    /// in the monobank app.
    ///
    /// `POST /api/v1/qr/cart`, answered with `201 Created`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/qr-koshyk/post--api--v1--qr--cart).
    ///
    /// The [module docs](crate::qr) have the flow. Sent once, never repeated: a second
    /// request with the same `store_order_id` is refused with 409. After
    /// [`Error::Transport`](crate::Error::Transport) there is no id to poll
    /// [`order_state`](crate::LinkClient::order_state) with: cancel the cart
    /// ([`cancel_qr_cart`](crate::LinkClient::cancel_qr_cart)) and make a new one with
    /// a new `store_order_id`. If the buyer scanned before that, the callback brings
    /// the order's id.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (a field is wrong, or the QR code is not
    ///   your store's); 401 (the signature is wrong); 403 (the bank switched the store
    ///   off); 409 (the code already has a cart, or the `store_order_id` was used
    ///   before); 500. After a 408, a 5xx, or a success other than 201, the
    ///   cart may exist (the error's text says so): cancel it with
    ///   [`cancel_qr_cart`](crate::LinkClient::cancel_qr_cart) and make a new one with
    ///   a new `store_order_id`.
    ///   A 201 with an `errCode` is this error too: the cart may exist, and
    ///   [`ApiError::id`](crate::ApiError::id) names it if the bank sent its id.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent: a blank
    ///   QR id, store order id or callback URL, a callback URL that is not `https` with a
    ///   host or that a URL parser would not read as written, a store order id that is not a UUID
    ///   (`format: uuid`: 8-4-4-4-12 hexadecimal digits, not the nil UUID), no
    ///   products, or a product with an empty name, count 0, count over `i32::MAX` or a
    ///   price that is not a positive number of hryvnias.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the cart may exist.
    /// - [`Error::Decode`](crate::Error::Decode) (its text says so),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the cart exists
    ///   but its id could not be read or is blank.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_installment::order::Product;
    /// use monobank_installment::qr::QrCartRequest;
    /// use monobank_installment::{Currency, Money, QrId, StoreOrderId, calls};
    ///
    /// # fn main() -> monobank_installment::Result<()> {
    /// let cart = QrCartRequest::new(
    ///     QrId::new("P42U3Z"),
    ///     StoreOrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"),
    ///     [Product::new("Телевізор", 1, Money::new(9999_99, Currency::UAH))],
    ///     "https://shop.example/installment/callback",
    /// );
    /// // With the async client: `let cart = client.create_qr_cart(&cart).await?;`, then
    /// // `cart.id` is the order's id.
    /// let call = calls::create_qr_cart(&cart)?;
    /// assert_eq!(call.request().route(), "/api/v1/qr/cart");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/v1/qr/cart")]
    #[doc(alias = "createQrCart")]
    pub fn create_qr_cart(&self, request: &QrCartRequest) -> QrCart {
        request.check()?;
        acting(
            ApiRequest::post(CART)
                .json(request)?
                .expect(&[StatusCode::CREATED]),
            "the QR cart may have been created, and its state cannot be read without an \
             id: cancel it with cancel_qr_cart, then make a new one with a new \
             store_order_id",
        )
        .with_answer_id("id")
    }

    /// Clears the cart of a QR code and frees the code for a new cart.
    ///
    /// `POST /api/v1/qr/cart/cancel`, answered with `200 OK` and no body.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/qr-koshyk/post--api--v1--qr--cart--cancel).
    ///
    /// If the buyer has already scanned the code, the purchase goes on regardless; a
    /// `SUCCESS/ACTIVE` callback that follows for goods you did not hand over needs
    /// [`return_order`](crate::LinkClient::return_order). Sent once.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (the QR code is not your store's); 401;
    ///   500. After a 408, a 5xx, or a success other than 200, the cart may be cleared (the
    ///   error's text says so), see below.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `qr` is blank; nothing
    ///   sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the cart may be
    ///   cleared.
    /// - [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): it is cleared.
    ///
    /// When it may be cleared, read [`order_state`](crate::LinkClient::order_state) by the
    /// cart's id to see whether the buyer has scanned the code, then put a new cart on it:
    /// a 409 means that the old one is still there.
    #[doc(alias = "/api/v1/qr/cart/cancel")]
    #[doc(alias = "cancelQrCart")]
    pub fn cancel_qr_cart(&self, qr: &QrId) -> () {
        require_id(qr.as_str(), "the QR id is empty")?;
        // The spec gives the answer no body, so whatever comes is not read as JSON.
        let request = ApiRequest::post(CANCEL)
            .json(&CancelBody { qr_id: qr })?
            .changes_state(
                "the cart may have been cleared: read order_state by the cart's id to see \
                 whether the buyer has scanned the code, then put a new cart on it (409: the \
                 old one is still there)",
            );
        Call::empty(request)
    }
}

#[cfg(test)]
mod tests {
    use monobank_types::{Currency, Money};

    use super::*;

    fn cart() -> QrCartRequest {
        QrCartRequest::new(
            QrId::new("P42U3Z"),
            StoreOrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"),
            [Product::new("a", 1, Money::new(1, Currency::UAH))],
            "https://shop.example/cb",
        )
    }

    #[test]
    fn cart_checks() {
        assert!(cart().check().is_ok());
        // Hexadecimal digits in either case.
        let upper = QrCartRequest {
            store_order_id: StoreOrderId::new("FA4A8249-336E-4E6D-9B85-79BC8BE62377"),
            ..cart()
        };
        assert!(upper.check().is_ok());
        for bad in [
            QrCartRequest {
                qr_id: QrId::new(""),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new(""),
                ..cart()
            },
            // `store_order_id` is `format: uuid`: 8-4-4-4-12 hexadecimal digits.
            QrCartRequest {
                store_order_id: StoreOrderId::new("ORD-2024-001234"),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new("fa4a8249336e4e6d9b8579bc8be62377"),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new("{fa4a8249-336e-4e6d-9b85-79bc8be62377}"),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be6237g"),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377 "),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new("fa4a8249-336e-4e6d9b85-79bc8be623771"),
                ..cart()
            },
            QrCartRequest {
                store_order_id: StoreOrderId::new("urn:uuid:fa4a8249-336e-4e6d-9b85-79bc8be62377"),
                ..cart()
            },
            // The nil UUID is no order's id.
            QrCartRequest {
                store_order_id: StoreOrderId::new("00000000-0000-0000-0000-000000000000"),
                ..cart()
            },
            QrCartRequest {
                result_callback: String::new(),
                ..cart()
            },
            QrCartRequest {
                products: Vec::new(),
                ..cart()
            },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }
}
