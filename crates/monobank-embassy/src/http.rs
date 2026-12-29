use super::{Response, Sink};
use alloc::{format, string::ToString, vec::Vec};
use embedded_io_async::{Read, Write};
use monobank_core::{
    ApiRequest, Authorizer, Error, HeaderValue, Headers, InvalidRequest, Result, SignableRequest,
    StatusCode, TransportError,
};

pub(super) fn request(
    host: &str,
    req: &ApiRequest,
    auth: Option<&dyn Authorizer>,
) -> Result<Vec<u8>> {
    let path = req.path_and_query()?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || !path.starts_with('/')
        || !path.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
    {
        return Err(InvalidRequest::new("invalid host or request target").into());
    }
    let mut headers = req.headers();
    if let Some(auth) = auth {
        auth.authorize(&mut SignableRequest::new(
            req.method(),
            &req.path()?,
            req.query_string().as_deref(),
            req.body_bytes().unwrap_or_default(),
            headers.to_mut(),
        ))?;
    }
    headers.check()?;
    let method = req.method().as_str();
    let version = env!("CARGO_PKG_VERSION");
    let mut out = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: monobank-embassy/{version}\r\n"
    ).into_bytes();
    for (name, value) in headers.iter() {
        if matches!(
            name,
            "host" | "content-length" | "connection" | "transfer-encoding" | "user-agent"
        ) {
            return Err(InvalidRequest::new("reserved HTTP header").into());
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if let Some(body) = req.body_bytes() {
        out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    Ok(out)
}

fn invalid() -> Error {
    TransportError::device(false, true).into()
}
struct Reader<S> {
    socket: S,
    buf: [u8; 1024],
    pos: usize,
    end: usize,
}
impl<S: Read> Reader<S> {
    async fn available(&mut self) -> Result<&[u8]> {
        if self.pos == self.end {
            self.pos = 0;
            self.end = self
                .socket
                .read(&mut self.buf)
                .await
                .map_err(|_| invalid())?;
            if self.end == 0 {
                return Err(invalid());
            }
        }
        self.buf.get(self.pos..self.end).ok_or_else(invalid)
    }
    async fn until(&mut self, suffix: &[u8], limit: usize) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        while bytes.len() < limit {
            let byte = *self.available().await?.first().ok_or_else(invalid)?;
            self.pos += 1;
            bytes.push(byte);
            if bytes.ends_with(suffix) {
                return Ok(bytes);
            }
        }
        Err(invalid())
    }
}

fn parse(raw: &[u8]) -> Result<(StatusCode, Headers)> {
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut head = httparse::Response::new(&mut fields);
    if !head.parse(raw).map_err(|_| invalid())?.is_complete() {
        return Err(invalid());
    }
    let status = StatusCode::from_u16(head.code.ok_or_else(invalid)?).map_err(|_| invalid())?;
    let mut headers = Headers::new();
    for h in head.headers.iter() {
        let value = core::str::from_utf8(h.value).map_err(|_| invalid())?;
        headers.append(
            h.name.to_string(),
            HeaderValue::from_str(value).map_err(|_| invalid())?,
        );
    }
    headers.check().map_err(|_| invalid())?;
    Ok((status, headers))
}

pub(super) async fn exchange<S: Read + Write>(
    mut socket: S,
    req: &ApiRequest,
    head: &[u8],
    sink: &mut Option<&mut Sink<'_>>,
) -> Result<Response> {
    let send_error = |_| TransportError::device(false, false);
    socket.write_all(head).await.map_err(send_error)?;
    if let Some(body) = req.body_bytes() {
        socket.write_all(body).await.map_err(send_error)?;
    }
    socket.flush().await.map_err(send_error)?;
    let mut reader = Reader {
        socket,
        buf: [0; 1024],
        pos: 0,
        end: 0,
    };
    let raw = reader.until(b"\r\n\r\n", 8192).await?;
    let (status, headers) = parse(&raw)?;
    let mut body = Vec::new();
    if status == 204 {
        return Ok(Response {
            status,
            headers,
            body,
        });
    }
    let chunked = match headers.get_str("transfer-encoding") {
        None => false,
        Some(v) if v.eq_ignore_ascii_case("chunked") => true,
        _ => return Err(invalid()),
    };
    if headers.get_all("content-length").count() + headers.get_all("transfer-encoding").count() != 1
    {
        return Err(invalid());
    }
    let stream = req.expects(status) && sink.is_some();
    let limit = if stream {
        req.read_limit(status)
    } else {
        req.read_limit(status).min(32768)
    };
    let mut remaining = limit;
    loop {
        let mut size = if chunked {
            let line = reader.until(b"\r\n", 128).await?;
            let num = line
                .strip_suffix(b"\r\n")
                .and_then(|s| s.split(|b| *b == b';').next())
                .ok_or_else(invalid)?;
            if !num.iter().all(u8::is_ascii_hexdigit) {
                return Err(invalid());
            }
            usize::from_str_radix(core::str::from_utf8(num).map_err(|_| invalid())?, 16)
                .map_err(|_| invalid())?
        } else {
            let len = headers.get_str("content-length").ok_or_else(invalid)?;
            if !len.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            len.parse::<usize>().map_err(|_| invalid())?
        };
        if size == 0 && chunked {
            let mut budget = 4096;
            loop {
                let line = reader.until(b"\r\n", budget).await?;
                if line.len() == 2 {
                    break;
                }
                budget -= line.len();
            }
            break;
        }
        let Some(left) = remaining.checked_sub(size) else {
            if !req.expects(status) {
                // Only the status and headers are trustworthy on a truncated refusal.
                body.clear();
                break;
            }
            return Err(Error::ResponseTooLarge(
                monobank_core::ResponseTooLarge::new(*req.method(), req.route(), status, limit),
            ));
        };
        remaining = left;
        while size > 0 {
            let bytes = reader.available().await?;
            let n = size.min(bytes.len());
            let part = bytes.get(..n).ok_or_else(invalid)?;
            if let Some(emit) = sink.as_mut().filter(|_| stream) {
                emit(status, part)?;
            } else {
                body.extend_from_slice(part);
            }
            reader.pos += n;
            size -= n;
        }
        if !chunked {
            break;
        }
        reader.until(b"\r\n", 2).await?;
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}
