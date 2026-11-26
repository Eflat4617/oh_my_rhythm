//! Records: the unit devices and the server exchange (PHASE5-PLAN §2.2).
//!
//! A record is a type, a key and a state: a body or a tombstone. The app's
//! registry decides which rows become which records; this module only
//! checks their shape and fixes their one text.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::{Error, canonical};

/// The longest canonical body text, in bytes (1 MiB).
pub const MAX_BODY_BYTES: usize = 1 << 20;
/// The longest record type, in bytes.
pub const MAX_TYPE_BYTES: usize = 64;
/// The longest key text, in bytes.
pub const MAX_KEY_BYTES: usize = 1024;
/// The most parts a key may have.
pub const MAX_KEY_PARTS: usize = 8;

/// A record type: the registry's name for one kind of record, such as
/// `task` or `notice_state`. ASCII `[a-z][a-z0-9_]*`, at most
/// [`MAX_TYPE_BYTES`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecordType(String);

impl RecordType {
    /// # Errors
    ///
    /// [`Error::InvalidType`] when `name` breaks the shape above.
    pub fn new(name: impl Into<String>) -> Result<Self, Error> {
        let name = name.into();
        let bytes = name.as_bytes();
        let shaped = matches!(bytes.first(), Some(b'a'..=b'z'))
            && bytes
                .iter()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        if !shaped {
            return Err(Error::InvalidType(format!(
                "{name:?} is not [a-z][a-z0-9_]*"
            )));
        }
        if bytes.len() > MAX_TYPE_BYTES {
            return Err(Error::InvalidType(format!(
                "longer than {MAX_TYPE_BYTES} bytes"
            )));
        }
        Ok(Self(name))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RecordType {
    type Error = Error;

    fn try_from(name: String) -> Result<Self, Error> {
        Self::new(name)
    }
}

impl From<RecordType> for String {
    fn from(kind: RecordType) -> Self {
        kind.0
    }
}

impl fmt::Display for RecordType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A record key: the canonical JSON text of an array of strings, such as
/// `["0190d5c3-…"]` for a core row or `["scc_notice","1234"]` for a notice's
/// natural key. One to [`MAX_KEY_PARTS`] parts, at most [`MAX_KEY_BYTES`]
/// of text. The text is the key's identity, so a key is accepted only in
/// canonical form; the registry writes numbers as decimal strings.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecordKey(String);

impl RecordKey {
    /// The key of `parts`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidKey`] for no parts, too many parts or too long a text.
    pub fn new<I, S>(parts: I) -> Result<Self, Error>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let parts: Vec<Value> = parts
            .into_iter()
            .map(|part| Value::String(part.into()))
            .collect();
        Self::checked(canonical::to_string(&Value::Array(parts)))
    }

    /// Reads a key from its text, which must already be canonical.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidKey`] when `text` is not the canonical text of an
    /// array of one to [`MAX_KEY_PARTS`] strings.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let value = canonical::parse(text).map_err(|_| Error::InvalidKey("not JSON".into()))?;
        let all_strings = value
            .as_array()
            .is_some_and(|parts| parts.iter().all(Value::is_string));
        if !all_strings {
            return Err(Error::InvalidKey("not an array of strings".into()));
        }
        if canonical::to_string(&value) != text {
            return Err(Error::InvalidKey("not in canonical form".into()));
        }
        Self::checked(text.to_owned())
    }

    fn checked(text: String) -> Result<Self, Error> {
        let parts = serde_json::from_str::<Vec<String>>(&text).map_or(0, |parts| parts.len());
        if parts == 0 || parts > MAX_KEY_PARTS {
            return Err(Error::InvalidKey(format!(
                "{parts} parts, not 1 to {MAX_KEY_PARTS}"
            )));
        }
        if text.len() > MAX_KEY_BYTES {
            return Err(Error::InvalidKey(format!(
                "longer than {MAX_KEY_BYTES} bytes"
            )));
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key's parts.
    #[must_use]
    pub fn parts(&self) -> Vec<String> {
        // The text is a canonical array of strings this module checked.
        serde_json::from_str(&self.0).unwrap_or_default()
    }
}

impl TryFrom<String> for RecordKey {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        Self::parse(&text)
    }
}

impl From<RecordKey> for String {
    fn from(key: RecordKey) -> Self {
        key.0
    }
}

impl fmt::Display for RecordKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A record body: the canonical JSON text of an object holding the record's
/// sync fields, at most [`MAX_BODY_BYTES`].
///
/// Two bodies are equal when their texts are. On the wire a body is a JSON
/// object, written in canonical form and read in any form.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Body(String);

impl Body {
    /// The body of `fields`.
    ///
    /// # Errors
    ///
    /// [`Error::BodyTooLarge`] past [`MAX_BODY_BYTES`].
    pub fn new(fields: &Map<String, Value>) -> Result<Self, Error> {
        let mut text = String::new();
        canonical::write_value(&Value::Object(fields.clone()), &mut text);
        Self::sized(text)
    }

    /// The body of a JSON object.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidBody`] when `value` is not an object,
    /// [`Error::BodyTooLarge`] past [`MAX_BODY_BYTES`].
    pub fn from_value(value: &Value) -> Result<Self, Error> {
        if !value.is_object() {
            return Err(Error::InvalidBody("not a JSON object".into()));
        }
        Self::sized(canonical::to_string(value))
    }

    /// The body of a JSON object's text, in any form.
    ///
    /// # Errors
    ///
    /// As [`Body::from_value`], and [`Error::InvalidBody`] when `text` is not
    /// JSON.
    pub fn parse(text: &str) -> Result<Self, Error> {
        Self::from_value(&canonical::parse(text)?)
    }

    fn sized(text: String) -> Result<Self, Error> {
        if text.len() > MAX_BODY_BYTES {
            return Err(Error::BodyTooLarge { bytes: text.len() });
        }
        Ok(Self(text))
    }

    /// The canonical text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The fields.
    #[must_use]
    pub fn fields(&self) -> Map<String, Value> {
        // The text is a canonical object this module wrote.
        serde_json::from_str(&self.0).unwrap_or_default()
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Body").field(&self.0).finish()
    }
}

impl Serialize for Body {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Value::Object(self.fields()).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Body {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(&value).map_err(serde::de::Error::custom)
    }
}

/// A record's state: its body, or a tombstone.
///
/// A soft-deleted row is a body with `deleted_at` set; a tombstone stands
/// for a row that is gone (PHASE5-PLAN §2.5). The server keeps tombstones
/// forever, so a device that was off for months still learns of a deletion.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum State {
    /// The record exists with this body.
    Live(Body),
    /// The record was deleted.
    Deleted,
}

impl State {
    /// The body, unless this is a tombstone.
    #[must_use]
    pub fn body(&self) -> Option<&Body> {
        match self {
            Self::Live(body) => Some(body),
            Self::Deleted => None,
        }
    }

    #[must_use]
    pub fn is_deleted(&self) -> bool {
        matches!(self, Self::Deleted)
    }
}

/// One record: type, key and state.
///
/// On the wire `{"type":…,"key":…,"deleted":false,"body":{…}}`, or
/// `"deleted":true` without a body.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "WireRecord", into = "WireRecord")]
pub struct Record {
    pub kind: RecordType,
    pub key: RecordKey,
    pub state: State,
}

impl Record {
    #[must_use]
    pub fn new(kind: RecordType, key: RecordKey, state: State) -> Self {
        Self { kind, key, state }
    }

    /// The record's hash, as [`crate::record_hash`] computes it.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        crate::record_hash(&self.kind, &self.key, &self.state)
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WireRecord {
    #[serde(rename = "type")]
    pub(crate) kind: RecordType,
    pub(crate) key: RecordKey,
    pub(crate) deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) body: Option<Body>,
}

impl TryFrom<WireRecord> for Record {
    type Error = Error;

    fn try_from(wire: WireRecord) -> Result<Self, Error> {
        let state = match (wire.deleted, wire.body) {
            (false, Some(body)) => State::Live(body),
            (true, None) => State::Deleted,
            (false, None) => return Err(Error::InvalidRecord("a live record needs a body".into())),
            (true, Some(_)) => return Err(Error::InvalidRecord("a tombstone has no body".into())),
        };
        Ok(Self::new(wire.kind, wire.key, state))
    }
}

impl From<Record> for WireRecord {
    fn from(record: Record) -> Self {
        let deleted = record.state.is_deleted();
        Self {
            kind: record.kind,
            key: record.key,
            deleted,
            body: match record.state {
                State::Live(body) => Some(body),
                State::Deleted => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn record_types_are_lowercase_snake_case() {
        for name in ["task", "notice_state", "studium_room", "a", "x9_"] {
            assert_eq!(RecordType::new(name).unwrap().as_str(), name);
        }
        for name in [
            "",
            "Task",
            "9task",
            "_task",
            "task-state",
            "tâche",
            "task state",
        ] {
            assert!(
                matches!(RecordType::new(name), Err(Error::InvalidType(_))),
                "{name:?}"
            );
        }
        assert!(RecordType::new("a".repeat(MAX_TYPE_BYTES)).is_ok());
        assert!(RecordType::new("a".repeat(MAX_TYPE_BYTES + 1)).is_err());
    }

    #[test]
    fn keys_have_one_canonical_text() {
        let key = RecordKey::new(["scc_notice", "12 34"]).unwrap();
        assert_eq!(key.as_str(), r#"["scc_notice","12 34"]"#);
        assert_eq!(key.parts(), ["scc_notice", "12 34"]);
        assert_eq!(RecordKey::parse(key.as_str()).unwrap(), key);
        let escaped = RecordKey::new(["a\"b\n한"]).unwrap();
        assert_eq!(
            RecordKey::parse(escaped.as_str()).unwrap().parts(),
            ["a\"b\n한"]
        );
        for text in [
            r#"[ "a" ]"#,
            r#"["a", "b"]"#,
            r#"["a",1]"#,
            r#""a""#,
            r#"{"a":"b"}"#,
            "[]",
            "[",
        ] {
            assert!(
                matches!(RecordKey::parse(text), Err(Error::InvalidKey(_))),
                "{text}"
            );
        }
        assert!(RecordKey::new(Vec::<String>::new()).is_err());
        assert!(RecordKey::new(vec!["x"; MAX_KEY_PARTS]).is_ok());
        assert!(RecordKey::new(vec!["x"; MAX_KEY_PARTS + 1]).is_err());
        assert!(RecordKey::new(["a".repeat(MAX_KEY_BYTES)]).is_err());
    }

    #[test]
    fn bodies_are_canonical_objects_within_the_limit() {
        let body = Body::parse(r#"{ "title" : "숙제", "version": 2, "a": [1.0, null] }"#).unwrap();
        assert_eq!(
            body.as_str(),
            r#"{"a":[1.0,null],"title":"숙제","version":2}"#
        );
        assert_eq!(Body::new(&body.fields()).unwrap(), body);
        assert_eq!(
            Body::from_value(&json!({"a": [1.0, null], "version": 2, "title": "숙제"})).unwrap(),
            body
        );
        for text in ["[]", "1", "null", "\"x\""] {
            assert!(
                matches!(Body::parse(text), Err(Error::InvalidBody(_))),
                "{text}"
            );
        }
        // {"t":"…"} is eight bytes around the string.
        let fits = "x".repeat(MAX_BODY_BYTES - 8);
        assert_eq!(
            Body::from_value(&json!({ "t": fits }))
                .unwrap()
                .as_str()
                .len(),
            MAX_BODY_BYTES
        );
        let over = "x".repeat(MAX_BODY_BYTES - 7);
        assert_eq!(
            Body::from_value(&json!({ "t": over })),
            Err(Error::BodyTooLarge {
                bytes: MAX_BODY_BYTES + 1
            })
        );
    }

    #[test]
    fn records_carry_a_body_exactly_when_live() {
        let live: Record = serde_json::from_str(
            r#"{"type":"task","key":"[\"k\"]","deleted":false,"body":{"b":1,"a":2}}"#,
        )
        .unwrap();
        assert_eq!(
            live.state,
            State::Live(Body::parse(r#"{"a":2,"b":1}"#).unwrap())
        );
        assert_eq!(
            serde_json::to_string(&live).unwrap(),
            r#"{"type":"task","key":"[\"k\"]","deleted":false,"body":{"a":2,"b":1}}"#
        );
        let gone: Record =
            serde_json::from_str(r#"{"type":"task","key":"[\"k\"]","deleted":true}"#).unwrap();
        assert_eq!(gone.state, State::Deleted);
        assert_eq!(
            serde_json::to_string(&gone).unwrap(),
            r#"{"type":"task","key":"[\"k\"]","deleted":true}"#
        );
        let null_body: Record =
            serde_json::from_str(r#"{"type":"task","key":"[\"k\"]","deleted":true,"body":null}"#)
                .unwrap();
        assert_eq!(null_body, gone);
        for text in [
            r#"{"type":"task","key":"[\"k\"]","deleted":false}"#,
            r#"{"type":"task","key":"[\"k\"]","deleted":true,"body":{}}"#,
            r#"{"type":"Task","key":"[\"k\"]","deleted":true}"#,
            r#"{"type":"task","key":"[ \"k\" ]","deleted":true}"#,
            r#"{"type":"task","key":"[\"k\"]","deleted":false,"body":[]}"#,
            r#"{"type":"task","key":"[\"k\"]"}"#,
        ] {
            assert!(serde_json::from_str::<Record>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_body_serializes_to_its_canonical_text() {
        let body = Body::from_value(&json!({"z": {"b": "\u{1f}", "a": -0.0}, "y": 1e21})).unwrap();
        assert_eq!(
            body.as_str(),
            concat!(r#"{"y":1e+21,"z":{"a":0.0,"b":"\"#, r#"u001f"}}"#)
        );
        assert_eq!(serde_json::to_string(&body).unwrap(), body.as_str());
    }
}
