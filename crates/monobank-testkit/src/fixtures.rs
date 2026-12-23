//! Minimal JSON fixtures. Change fields with `serde_json::Value` before mounting or signing.
//! All amounts are in kopiyky.
use serde_json::{Value, json};

/// Personal client with no accounts or jars.
#[must_use]
pub fn client_info(id: &str) -> Value {
    json!({"clientId": id,"name":"Test","accounts":[],"jars":[]})
}

/// A settled UAH transaction at a given Unix second.
#[must_use]
pub fn statement_item(id: &str, time: i64, amount: i64) -> Value {
    json!({"id":id,"time":time,"description":"Coffee","mcc":5814,"originalMcc":5814,
        "hold":false,"amount":amount,"operationAmount":amount,"currencyCode":980,
        "commissionRate":0,"cashbackAmount":0,"balance":0})
}

/// A personal webhook carrying a [statement item](statement_item).
#[must_use]
pub fn statement_event(account: &str, item: &Value) -> Value {
    json!({"type":"StatementItem","data":{"account":account,"statementItem":item}})
}

/// A UAH invoice status for both the merchant API and webhooks.
#[must_use]
pub fn invoice(id: &str, status: &str, amount: i64) -> Value {
    json!({"invoiceId":id,"status":status,"amount":amount,"ccy":980})
}

/// An installment order waiting for the store to confirm it.
#[must_use]
pub fn callback(order_id: &str) -> Value {
    json!({"order_id":order_id,"state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"})
}
