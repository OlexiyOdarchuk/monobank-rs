//! Lists read row by row, so that a row which cannot be read does not cost the others.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use serde::Deserializer;
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;

use crate::Method;
use crate::any_json::AnyJson;
use crate::call::{read_json, repaired_text};
use crate::error::{Escaped, bank_id};

/// One row of a list in the bank's answer cannot be read and was left out.
///
/// The streams and iterators over a list give it as [`Error::Row`](crate::Error::Row), and
/// go on: the other rows still come, but the list is **not complete**. So do not reconcile
/// or sum what they gave as if it were the whole list, and do not move a mark of how far
/// you have read past such a row: it would never be read again. A call that returns the
/// whole list at once fails instead, and its
/// [`DecodeError::row`](crate::DecodeError::row) says which row it was.
///
/// `Display` and `Debug` name the call, the row's place, the field and, in acquiring, the
/// bank's id of the payment or subscription; never another value or the row's text, which
/// may be personal data.
#[derive(Clone, PartialEq, Eq)]
pub struct RowError(Box<Inner>);

#[derive(Clone, PartialEq, Eq)]
struct Inner {
    number: usize,
    list: Option<&'static str>,
    call: Option<(Method, &'static str)>,
    field: Option<String>,
    kind: RowErrorKind,
    id: Option<(&'static str, String)>,
    /// The row's time in Unix seconds, for a walk by time.
    time: Option<i64>,
    /// Tells the row's text from others without keeping it.
    mark: u128,
}

/// What is wrong with a row ([`RowError::kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RowErrorKind {
    /// It is `null`, a list or a plain value.
    NotAnObject,
    /// A field the SDK cannot do without did not come.
    MissingField,
    /// A field the SDK reads came twice: it can't be known which value is right.
    RepeatedField,
    /// Something in it has another form than the SDK reads.
    Unreadable,
}

impl RowError {
    /// Which row of its list it is, counting from 1. A stream reads many answers, and the
    /// number counts anew in each.
    #[must_use]
    pub fn number(&self) -> usize {
        self.0.number
    }

    /// The field of the answer that has the list (`booked`), `None` when the answer is the
    /// list.
    #[must_use]
    pub fn list(&self) -> Option<&'static str> {
        self.0.list
    }

    /// The path template of the call, such as `/personal/statement/{account}/{from}/{to}`
    /// (no ids); `None` for a row you read yourself.
    #[must_use]
    pub fn route(&self) -> Option<&'static str> {
        self.0.call.map(|(_, route)| route)
    }

    /// What is wrong with the row.
    #[must_use]
    pub fn kind(&self) -> RowErrorKind {
        self.0.kind
    }

    /// The field that is missing, came twice or cannot be read, with the ones it is inside
    /// of (`transactionAmount.amount`). `None` if that is not one field.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        self.0.field.as_deref()
    }

    /// The bank's id in the row by which to look it up: in acquiring an `invoiceId`, `rrn`
    /// or `subscriptionId`, if the row has one that can be read.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.0.id.as_ref().map(|(_, id)| id.as_str())
    }

    /// The row's time in Unix seconds, if the list has one and it can be read.
    #[doc(hidden)]
    #[must_use]
    pub fn time(&self) -> Option<i64> {
        self.0.time
    }

    /// The same for two rows with the same text.
    #[doc(hidden)]
    #[must_use]
    pub fn mark(&self) -> u128 {
        self.0.mark
    }

    /// The place and what is wrong, as part of a longer text.
    pub(crate) fn write_place(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = &self.0;
        write!(f, "row {} of ", e.number)?;
        match e.list {
            Some(list) => write!(f, "`{list}`")?,
            None => f.write_str("the list")?,
        }
        f.write_str(" cannot be read")?;
        let field = e.field.as_deref().map(Escaped);
        match (e.kind, field) {
            (RowErrorKind::NotAnObject, _) => f.write_str(": it is not an object")?,
            (RowErrorKind::MissingField, Some(field)) => write!(f, ": no `{field}`")?,
            (RowErrorKind::RepeatedField, Some(field)) => {
                write!(f, ": a repeated field `{field}`")?;
            }
            (_, Some(field)) => write!(f, ": `{field}` has another form than expected")?,
            (_, None) => {}
        }
        match &e.id {
            Some((name, id)) => write!(f, "; its {name} is {}", Escaped(id)),
            None => Ok(()),
        }
    }
}

impl fmt::Display for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((method, route)) = self.0.call {
            write!(f, "in the answer of monobank to {method} {route} ")?;
        }
        self.write_place(f)
    }
}

impl fmt::Debug for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RowError")
            .field("number", &self.0.number)
            .field("list", &self.0.list)
            .field("route", &self.route())
            .field("kind", &self.0.kind)
            .field("field", &self.0.field)
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}

impl core::error::Error for RowError {}

/// The answer to one call of a pager: the rows that could be read, and a [`RowError`] for
/// each that could not. The pager's `take` gives both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rows<P> {
    page: P,
    lost: Vec<RowError>,
}

impl<P> From<P> for Rows<P> {
    /// An answer of which every row could be read.
    fn from(page: P) -> Self {
        Self {
            page,
            lost: Vec::new(),
        }
    }
}

impl<P> Rows<P> {
    #[cfg(feature = "tokio")]
    pub(crate) fn has_lost(&self) -> bool {
        !self.lost.is_empty()
    }

    #[doc(hidden)]
    pub fn into_parts(self) -> (P, Vec<RowError>) {
        (self.page, self.lost)
    }

    /// The same rows, their page made into something else.
    #[doc(hidden)]
    pub fn map<Q>(self, f: impl FnOnce(P) -> Q) -> Rows<Q> {
        Rows {
            page: f(self.page),
            lost: self.lost,
        }
    }
}

impl<T> Rows<Vec<T>> {
    /// The rows in the order they came, an `Err` in the place of each that cannot be read:
    /// for a pager that takes them one at a time.
    pub fn into_rows(self) -> impl Iterator<Item = Result<T, RowError>> {
        in_place(self.page, self.lost)
    }
}

/// `rows` with the lost ones of their list, by number, each in its place.
#[doc(hidden)]
pub fn in_place<T>(
    rows: Vec<T>,
    lost: impl IntoIterator<Item = RowError>,
) -> impl Iterator<Item = Result<T, RowError>> {
    let mut rows = rows.into_iter();
    let mut lost = lost.into_iter().peekable();
    let mut number = 0;
    core::iter::from_fn(move || {
        number += 1;
        if let Some(row) = lost.next_if(|row| row.number() <= number) {
            return Some(Err(row));
        }
        match rows.next() {
            Some(row) => Some(Ok(row)),
            None => lost.next().map(Err),
        }
    })
}

/// A list of an answer whose rows are read one by one.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ListOf {
    /// The fields that lead to it, joined by dots; empty when the answer is the list.
    path: &'static str,
    problem: fn(&str) -> Option<Problem>,
    ids: &'static [&'static str],
    time: fn(&str) -> Option<i64>,
}

impl fmt::Debug for ListOf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ListOf").field(&self.path).finish()
    }
}

type Problem = (RowErrorKind, Option<String>);

impl ListOf {
    /// The list at `path`, whose rows are read as `R`.
    #[must_use]
    pub const fn new<R: DeserializeOwned>(path: &'static str) -> Self {
        Self {
            path,
            problem: problem::<R>,
            ids: &[],
            time: |_| None,
        }
    }

    /// The fields that may have a row's id, the first that does counts. Only the bank's own
    /// ids, as the error's texts show them.
    #[must_use]
    pub const fn with_ids(mut self, ids: &'static [&'static str]) -> Self {
        self.ids = ids;
        self
    }

    /// Reads a row's time from its text, in Unix seconds.
    #[must_use]
    pub const fn with_time(mut self, time: fn(&str) -> Option<i64>) -> Self {
        self.time = time;
        self
    }

    /// The error of the row `number`, from 1, with this text; `None` if it can be read.
    fn check(&self, number: usize, row: &str) -> Option<RowError> {
        let (kind, field) = (self.problem)(row)?;
        let json: AnyJson = serde_json::from_str(row).unwrap_or_default();
        let id = |name: &&'static str| Some((*name, bank_id(name, &json)?));
        let list = self.path.rsplit('.').next().filter(|name| !name.is_empty());
        Some(RowError(Box::new(Inner {
            number,
            list,
            call: None,
            field,
            kind,
            id: self.ids.iter().find_map(id),
            time: (self.time)(row),
            mark: mark(row),
        })))
    }

    /// One row, from its JSON text.
    ///
    /// # Errors
    ///
    /// It is not an `R`, which is to be the type the list is made with.
    pub fn read<R: DeserializeOwned>(&self, number: usize, row: &[u8]) -> Result<R, RowError> {
        let text = repaired_text(row);
        let text = text.as_deref().unwrap_or(row);
        let text = core::str::from_utf8(text).unwrap_or_default().trim_ascii();
        if let Some(error) = self.check(number, text) {
            return Err(error);
        }
        serde_json::from_str(text).map_err(|_| {
            RowError(Box::new(Inner {
                number,
                list: None,
                call: None,
                field: None,
                kind: RowErrorKind::Unreadable,
                id: None,
                time: None,
                mark: mark(text),
            }))
        })
    }
}

/// Why `row` is no `R`.
fn problem<R: DeserializeOwned>(row: &str) -> Option<Problem> {
    if !row.starts_with('{') {
        return Some((RowErrorKind::NotAnObject, None));
    }
    if serde_json::from_str::<R>(row).is_ok() {
        return None;
    }
    let json: AnyJson = serde_json::from_str(row).unwrap_or_default();
    Some(json.misfit::<R>())
}

/// FNV-1a of 128 bits: it only has to tell the few rows of one walk apart.
fn mark(text: &str) -> u128 {
    const BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    text.bytes().fold(BASIS, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(PRIME)
    })
}

/// Reads an answer without the rows of `lists` that cannot be read. The error is that of
/// the answer as a whole, when more than such rows is wrong with it.
pub(crate) fn read_rows<P: DeserializeOwned>(
    body: &[u8],
    lists: &[ListOf],
    call: (Method, &'static str),
) -> serde_json::Result<Rows<P>> {
    // Most answers have no such row, and then one pass is enough.
    let whole = match read_json::<P>(body) {
        Ok(page) if !may_have_list_rows(body) => return Ok(Rows::from(page)),
        read => read,
    };
    let repaired = repaired_text(body);
    let Ok(text) = core::str::from_utf8(repaired.as_deref().unwrap_or(body)) else {
        return whole.map(Rows::from);
    };
    let mut lost = Vec::new();
    // What goes in the place of a part of the text: the rows of a list that can be read.
    let mut parts = Vec::new();
    for list in lists {
        let Some(rows) = rows_at(text, list.path) else {
            continue;
        };
        let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
            continue;
        };
        let start = offset(text, first.get());
        let end = offset(text, last.get()) + last.get().len();
        let mut kept = String::new();
        let before = lost.len();
        for (at, row) in rows.iter().enumerate() {
            if let Some(mut error) = list.check(at + 1, row.get()) {
                error.0.call = Some(call);
                lost.push(error);
                continue;
            }
            if !kept.is_empty() {
                kept.push(',');
            }
            kept.push_str(row.get());
        }
        if lost.len() > before {
            parts.push((start, end, kept));
        }
    }
    if lost.is_empty() {
        return whole.map(Rows::from);
    }
    parts.sort_by_key(|(start, ..)| *start);
    let mut rest = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, kept) in parts {
        rest.push_str(text.get(at..start).unwrap_or_default());
        rest.push_str(&kept);
        at = end;
    }
    rest.push_str(text.get(at..).unwrap_or_default());
    match serde_json::from_str(&rest) {
        Ok(page) => Ok(Rows { page, lost }),
        Err(error) => Err(whole.err().unwrap_or(error)),
    }
}

/// Whether a row may be a list, of which `serde` reads a struct field by field: a list that
/// begins another one, or comes after a comma. Also `true` for such a text, which costs only
/// time.
pub(crate) fn may_have_list_rows(body: &[u8]) -> bool {
    let mut before = 0;
    body.iter().any(|&byte| {
        let found = byte == b'[' && matches!(before, b'[' | b',');
        if !byte.is_ascii_whitespace() {
            before = byte;
        }
        found
    })
}

/// Where `part`, a slice of `text`, starts in it.
fn offset(text: &str, part: &str) -> usize {
    (part.as_ptr() as usize).saturating_sub(text.as_ptr() as usize)
}

/// The rows of the list at `path`, each as its text.
fn rows_at<'a>(text: &'a str, path: &str) -> Option<Vec<&'a RawValue>> {
    let mut at = text;
    for key in path.split('.').filter(|key| !key.is_empty()) {
        at = field(at, key)?;
    }
    serde_json::from_str(at).ok()
}

/// The text of the field `key` of an object, if it came once.
fn field<'a>(object: &'a str, key: &str) -> Option<&'a str> {
    struct Find<'k>(&'k str);

    impl<'de> Visitor<'de> for Find<'_> {
        type Value = Option<&'de RawValue>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut found = None;
            while let Some(key) = map.next_key::<String>()? {
                if key != self.0 {
                    map.next_value::<IgnoredAny>()?;
                } else if found.replace(map.next_value()?).is_some() {
                    return Err(serde::de::Error::custom("a repeated field"));
                }
            }
            Ok(found)
        }
    }

    let found = serde_json::Deserializer::from_str(object).deserialize_map(Find(key));
    Some(found.ok()??.get())
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;

    use serde::Deserialize;

    use super::*;
    use crate::{Answer, ApiRequest, Call, DecodeError, Error, Headers, StatusCode};

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct Sum {
        value: i64,
    }

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct Row {
        id: String,
        time: i64,
        #[serde(rename = "paidSum", default)]
        sum: Option<Sum>,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        parts: Vec<Sum>,
    }

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct Page {
        booked: Vec<Row>,
        #[serde(default)]
        pending: Vec<Row>,
        next: Option<u8>,
    }

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct Outer {
        account: Page,
    }

    fn time(row: &str) -> Option<i64> {
        #[derive(Deserialize)]
        struct Time {
            time: i64,
        }
        Some(serde_json::from_str::<Time>(row).ok()?.time)
    }

    const LIST: [ListOf; 1] = [ListOf::new::<Row>("").with_ids(&["id"]).with_time(time)];
    const ROUTE: &str = "/rows/{id}";

    fn read(body: &str) -> Result<Rows<Vec<Row>>, serde_json::Error> {
        read_rows(body.as_bytes(), &LIST, (Method::GET, ROUTE))
    }

    fn row(id: &str) -> Row {
        Row {
            id: id.into(),
            time: 5,
            sum: None,
            note: None,
            parts: vec![],
        }
    }

    fn good(id: &str) -> String {
        format!(r#"{{"id":"{id}","time":5}}"#)
    }

    /// The bad rows, with what is wrong: from the model above and the rule that a row is an
    /// object.
    const BAD: &[(&str, RowErrorKind, Option<&str>)] = &[
        ("null", RowErrorKind::NotAnObject, None),
        ("7", RowErrorKind::NotAnObject, None),
        (r#""a""#, RowErrorKind::NotAnObject, None),
        ("[]", RowErrorKind::NotAnObject, None),
        // `serde` reads a struct from this one, field by field.
        (r#"["a",5,null,null,[]]"#, RowErrorKind::NotAnObject, None),
        ("{}", RowErrorKind::MissingField, Some("id")),
        (r#"{"id":"a"}"#, RowErrorKind::MissingField, Some("time")),
        (
            r#"{"id":"a","time":"x"}"#,
            RowErrorKind::Unreadable,
            Some("time"),
        ),
        (
            r#"{"id":"a","time":null}"#,
            RowErrorKind::Unreadable,
            Some("time"),
        ),
        (
            r#"{"id":"a","time":5,"time":5}"#,
            RowErrorKind::RepeatedField,
            Some("time"),
        ),
        // Behind another field that does not fit.
        (
            r#"{"id":7,"time":"x","paidSum":{"value":1,"value":1}}"#,
            RowErrorKind::RepeatedField,
            Some("paidSum.value"),
        ),
        (
            r#"{"id":7,"time":"x"}"#,
            RowErrorKind::Unreadable,
            Some("id"),
        ),
        (
            r#"{"id":"a","time":5,"paidSum":{}}"#,
            RowErrorKind::MissingField,
            Some("paidSum.value"),
        ),
        (
            r#"{"id":"a","time":5,"paidSum":{"value":"1"}}"#,
            RowErrorKind::Unreadable,
            Some("paidSum.value"),
        ),
        (
            r#"{"id":"a","time":5,"paidSum":{"value":1,"value":1}}"#,
            RowErrorKind::RepeatedField,
            Some("paidSum.value"),
        ),
        (
            r#"{"id":"a","time":5,"parts":[{"value":1},{"value":[]}]}"#,
            RowErrorKind::Unreadable,
            Some("parts.value"),
        ),
        (
            r#"{"id":"a","time":5,"note":{"id":1}}"#,
            RowErrorKind::Unreadable,
            Some("note"),
        ),
    ];

    #[test]
    fn a_row_that_cannot_be_read_does_not_cost_the_others() {
        for (bad, kind, field) in BAD {
            for at in 0..3 {
                let mut texts = vec![good("x"), good("y")];
                texts.insert(at, (*bad).into());
                let rows = read(&format!(" [ {} ] ", texts.join(" , "))).unwrap();
                let rows: Vec<_> = rows.into_rows().collect();
                assert_eq!(rows.len(), 3, "{bad}");
                let read: Vec<_> = rows.iter().filter_map(|row| row.as_ref().ok()).collect();
                assert_eq!(read, [&row("x"), &row("y")], "{bad}");
                let error = rows[at].as_ref().unwrap_err();
                assert_eq!(error.number(), at + 1, "{bad}");
                assert_eq!(error.kind(), *kind, "{bad}");
                assert_eq!(error.field(), *field, "{bad}");
                assert_eq!((error.list(), error.route()), (None, Some(ROUTE)));
            }
            let all = read(&format!("[{bad},{bad}]")).unwrap();
            let (page, lost) = all.into_parts();
            assert_eq!((page.len(), lost.len()), (0, 2), "{bad}");
            assert_eq!(lost[0].mark(), lost[1].mark());
        }
    }

    #[test]
    fn what_costs_nothing_and_what_costs_the_answer() {
        for body in ["[]", &format!("[{}]", good("x"))] {
            assert!(read(body).unwrap().into_parts().1.is_empty());
        }
        // An unknown field may come twice, and a broken character is no reason.
        let odd = r#"[{"id":"\ud800","time":5,"x":1,"x":2},null]"#;
        let (page, lost) = read(odd).unwrap().into_parts();
        assert_eq!((page, lost.len()), (vec![row("\u{fffd}")], 1));
        for body in ["", "null", "{}", "7", "[", "[null", "[null,]", "[null] x"] {
            assert!(read(body).is_err(), "{body}");
        }
    }

    #[test]
    fn lists_inside_an_answer() {
        const LISTS: [ListOf; 2] = [
            ListOf::new::<Row>("account.pending"),
            ListOf::new::<Row>("account.booked"),
        ];
        let read = |body: &str| {
            read_rows::<Outer>(body.as_bytes(), &LISTS, (Method::GET, ROUTE)).map(Rows::into_parts)
        };
        let (x, y) = (good("x"), good("y"));
        let body = format!(
            r#"{{"a":[null],"account":{{"booked":[null,{x}],"next":3,"pending":[{y},{{}}]}}}}"#
        );
        let (outer, lost) = read(&body).unwrap();
        assert_eq!(outer.account.booked, [row("x")]);
        assert_eq!(outer.account.pending, [row("y")]);
        assert_eq!(outer.account.next, Some(3));
        let places: Vec<_> = lost.iter().map(|row| (row.list(), row.number())).collect();
        assert_eq!(places, [(Some("pending"), 2), (Some("booked"), 1)]);
        for body in [
            // More than rows is wrong.
            r#"{"account":{"booked":[null],"next":"x"}}"#,
            r#"{"account":{"booked":[null],"booked":[null]}}"#,
            r#"{"account":{"booked":null}}"#,
            r#"{"account":{"booked":{}}}"#,
            r#"{"account":{"pending":[null]}}"#,
            r#"{"account":[null]}"#,
        ] {
            assert!(read(body).is_err(), "{body}");
        }
    }

    fn finish<T>(call: Call<T>, body: &str) -> crate::Result<T> {
        let headers = Headers::new();
        call.finish(
            &Answer::new(StatusCode::OK, &headers, body.as_bytes()),
            None,
        )
    }

    fn whole(body: &str) -> DecodeError {
        let call = Call::<Vec<Row>>::json(ApiRequest::get(ROUTE)).naming_rows(LIST);
        match finish(call, body) {
            Err(Error::Decode(error)) => error,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_call_for_the_whole_list_names_the_row() {
        for (bad, kind, field) in BAD {
            let error = whole(&format!("[{},{bad},null]", good("x")));
            let row = error.row().unwrap();
            assert_eq!((row.number(), row.kind()), (2, *kind), "{bad}");
            assert_eq!(row.field(), *field, "{bad}");
        }
        let array = r#"[["a",5,null,null,[]]]"#;
        assert_eq!(
            whole(array).row().unwrap().kind(),
            RowErrorKind::NotAnObject
        );
        assert_eq!(whole("{}").row(), None);
        let text = whole(&format!("[{},{{\"id\":\"a\"}}]", good("x"))).to_string();
        assert!(
            text.ends_with("; row 2 of the list cannot be read: no `time`; its id is a"),
            "{text}"
        );
    }

    /// Names, IBANs and sums of a row stay out of the texts of its error.
    #[test]
    fn the_texts_of_an_error() {
        let secret = r#"[{"id":"UA 12","time":"Taras","paidSum":{"value":4149}}]"#;
        let (_, lost) = read(secret).unwrap().into_parts();
        let error = Error::from(lost[0].clone());
        for text in [
            format!("{error}"),
            format!("{error:?}"),
            format!("{lost:?}"),
        ] {
            for private in ["Taras", "4149", "UA 12"] {
                assert!(!text.contains(private), "{text}");
            }
            assert!(text.contains(ROUTE) && text.contains("time"), "{text}");
        }
        assert_eq!(
            error.to_string(),
            "in the answer of monobank to GET /rows/{id} row 1 of the list cannot be read: \
             `time` has another form than expected"
        );
        assert!(!error.may_have_been_done());
        let texts = [
            (
                "null",
                "row 1 of the list cannot be read: it is not an object",
            ),
            (
                r#"{"id":"p-1","time":5,"time":5}"#,
                "row 1 of the list cannot be read: a repeated field `time`; its id is p-1",
            ),
        ];
        for (bad, text) in texts {
            let (_, lost) = read(&format!("[{bad}]")).unwrap().into_parts();
            assert!(lost[0].to_string().ends_with(text), "{}", lost[0]);
        }
    }

    #[test]
    fn a_row_s_time_and_text() {
        let lost = |row: &str| read(&format!("[{row}]")).unwrap().into_parts().1.remove(0);
        assert_eq!(lost(r#"{"time":7}"#).time(), Some(7));
        assert_eq!(lost(r#"{"time":7,"time":7}"#).time(), None);
        assert_eq!(lost(r#"{"time":"7"}"#).time(), None);
        assert_eq!(lost("null").time(), None);
        assert_eq!(lost(r#"{"time":7}"#).mark(), lost(r#"{"time":7}"#).mark());
        assert_ne!(lost(r#"{"time":7}"#).mark(), lost(r#"{"time":8}"#).mark());
        // The published values of FNV-1a.
        assert_eq!(mark(""), 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d);
        assert_eq!(mark("a"), 0xd228_cb69_6f1a_8caf_7891_2b70_4e4a_8964);
    }

    #[test]
    fn one_row_by_itself() {
        let [list] = LIST;
        assert_eq!(list.read::<Row>(3, good("x").as_bytes()), Ok(row("x")));
        let error = list.read::<Row>(3, b" {\"id\":\"a\"} ").unwrap_err();
        assert_eq!((error.number(), error.field()), (3, Some("time")));
        assert_eq!(error.route(), None);
        for bad in [&b""[..], b"{", b"\xff", b"{} {}"] {
            assert!(list.read::<Row>(1, bad).is_err());
        }
    }
}
