//! JSON written the way the reference's JavaScript writes it.
//!
//! The reference serializes with `JSON.stringify`, keeps object keys in
//! insertion order and prints numbers with `Number.prototype.toString`.
//! `serde_json` prints `1.0` where JavaScript prints `1`, and its map order
//! depends on a Cargo feature another crate may turn on, so the text that
//! reaches a provider or a hash is written here.

use std::cmp::Ordering;
use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// `JSON.stringify(value)`: object keys in the map's order, numbers as
/// JavaScript prints them.
#[must_use]
pub fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out, false);
    out
}

/// `JSON.parse(text)` as JavaScript reads numbers: a number that is a whole
/// number (`60.0`, `1e3`, `-0`) becomes an integer, so `as_u64` reads it as
/// JavaScript's `Number.isInteger` would. Models write `60.0` for 60.
///
/// # Errors
///
/// The text is not JSON.
pub fn parse(text: &str) -> Result<Value, serde_json::Error> {
    let mut value: Value = serde_json::from_str(text)?;
    whole_numbers_as_integers(&mut value);
    Ok(value)
}

fn whole_numbers_as_integers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if let Some(integer) = as_integer(number) {
                *number = integer;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(whole_numbers_as_integers),
        Value::Object(map) => map.values_mut().for_each(whole_numbers_as_integers),
        Value::Null | Value::Bool(_) | Value::String(_) => {}
    }
}

fn as_integer(number: &Number) -> Option<Number> {
    if number.is_u64() || number.is_i64() {
        return None;
    }
    let float = number.as_f64()?;
    if float.fract() != 0.0 {
        return None;
    }
    // The bounds are exact powers of two, and `as` is exact for a whole
    // number inside them.
    if (0.0..18_446_744_073_709_551_616.0).contains(&float) {
        Some(Number::from(float as u64))
    } else if (-9_223_372_036_854_775_808.0..0.0).contains(&float) {
        Some(Number::from(float as i64))
    } else {
        None
    }
}

/// The canonical form the fake hashes (the reference's `canonical` in
/// `fake-llm.ts`): like [`stringify`], but object keys sorted by UTF-16 code
/// units, as JavaScript's `Array.prototype.sort` orders them.
#[must_use]
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out, true);
    out
}

/// A JSON number as JavaScript's `String(number)` prints it.
#[must_use]
pub fn js_number(number: &Number) -> String {
    number.as_f64().map_or_else(|| number.to_string(), js_float)
}

fn js_float(value: f64) -> String {
    if value == 0.0 {
        // `String(-0)` is "0".
        return "0".to_owned();
    }
    ryu_js::Buffer::new().format(value).to_owned()
}

fn utf16_order(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn write_value(value: &Value, out: &mut String, sorted: bool) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&js_number(number)),
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out, sorted);
            }
            out.push(']');
        }
        Value::Object(map) => write_map(map, out, sorted),
    }
}

fn write_map(map: &Map<String, Value>, out: &mut String, sorted: bool) {
    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
    if sorted {
        entries.sort_by(|left, right| utf16_order(left.0, right.0));
    }
    out.push('{');
    for (index, (key, value)) in entries.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_string(key, out);
        out.push(':');
        write_value(value, out, sorted);
    }
    out.push('}');
}

/// `JSON.stringify(text)` for a string.
pub(crate) fn write_string(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if u32::from(control) < 0x20 => {
                let code = u32::from(control) as usize;
                out.push('\\');
                out.push_str("u00");
                out.push(char::from(HEX[code >> 4]));
                out.push(char::from(HEX[code & 0xf]));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

/// A JSON value that keeps the key order of its source. The output contract
/// lists a schema's properties in file order, as the reference does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn parse(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// The member `key` of an object; `None` for other values.
    pub(crate) fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn as_object(&self) -> Option<&[(String, Self)]> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => number.as_f64(),
            _ => None,
        }
    }

    /// JavaScript's `String(value)` (used where the reference interpolates a
    /// schema value into a message).
    pub(crate) fn js_string(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(flag) => flag.to_string(),
            Self::Number(number) => js_number(number),
            Self::String(text) => text.clone(),
            Self::Array(items) => items
                .iter()
                .map(|item| match item {
                    // `Array.prototype.join` prints null as "".
                    Self::Null => String::new(),
                    other => other.js_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Self::Object(_) => "[object Object]".to_owned(),
        }
    }

    /// `JSON.stringify(value)` in source order.
    pub(crate) fn stringify(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            Self::Number(number) => out.push_str(&js_number(number)),
            Self::String(text) => write_string(text, out),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write_string(key, out);
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }

    /// The same value as a `serde_json::Value` (for validation).
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(flag) => Value::Bool(*flag),
            Self::Number(number) => Value::Number(number.clone()),
            Self::String(text) => Value::String(text.clone()),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), value.to_value()))
                    .collect(),
            ),
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Number(value.into()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Json, E> {
        Ok(Json::Number(value.into()))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Json, E> {
        Number::from_f64(value)
            .map(Json::Number)
            .ok_or_else(|| E::custom("a JSON number must be finite"))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Json, E> {
        Ok(Json::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Json, E> {
        Ok(Json::String(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Json::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut entries: Vec<(String, Json)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Json>()? {
            // `JSON.parse` keeps the first position and the last value.
            match entries.iter_mut().find(|(name, _)| *name == key) {
                Some(entry) => entry.1 = value,
                None => entries.push((key, value)),
            }
        }
        Ok(Json::Object(entries))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn numbers_print_as_in_javascript() {
        let cases = [
            (json!(1), "1"),
            (json!(1.0), "1"),
            (json!(-0.0), "0"),
            (json!(0.1), "0.1"),
            (json!(1.5), "1.5"),
            (json!(1e21), "1e+21"),
            (json!(1e-7), "1e-7"),
            (json!(123_456_789_012_u64), "123456789012"),
            (json!(-42), "-42"),
            // Beyond 2^53 JavaScript has only the nearest double.
            (json!(9_007_199_254_740_993_u64), "9007199254740992"),
        ];
        for (value, text) in cases {
            assert_eq!(stringify(&value), text, "{value}");
        }
    }

    #[test]
    fn strings_escape_as_json_stringify_does() {
        let text = "a\"b\\c\u{8}\u{c}\n\r\t\u{1}\u{1f}\u{7f}\u{2028}줄";
        let expected = format!(
            "\"a\\\"b\\\\c\\b\\f\\n\\r\\t{bs}u0001{bs}u001f\u{7f}\u{2028}줄\"",
            bs = '\\'
        );
        assert_eq!(stringify(&json!(text)), expected);
    }

    #[test]
    fn canonical_sorts_keys_by_utf16_units() {
        let value = json!({ "b": 1, "a": { "z": null, "y": [true, "x"] } });
        assert_eq!(
            canonical(&value),
            r#"{"a":{"y":[true,"x"],"z":null},"b":1}"#
        );
        // U+FF5E sorts after U+1F600 in UTF-16 (a surrogate pair starting
        // 0xD83D) but before it in UTF-8.
        let value = json!({ "\u{ff5e}": 1, "\u{1f600}": 2 });
        assert_eq!(canonical(&value), "{\"\u{1f600}\":2,\"\u{ff5e}\":1}");
    }

    #[test]
    fn ordered_json_keeps_source_order() {
        let parsed =
            Json::parse(r#"{"b": 1, "a": [1.0, "x", null, {"d": false, "c": 2}], "b": 3}"#)
                .unwrap();
        assert_eq!(
            parsed.stringify(),
            r#"{"b":3,"a":[1,"x",null,{"d":false,"c":2}]}"#
        );
        assert_eq!(
            parsed.get("a").and_then(Json::as_array).map(<[Json]>::len),
            Some(4)
        );
        assert_eq!(parsed.get("missing"), None);
        assert_eq!(Json::String("x".into()).get("a"), None);
        assert_eq!(
            parsed.to_value(),
            json!({ "a": [1.0, "x", null, { "c": 2, "d": false }], "b": 3 })
        );
    }

    #[test]
    fn parse_reads_whole_numbers_as_integers() {
        let value = parse(
            r#"{"a": 60.0, "b": [1e3, -2.0, -0.0, 0.5], "c": 18446744073709551616.0, "d": 7}"#,
        )
        .unwrap();
        assert_eq!(value["a"].as_u64(), Some(60));
        assert_eq!(value["b"], json!([1000, -2, 0, 0.5]));
        assert_eq!(value["b"][1].as_i64(), Some(-2));
        // Beyond u64 it stays a float, as JavaScript keeps a double.
        assert_eq!(value["c"].as_u64(), None);
        assert_eq!(value["d"].as_u64(), Some(7));
        assert!(parse("not json").is_err());
    }

    #[test]
    fn js_string_matches_string_conversion() {
        let value = Json::parse(r#"["string", null, 2.5, ["a", true], {"x": 1}]"#).unwrap();
        assert_eq!(value.js_string(), "string,,2.5,a,true,[object Object]");
        assert_eq!(Json::Null.js_string(), "null");
    }
}
