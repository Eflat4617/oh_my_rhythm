//! JSON columns: the contract's camelCase shapes as TEXT. A stored document
//! that does not have the expected shape is [`StoreError::Corrupt`].

use serde_json::{Map, Number, Value};

use crate::StoreError;

/// A JSON number for `value`: an integer when the value is whole (so `2`
/// stays `2`, not `2.0`), else the float.
pub(crate) fn number(value: f64) -> Value {
    const EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
    if value.fract() == 0.0 && value.abs() < EXACT {
        // Whole and within the exact range, so the conversion is exact.
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

pub(crate) fn strings(items: &[String]) -> Value {
    Value::Array(items.iter().cloned().map(Value::String).collect())
}

pub(crate) fn to_text(
    value: &Value,
    table: &'static str,
    column: &'static str,
) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|_| StoreError::Corrupt { table, column })
}

/// A parsed JSON document of one column, read with typed accessors.
pub(crate) struct Document {
    value: Value,
    table: &'static str,
    column: &'static str,
}

impl Document {
    pub(crate) fn parse(
        text: &str,
        table: &'static str,
        column: &'static str,
    ) -> Result<Self, StoreError> {
        let value =
            serde_json::from_str(text).map_err(|_| StoreError::Corrupt { table, column })?;
        Ok(Self {
            value,
            table,
            column,
        })
    }

    pub(crate) fn corrupt(&self) -> StoreError {
        StoreError::Corrupt {
            table: self.table,
            column: self.column,
        }
    }

    pub(crate) fn object(&self) -> Result<Fields<'_>, StoreError> {
        self.fields(&self.value)
    }

    /// The elements of a document that is an array.
    pub(crate) fn items(&self) -> Result<&[Value], StoreError> {
        match &self.value {
            Value::Array(items) => Ok(items),
            _ => Err(self.corrupt()),
        }
    }

    /// The whole document.
    pub(crate) fn value(&self) -> &Value {
        &self.value
    }

    pub(crate) fn fields<'a>(&'a self, value: &'a Value) -> Result<Fields<'a>, StoreError> {
        match value {
            Value::Object(map) => Ok(Fields {
                map,
                document: self,
            }),
            _ => Err(self.corrupt()),
        }
    }
}

/// The members of one JSON object.
pub(crate) struct Fields<'a> {
    map: &'a Map<String, Value>,
    document: &'a Document,
}

impl<'a> Fields<'a> {
    pub(crate) fn corrupt(&self) -> StoreError {
        self.document.corrupt()
    }

    /// Fails when the object has a member not in `known`.
    pub(crate) fn only(&self, known: &[&str]) -> Result<(), StoreError> {
        if self.map.keys().all(|key| known.contains(&key.as_str())) {
            Ok(())
        } else {
            Err(self.corrupt())
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&'a Value> {
        self.map.get(key)
    }

    pub(crate) fn object(&self, key: &str) -> Result<Fields<'a>, StoreError> {
        let value = self.map.get(key).ok_or_else(|| self.corrupt())?;
        self.document.fields(value)
    }

    pub(crate) fn text(&self, key: &str) -> Result<String, StoreError> {
        self.optional_text(key)?.ok_or_else(|| self.corrupt())
    }

    pub(crate) fn optional_text(&self, key: &str) -> Result<Option<String>, StoreError> {
        match self.map.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(self.corrupt()),
        }
    }

    pub(crate) fn optional_bool(&self, key: &str) -> Result<Option<bool>, StoreError> {
        match self.map.get(key) {
            None => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(_) => Err(self.corrupt()),
        }
    }

    pub(crate) fn bool(&self, key: &str) -> Result<bool, StoreError> {
        self.optional_bool(key)?.ok_or_else(|| self.corrupt())
    }

    pub(crate) fn float(&self, key: &str) -> Result<f64, StoreError> {
        self.map
            .get(key)
            .and_then(Value::as_f64)
            .ok_or_else(|| self.corrupt())
    }

    pub(crate) fn optional_integer(&self, key: &str) -> Result<Option<i64>, StoreError> {
        match self.map.get(key) {
            None => Ok(None),
            Some(value) => value.as_i64().map(Some).ok_or_else(|| self.corrupt()),
        }
    }

    pub(crate) fn unsigned(&self, key: &str) -> Result<u32, StoreError> {
        self.optional_integer(key)?
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| self.corrupt())
    }

    pub(crate) fn strings(&self, key: &str) -> Result<Vec<String>, StoreError> {
        match self.map.get(key) {
            Some(value) => self.document.strings_of(value),
            None => Err(self.corrupt()),
        }
    }

    pub(crate) fn array(&self, key: &str) -> Result<&'a Vec<Value>, StoreError> {
        match self.map.get(key) {
            Some(Value::Array(items)) => Ok(items),
            _ => Err(self.corrupt()),
        }
    }
}

impl Document {
    pub(crate) fn strings_of(&self, value: &Value) -> Result<Vec<String>, StoreError> {
        match value {
            Value::Array(items) => items
                .iter()
                .map(|item| match item {
                    Value::String(text) => Ok(text.clone()),
                    _ => Err(self.corrupt()),
                })
                .collect(),
            _ => Err(self.corrupt()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_numbers_are_integers_and_fractions_stay_floats() {
        assert_eq!(number(2.0).to_string(), "2");
        assert_eq!(number(-3.0).to_string(), "-3");
        assert_eq!(number(0.5).to_string(), "0.5");
        assert_eq!(number(f64::NAN), Value::Null);
    }

    #[test]
    fn malformed_documents_are_corrupt() {
        assert!(matches!(
            Document::parse("{", "t", "c"),
            Err(StoreError::Corrupt {
                table: "t",
                column: "c"
            })
        ));
        let document = Document::parse(r#"{"a":1,"b":"x","c":["y",2]}"#, "t", "c").unwrap();
        let fields = document.object().unwrap();
        assert!(fields.text("a").is_err());
        assert_eq!(fields.text("b").unwrap(), "x");
        assert!(fields.strings("c").is_err());
        assert!(fields.only(&["a", "b"]).is_err());
        assert!(fields.only(&["a", "b", "c"]).is_ok());
        assert!(Document::parse("[]", "t", "c").unwrap().object().is_err());
    }
}
