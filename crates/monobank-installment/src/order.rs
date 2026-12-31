//! Orders: create, follow, confirm or reject, return goods, read the details.
//!
//! The usual flow, from the docs:
//!
//! 1. [`Client::create_order`] with the buyer's phone; the order starts as
//!    `IN_PROCESS/WAITING_FOR_CLIENT` and the buyer gets a push in the monobank app.
//! 2. The buyer accepts the contract, the first part is debited, and the order becomes
//!    `IN_PROCESS/WAITING_FOR_STORE_CONFIRM`: the bank posts a callback to
//!    `result_callback` ([`Client::receive_callback`]), or you poll
//!    [`Client::order_state`].
//! 3. In that state the goods may be handed over: the docs say to hand them over and call
//!    [`Client::confirm_order`], which makes the order `SUCCESS/ACTIVE`. Their sequence
//!    diagram and the examples here confirm first and hand over right after
//!    ([`OrderStateInfo::is_paid`]). Do not wait for `SUCCESS` without confirming: it does
//!    not come. When the answer to confirm is lost, read [`Client::order_state`]: paid, it
//!    was confirmed; still waiting, confirm again. If you cannot sell,
//!    [`Client::reject_order`]: `FAIL/REJECTED_BY_STORE`.
//! 4. Later: [`Client::return_order`] for goods brought back,
//!    [`Client::order_data`] for the details, [`Client::check_paid`] to see whether the
//!    buyer has paid everything.
//!
//! Callbacks come only for `IN_PROCESS/WAITING_FOR_STORE_CONFIRM` and for every
//! `FAIL/*`; other changes are seen only by polling. A callback is a hint, not proof:
//! its signature covers only the body, so a captured one can be posted again. Act on
//! what the bank answers to `order_state` or `confirm_order`.
//!
#![cfg_attr(
    feature = "tokio",
    doc = "[`Client::receive_callback`]: crate::Client::receive_callback"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`Client::receive_callback`]: https://docs.rs/monobank-installment/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_installment/struct.Client.html#method.receive_callback"
    )
)]

use core::fmt;

use jiff::civil::{Date, DateTime};
use monobank_core::{
    Answer, ApiRequest, Call, Error, InvalidRequest, ListOf, Object, Result, RetryClass,
    StatusCode, decode_json,
};
use monobank_types::{Currency, Money};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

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
    BankTime, Iban, MaskedCard, OrderId, Phone, Redacted, StoreOrderId, StoreReturnId, UrlOrigin,
    check_callback_url, lenient_civil_time, lenient_date, not_blank, null_as_default, only_text,
    redact_opt, require_id,
};
use crate::money::{uah, uah_option};
use crate::prelude::*;

const CREATE: &str = "/api/order/create";
const STATE: &str = "/api/order/state";
const CONFIRM: &str = "/api/order/confirm";
const REJECT: &str = "/api/order/reject";
const RETURN: &str = "/api/order/return";
const INFO: &str = "/api/order/info";
const DATA: &str = "/api/order/data";
const CHECK_PAID: &str = "/api/order/check/paid";

/// A new order is `201 Created`. A repeat with the same `store_order_id` answers with
/// the existing order, and nobody has checked whether that is 201 or 200, so both are
/// success.
const CREATED: &[StatusCode] = &[StatusCode::CREATED, StatusCode::OK];

monobank_core::string_enum! {
    /// The overall state of an order (`state`).
    #[doc(alias = "state")]
    pub enum OrderState {
        /// Done: the goods were handed over (see [`OrderSubState`] for active, paid
        /// off or returned).
        Success = "SUCCESS",
        /// Refused or cancelled; [`OrderSubState`] says why.
        Fail = "FAIL",
        /// Waiting for the buyer or for the store.
        InProcess = "IN_PROCESS",
    }
}

impl OrderState {
    /// Whether the overall state is final: `SUCCESS` or `FAIL`. `IN_PROCESS`, and a
    /// state this version does not know ([`Unknown`](Self::Unknown)), are not, so a
    /// poll goes on rather than stopping early.
    ///
    /// Within `SUCCESS` the sub-state still moves: `ACTIVE` becomes `DONE` when the
    /// buyer has paid everything, or `RETURNED` after a full return.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Success | Self::Fail)
    }

    /// Whether it is `SUCCESS`, whatever the sub-state: a returned order
    /// (`SUCCESS/RETURNED`) passes too. To hand over goods, ask
    /// [`OrderStateInfo::is_paid`].
    #[must_use]
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success)
    }
}

monobank_core::string_enum! {
    /// The detailed state of an order (`order_sub_state`), with what the docs say to
    /// do about it.
    #[doc(alias = "order_sub_state")]
    pub enum OrderSubState {
        /// `SUCCESS`: the goods were handed over and the installments run.
        Active = "ACTIVE",
        /// `SUCCESS`: the buyer has paid everything.
        Done = "DONE",
        /// `SUCCESS`: the goods were returned and the money given back.
        Returned = "RETURNED",
        /// `IN_PROCESS`: waiting for the buyer to accept in the app.
        WaitingForClient = "WAITING_FOR_CLIENT",
        /// `IN_PROCESS`: the buyer accepted; the goods may be handed over;
        /// call [`Client::confirm_order`].
        WaitingForStoreConfirm = "WAITING_FOR_STORE_CONFIRM",
        /// `FAIL`: no monobank client with this phone; check its form.
        ClientNotFound = "CLIENT_NOT_FOUND",
        /// `FAIL`: over the buyer's installment limit.
        ExceededSumLimit = "EXCEEDED_SUM_LIMIT",
        /// `FAIL`: the buyer has another open order; it lapses in 15 minutes.
        ExistsOtherOpenOrder = "EXISTS_OTHER_OPEN_ORDER",
        /// `FAIL`: not enough money on the card for the first part.
        NotEnoughMoneyForInitDebit = "NOT_ENOUGH_MONEY_FOR_INIT_DEBIT",
        /// `FAIL`: the buyer declined.
        RejectedByClient = "REJECTED_BY_CLIENT",
        /// `FAIL`: the store's numbers of parts are not acceptable; ask the bank.
        PayPartsAreNotAcceptable = "PAY_PARTS_ARE_NOT_ACCEPTABLE",
        /// `FAIL`: refused by fraud checks.
        FraudRejected = "FRAUD_REJECTED",
        /// `FAIL`: refused by risk limits.
        RestrictedByRisks = "RESTRICTED_BY_RISKS",
        /// `FAIL`: the buyer did not answer within 15 minutes.
        ClientPushTimeout = "CLIENT_PUSH_TIMEOUT",
        /// `FAIL`: the store cancelled ([`Client::reject_order`]).
        RejectedByStore = "REJECTED_BY_STORE",
        /// `FAIL`: an error of the bank; try again in 5 minutes.
        Fail = "FAIL",
        /// `FAIL`: a QR cart was not scanned within its 15 minutes. In the docs' QR
        /// section only, not in the spec's list (go-monobank-sdk has it too).
        ConfirmTimeExpired = "CONFIRM_TIME_EXPIRED",
    }
}

/// Where an order is: the answer of [`Client::order_state`],
/// [`Client::confirm_order`] and [`Client::reject_order`], and the body of a callback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OrderStateInfo {
    /// The order (`order_id`).
    #[serde(deserialize_with = "not_blank")]
    pub order_id: OrderId,
    /// The overall state (`state`).
    #[serde(deserialize_with = "not_blank")]
    pub state: OrderState,
    /// The detailed state (`order_sub_state`); `None` for a value that is no text.
    #[serde(
        default,
        deserialize_with = "only_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub order_sub_state: Option<OrderSubState>,
    /// More about the state, for people (`message`); `None` for a value that is no text.
    #[serde(
        default,
        deserialize_with = "only_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub message: Option<String>,
}

impl OrderStateInfo {
    /// Whether the buyer accepted and the store should call [`Client::confirm_order`]:
    /// `IN_PROCESS/WAITING_FOR_STORE_CONFIRM`.
    #[must_use]
    pub fn is_waiting_for_store_confirm(&self) -> bool {
        self.state == OrderState::InProcess
            && self.order_sub_state == Some(OrderSubState::WaitingForStoreConfirm)
    }

    /// Whether the sale took place and stands: `SUCCESS/ACTIVE` (the installments run) or
    /// `SUCCESS/DONE` (the buyer has paid everything, for a store that looks late). The goods
    /// may be handed over, once per order.
    ///
    /// No for `SUCCESS/RETURNED`, and for a `SUCCESS` whose sub-state is missing, cannot be
    /// read or is not known to this version. No too for
    /// [`is_waiting_for_store_confirm`](Self::is_waiting_for_store_confirm), the state in
    /// which the docs have the goods of an ordinary order handed over: such an order is paid
    /// once you confirm it.
    ///
    /// Not whether the buyer has paid every part: that is
    /// [`PaidStatus::fully_paid`].
    #[must_use]
    pub fn is_paid(&self) -> bool {
        self.state == OrderState::Success
            && matches!(
                self.order_sub_state,
                Some(OrderSubState::Active | OrderSubState::Done)
            )
    }
}

monobank_core::string_enum! {
    /// Where the sale happens (`source`): `INTERNET` or `STORE` when you create an
    /// order; the bank's answers also have `CHECKOUT` and `MARKETPLACE`.
    #[doc(alias = "source")]
    pub enum SalesChannel {
        /// An online shop.
        Internet = "INTERNET",
        /// A shop on the street.
        Store = "STORE",
        /// monobank's checkout (in answers only).
        Checkout = "CHECKOUT",
        /// A marketplace (in answers only).
        Marketplace = "MARKETPLACE",
    }
}

/// The invoice or receipt of an order (`invoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "CreateOrderInvoice")]
pub struct OrderInvoice {
    number: String,
    date: Date,
    source: SalesChannel,
    #[serde(skip_serializing_if = "Option::is_none")]
    point_id: Option<String>,
}

impl OrderInvoice {
    /// The invoice's or receipt's number (`number`), its date (`date`) and where the
    /// sale happens (`source`: [`SalesChannel::Internet`] or
    /// [`SalesChannel::Store`];
    /// [`create_order`](Client::create_order) refuses other values).
    pub fn new(number: impl Into<String>, date: Date, source: SalesChannel) -> Self {
        Self {
            number: number.into(),
            date,
            source,
            point_id: None,
        }
    }

    /// The point of sale (`point_id`, 1 to 50 characters).
    pub fn point_id(mut self, point: impl Into<String>) -> Self {
        self.point_id = Some(point.into());
        self
    }
}

/// One line of goods (`products[]`), in an order or a QR cart. `Debug` hides the name:
/// a name of goods can be a buyer's (an engraving, a ticket).
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
pub struct Product {
    name: String,
    count: u32,
    #[serde(with = "uah")]
    sum: Money,
}

impl fmt::Debug for Product {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Product")
            .field("name", &Redacted)
            .field("count", &self.count)
            .field("sum", &self.sum)
            .finish()
    }
}

impl Product {
    /// `count` items of `name` (`name`, 1 to 500 characters), each at `price`
    /// (`sum`: the price of one item, in hryvnias, at least 0.01).
    pub fn new(name: impl Into<String>, count: u32, price: Money) -> Self {
        Self {
            name: name.into(),
            count,
            sum: price,
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        let chars = self.name.chars().count();
        if self.name.trim().is_empty() || chars > 500 {
            return Err(InvalidRequest::new("a product name must have 1 to 500 characters").into());
        }
        if self.count == 0 {
            return Err(InvalidRequest::new("a product count must be at least 1").into());
        }
        if i32::try_from(self.count).is_err() {
            return Err(InvalidRequest::new("a product count must be at most 2147483647").into());
        }
        check_hryvnias(self.sum, "a product price must be a positive amount in UAH")
    }
}

/// An optional text of a request: an empty one is left out, not sent as `""`.
fn non_empty(text: String) -> Option<String> {
    Some(text).filter(|text| !text.is_empty())
}

/// The smallest order total and return sum, 1 UAH in kopiykas. The spec gives
/// `total_sum` `minimum: 2` in its schema and "мінімум 1 грн" in its text, so only what
/// both refuse is refused here; `ReturnRequest.sum` has `minimum: 1`.
const MIN_SUM_KOPIYKAS: i64 = 100;

/// Refuses an amount that is not at least 1 UAH.
fn check_at_least_one_hryvnia(amount: Money, what: &'static str) -> Result<()> {
    if amount.currency() == Currency::UAH && amount.minor() >= MIN_SUM_KOPIYKAS {
        Ok(())
    } else {
        Err(InvalidRequest::new(what).into())
    }
}

/// Refuses an amount that is not a positive number of hryvnias.
pub(crate) fn check_hryvnias(amount: Money, what: &'static str) -> Result<()> {
    if amount.currency() == Currency::UAH && amount.minor() > 0 {
        Ok(())
    } else {
        Err(InvalidRequest::new(what).into())
    }
}

/// Refuses an amount that is negative or not in hryvnias. For the fields whose spec
/// gives no minimum (`nds`, `ext_initial_sum`), so 0 is sent.
fn check_hryvnias_or_zero(amount: Money, what: &'static str) -> Result<()> {
    if amount.currency() == Currency::UAH && amount.minor() >= 0 {
        Ok(())
    } else {
        Err(InvalidRequest::new(what).into())
    }
}

/// The `type` of every program, the spec's example value. The spec marks the field
/// deprecated and not used, but the sandbox refuses an order without it (#341).
const PROGRAM_TYPE: &str = "payment_installments";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Program {
    r#type: &'static str,
    available_parts_count: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct CreateAdditionalParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    seller_phone: Option<Phone>,
    #[serde(with = "uah_option", skip_serializing_if = "Option::is_none")]
    nds: Option<Money>,
    #[serde(with = "uah_option", skip_serializing_if = "Option::is_none")]
    ext_initial_sum: Option<Money>,
}

impl CreateAdditionalParams {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize)]
struct FinancialCompanyMerchantInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    store_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    edrpou_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    iban_account: Option<Iban>,
}

impl fmt::Debug for FinancialCompanyMerchantInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The seller can be a sole trader: the name and code are then a person's.
        f.debug_struct("FinancialCompanyMerchantInfo")
            .field("store_name", &redact_opt(self.store_name.as_ref()))
            .field("edrpou_code", &redact_opt(self.edrpou_code.as_ref()))
            .field("iban_account", &self.iban_account)
            .finish()
    }
}

impl FinancialCompanyMerchantInfo {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// A new order: what [`Client::create_order`] sends.
///
/// The constructor takes what the bank requires; the setters add the rest. `Debug`
/// masks the phones, the names of the goods, the seller's name, code and IBAN, and
/// shows the callback URL as its origin.
///
/// ```
/// use jiff::civil::date;
/// use monobank_installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
/// use monobank_installment::{Currency, Money, Phone, StoreOrderId};
///
/// # fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let price = Money::parse_major("2499.99", Currency::UAH)?;
/// let order = CreateOrderRequest::new(
///     StoreOrderId::new("ORD-2024-001234"),
///     Phone::new("+380501234567"),
///     price,
///     OrderInvoice::new("INV-2024-001234", date(2024, 1, 15), SalesChannel::Internet),
///     [3, 6, 10],
///     [Product::new("Телевізор", 1, price)],
/// )
/// .result_callback("https://shop.example/installment/callback");
/// # let _ = order;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
pub struct CreateOrderRequest {
    store_order_id: StoreOrderId,
    client_phone: Phone,
    #[serde(with = "uah")]
    total_sum: Money,
    invoice: OrderInvoice,
    available_programs: [Program; 1],
    products: Vec<Product>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result_callback: Option<String>,
    #[serde(skip)]
    allow_insecure_callback: bool,
    #[serde(skip_serializing_if = "CreateAdditionalParams::is_empty")]
    additional_params: CreateAdditionalParams,
    #[serde(skip_serializing_if = "FinancialCompanyMerchantInfo::is_empty")]
    financial_company_merchant_info: FinancialCompanyMerchantInfo,
}

impl fmt::Debug for CreateOrderRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateOrderRequest")
            .field("store_order_id", &self.store_order_id)
            .field("client_phone", &self.client_phone)
            .field("total_sum", &self.total_sum)
            .field("invoice", &self.invoice)
            .field("available_programs", &self.available_programs)
            .field("products", &self.products)
            .field(
                "result_callback",
                &self.result_callback.as_deref().map(UrlOrigin),
            )
            .field("allow_insecure_callback", &self.allow_insecure_callback)
            .field("additional_params", &self.additional_params)
            .field(
                "financial_company_merchant_info",
                &self.financial_company_merchant_info,
            )
            .finish()
    }
}

impl CreateOrderRequest {
    /// An order `store_order_id` (`store_order_id`, 1 to 64 characters) for the buyer
    /// with `client_phone` (`client_phone`), of `total_sum` hryvnias (`total_sum`, at
    /// least 1; the spec also says 2, see the errors of
    /// [`create_order`](Client::create_order)), with its `invoice` (`invoice`), the
    /// numbers of monthly parts the buyer may choose from
    /// (`available_programs[0].available_parts_count`, each 3 to 25), and the goods
    /// (`products`, at least one).
    pub fn new(
        store_order_id: StoreOrderId,
        client_phone: Phone,
        total_sum: Money,
        invoice: OrderInvoice,
        parts: impl IntoIterator<Item = u8>,
        products: impl IntoIterator<Item = Product>,
    ) -> Self {
        Self {
            store_order_id,
            client_phone,
            total_sum,
            invoice,
            available_programs: [Program {
                r#type: PROGRAM_TYPE,
                available_parts_count: parts.into_iter().collect(),
            }],
            products: products.into_iter().collect(),
            result_callback: None,
            allow_insecure_callback: false,
            additional_params: CreateAdditionalParams::default(),
            financial_company_merchant_info: FinancialCompanyMerchantInfo::default(),
        }
    }

    /// Where the bank posts the order's state when the buyer accepts or the order
    /// fails (`result_callback`); see [`Client::receive_callback`]. An `https` URL (plain
    /// `http` only to this machine), sent as written. An empty string is not sent, here
    /// and in the merchant's name and IBAN.
    ///
    #[cfg_attr(
        feature = "tokio",
        doc = "[`Client::receive_callback`]: crate::Client::receive_callback"
    )]
    #[cfg_attr(
        not(feature = "tokio"),
        doc = concat!(
            "[`Client::receive_callback`]: https://docs.rs/monobank-installment/",
            env!("CARGO_PKG_VERSION"),
            "/monobank_installment/struct.Client.html#method.receive_callback"
        )
    )]
    pub fn result_callback(mut self, url: impl Into<String>) -> Self {
        self.result_callback = non_empty(url.into());
        self
    }

    /// Lets [`result_callback`](Self::result_callback) be plain `http` to another machine, such as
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

    /// The seller's phone, for the bank's Telegram bot
    /// (`additional_params.seller_phone`).
    pub fn seller_phone(mut self, phone: Phone) -> Self {
        self.additional_params.seller_phone = Some(phone);
        self
    }

    /// The VAT in hryvnias (`additional_params.nds`), "for rare cases".
    pub fn vat(mut self, vat: Money) -> Self {
        self.additional_params.nds = Some(vat);
        self
    }

    /// A first payment the buyer made at your cash desk
    /// (`additional_params.ext_initial_sum`): not part of the credit, shown in the
    /// guarantee letter.
    pub fn initial_payment(mut self, paid: Money) -> Self {
        self.additional_params.ext_initial_sum = Some(paid);
        self
    }

    /// The store's name for the financial company
    /// (`financial_company_merchant_info.store_name`).
    pub fn merchant_store_name(mut self, name: impl Into<String>) -> Self {
        self.financial_company_merchant_info.store_name = non_empty(name.into());
        self
    }

    /// The seller's ЄДРПОУ code, digits only
    /// (`financial_company_merchant_info.edrpou_code`).
    pub fn merchant_edrpou(mut self, code: impl Into<String>) -> Self {
        self.financial_company_merchant_info.edrpou_code = Some(code.into());
        self
    }

    /// The seller's IBAN (`financial_company_merchant_info.iban_account`).
    pub fn merchant_iban(mut self, iban: Iban) -> Self {
        self.financial_company_merchant_info.iban_account =
            Some(iban).filter(|iban| !iban.as_str().is_empty());
        self
    }

    fn check(&self) -> Result<()> {
        let id = self.store_order_id.as_str();
        require_id(id, "the store order id is empty")?;
        if id.chars().count() > 64 {
            return Err(
                InvalidRequest::new("the store order id is longer than 64 characters").into(),
            );
        }
        self.client_phone
            .check("the client phone must be + and up to 15 digits")?;
        check_at_least_one_hryvnia(
            self.total_sum,
            "the total sum (total_sum) must be at least 1 UAH",
        )?;
        require_id(&self.invoice.number, "the invoice number is empty")?;
        if !matches!(
            self.invoice.source,
            SalesChannel::Internet | SalesChannel::Store
        ) {
            return Err(InvalidRequest::new("the order source must be INTERNET or STORE").into());
        }
        if let Some(point) = &self.invoice.point_id
            && (point.trim().is_empty() || point.chars().count() > 50)
        {
            return Err(InvalidRequest::new("the point id must have 1 to 50 characters").into());
        }
        if let Some(url) = &self.result_callback {
            check_callback_url(url, self.allow_insecure_callback)?;
        }
        let [program] = &self.available_programs;
        if program.available_parts_count.is_empty()
            || program
                .available_parts_count
                .iter()
                .any(|parts| !(3..=25).contains(parts))
        {
            return Err(InvalidRequest::new(
                "give at least one number of parts, each from 3 to 25",
            )
            .into());
        }
        if self.products.is_empty() {
            return Err(InvalidRequest::new("an order needs at least one product").into());
        }
        self.products.iter().try_for_each(Product::check)?;
        if let Some(phone) = &self.additional_params.seller_phone {
            phone.check("the seller phone must be + and up to 15 digits")?;
        }
        if let Some(vat) = self.additional_params.nds {
            check_hryvnias_or_zero(vat, "the VAT must be 0 or more, in UAH")?;
        }
        if let Some(paid) = self.additional_params.ext_initial_sum {
            check_hryvnias_or_zero(paid, "the initial payment must be 0 or more, in UAH")?;
        }
        if let Some(code) = &self.financial_company_merchant_info.edrpou_code
            && (code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(InvalidRequest::new("the EDRPOU code must be digits only").into());
        }
        Ok(())
    }
}

/// A new order, as [`Client::create_order`] returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "CreateOrderResponse")]
pub struct CreatedOrder {
    /// The bank's id of the order (`order_id`).
    #[serde(deserialize_with = "not_blank")]
    pub order_id: OrderId,
}

/// How a return gives the money back (`return_money_to_card`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[doc(alias = "return_money_to_card")]
pub enum RefundMethod {
    /// The bank sends it to the buyer's card (`true`).
    ToCard,
    /// The store pays it out in cash (`false`).
    Cash,
}

impl Serialize for RefundMethod {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        serializer.serialize_bool(matches!(self, Self::ToCard))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct ReturnAdditionalParams {
    #[serde(with = "uah_option", skip_serializing_if = "Option::is_none")]
    nds: Option<Money>,
}

/// A return of goods: what [`Client::return_order`] sends.
///
/// ```
/// use monobank_installment::order::{RefundMethod, ReturnRequest};
/// use monobank_installment::{Currency, Money, OrderId, StoreReturnId};
///
/// let request = ReturnRequest::new(
///     OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"),
///     Money::new(1250_50, Currency::UAH),
///     StoreReturnId::new("RET-12345"),
///     RefundMethod::ToCard,
/// );
/// # let _ = request;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[must_use]
pub struct ReturnRequest {
    order_id: OrderId,
    #[serde(with = "uah")]
    sum: Money,
    store_return_id: StoreReturnId,
    #[serde(rename = "return_money_to_card")]
    refund: RefundMethod,
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_params: Option<ReturnAdditionalParams>,
}

impl ReturnRequest {
    /// Returns goods worth `sum` hryvnias (`sum`, at least 1 UAH) of `order`
    /// (`order_id`), under your id `store_return_id` (`store_return_id`), with the money
    /// given back by `refund` (`return_money_to_card`).
    ///
    /// For a full return, `sum` is the whole price of the goods: the bank has no "all".
    pub fn new(
        order: OrderId,
        sum: Money,
        store_return_id: StoreReturnId,
        refund: RefundMethod,
    ) -> Self {
        Self {
            order_id: order,
            sum,
            store_return_id,
            refund,
            additional_params: None,
        }
    }

    /// The VAT of the returned goods in hryvnias (`additional_params.nds`), "for rare
    /// cases".
    pub fn vat(mut self, vat: Money) -> Self {
        self.additional_params = Some(ReturnAdditionalParams { nds: Some(vat) });
        self
    }

    fn check(&self) -> Result<()> {
        require_id(self.order_id.as_str(), "the order id is empty")?;
        require_id(
            self.store_return_id.as_str(),
            "the store return id is empty",
        )?;
        check_at_least_one_hryvnia(self.sum, "the return sum (sum) must be at least 1 UAH")?;
        if let Some(vat) = self.additional_params.as_ref().and_then(|p| p.nds) {
            check_hryvnias_or_zero(vat, "the VAT must be 0 or more, in UAH")?;
        }
        Ok(())
    }
}

monobank_core::string_enum! {
    /// The status in the answer of [`Client::return_order`] (`status`). Another one than
    /// `OK` is an error of the call.
    pub enum ReturnStatus {
        /// The return was accepted.
        Ok = "OK",
    }
}

/// What [`Client::return_order`] returns: only for an accepted return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "ReturnResponse")]
pub struct ReturnResult {
    /// Always `OK`: the return was accepted (`status`).
    #[serde(deserialize_with = "not_blank")]
    pub status: ReturnStatus,
}

/// A return of the order (`reverse_list[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "Reverse")]
pub struct Reversal {
    /// The amount returned, in hryvnias (`sum`).
    #[serde(with = "uah")]
    pub sum: Money,
    /// When, in Kyiv time as the bank writes it, without an offset (`timestamp`).
    /// A value this SDK cannot read as such (with an offset or `Z`) keeps its text
    /// ([`BankTime::Unread`]), so one odd value does not fail the answer; offsets are
    /// never interpreted.
    #[serde(
        default,
        deserialize_with = "lenient_civil_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub timestamp: Option<BankTime<DateTime>>,
}

/// An order's details: the answer of [`Client::order_data`] (and of the older
/// [`Client::order_info`]).
///
/// `Debug` masks the card and the IBAN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "OrderShortInfo")]
pub struct OrderDetails {
    /// The order's total, in hryvnias (`total_sum`).
    #[serde(default, with = "uah_option", skip_serializing_if = "Option::is_none")]
    pub total_sum: Option<Money>,
    /// Where the sale happened (`source`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SalesChannel>,
    /// The invoice's or receipt's number (`invoice_number`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_number: Option<String>,
    /// The invoice's date (`invoice_date`); a value that is not a plain date keeps
    /// its text ([`BankTime::Unread`]).
    #[serde(
        default,
        deserialize_with = "lenient_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub invoice_date: Option<BankTime<Date>>,
    /// The point of sale (`point_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_id: Option<String>,
    /// Your id of the order (`store_order_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_order_id: Option<StoreOrderId>,
    /// When the order was created, in Kyiv time as the bank writes it, without an
    /// offset (`create_timestamp`).
    /// A value this SDK cannot read as such (with an offset or `Z`) keeps its text
    /// ([`BankTime::Unread`]), so one odd value does not fail the answer; offsets are
    /// never interpreted.
    #[serde(
        default,
        deserialize_with = "lenient_civil_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub create_timestamp: Option<BankTime<DateTime>>,
    /// The returns (`reverse_list`); empty in the answer of [`Client::order_info`].
    #[serde(default, deserialize_with = "null_as_default")]
    pub reverse_list: Vec<Reversal>,
    /// The buyer's masked card (`maskedCard`).
    #[serde(
        default,
        rename = "maskedCard",
        skip_serializing_if = "Option::is_none"
    )]
    pub masked_card: Option<MaskedCard>,
    /// The buyer's IBAN (`iban`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban: Option<Iban>,
}

impl OrderDetails {
    /// Whether the answer has at least one field of an order. A blank text is none.
    fn has_a_field(&self) -> bool {
        // Named one by one, so that a new field cannot be forgotten here.
        let Self {
            total_sum,
            source,
            invoice_number,
            invoice_date,
            point_id,
            store_order_id,
            create_timestamp,
            reverse_list,
            masked_card,
            iban,
        } = self;
        let texts = [
            source.as_ref().map(SalesChannel::as_str),
            invoice_number.as_deref(),
            point_id.as_deref(),
            store_order_id.as_ref().map(StoreOrderId::as_str),
            masked_card.as_ref().map(MaskedCard::as_str),
            iban.as_ref().map(Iban::as_str),
        ];
        total_sum.is_some()
            || invoice_date.is_some()
            || create_timestamp.is_some()
            || !reverse_list.is_empty()
            || texts.iter().flatten().any(|text| !text.trim().is_empty())
    }
}

/// The answer of `data` and `info`: one without any field of the order (`{}`, a shape
/// that changed) is refused rather than read as an order nothing is known of.
struct Answered(OrderDetails);

impl<'de> Deserialize<'de> for Answered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        let details = OrderDetails::deserialize(deserializer)?;
        if details.has_a_field() {
            Ok(Self(details))
        } else {
            Err(serde::de::Error::custom("no field of an order"))
        }
    }
}

/// A call that only reads [`OrderDetails`].
fn details(route: &'static str, order: &OrderId) -> Result<Call<OrderDetails>> {
    let request = read_only(by_order(route, order)?);
    let call: Call<Answered> =
        Call::json(request).naming_rows([ListOf::new::<Reversal>("reverse_list")]);
    Ok(call
        .with_decode_note(
            "no details of the order could be read from the answer (one without any \
             field of an order is refused)",
        )
        .map(|Answered(details)| details))
}

/// A call that changes something: an answer that cannot be read, a 3xx, a 408, a 5xx or
/// an unexpected success does not mean that nothing was done, and the error says so.
pub(crate) fn acting<T: DeserializeOwned + 'static>(
    request: ApiRequest,
    note: &'static str,
) -> Call<T> {
    Call::json(request.changes_state(note))
}

/// [`acting`] on `order`, whose new state the answer has: one about another order is
/// refused, as it says nothing of this one.
fn acting_on(request: ApiRequest, order: &OrderId, note: &'static str) -> Call<OrderStateInfo> {
    state_of(request.changes_state(note), order)
}

/// A call that answers with the state of `order`.
fn state_of(request: ApiRequest, order: &OrderId) -> Call<OrderStateInfo> {
    Call::json_about(
        request,
        order.as_str(),
        |info: &OrderStateInfo| info.order_id.as_str(),
        "the state of another order",
    )
}

/// The call of a return. The spec knows one status, `OK`; any other is the bank's error,
/// with the status as its code, since a refund that was not made must not look done.
fn returning(request: ApiRequest) -> Call<ReturnResult> {
    let request = request.changes_state(
        "the return may have been accepted: read the order with order_data (its \
         reverse_list) before sending it again",
    );
    let sent = request.clone();
    Call::new_at(request, move |answer: &Answer<'_>, now| {
        let Object(result) =
            decode_json::<Object<ReturnResult>>(*sent.method(), sent.route(), answer)?;
        if result.status == ReturnStatus::Ok {
            return Ok(result);
        }
        let error = sent.error(answer, now).or_code(result.status.as_str());
        Err(Error::Api(error))
    })
    .with_model_on::<ReturnResult>(StatusCode::OK)
}

/// Whether an order is paid off: the answer of [`Client::check_paid`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "CheckInstallmentsResponse")]
pub struct PaidStatus {
    /// Whether the buyer has paid every part (`fully_paid`): the order is
    /// `SUCCESS/DONE`.
    pub fully_paid: bool,
    /// Whether the bank can send the money of a return to the buyer's card
    /// (`bank_can_return_money_to_card`); `None` if the answer leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_can_return_money_to_card: Option<bool>,
}

#[derive(Serialize)]
struct OrderIdBody<'a> {
    order_id: &'a OrderId,
}

/// A call whose body is just `order_id`.
fn by_order(route: &'static str, order: &OrderId) -> Result<ApiRequest> {
    require_id(order.as_str(), "the order id is empty")?;
    ApiRequest::post(route).json(&OrderIdBody { order_id: order })
}

/// Marks a call that only reads as safe to repeat: the API has no `GET`, so the
/// transport would treat its `POST` as one that changes something.
pub(crate) fn read_only(request: ApiRequest) -> ApiRequest {
    request.retry(RetryClass::Safe)
}

monobank_core::endpoints! {
    pub(crate) mod order_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Creates an installment order; the buyer gets a push in the monobank app.
    ///
    /// `POST /api/order/create`, answered with `201 Created` (`200 OK` is taken as
    /// success too, for a repeat of the same `store_order_id`).
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--create).
    ///
    /// The order starts as `IN_PROCESS/WAITING_FOR_CLIENT`; what the buyer decides comes
    /// as a callback to [`CreateOrderRequest::result_callback`] or by polling
    /// [`order_state`](crate::LinkClient::order_state).
    ///
    /// The program in `available_programs` always carries `"type":"payment_installments"`,
    /// the spec's example value. The spec marks the field deprecated and not used, but the
    /// public sandbox refuses an order without it (400, checked on 2026-12-24). The stage
    /// and production were not checked.
    ///
    /// Sent once, never repeated by the SDK. The bank documents the call as idempotent
    /// by `store_order_id`: a second request with the same id creates nothing and
    /// answers with the order that exists. So after
    /// [`Error::Transport`](crate::Error::Transport) it is safe to send the same request
    /// again yourself.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (a field is wrong), 401 (the signature
    ///   or store id is wrong), 403 (the store may not create orders), 429, 500. After a
    ///   a 3xx, 408, a 5xx, or a success other than 201 or 200, the order may have been
    ///   created (the error's text says so): send the same request again, then read
    ///   [`order_state`](crate::LinkClient::order_state).
    ///   A success with an `errCode` is this error too: the order may exist, and
    ///   [`ApiError::id`](crate::ApiError::id) names it if the bank sent its id.
    ///   [`ApiError::description`](crate::ApiError::description) has the bank's
    ///   `message`, [`ApiError::trace_id`](crate::ApiError::trace_id) its `Trace-Id` for
    ///   support.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent: an empty
    ///   or too long store order id, a phone not in `+` and digits form, a total below
    ///   1 UAH (the spec's schema says 2 and its text says 1, so the bank may still
    ///   refuse 1 to 2 UAH), a product price that is not a positive number of
    ///   hryvnias, a VAT or initial payment that is negative or not in hryvnias (0 is
    ///   sent: the spec gives them no minimum), no products or no numbers of parts, a
    ///   number of parts outside 3 to 25, a source other than `INTERNET` or `STORE`, a
    ///   product with an empty name, count 0 or count over `i32::MAX`, a callback URL
    ///   that is not `https` with a host (plain `http` to another machine needs
    ///   [`allow_insecure_result_callback`](CreateOrderRequest::allow_insecure_result_callback))
    ///   or that a URL parser would not read as written, or
    ///   credentials that cannot be sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the order may exist.
    /// - [`Error::Decode`](crate::Error::Decode) (its text says so),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank accepted
    ///   the order but the answer cannot be read, or has a blank id; send the same
    ///   request again to get its id.
    ///
    /// # Examples
    ///
    /// ```
    /// use jiff::civil::date;
    /// use monobank_installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
    /// use monobank_installment::{Currency, Money, Phone, StoreOrderId, calls};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let price = Money::parse_major("2499.99", Currency::UAH)?;
    /// let order = CreateOrderRequest::new(
    ///     StoreOrderId::new("ORD-2024-001234"),
    ///     // In the sandbox a phone ending in 1 is approved.
    ///     Phone::new("+380501234561"),
    ///     price,
    ///     OrderInvoice::new("INV-2024-001234", date(2024, 1, 15), SalesChannel::Internet),
    ///     [3, 6, 10],
    ///     [Product::new("Телевізор", 1, price)],
    /// );
    /// // With the async client: `let created = client.create_order(&order).await?;`
    /// let call = calls::create_order(&order)?;
    /// assert_eq!(call.request().route(), "/api/order/create");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/order/create")]
    #[doc(alias = "create")]
    pub fn create_order(&self, request: &CreateOrderRequest) -> CreatedOrder {
        request.check()?;
        acting(
            ApiRequest::post(CREATE).json(request)?.expect(CREATED),
            "the order may have been created: send the same request again to get its id, \
             then read its state with order_state",
        )
        .with_answer_id("order_id")
    }

    /// The order's current state.
    ///
    /// `POST /api/order/state`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--state).
    ///
    /// Poll it when no callback came, and for states the bank sends no callback for
    /// (`IN_PROCESS/WAITING_FOR_CLIENT`). For a QR cart the docs say it answers 404 until
    /// the buyer scans the code; on 2026-12-24 the stage answered 400 with the message
    /// "Order [..] not found". Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (on the stage also a QR cart not scanned
    ///   yet, see above); 401; 404 (no such order, or a QR cart not scanned yet); 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `order` is blank;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode) (also an answer about another order),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/order/state")]
    #[doc(alias = "getOrderState")]
    pub fn order_state(&self, order: &OrderId) -> OrderStateInfo {
        state_of(read_only(by_order(STATE, order)?), order)
    }

    /// Confirms the sale: the installments start (`SUCCESS/ACTIVE`).
    ///
    /// `POST /api/order/confirm`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--confirm).
    ///
    /// Call it only in `IN_PROCESS/WAITING_FOR_STORE_CONFIRM`
    /// ([`OrderStateInfo::is_waiting_for_store_confirm`]), as
    /// [`order_state`](crate::LinkClient::order_state) says it, not a callback alone (a
    /// captured callback can be posted again). The docs say to hand over the goods in that
    /// state and then confirm; you can also confirm first and hand over when the answer is
    /// [`is_paid`](OrderStateInfo::is_paid), so that no goods leave without the bank's word.
    /// Not needed for a QR cart.
    ///
    /// Sent once. After [`Error::Transport`](crate::Error::Transport) read
    /// [`order_state`](crate::LinkClient::order_state): paid means it was confirmed; still
    /// waiting means it was not, and it can be sent again.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400; 401; 404 (no such order); 500. After a
    ///   a 3xx, 408, a 5xx, or a success other than 200, it may be confirmed (the error's
    ///   text says so): read [`order_state`](crate::LinkClient::order_state), do not repeat.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `order` is blank;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; it may be confirmed.
    /// - [`Error::Decode`](crate::Error::Decode) (its text says so),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank accepted
    ///   it, though the answer cannot be read, has no id or state, or is about another
    ///   order; read the state, do not repeat.
    #[doc(alias = "/api/order/confirm")]
    #[doc(alias = "confirm")]
    pub fn confirm_order(&self, order: &OrderId) -> OrderStateInfo {
        acting_on(
            by_order(CONFIRM, order)?,
            order,
            "the order may have been confirmed: read its state with order_state",
        )
    }

    /// Cancels the order from the store's side (`FAIL/REJECTED_BY_STORE`): the goods
    /// are not sold, the contract is annulled and the buyer's limit restored.
    ///
    /// `POST /api/order/reject`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--reject).
    ///
    /// Sent once: after [`Error::Transport`](crate::Error::Transport), read
    /// [`order_state`](crate::LinkClient::order_state) before sending it again.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400; 401; 404 (no such order); 500. After a
    ///   a 3xx, 408, a 5xx, or a success other than 200, it may be cancelled (the error's
    ///   text says so): read [`order_state`](crate::LinkClient::order_state), do not repeat.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `order` is blank;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; it may be cancelled.
    /// - [`Error::Decode`](crate::Error::Decode) (its text says so),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank accepted
    ///   it, though the answer cannot be read, has no id or state, or is about another
    ///   order; read the state, do not repeat.
    #[doc(alias = "/api/order/reject")]
    #[doc(alias = "reject")]
    pub fn reject_order(&self, order: &OrderId) -> OrderStateInfo {
        acting_on(
            by_order(REJECT, order)?,
            order,
            "the order may have been rejected: read its state with order_state",
        )
    }

    /// Returns goods of a `SUCCESS` order, in full or in part; the bank recomputes what
    /// the buyer still owes and gives the money back.
    ///
    /// `POST /api/order/return`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--return).
    ///
    /// The sum may not exceed what is still owed; several partial returns are allowed;
    /// a full return (the whole price of the goods) makes the order
    /// `SUCCESS/RETURNED`. The answer says the bank accepted the return.
    ///
    /// Sent once, never repeated: a repeat could return the money twice. After
    /// [`Error::Transport`](crate::Error::Transport), read
    /// [`order_data`](crate::LinkClient::order_data) (its `reverse_list`) before sending it again.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (a wrong sum, or more than is owed);
    ///   401; 404 (no such order); 500. After a 3xx, a 408, a 5xx, or a success other than
    ///   200, the money may have moved (the error's text says so): read
    ///   [`order_data`](crate::LinkClient::order_data) (its `reverse_list`) before
    ///   sending it again. The same holds for a 200 with a status other than `OK`, which is
    ///   this error too: [`ApiError::code`](crate::ApiError::code) has that status, if the
    ///   bank sent no code, and [`ApiError::description`](crate::ApiError::description) its
    ///   message.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent: a blank
    ///   order id or store return id, a sum below 1 UAH, or a VAT that is negative or
    ///   not in hryvnias.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the return may have
    ///   been accepted.
    /// - [`Error::Decode`](crate::Error::Decode) (its text says so),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank accepted
    ///   it and the money may have moved; do not repeat, read the order.
    #[doc(alias = "/api/order/return")]
    #[doc(alias = "returnOrder")]
    pub fn return_order(&self, request: &ReturnRequest) -> ReturnResult {
        request.check()?;
        returning(ApiRequest::post(RETURN).json(request)?)
    }

    /// The order's details: total, invoice, buyer's card and IBAN, and every return.
    ///
    /// `POST /api/order/data`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--data).
    ///
    /// Repeated after a temporary failure (it only reads). On 2026-12-24 the sandbox
    /// answered 400 with an empty body for a confirmed test order.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400; 401; 404 (no such order); 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `order` is blank;
    ///   nothing sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer without any field of
    ///   the order, and a return without a readable sum, whose number in the list the text
    ///   names.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/order/data")]
    #[doc(alias = "getOrderShortData")]
    pub fn order_data(&self, order: &OrderId) -> OrderDetails {
        details(DATA, order)?
    }

    /// The order's details without the returns: the older form of
    /// [`order_data`](crate::LinkClient::order_data).
    ///
    /// `POST /api/order/info`, deprecated by the bank.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--info).
    ///
    /// # Errors
    ///
    /// As [`order_data`](crate::LinkClient::order_data).
    #[doc(alias = "/api/order/info")]
    #[deprecated(note = "the bank deprecated /api/order/info; use `order_data`")]
    // The async and blocking forms run the deprecated pure call.
    #[allow(deprecated)]
    #[doc(alias = "getOrderShortInfo")]
    pub fn order_info(&self, order: &OrderId) -> OrderDetails {
        details(INFO, order)?
    }

    /// Whether the buyer has paid every part, and whether the bank can send the money
    /// of a return to the card.
    ///
    /// `POST /api/order/check/paid`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--check--paid).
    ///
    /// Works only for `SUCCESS` orders. Repeated after a temporary failure (it only
    /// reads). On 2026-12-24 the sandbox answered 400 with an empty body for a confirmed
    /// test order.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (also for an order that is not
    ///   `SUCCESS`); 401; 404 (no such order); 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `order` is blank;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/order/check/paid")]
    #[doc(alias = "checkInstallmentIsPaid")]
    pub fn check_paid(&self, order: &OrderId) -> PaidStatus {
        read_only(by_order(CHECK_PAID, order)?)
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    fn uah(kopecks: i64) -> Money {
        Money::new(kopecks, Currency::UAH)
    }

    fn order() -> CreateOrderRequest {
        CreateOrderRequest::new(
            StoreOrderId::new("ORD-1"),
            Phone::new("+380501234567"),
            uah(150_000),
            OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Internet),
            [3, 6],
            [Product::new("Стілець", 1, uah(150_000))],
        )
    }

    #[test]
    fn create_checks() {
        assert!(order().check().is_ok());
        let bad = [
            CreateOrderRequest {
                store_order_id: StoreOrderId::new(" "),
                ..order()
            },
            CreateOrderRequest {
                store_order_id: StoreOrderId::new("x".repeat(65)),
                ..order()
            },
            CreateOrderRequest {
                client_phone: Phone::new("0501234567"),
                ..order()
            },
            CreateOrderRequest {
                total_sum: uah(0),
                ..order()
            },
            CreateOrderRequest {
                total_sum: Money::new(100, Currency::USD),
                ..order()
            },
            CreateOrderRequest {
                products: Vec::new(),
                ..order()
            },
            CreateOrderRequest {
                products: vec![Product::new("", 1, uah(1))],
                ..order()
            },
            CreateOrderRequest {
                products: vec![Product::new("a", 0, uah(1))],
                ..order()
            },
            CreateOrderRequest {
                products: vec![Product::new("a", 1, uah(0))],
                ..order()
            },
            CreateOrderRequest {
                products: vec![Product::new("я".repeat(501), 1, uah(1))],
                ..order()
            },
            CreateOrderRequest::new(
                StoreOrderId::new("a"),
                Phone::new("+380501234567"),
                uah(100),
                OrderInvoice::new("INV", date(2024, 1, 1), SalesChannel::Store),
                [],
                [Product::new("a", 1, uah(1))],
            ),
            CreateOrderRequest::new(
                StoreOrderId::new("a"),
                Phone::new("+380501234567"),
                uah(100),
                OrderInvoice::new("INV", date(2024, 1, 1), SalesChannel::Store),
                [2],
                [Product::new("a", 1, uah(1))],
            ),
            CreateOrderRequest::new(
                StoreOrderId::new("a"),
                Phone::new("+380501234567"),
                uah(100),
                OrderInvoice::new(" ", date(2024, 1, 1), SalesChannel::Store),
                [3],
                [Product::new("a", 1, uah(1))],
            ),
            CreateOrderRequest::new(
                StoreOrderId::new("a"),
                Phone::new("+380501234567"),
                uah(100),
                OrderInvoice::new("INV", date(2024, 1, 1), SalesChannel::Store).point_id(""),
                [3],
                [Product::new("a", 1, uah(1))],
            ),
            order().seller_phone(Phone::new("+38 050")),
            order().vat(uah(-1)),
            order().initial_payment(uah(-1)),
            order().merchant_edrpou("12-34"),
            CreateOrderRequest::new(
                StoreOrderId::new("ORD-1"),
                Phone::new("+380501234561"),
                uah(100),
                OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Checkout),
                [3],
                [Product::new("Item", 1, uah(100))],
            ),
            CreateOrderRequest::new(
                StoreOrderId::new("ORD-1"),
                Phone::new("+380501234561"),
                uah(100),
                OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Marketplace),
                [3],
                [Product::new("Item", 1, uah(100))],
            ),
            CreateOrderRequest::new(
                StoreOrderId::new("ORD-1"),
                Phone::new("+380501234561"),
                uah(100),
                OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Internet),
                [3],
                [Product::new("Item", (i32::MAX as u32) + 1, uah(100))],
            ),
        ];
        for request in bad {
            assert!(request.check().is_err(), "{request:?}");
        }
        assert!(
            order()
                .vat(uah(1))
                .initial_payment(uah(1))
                .merchant_edrpou("12345678")
                .check()
                .is_ok()
        );
    }

    /// The spec: `total_sum` has `minimum: 2`, but its text on order errors says
    /// "мінімум 1 грн", so only what both refuse (below 1 UAH) is refused here.
    #[test]
    fn a_total_below_one_hryvnia_is_refused() {
        let total = |kopiykas| CreateOrderRequest {
            total_sum: uah(kopiykas),
            ..order()
        };
        let err = total(99).check().unwrap_err().to_string();
        assert!(err.contains("total_sum"), "{err}");
        for kopiykas in [100, 101, 199, 200] {
            assert!(total(kopiykas).check().is_ok(), "{kopiykas}");
        }
    }

    /// The spec gives `nds` (order and return) and `ext_initial_sum` no minimum, so 0
    /// is sent. A negative amount and another currency are still refused.
    #[test]
    fn vat_and_initial_payment_may_be_zero() {
        assert!(order().vat(uah(0)).check().is_ok());
        assert!(order().initial_payment(uah(0)).check().is_ok());
        let back = ReturnRequest::new(
            OrderId::new("o"),
            uah(100),
            StoreReturnId::new("r"),
            RefundMethod::Cash,
        );
        assert!(back.clone().vat(uah(0)).check().is_ok());
        let usd = Money::new(0, Currency::USD);
        assert!(order().vat(usd).check().is_err());
        assert!(order().initial_payment(usd).check().is_err());
        assert!(back.vat(usd).check().is_err());
    }

    /// `ReturnRequest.sum` has `minimum: 1`.
    #[test]
    fn a_return_below_one_hryvnia_is_refused() {
        let back = |kopiykas| {
            ReturnRequest::new(
                OrderId::new("o"),
                uah(kopiykas),
                StoreReturnId::new("r"),
                RefundMethod::Cash,
            )
        };
        let err = back(99).check().unwrap_err().to_string();
        assert!(err.contains("(sum)") && err.contains("1 UAH"), "{err}");
        assert!(back(100).check().is_ok());
        assert!(back(101).check().is_ok());
    }

    /// `Product.count` has `minimum: 1` and `Product.sum` has `minimum: 0.01`.
    #[test]
    fn product_minimums() {
        assert!(Product::new("a", 0, uah(1)).check().is_err());
        assert!(Product::new("a", 1, uah(0)).check().is_err());
        assert!(Product::new("a", 1, uah(1)).check().is_ok());
    }

    #[test]
    fn return_checks() {
        let ok = ReturnRequest::new(
            OrderId::new("o"),
            uah(100),
            StoreReturnId::new("r"),
            RefundMethod::Cash,
        );
        assert!(ok.check().is_ok());
        assert!(ok.vat(uah(-1)).check().is_err());
        for bad in [
            ReturnRequest::new(
                OrderId::new(""),
                uah(100),
                StoreReturnId::new("r"),
                RefundMethod::Cash,
            ),
            ReturnRequest::new(
                OrderId::new("o"),
                uah(0),
                StoreReturnId::new("r"),
                RefundMethod::Cash,
            ),
            ReturnRequest::new(
                OrderId::new("o"),
                uah(100),
                StoreReturnId::new(" "),
                RefundMethod::Cash,
            ),
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn order_state_helpers() {
        assert!(OrderState::Success.is_terminal() && OrderState::Success.is_success());
        assert!(OrderState::Fail.is_terminal() && !OrderState::Fail.is_success());
        assert!(!OrderState::InProcess.is_terminal());
        assert!(!OrderState::from("NEW_STATE").is_terminal());
        let info: OrderStateInfo = serde_json::from_str(
            r#"{"order_id":"o","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#,
        )
        .unwrap();
        assert!(info.is_waiting_for_store_confirm());
        // The flow depends on these two: an answer without them is not an order state.
        assert!(serde_json::from_str::<OrderStateInfo>(r#"{"state":"FAIL"}"#).is_err());
        assert!(serde_json::from_str::<OrderStateInfo>(r#"{"order_id":"o"}"#).is_err());
        assert!(serde_json::from_str::<OrderStateInfo>("null").is_err());
    }

    #[test]
    fn details_debug_masks_card_and_iban() {
        let details: OrderDetails = serde_json::from_str(
            r#"{"maskedCard":"5375 41** **** 1234","iban":"UA123456789012345678901234567"}"#,
        )
        .unwrap();
        let debug = format!("{details:?}");
        assert!(!debug.contains("5375 41"), "{debug}");
        assert!(!debug.contains("123456789012345678901"), "{debug}");
    }
}
