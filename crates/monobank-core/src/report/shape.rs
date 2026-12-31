//! A body with every value replaced by its JSON type, as go-monobank-sdk writes it
//! (`internal/undoc/shape.go`): an object keeps the keys that are the model's field
//! names at that place, in the model's order, and merges every other key into one `"?"`
//! after them; an array merges its elements into one; values of several types at one
//! place make a union (`"integer|string"`).
//!
//! A response's shape is read from its tree with the schema the probe learned; a
//! request's is written by [`ShapeSerializer`] from the value the SDK sends, whose
//! struct field names serde passes as `&'static str`. Neither keeps a value.

use std::fmt;

use serde::ser::{self, Serialize};

use super::probe::Schema;
use super::tree::Node;
use super::vocab::{JsonType, describes_a_person};
use std::collections::HashMap;

/// The nesting a shape records; deeper values are cut (Go's `maxShapeDepth`).
const MAX_DEPTH: usize = 32;

/// The order of a key the model does not name: after all of its names.
const UNKNOWN_ORDER: usize = usize::MAX;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    types: JsonType,
    /// By order: the model's names, then `?`.
    fields: Vec<Field>,
    elem: Option<Box<Shape>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: &'static str,
    order: usize,
    value: Shape,
}

impl Shape {
    /// The merged value of key `name`, at `order` among the fields; `None` never
    /// happens (the field is found or inserted), but is not a panic.
    fn field(&mut self, name: &'static str, order: usize) -> Option<&mut Shape> {
        let at = match self.fields.iter().position(|f| f.name == name) {
            Some(at) => at,
            None => {
                let at = self.fields.partition_point(|f| f.order <= order);
                self.fields.insert(
                    at,
                    Field {
                        name,
                        order,
                        value: Shape::default(),
                    },
                );
                at
            }
        };
        self.fields.get_mut(at).map(|f| &mut f.value)
    }

    fn elem(&mut self) -> &mut Shape {
        self.elem.get_or_insert_with(Box::default)
    }

    /// Whether every key, at every depth, passes `ok`.
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn all_keys(&self, ok: &dyn Fn(&str) -> bool) -> bool {
        self.fields
            .iter()
            .all(|f| ok(f.name) && f.value.all_keys(ok))
            && self.elem.as_deref().is_none_or(|e| e.all_keys(ok))
    }

    /// Whether every hidden field, at every depth, shows as a string and nothing more.
    #[cfg_attr(
        not(feature = "autoreport"),
        allow(dead_code, reason = "for the sender's check")
    )]
    pub(crate) fn hidden_as_strings(&self) -> bool {
        self.fields.iter().all(|f| {
            if describes_a_person(f.name) {
                f.value.types == JsonType::STRING
                    && f.value.fields.is_empty()
                    && f.value.elem.is_none()
            } else {
                f.value.hidden_as_strings()
            }
        }) && self.elem.as_deref().is_none_or(Self::hidden_as_strings)
    }

    /// A shape as a faulty build could write it, from its JSON: a leaf names its type.
    #[cfg(test)]
    pub(crate) fn described(value: &serde_json::Value) -> Self {
        let mut shape = Self::default();
        match value {
            serde_json::Value::String(name) => {
                shape.types = match name.as_str() {
                    "string" => JsonType::STRING,
                    "integer" => JsonType::INTEGER,
                    "null" => JsonType::NULL,
                    _ => JsonType::STRING.union(JsonType::NULL),
                };
            }
            serde_json::Value::Array(items) => {
                shape.types = JsonType::ARRAY;
                shape.elem = items.first().map(|item| Box::new(Self::described(item)));
            }
            serde_json::Value::Object(entries) => {
                shape.types = JsonType::OBJECT;
                shape.fields = entries
                    .iter()
                    .enumerate()
                    .map(|(order, (name, value))| Field {
                        name: Box::leak(name.clone().into_boxed_str()),
                        order,
                        value: Self::described(value),
                    })
                    .collect();
            }
            _ => {}
        }
        shape
    }

    /// How deep the shape nests.
    pub(crate) fn depth(&self) -> usize {
        let fields = self.fields.iter().map(|f| 1 + f.value.depth());
        let elem = self.elem.iter().map(|e| 1 + e.depth());
        fields.chain(elem).max().unwrap_or(0)
    }

    /// Writes the shape as compact JSON. Below `max_depth` levels an object or an array
    /// is written as its type alone. A shape without a type is `null`; members and
    /// elements without one are left out.
    pub(crate) fn write(&self, out: &mut String, max_depth: usize) {
        if self.types.is_none() {
            out.push_str("null");
        } else if self.types == JsonType::OBJECT && max_depth > 0 {
            out.push('{');
            let mut first = true;
            for field in self.fields.iter().filter(|f| !f.value.types.is_none()) {
                if !first {
                    out.push(',');
                }
                first = false;
                quote(field.name, out);
                out.push(':');
                field.value.write(out, max_depth - 1);
            }
            out.push('}');
        } else if self.types == JsonType::ARRAY && max_depth > 0 {
            out.push('[');
            if let Some(elem) = self.elem.as_deref().filter(|e| !e.types.is_none()) {
                elem.write(out, max_depth - 1);
            }
            out.push(']');
        } else {
            quote(&self.types.name(), out);
        }
    }

    #[cfg(test)]
    pub(crate) fn to_json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, self.depth() + 1);
        out
    }
}

/// A key or a type name: `[A-Za-z0-9_|?]` only, so quoting is all it needs; anything
/// else is escaped by `serde_json` all the same.
fn quote(text: &str, out: &mut String) {
    match serde_json::to_string(text) {
        Ok(quoted) => out.push_str(&quoted),
        Err(_) => out.push_str("\"?\""),
    }
}

#[cfg(test)]
thread_local! {
    static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many shapes of a body this thread has built, for the tests to count.
#[cfg(test)]
pub(crate) fn built() -> usize {
    BUILT.with(std::cell::Cell::get)
}

/// The shape of `root` against `schema` (by the probe's keys), and whether it was cut
/// (nested deeper than a shape records). Without a schema every key is `?`.
pub(crate) fn of_tree(root: &Node, schema: &HashMap<String, Schema>) -> (Shape, bool) {
    #[cfg(test)]
    BUILT.with(|built| built.set(built.get() + 1));
    let mut shape = Shape::default();
    let mut cut = false;
    read(root, Some(String::new()), schema, &mut shape, 0, &mut cut);
    (shape, cut)
}

fn read(
    node: &Node,
    key: Option<String>,
    schema: &HashMap<String, Schema>,
    shape: &mut Shape,
    depth: usize,
    cut: &mut bool,
) {
    shape.types = shape.types.union(node.json_type());
    match node {
        Node::Object(_) | Node::Array(_) if depth >= MAX_DEPTH => *cut = true,
        Node::Object(entries) => {
            let here = key.as_ref().and_then(|k| schema.get(k));
            for (name, value) in entries {
                let hidden = describes_a_person(name);
                let (name, order, child) = match here {
                    Some(Schema::Struct(fields)) => match fields.iter().position(|f| f == name) {
                        Some(order) => {
                            let field = fields.get(order).copied().unwrap_or("?");
                            let child = key.as_ref().map(|k| format!("{k}.{field}"));
                            (field, order, child)
                        }
                        None => ("?", UNKNOWN_ORDER, None),
                    },
                    Some(Schema::Map) => {
                        ("?", UNKNOWN_ORDER, key.as_ref().map(|k| format!("{k}{{}}")))
                    }
                    None => ("?", UNKNOWN_ORDER, None),
                };
                if let Some(field) = shape.field(name, order) {
                    if hidden {
                        field.types = field.types.union(JsonType::STRING);
                    } else {
                        read(value, child, schema, field, depth + 1, cut);
                    }
                }
            }
        }
        Node::Array(items) => {
            let child = key.map(|k| format!("{k}[]"));
            let elem = shape.elem();
            for item in items {
                read(item, child.clone(), schema, elem, depth + 1, cut);
            }
        }
        _ => {}
    }
}

/// The shape of a value the SDK sends, written by serializing it. Struct fields keep
/// their names (serde passes them as `&'static str`); map keys and enum variant names
/// are `?`, as they can be data.
pub(crate) fn of_value<T: Serialize + ?Sized>(value: &T) -> Option<Shape> {
    let mut shape = Shape::default();
    value
        .serialize(ShapeSerializer {
            shape: &mut shape,
            depth: 0,
        })
        .ok()?;
    Some(shape)
}

#[derive(Debug)]
pub(crate) struct NoShape;

impl fmt::Display for NoShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no shape")
    }
}

impl std::error::Error for NoShape {}

impl ser::Error for NoShape {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self
    }
}

struct ShapeSerializer<'s> {
    shape: &'s mut Shape,
    depth: usize,
}

impl<'s> ShapeSerializer<'s> {
    fn leaf(self, types: JsonType) -> Result<(), NoShape> {
        self.shape.types = self.shape.types.union(types);
        Ok(())
    }

    /// `{"Variant": ...}`: the variant's name is shown as `?`.
    fn variant(self, types: JsonType) -> Result<Compound<'s>, NoShape> {
        let depth = self.depth + 1;
        let compound = self.container(JsonType::OBJECT);
        let shape = compound.shape.field("?", UNKNOWN_ORDER).ok_or(NoShape)?;
        shape.types = shape.types.union(types);
        Ok(Compound {
            shape,
            depth,
            next: 0,
            hidden: false,
        })
    }

    fn container(self, types: JsonType) -> Compound<'s> {
        self.shape.types = self.shape.types.union(types);
        Compound {
            shape: self.shape,
            depth: self.depth,
            next: 0,
            hidden: false,
        }
    }
}

/// The members or elements of an object or an array being written.
struct Compound<'s> {
    shape: &'s mut Shape,
    depth: usize,
    /// The order of the next struct field.
    next: usize,
    /// The map key last written names a hidden field.
    hidden: bool,
}

impl Compound<'_> {
    fn value<T: Serialize + ?Sized>(
        &mut self,
        name: Option<(&'static str, usize)>,
        value: &T,
    ) -> Result<(), NoShape> {
        if self.depth >= MAX_DEPTH {
            return Ok(());
        }
        let depth = self.depth + 1;
        let hidden = std::mem::take(&mut self.hidden)
            || name.is_some_and(|(name, _)| describes_a_person(name));
        let shape = match name {
            Some((name, order)) => self.shape.field(name, order),
            None if self.shape.types == JsonType::ARRAY => Some(self.shape.elem()),
            None => self.shape.field("?", UNKNOWN_ORDER),
        };
        match shape {
            Some(shape) if hidden => {
                shape.types = shape.types.union(JsonType::STRING);
                Ok(())
            }
            Some(shape) => value.serialize(ShapeSerializer { shape, depth }),
            None => Ok(()),
        }
    }
}

impl ser::SerializeSeq for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NoShape> {
        self.value(None, value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl ser::SerializeTuple for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NoShape> {
        self.value(None, value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl ser::SerializeTupleStruct for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NoShape> {
        self.value(None, value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl ser::SerializeTupleVariant for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NoShape> {
        self.value(None, value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl ser::SerializeMap for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), NoShape> {
        // A map's keys are data: only whether one names a hidden field is kept.
        self.hidden =
            serde_json::to_value(key).is_ok_and(|key| key.as_str().is_some_and(describes_a_person));
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NoShape> {
        self.value(None, value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl ser::SerializeStruct for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), NoShape> {
        let order = self.next;
        self.next += 1;
        self.value(Some((key, order)), value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl ser::SerializeStructVariant for Compound<'_> {
    type Ok = ();
    type Error = NoShape;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), NoShape> {
        let order = self.next;
        self.next += 1;
        self.value(Some((key, order)), value)
    }

    fn end(self) -> Result<(), NoShape> {
        Ok(())
    }
}

impl<'s> ser::Serializer for ShapeSerializer<'s> {
    type Ok = ();
    type Error = NoShape;
    type SerializeSeq = Compound<'s>;
    type SerializeTuple = Compound<'s>;
    type SerializeTupleStruct = Compound<'s>;
    type SerializeTupleVariant = Compound<'s>;
    type SerializeMap = Compound<'s>;
    type SerializeStruct = Compound<'s>;
    type SerializeStructVariant = Compound<'s>;

    fn serialize_bool(self, _v: bool) -> Result<(), NoShape> {
        self.leaf(JsonType::BOOLEAN)
    }

    fn serialize_i8(self, _v: i8) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_i16(self, _v: i16) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_i32(self, _v: i32) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_i64(self, _v: i64) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_i128(self, _v: i128) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_u8(self, _v: u8) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_u16(self, _v: u16) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_u32(self, _v: u32) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_u64(self, _v: u64) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_u128(self, _v: u128) -> Result<(), NoShape> {
        self.leaf(JsonType::INTEGER)
    }

    fn serialize_f32(self, v: f32) -> Result<(), NoShape> {
        self.serialize_f64(f64::from(v))
    }

    fn serialize_f64(self, v: f64) -> Result<(), NoShape> {
        // serde_json writes a non-finite float as null.
        self.leaf(if v.is_finite() {
            JsonType::NUMBER
        } else {
            JsonType::NULL
        })
    }

    fn serialize_char(self, _v: char) -> Result<(), NoShape> {
        self.leaf(JsonType::STRING)
    }

    fn serialize_str(self, _v: &str) -> Result<(), NoShape> {
        self.leaf(JsonType::STRING)
    }

    fn serialize_bytes(self, _v: &[u8]) -> Result<(), NoShape> {
        // serde_json writes bytes as an array of integers.
        let compound = self.container(JsonType::ARRAY);
        compound.shape.elem().types = JsonType::INTEGER;
        Ok(())
    }

    fn serialize_none(self) -> Result<(), NoShape> {
        self.leaf(JsonType::NULL)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), NoShape> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), NoShape> {
        self.leaf(JsonType::NULL)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), NoShape> {
        self.leaf(JsonType::NULL)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
    ) -> Result<(), NoShape> {
        self.leaf(JsonType::STRING)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), NoShape> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<(), NoShape> {
        let mut compound = self.container(JsonType::OBJECT);
        compound.value(None, value)
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Compound<'s>, NoShape> {
        Ok(self.container(JsonType::ARRAY))
    }

    fn serialize_tuple(self, _len: usize) -> Result<Compound<'s>, NoShape> {
        Ok(self.container(JsonType::ARRAY))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Compound<'s>, NoShape> {
        Ok(self.container(JsonType::ARRAY))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Compound<'s>, NoShape> {
        self.variant(JsonType::ARRAY)
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Compound<'s>, NoShape> {
        Ok(self.container(JsonType::OBJECT))
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Compound<'s>, NoShape> {
        Ok(self.container(JsonType::OBJECT))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Compound<'s>, NoShape> {
        self.variant(JsonType::OBJECT)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Serialize;

    use super::*;
    use crate::report::probe::Schema;

    #[test]
    fn keys_of_the_model_in_its_order_then_one_merged_unknown_key() {
        let body = br#"{"UA_PRIVATE":"x","name":"x","clientId":"x","accounts":[
            {"iban":"x","id":"x","PRIVATE":[1]},{"id":"x","balance":5,"iban":null}],"other":1}"#;
        let schema = HashMap::from([
            (
                String::new(),
                Schema::Struct(&["clientId", "name", "accounts"]),
            ),
            (
                ".accounts[]".to_owned(),
                Schema::Struct(&["id", "balance", "iban"]),
            ),
        ]);
        let (shape, cut) = of_tree(&Node::read(body).unwrap(), &schema);
        assert!(!cut);
        assert_eq!(
            shape.to_json(),
            r#"{"clientId":"string","name":"string","accounts":[{"id":"string","balance":"integer","iban":"null|string","?":["integer"]}],"?":"integer|string"}"#
        );
        // Without a schema every key is `?`.
        let (shape, _) = of_tree(&Node::read(br#"{"PRIVATE":"x"}"#).unwrap(), &HashMap::new());
        assert_eq!(shape.to_json(), r#"{"?":"string"}"#);
    }

    #[test]
    fn a_shallower_depth_writes_containers_as_their_type() {
        let (shape, _) = of_tree(&Node::read(br#"{"a":{"b":[1]}}"#).unwrap(), &HashMap::new());
        assert_eq!(shape.depth(), 3);
        let at = |depth| {
            let mut out = String::new();
            shape.write(&mut out, depth);
            out
        };
        assert_eq!(at(4), r#"{"?":{"?":["integer"]}}"#);
        assert_eq!(at(2), r#"{"?":{"?":"array"}}"#);
        assert_eq!(at(0), r#""object""#);
    }

    #[test]
    fn deep_bodies_are_cut() {
        let body = format!("{}1{}", "[".repeat(40), "]".repeat(40));
        let (_, cut) = of_tree(&Node::read(body.as_bytes()).unwrap(), &HashMap::new());
        assert!(cut);
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Invoice {
        amount: i64,
        ccy: u16,
        merchant_paym_info: Info,
        metadata: BTreeMap<String, String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        comment: Option<String>,
    }

    #[derive(Serialize)]
    struct Info {
        reference: String,
        destination: String,
    }

    #[test]
    fn a_request_body_keeps_its_field_names_only() {
        let invoice = Invoice {
            amount: 9_876_543,
            ccy: 980,
            merchant_paym_info: Info {
                reference: "PRIVATE".into(),
                destination: "PRIVATE".into(),
            },
            metadata: BTreeMap::from([("UA_PRIVATE".into(), "PRIVATE".into())]),
            comment: None,
        };
        assert_eq!(
            of_value(&invoice).unwrap().to_json(),
            r#"{"amount":"integer","ccy":"integer","merchantPaymInfo":{"reference":"string","destination":"string"},"metadata":{"?":"string"}}"#
        );
        assert_eq!(
            of_value(&vec![1.5, 2.0]).unwrap().to_json(),
            r#"["number"]"#
        );
    }
}
