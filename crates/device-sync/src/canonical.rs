//! Canonical JSON: the one text of a JSON value.
//!
//! Record bodies, keys and digests are defined over this text, so every
//! device and the server must write it alike (docs/SYNC.md "Canonical
//! JSON"):
//!
//! * no whitespace outside strings;
//! * object members sorted by key, comparing the keys' UTF-8 bytes, which is
//!   the order of Unicode scalar values;
//! * strings escaped as `serde_json` escapes them: a quote, a backslash,
//!   `\b`, `\f`, `\n`, `\r`, `\t`, the other controls below U+0020 as a
//!   six-character `\u` escape with lowercase hex, and nothing else;
//! * integers in decimal; any other number in the shortest form that reads
//!   back to the same double, as `serde_json` writes it (`1.0`, `0.1`,
//!   `1e+21`, `1e-7`), with negative zero written as `0.0`.
//!
//! JSON cannot hold NaN or the infinities and neither can a
//! [`serde_json::Value`], so every value has a canonical text. A parsed text
//! that repeats a key keeps the last one, as `serde_json` does.

use serde_json::{Number, Value};

use crate::Error;

/// The canonical text of `value`.
#[must_use]
pub fn to_string(value: &Value) -> String {
    let mut output = String::new();
    write_value(value, &mut output);
    output
}

/// Parses any JSON text.
///
/// # Errors
///
/// [`Error::InvalidBody`] when `text` is not JSON.
pub fn parse(text: &str) -> Result<Value, Error> {
    serde_json::from_str(text).map_err(|error| Error::InvalidBody(error.to_string()))
}

/// The canonical text of the JSON text `text`.
///
/// # Errors
///
/// [`Error::InvalidBody`] when `text` is not JSON.
pub fn canonicalize(text: &str) -> Result<String, Error> {
    parse(text).map(|value| to_string(&value))
}

/// Whether `text` is JSON already in canonical form.
#[must_use]
pub fn is_canonical(text: &str) -> bool {
    canonicalize(text).is_ok_and(|canonical| canonical == text)
}

pub(crate) fn write_value(value: &Value, output: &mut String) {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(flag) => output.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => write_number(number, output),
        Value::String(text) => write_string(text, output),
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_value(item, output);
            }
            output.push(']');
        }
        Value::Object(map) => {
            // Sorted here: with serde_json's `preserve_order` feature, which
            // another crate of the build may enable, a map keeps insertion
            // order.
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_unstable_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
            output.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_string(key, output);
                output.push(':');
                write_value(item, output);
            }
            output.push('}');
        }
    }
}

fn write_number(number: &Number, output: &mut String) {
    // Only a float can be a signed zero. `-0.0 == 0.0`, and `Value` equality
    // already treats them alike, so they are written alike.
    if number.is_f64() && number.as_f64().is_some_and(|float| float == 0.0) {
        output.push_str("0.0");
    } else {
        output.push_str(&number.to_string());
    }
}

/// `serde_json`'s escaping of a string.
pub(crate) fn write_string(text: &str, output: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    output.push('"');
    for character in text.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            control if u32::from(control) < 0x20 => {
                let code = usize::from(control as u8);
                output.push_str("\\u00");
                output.push(char::from(HEX[code >> 4]));
                output.push(char::from(HEX[code & 0x0f]));
            }
            other => output.push(other),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keys_sort_by_utf8_bytes_at_every_depth() {
        let value = json!({"b": 1, "a": {"z": [3, {"y": null, "x": true}], "": 0}, "A": "x", "10": 4, "9": 5});
        assert_eq!(
            to_string(&value),
            r#"{"10":4,"9":5,"A":"x","a":{"":0,"z":[3,{"x":true,"y":null}]},"b":1}"#
        );
        // U+FF5E sorts before U+1F600 by bytes (and scalar value), after it
        // in UTF-16; the canonical order is the former.
        let value = json!({"\u{1f600}": 1, "\u{ff5e}": 2});
        assert_eq!(to_string(&value), "{\"\u{ff5e}\":2,\"\u{1f600}\":1}");
    }

    #[test]
    fn numbers_keep_their_kind_and_shortest_form() {
        for (text, canonical) in [
            ("0", "0"),
            ("-17", "-17"),
            ("18446744073709551615", "18446744073709551615"),
            ("-9223372036854775808", "-9223372036854775808"),
            ("1.0", "1.0"),
            ("60.0", "60.0"),
            ("1e2", "100.0"),
            ("0.1", "0.1"),
            ("12.5", "12.5"),
            ("1e21", "1e+21"),
            ("1E-7", "1e-7"),
            ("-0.0", "0.0"),
            // serde_json reads "-0" as the float -0.0.
            ("-0", "0.0"),
            ("0.30000000000000004", "0.30000000000000004"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
            ("5e-324", "5e-324"),
        ] {
            assert_eq!(canonicalize(text).unwrap(), canonical, "{text}");
            // The canonical text reads back to itself.
            assert_eq!(canonicalize(canonical).unwrap(), canonical, "{canonical}");
        }
        // An integer is not the float of the same value.
        assert_ne!(canonicalize("1").unwrap(), canonicalize("1.0").unwrap());
    }

    #[test]
    fn strings_are_escaped_as_serde_json_escapes_them() {
        for text in [
            "plain 한글",
            "a\"b\\c/d",
            "\u{0}\u{1}\u{1f}\u{8}\u{c}\n\r\t",
            "\u{7f}\u{2028}\u{2029}\u{feff}",
            "\u{1f600}",
        ] {
            let mut ours = String::new();
            write_string(text, &mut ours);
            assert_eq!(ours, serde_json::to_string(text).unwrap(), "{text:?}");
        }
        let escaped = to_string(&json!("\u{1f}"));
        assert_eq!(escaped, concat!("\"\\", "u001f\""));
    }

    #[test]
    fn whitespace_and_order_do_not_change_the_text() {
        let a = canonicalize("{ \"b\" : [ 1 , 2 ] ,\n \"a\" : { } }").unwrap();
        let b = canonicalize(r#"{"a":{},"b":[1,2]}"#).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, r#"{"a":{},"b":[1,2]}"#);
        assert!(is_canonical(&a));
        assert!(!is_canonical(r#"{"b":[1,2],"a":{}}"#));
        assert!(!is_canonical("{ }"));
        assert!(!is_canonical("not json"));
        // Array order is data.
        assert_ne!(
            canonicalize("[1,2]").unwrap(),
            canonicalize("[2,1]").unwrap()
        );
    }

    #[test]
    fn a_repeated_key_keeps_the_last_value() {
        assert_eq!(canonicalize(r#"{"a":1,"a":2}"#).unwrap(), r#"{"a":2}"#);
    }

    #[test]
    fn invalid_json_is_refused() {
        for text in ["", "{", "[1,]", "NaN", "{\"a\":Infinity}", "'x'"] {
            assert!(
                matches!(canonicalize(text), Err(Error::InvalidBody(_))),
                "{text:?}"
            );
        }
    }
}
