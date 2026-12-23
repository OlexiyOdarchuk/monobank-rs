use crate::{AcquiringWebhookSigner, PersonalWebhookSigner, invalid};
use http::Method;
use jiff::Timestamp;
use monobank_core::Result;
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use std::cmp::Reverse;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A loopback bank. Keep it alive while clients use [`Self::base_url`].
/// Mount each route once per server. The first matching response wins.
pub struct MockMonobank(MockServer);

// The address is all a test needs to tell servers apart; the mocks behind it hold
// fixture bodies that would only flood a failing assert's output.
impl std::fmt::Debug for MockMonobank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockMonobank")
            .field("base_url", &self.0.uri())
            .finish_non_exhaustive()
    }
}

impl MockMonobank {
    /// Starts an empty server. Unmatched requests get HTTP 404.
    pub async fn start() -> Self {
        Self(
            MockServer::builder()
                .disable_request_recording()
                .start()
                .await,
        )
    }

    /// The URL for the SDK's client builders.
    #[must_use]
    pub fn base_url(&self) -> String {
        self.0.uri()
    }

    /// Serves a fixed HTTP 200 JSON response for an exact method and path.
    /// Ignores the query and body. Use a path starting with `/`, without a query.
    pub async fn mount_json(&self, verb: Method, route: &str, body: &Value) {
        let route = route.to_owned();
        Mock::given(move |r: &Request| r.method == verb && r.url.path() == route)
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&self.0)
            .await;
    }

    /// Serves `GET /personal/client-info`.
    pub async fn mount_client_info(&self, info: &Value) {
        self.mount_json(Method::GET, "/personal/client-info", info)
            .await;
    }

    /// Serves a rate array at `GET /bank/currency`.
    pub async fn mount_rates(&self, rates: &Value) {
        self.mount_json(Method::GET, "/bank/currency", rates).await;
    }

    /// Serves the personal signer's public key at `GET /bank/sync`.
    pub async fn mount_server_key(&self, signer: &PersonalWebhookSigner) {
        self.mount_json(
            Method::GET,
            "/bank/sync",
            &json!({
                "serverKeyId":signer.id,"serverPubKey":signer.public,
                "serverTimeMsec":Timestamp::now().as_millisecond()
            }),
        )
        .await;
    }

    /// Serves the merchant signer's public key at `GET /api/merchant/pubkey`.
    pub async fn mount_pubkey(&self, signer: &AcquiringWebhookSigner) {
        self.mount_json(
            Method::GET,
            "/api/merchant/pubkey",
            &json!({"key":signer.public}),
        )
        .await;
    }

    /// Serves `GET /api/merchant/invoice/status` for the fixture's `invoiceId`.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` without a nonempty string `invoiceId`.
    pub async fn mount_invoice_status(&self, invoice: &Value) -> Result<()> {
        let id = invoice
            .get("invoiceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("missing invoiceId"))?;
        Mock::given(method("GET"))
            .and(path("/api/merchant/invoice/status"))
            .and(query_param("invoiceId", id))
            .respond_with(ResponseTemplate::new(200).set_body_json(invoice))
            .mount(&self.0)
            .await;
        Ok(())
    }

    /// Serves `GET /personal/statement/{account}/{from}[/{to}]` for one account.
    /// Both Unix seconds are inclusive. An omitted end means now. Each page holds
    /// the newest 500 matching rows, in input order for ties.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if a row lacks an integer `time`.
    pub async fn mount_statements(&self, account: &str, rows: Vec<Value>) -> Result<()> {
        let mut timed = Vec::with_capacity(rows.len());
        for row in rows {
            let time = row
                .get("time")
                .and_then(Value::as_i64)
                .ok_or_else(|| invalid("missing statement time"))?;
            timed.push((time, row));
        }
        timed.sort_by_key(|(time, _)| Reverse(*time));
        let account = account.to_owned();
        Mock::given(method("GET"))
            .and(move |r: &Request| {
                r.url
                    .path()
                    .strip_prefix("/personal/statement/")
                    .and_then(|rest| rest.split('/').next())
                    .is_some_and(|id| percent_decode_str(id).eq(account.bytes()))
            })
            .respond_with(move |r: &Request| {
                let Some((from, to)) = window(r.url.path(), Timestamp::now().as_second()) else {
                    return ResponseTemplate::new(400)
                        .set_body_json(json!({"errorDescription":"Invalid period"}));
                };
                let start = timed.partition_point(|(time, _)| *time > to);
                let page: Vec<_> = timed
                    .iter()
                    .skip(start)
                    .take_while(|(time, _)| *time >= from)
                    .take(500)
                    .map(|(_, row)| row)
                    .collect();
                ResponseTemplate::new(200).set_body_json(page)
            })
            .mount(&self.0)
            .await;
        Ok(())
    }
}

fn window(path: &str, now: i64) -> Option<(i64, i64)> {
    let mut parts = path.split('/').skip(4);
    let from: i64 = parts.next()?.parse().ok()?;
    let to = parts
        .next()
        .map(str::parse)
        .transpose()
        .ok()?
        .unwrap_or(now);
    (parts.next().is_none() && to > from && to.saturating_sub(from) <= 2_682_000)
        .then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::window;

    #[test]
    fn accepts_the_maximum_period_and_rejects_malformed_or_empty_windows() {
        assert_eq!(
            window("/personal/statement/0/1/2682001", 0),
            Some((1, 2682001))
        );
        assert_eq!(window("/personal/statement/0/1", 2), Some((1, 2)));
        for period in [
            "1/2682002",
            "1/1",
            "2/1",
            "1/no",
            "no/2",
            "1/2/3",
            "1/",
            "1",
            "",
        ] {
            assert_eq!(window(&format!("/personal/statement/0/{period}"), 1), None);
        }
    }
}
