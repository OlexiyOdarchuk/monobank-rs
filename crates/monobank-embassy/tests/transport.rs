//! Run the transport over a fragmented in-memory socket.
use embassy_time::{Duration, Instant};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use monobank_core::{ApiRequest, Call, Error, RetryPolicy};
use monobank_embassy::{Client, Connect};
use std::collections::VecDeque;

#[derive(Default)]
struct Mock<'a> {
    replies: VecDeque<&'a [u8]>,
    requests: Vec<Vec<u8>>,
}
struct Socket<'a> {
    reply: &'a [u8],
    sent: &'a mut Vec<u8>,
}
impl ErrorType for Socket<'_> {
    type Error = ErrorKind;
}
impl Read for Socket<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
        let n = buf.len().min(3).min(self.reply.len());
        let (bytes, rest) = self.reply.split_at(n);
        buf.split_at_mut(n).0.copy_from_slice(bytes);
        self.reply = rest;
        Ok(n)
    }
}
impl Write for Socket<'_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        self.sent.extend(buf);
        Ok(buf.len())
    }
    async fn flush(&mut self) -> Result<(), ErrorKind> {
        Ok(())
    }
}
impl Connect for Mock<'_> {
    type Socket<'a>
        = Socket<'a>
    where
        Self: 'a;
    async fn connect(&mut self, host: &str) -> Result<Socket<'_>, ErrorKind> {
        assert_eq!(host, "api.monobank.ua");
        self.requests.push(Vec::new());
        let Some(reply) = self.replies.pop_front() else {
            return core::future::pending().await;
        };
        Ok(Socket {
            reply,
            sent: self.requests.last_mut().ok_or(ErrorKind::Other)?,
        })
    }
}
const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n7";
fn get() -> Call<u8> {
    Call::json(ApiRequest::get("/x").limiter_key("one"))
}

#[tokio::test]
async fn retry_then_limit_by_key() {
    let mut mock = Mock::default();
    mock.replies.extend([
        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n".as_slice(),
        OK,
        OK,
    ]);
    let mut client = Client::new("api.monobank.ua", mock).interval(Duration::from_millis(20));
    let start = Instant::now();
    assert_eq!(client.execute(get()).await.unwrap(), 7);
    assert!(start.elapsed() >= Duration::from_secs(1));
    let start = Instant::now();
    assert_eq!(client.execute(get()).await.unwrap(), 7);
    assert!(start.elapsed() >= Duration::from_millis(15));
    assert_eq!(client.into_inner().requests.len(), 3);
}

#[tokio::test]
async fn chunked_rows_and_request() {
    let mut mock = Mock::default();
    mock.replies.push_back(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[1\r\n3\r\n,2]\r\n0\r\n\r\n",
    );
    let mut client = Client::new("api.monobank.ua", mock);
    let mut seen = Vec::new();
    let call = Call::<Vec<u8>>::json(ApiRequest::get("/x/{id}").param("id", "a b"));
    client
        .execute_rows(call, |row| seen.push(row))
        .await
        .unwrap();
    assert_eq!(seen, [1, 2]);
    let mock = client.into_inner();
    assert!(mock.requests[0].starts_with(b"GET /x/a%20b HTTP/1.1\r\nHost: api.monobank.ua\r\n"));
}

#[tokio::test]
async fn deadline_and_bad_framing() {
    let mut mock = Mock::default();
    mock.replies
        .push_back(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\n7");
    let mut client = Client::new("api.monobank.ua", mock)
        .retry(RetryPolicy::none())
        .timeout(Duration::from_millis(50));
    assert!(client.execute(get()).await.is_err());
    assert!(matches!(client.execute(get()).await,Err(Error::Transport(e)) if e.is_timeout()));
}

#[tokio::test]
async fn verify_before_processing_or_acknowledging() {
    use monobank_core::Secret;
    use monobank_embassy::relay::Cursor;
    let mut mock = Mock::default();
    // Go interop vector from the personal webhook verification tests.
    let bank:monobank_personal::ServerKey=serde_json::from_value(serde_json::json!({
        "serverKeyId":"fixture","serverPubKey":"BIS/dWImK71pQAhXSPO+avpSrjFxVRgezjG2Y1HM/6SwjMQ9Y7KFnUaf7hXzHJ7bUyQmbm/QQH6HOC1g/EURrNg=","serverTimeMsec":1755509467397_i64
    })).unwrap();
    let event = concat!(
        "HTTP/1.1 200 OK\r\nX-Mono-Relay-Cursor: abcdefghijklmnop.3\r\n",
        "X-Sign: RmmBFNpzZgtWrY/uc4ifsNu0Ef/zpQpAVj7VFj/n5AkXagK8MSeEFUYNnqMZNj94S+bi1mj0Y26WnSt7mrdAYQ==\r\nContent-Length: 384\r\n\r\n",
        r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX"}}}"#
    );
    mock.replies.extend([
        b"HTTP/1.1 200 OK\r\nX-Mono-Relay-Cursor: abcdefghijklmnop.3\r\nX-Sign: test\r\nContent-Length: 2\r\n\r\n{}".as_slice(),
        event.as_bytes(),
        b"HTTP/1.1 204 No Content\r\nX-Mono-Relay-Cursor: abcdefghijklmnop.3\r\n\r\n",
    ]);
    let mut client = Client::new("api.monobank.ua", mock);
    let key = Secret::new("test");
    let mut cursor = Some(Cursor::parse("abcdefghijklmnop.1").unwrap());
    for bad in [
        "short.1",
        "abcdefghijklmnop.01",
        "abcdefghijklmnop.-1",
        "abcdefghijklmnop.18446744073709551616",
    ] {
        assert!(Cursor::parse(bad).is_err());
    }
    assert!(
        client
            .pull(&key, &mut cursor, &bank, |_, _| unreachable!())
            .await
            .is_err()
    );
    assert_eq!(cursor.as_ref().unwrap().as_str(), "abcdefghijklmnop.1");
    client
        .pull(&key, &mut cursor, &bank, |event, gap| {
            assert_eq!(event.unwrap().len(), 384);
            assert!(gap);
            Ok(())
        })
        .await
        .unwrap();
    client
        .pull(&key, &mut cursor, &bank, |event, gap| {
            assert!(event.is_none());
            assert!(!gap);
            Ok(())
        })
        .await
        .unwrap();
    let mock = client.into_inner();
    assert!(String::from_utf8_lossy(&mock.requests[2]).contains("after=abcdefghijklmnop.3"));
}

#[tokio::test]
async fn authorization_is_added_before_writing() {
    use monobank_core::{Secret, TokenAuth};
    let mut mock = Mock::default();
    mock.replies.push_back(OK);
    let mut client =
        Client::new("api.monobank.ua", mock).authorize(TokenAuth::new(Secret::new("fixture")));
    client.execute(get()).await.unwrap();
    assert!(
        String::from_utf8_lossy(&client.into_inner().requests[0]).contains("x-token: fixture\r\n")
    );
}

#[tokio::test]
async fn report_the_device_limit_and_keep_oversized_refusals() {
    let mut mock = Mock::default();
    mock.replies.extend([
        b"HTTP/1.1 200 OK\r\nContent-Length: 32769\r\n\r\n".as_slice(),
        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 17\r\nContent-Length: 9999999\r\n\r\n",
    ]);
    let mut client = Client::new("api.monobank.ua", mock).retry(RetryPolicy::none());
    assert!(
        matches!(client.execute(get()).await, Err(Error::ResponseTooLarge(e)) if e.limit() == 32768)
    );
    let err = client.execute(get()).await.unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status().as_u16(), 429);
    assert_eq!(api.retry_after(), Some(std::time::Duration::from_secs(17)));
}

#[tokio::test]
async fn interrupted_array_is_never_replayed() {
    let mut mock = Mock::default();
    mock.replies.extend([
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n[7,".as_slice(),
        OK,
    ]);
    let mut client = Client::new("api.monobank.ua", mock);
    let mut rows = Vec::new();
    let call = Call::<Vec<u8>>::json(ApiRequest::get("/rows"));
    assert!(
        client
            .execute_rows(call, |row| rows.push(row))
            .await
            .is_err()
    );
    assert_eq!(rows, [7]);
    assert_eq!(client.into_inner().requests.len(), 1);
}

#[tokio::test]
async fn a_known_clock_allows_http_date_retry_after() {
    let mut mock = Mock::default();
    mock.replies.push_back(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: Thu, 01 Jan 1970 00:00:17 GMT\r\nContent-Length: 0\r\n\r\n");
    let mut client = Client::new("api.monobank.ua", mock)
        .retry(RetryPolicy::none())
        .clock(|| Some(monobank_personal::Timestamp::UNIX_EPOCH));
    let error = client.execute(get()).await.unwrap_err();
    assert_eq!(
        error.api_error().unwrap().retry_after(),
        Some(std::time::Duration::from_secs(17))
    );
}

fn json_reply(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn stream_rates_larger_than_the_buffered_response_limit() {
    use monobank_embassy::{personal::calls, types::Currency};
    let usd = r#"{"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateSell":42.0}"#;
    let eur = r#"{"currencyCodeA":978,"currencyCodeB":980,"date":1552392228,"rateBuy":44.5}"#;
    let body = format!("[{}{eur}]", format!("{usd},").repeat(500));
    assert!(body.len() > 32768);
    let reply = json_reply(&body);
    let mut mock = Mock::default();
    mock.replies.push_back(reply.as_bytes());
    let mut client = Client::new("api.monobank.ua", mock);
    let mut count = 0;
    let mut euro = None;
    client
        .execute_rows(calls::rates().unwrap(), |rate| {
            count += 1;
            if rate.currency_code_a == Currency::EUR && rate.currency_code_b == Currency::UAH {
                euro = rate.rate_buy;
            }
        })
        .await
        .unwrap();
    assert_eq!(count, 501);
    assert_eq!(euro, Some(44.5));
    assert!(client.into_inner().requests[0].starts_with(b"GET /bank/currency HTTP/1.1\r\n"));
}

#[tokio::test]
async fn compact_statement_keeps_account_amount_and_rejects_missing_fields() {
    use monobank_embassy::{
        StatementSummary,
        personal::{AccountId, Timestamp, calls},
    };
    let row = r#"{"id":"tx1","time":1552392228,"amount":-95000,"operationAmount":-2300,"currencyCode":840,"balance":100500,"hold":true,"description":"private","counterName":"hidden","future":{"nested":[1,2]}}"#;
    let reply = json_reply(&format!("[{row}]"));
    let missing = json_reply(&format!("[{}]", row.replace("\"amount\":-95000,", "")));
    let mut mock = Mock::default();
    mock.replies.extend([reply.as_bytes(), missing.as_bytes()]);
    let mut client = Client::new("api.monobank.ua", mock);
    let call = || {
        calls::statement(
            &AccountId::default_account(),
            Timestamp::from_second(1552392200).unwrap(),
            None,
            Timestamp::from_second(1552392300).unwrap(),
        )
        .unwrap()
    };
    let mut first = None;
    client
        .execute_rows_as::<StatementSummary>(call(), |row| first = Some(row))
        .await
        .unwrap();
    let row = first.unwrap();
    assert_eq!(row.id.as_str(), "tx1");
    assert_eq!(row.time.as_second(), 1552392228);
    assert_eq!(row.amount, -95000);
    assert_eq!(row.balance, 100500);
    assert!(row.hold);
    assert!(matches!(
        client
            .execute_rows_as::<StatementSummary>(call(), |_| unreachable!())
            .await,
        Err(Error::Decode(_))
    ));
}
