//! Just enough of BER (X.690) to find the PDF in a CMS `SignedData` (RFC 5652), the
//! format of a `.p7s` file. The bytes come from outside: every length is checked
//! against what is there, and nothing recurses.

use core::fmt;

use crate::prelude::*;

/// 1.2.840.113549.1.7.2, `id-signedData`, without its tag and length.
const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const OCTET_STRING_IN_CHUNKS: u8 = 0x24;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const EXPLICIT_0: u8 = 0xa0;
/// How deep chunks may lie in chunks: one level is usual.
const MAX_CHUNK_DEPTH: usize = 16;

/// Why [`extract_pdf`] found no PDF. It never quotes the letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractPdfError(&'static str);

impl fmt::Display for ExtractPdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl core::error::Error for ExtractPdfError {}

const MALFORMED: ExtractPdfError =
    ExtractPdfError("the letter is neither a PDF nor a complete CMS SignedData envelope");
const DETACHED: ExtractPdfError =
    ExtractPdfError("the envelope has a signature but no content (a detached signature)");
const NOT_A_PDF: ExtractPdfError = ExtractPdfError("the signed content is not a PDF");

/// The PDF of a guarantee letter, as
/// [`Client::guarantee_letter_pdf`](crate::LinkClient::guarantee_letter_pdf) returns
/// it: a letter that is already a PDF as it is, or the content of a CMS `SignedData`
/// envelope (a signed PDF, `.p7s`). DER and BER are read, indefinite lengths and
/// content in several chunks included.
///
/// **The signature is not verified**, nor who signed: this only unpacks. Keep the
/// letter as received if you need the signed document.
///
/// # Errors
///
/// [`ExtractPdfError`] for anything else: a detached signature (no PDF inside), signed
/// content that is not a PDF, a cut or malformed envelope, or bytes after it.
///
/// ```
/// use monobank_installment::guarantee::extract_pdf;
///
/// let letter = b"%PDF-1.7 ...";
/// assert_eq!(&*extract_pdf(letter)?, letter);
/// assert!(extract_pdf(b"<html>").is_err());
/// # Ok::<_, monobank_installment::guarantee::ExtractPdfError>(())
/// ```
pub fn extract_pdf(letter: &[u8]) -> Result<Cow<'_, [u8]>, ExtractPdfError> {
    if is_pdf(letter) {
        return Ok(Cow::Borrowed(letter));
    }
    let pdf = signed_content(letter)?;
    if !is_pdf(&pdf) {
        return Err(NOT_A_PDF);
    }
    Ok(pdf)
}

/// Whether `body` begins as a letter does: a PDF, or a CMS `SignedData` envelope.
pub(crate) fn looks_like_letter(body: &[u8]) -> bool {
    is_pdf(body)
        || header(body)
            .filter(|outer| outer.id == SEQUENCE)
            .and_then(|outer| body.get(outer.len..))
            .and_then(|content| expect(content, OID))
            .is_some_and(|(oid, _)| oid == SIGNED_DATA)
}

fn is_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF")
}

/// The identifier and length octets of an element.
struct Header {
    id: u8,
    /// Of the header itself.
    len: usize,
    /// Of the content, never past the end of the input; `None` if indefinite.
    content: Option<usize>,
}

fn header(bytes: &[u8]) -> Option<Header> {
    let (&id, mut rest) = bytes.split_first()?;
    // Zero is the end of an indefinite element, not an element.
    if id == 0 {
        return None;
    }
    // A tag number past 30 takes more bytes.
    if id & 0x1f == 0x1f {
        loop {
            let (&digit, tail) = rest.split_first()?;
            rest = tail;
            if digit & 0x80 == 0 {
                break;
            }
        }
    }
    let (&first, tail) = rest.split_first()?;
    rest = tail;
    let content = match first {
        // Only an element made of elements may leave its length open.
        0x80 if id & 0x20 != 0 => None,
        0x80 => return None,
        0..0x80 => Some(usize::from(first)),
        _ => {
            // Four octets already allow 4 GiB.
            let octets = usize::from(first & 0x7f);
            if octets > 4 {
                return None;
            }
            let digits = rest.get(..octets)?;
            rest = rest.get(octets..)?;
            let length = digits.iter().fold(0_u64, |n, &d| n << 8 | u64::from(d));
            Some(usize::try_from(length).ok()?)
        }
    };
    if content.is_some_and(|length| length > rest.len()) {
        return None;
    }
    Some(Header {
        id,
        len: bytes.len() - rest.len(),
        content,
    })
}

/// The first element of `bytes`: its identifier, its content and what follows it. The
/// end of an indefinite element is found by counting the open ones.
///
/// Deep nesting costs time, not stack: each level read scans what is inside it again,
/// and only the fixed path to the content and [`MAX_CHUNK_DEPTH`] levels are read.
fn element(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let first = header(bytes)?;
    let body = bytes.get(first.len..)?;
    if let Some(length) = first.content {
        return Some((first.id, body.get(..length)?, body.get(length..)?));
    }
    let mut open = 1_usize;
    let mut rest = body;
    loop {
        if let Some(after) = rest.strip_prefix(&[0, 0]) {
            open -= 1;
            if open == 0 {
                let content = body.get(..body.len() - rest.len())?;
                return Some((first.id, content, after));
            }
            rest = after;
        } else {
            let next = header(rest)?;
            if next.content.is_none() {
                open += 1;
            }
            rest = rest.get(next.len + next.content.unwrap_or(0)..)?;
        }
    }
}

/// The content of the first element of `bytes`, which must be an `id`, and what
/// follows it.
fn expect(bytes: &[u8], id: u8) -> Option<(&[u8], &[u8])> {
    element(bytes)
        .filter(|(found, ..)| *found == id)
        .map(|(_, content, rest)| (content, rest))
}

/// The `eContent` of a `ContentInfo` holding `SignedData`:
///
/// ```text
/// ContentInfo ::= SEQUENCE { contentType OID, content [0] EXPLICIT SignedData }
/// SignedData ::= SEQUENCE { version INTEGER, digestAlgorithms SET,
///     encapContentInfo SEQUENCE { eContentType OID,
///         eContent [0] EXPLICIT OCTET STRING OPTIONAL }, ... }
/// ```
fn signed_content(letter: &[u8]) -> Result<Cow<'_, [u8]>, ExtractPdfError> {
    let encapsulated = || {
        let (info, after) = expect(letter, SEQUENCE)?;
        let (oid, rest) = expect(info, OID)?;
        if !after.is_empty() || oid != SIGNED_DATA {
            return None;
        }
        let (explicit, _) = expect(rest, EXPLICIT_0)?;
        let (signed, _) = expect(explicit, SEQUENCE)?;
        let (_, rest) = expect(signed, INTEGER)?;
        let (_, rest) = expect(rest, SET)?;
        let (encapsulated, _) = expect(rest, SEQUENCE)?;
        expect(encapsulated, OID).map(|(_, content)| content)
    };
    let rest = encapsulated().ok_or(MALFORMED)?;
    if rest.is_empty() {
        return Err(DETACHED);
    }
    let octets = || {
        let (explicit, _) = expect(rest, EXPLICIT_0)?;
        match element(explicit)? {
            (OCTET_STRING, content, []) => Some(Cow::Borrowed(content)),
            (OCTET_STRING_IN_CHUNKS, content, []) => joined(content).map(Cow::Owned),
            _ => None,
        }
    };
    octets().ok_or(MALFORMED)
}

/// The chunks of an `OCTET STRING` put together; a chunk may be in chunks itself.
fn joined(content: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    // What is left of each level that is open.
    let mut open = vec![content];
    while let Some(level) = open.pop() {
        if level.is_empty() {
            continue;
        }
        let (id, inner, after) = element(level)?;
        open.push(after);
        match id {
            OCTET_STRING => out.extend_from_slice(inner),
            OCTET_STRING_IN_CHUNKS if open.len() < MAX_CHUNK_DEPTH => open.push(inner),
            _ => return None,
        }
    }
    Some(out)
}
