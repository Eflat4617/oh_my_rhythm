//! The registry (PHASE5-PLAN §2.2, §2.4; docs/SYNC.md "Records on a
//! device"): which tables and columns become which records, and how rows
//! become records and back. [`TABLES`] classifies every table and column;
//! [`registry`] lists the record types in the order a round applies them,
//! parents first.
//!
//! A body holds a record's synced columns by name, each value as SQLite
//! stores it: an integer as a JSON integer, a REAL as a JSON float, text as a
//! string (a JSON column's text too, one value whose insides never merge),
//! NULL as null. A key part is a key column's text, an integer in decimal.
//!
//! A record a device cannot hold yet waits in `device_sync_parked` (a notice's
//! state before the notice arrives, a board this build's catalog lacks) and
//! reads as parked until the storage paths that bring its row apply it
//! ([`notice_arrived`], [`catalog_changed`]).
//!

#[cfg(test)]
mod checks;
mod core;
mod course_notices;
mod local;
#[cfg(test)]
mod notice_tests;
mod notices;
mod rhythm;
#[cfg(test)]
pub(crate) mod rhythm_tests;
mod tables;
#[cfg(test)]
pub(crate) mod tests;

use std::fmt;
use std::sync::LazyLock;

use rhythm_device_sync::{record_hash, Body, Digest, Policies, RecordKey, RecordType, State};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params, Connection};
use serde_json::Value;

pub(crate) use course_notices::is_sha256;
pub(crate) use local::{park_waiting, take_unused_files};
pub(crate) use notices::notice_arrived;
#[cfg(any(feature = "headless", test))]
pub(crate) use notices::{waiting_notices, WaitingNotice};
pub(crate) use rhythm::catalog_changed;
use tables::synced_columns;
#[cfg(test)]
pub(crate) use tables::{table, Class, TABLES};

/// Why a record could not be read or written. A sync round that meets one
/// rolls back whole (I7).
#[derive(Debug)]
pub(crate) enum RecordError {
    Sqlite(rusqlite::Error),
    Record(rhythm_device_sync::Error),
    /// A body or key this record type cannot hold: an unknown field, a key
    /// that does not match the body, a value of the wrong kind.
    Shape {
        record: &'static str,
        reason: String,
    },
    /// One of Rhythm's own effects of a write failed (recomputing learned
    /// interests, a board's subscription).
    Storage(String),
}

impl fmt::Display for RecordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "{error}"),
            Self::Record(error) => write!(formatter, "{error}"),
            Self::Shape { record, reason } => write!(formatter, "{record}: {reason}"),
            Self::Storage(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<rusqlite::Error> for RecordError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<rhythm_device_sync::Error> for RecordError {
    fn from(error: rhythm_device_sync::Error) -> Self {
        Self::Record(error)
    }
}

fn shape(record: &'static str, reason: impl Into<String>) -> RecordError {
    RecordError::Shape {
        record,
        reason: reason.into(),
    }
}

/// How writes to one table mark a record: the change triggers
/// (`triggers.rs`) are made from these.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Watch {
    pub(crate) table: &'static str,
    /// The columns whose change marks the record: the table's synced ones.
    pub(crate) columns: &'static [&'static str],
    pub(crate) key: KeyOf,
    /// A condition on a row, naming its columns `ROW."column"`, that the
    /// row must meet before or after a write for the write to mark its
    /// record: rows that are never records (a learned interest) or never by
    /// themselves (a notice the feed's first sync stored as read) mark
    /// nothing. `None` marks every write.
    pub(crate) filter: Option<&'static str>,
    /// Other record types of the same key that a write of this table changes
    /// too (a permanent deletion is also the end of the notice's state).
    pub(crate) also: &'static [&'static str],
}

impl Watch {
    /// A watch of every write of `table`'s synced columns.
    pub(crate) const fn of(
        table: &'static str,
        columns: &'static [&'static str],
        key: KeyOf,
    ) -> Self {
        Self {
            table,
            columns,
            key,
            filter: None,
            also: &[],
        }
    }
}

/// The SQL of a watch's filter for the row `row` (`NEW`, `OLD` or a
/// quoted table name).
pub(crate) fn condition(filter: &str, row: &str) -> String {
    filter.replace("ROW.", &format!("{row}."))
}

/// Which record a row belongs to.
#[derive(Clone, Copy, Debug)]
pub(crate) enum KeyOf {
    /// The record whose key is these columns of the row, as text.
    Columns(&'static [&'static str]),
    /// The one record of this key text: every row of the table is part of it.
    Fixed(&'static str),
    /// The notice whose `documents.id` this column holds, keyed by the
    /// notice's natural key `(source_id, external_id)`, never the local id.
    /// A row whose notice is gone already (the cascade of its deletion) marks
    /// nothing: permanent deletion marks the notice from `deleted_notices`.
    Notice(&'static str),
}

/// One record type: how the rows of its tables become records and back.
pub(crate) trait Kind: Send + Sync {
    /// The record type, as the wire names it.
    fn name(&self) -> &'static str;

    /// What its fields keep when two devices changed them differently
    /// (docs/SYNC.md "Field policies"): by name, unless listed; and the
    /// groups of fields a CHECK of one row ties together, each merged as one
    /// value (DECISIONS D56).
    fn policies(&self) -> Policies<'static> {
        Policies::CONVENTIONAL
    }

    /// The body field `column` of `table` is in: the column itself, unless
    /// the type folds that table's rows into one field (the availability's
    /// lists). For the registry's tests of groups.
    #[cfg(test)]
    fn field(&self, _table: &str, column: &'static str) -> &'static str {
        column
    }

    /// The tables whose writes change its records.
    fn watches(&self) -> Vec<Watch>;

    /// Whether a tombstone may remove its records: the owner and the
    /// availability are never deleted (서버에 맞추기 keeps them).
    fn deletable(&self) -> bool {
        true
    }

    /// Every record this device holds, in key order.
    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError>;

    /// One record as this device holds it now; `None` when no row does.
    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError>;

    /// Makes this device hold `state`: a body becomes its rows (a field the
    /// body lacks keeps the row's value, or the column's default in a new
    /// row), a tombstone removes them, through the same effects Rhythm's own
    /// writes have (a saved notice teaches its topics, a rule changed
    /// elsewhere re-arms its alert). A state this device cannot hold yet is
    /// parked and reads back as written (a notice not here); one it can never
    /// hold leaves the rows valid instead and marks the record, so the next
    /// push carries what the device holds (a task of a course another device
    /// deleted, a display room no longer selected).
    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError>;
}

/// Every record type, in the order a round applies them: a type comes after
/// the types its rows reference (`tests.rs` checks it against the foreign
/// keys).
pub(crate) fn registry() -> &'static [Box<dyn Kind>] {
    static REGISTRY: LazyLock<Vec<Box<dyn Kind>>> = LazyLock::new(|| {
        let mut kinds = core::kinds();
        kinds.extend(rhythm::kinds());
        kinds
    });
    &REGISTRY
}

/// The record type named `name`.
pub(crate) fn kind(name: &str) -> Option<&'static dyn Kind> {
    registry()
        .iter()
        .find(|kind| kind.name() == name)
        .map(AsRef::as_ref)
}

/// Marks every record this device holds and every record its shadow holds,
/// so the next round compares them all. For rows written while no trigger
/// watched them: by a migration, or before a new registry watched their
/// table.
pub(crate) fn mark_all(connection: &Connection) -> Result<(), RecordError> {
    let mut mark = connection
        .prepare_cached("INSERT OR IGNORE INTO device_sync_dirty(type,key) VALUES(?1,?2)")?;
    for kind in registry() {
        for (key, _) in kind.read_all(connection)? {
            mark.execute(params![kind.name(), key.as_str()])?;
        }
    }
    connection.execute(
        "INSERT OR IGNORE INTO device_sync_dirty(type,key) SELECT type,key FROM device_sync_shadow",
        [],
    )?;
    Ok(())
}

/// What this device holds of the synced records, as the server counts them
/// (docs/SYNC.md "Digest"): every record it holds, and every tombstone in
/// its shadow whose record it does not hold. Its digest equals the server's
/// once the device has merged up to the server's head and has nothing left
/// to push (I6); the count is the server's `records`.
pub(crate) fn local_digest(connection: &Connection) -> Result<(Digest, u64), RecordError> {
    let mut digest = Digest::EMPTY;
    let mut count = 0_u64;
    let mut held = std::collections::BTreeSet::new();
    for kind in registry() {
        let kind_name = RecordType::new(kind.name())?;
        for (key, body) in kind.read_all(connection)? {
            digest.toggle(&record_hash(&kind_name, &key, &State::Live(body)));
            count += 1;
            held.insert((kind.name().to_owned(), key.as_str().to_owned()));
        }
    }
    let mut statement =
        connection.prepare("SELECT type,key FROM device_sync_shadow WHERE deleted=1")?;
    let tombstones = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (name, text) in tombstones {
        if held.contains(&(name.clone(), text.clone())) {
            continue;
        }
        let key = RecordKey::parse(&text)?;
        digest.toggle(&record_hash(&RecordType::new(name)?, &key, &State::Deleted));
        count += 1;
    }
    Ok((digest, count))
}

/// `"a","b"`: column names for SQL. The registry's names are its own
/// constants, never input.
fn column_list(columns: &[&str]) -> String {
    columns
        .iter()
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(",")
}

/// A column's value in a body.
fn json_of(record: &'static str, column: &str, value: ValueRef<'_>) -> Result<Value, RecordError> {
    match value {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(integer) => Ok(Value::from(integer)),
        ValueRef::Real(real) => serde_json::Number::from_f64(real)
            .map(Value::Number)
            .ok_or_else(|| shape(record, format!("{column} is not a finite number"))),
        ValueRef::Text(text) => std::str::from_utf8(text)
            .map(|text| Value::String(text.to_owned()))
            .map_err(|_| shape(record, format!("{column} is not UTF-8"))),
        ValueRef::Blob(_) => Err(shape(record, format!("{column} holds a blob"))),
    }
}

/// A body's value for a column.
fn sql_of(record: &'static str, column: &str, value: &Value) -> Result<SqlValue, RecordError> {
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(text) => Ok(SqlValue::Text(text.clone())),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(integer), _) => Ok(SqlValue::Integer(integer)),
            (None, Some(real)) if number.is_f64() => Ok(SqlValue::Real(real)),
            _ => Err(shape(record, format!("{column} is out of range"))),
        },
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => {
            Err(shape(record, format!("{column} is not a column value")))
        }
    }
}

/// A key part from a key column's value in a row.
fn key_part(
    record: &'static str,
    column: &str,
    value: ValueRef<'_>,
) -> Result<String, RecordError> {
    match value {
        ValueRef::Integer(integer) => Ok(integer.to_string()),
        ValueRef::Text(text) => std::str::from_utf8(text)
            .map(str::to_owned)
            .map_err(|_| shape(record, format!("{column} is not UTF-8"))),
        _ => Err(shape(
            record,
            format!("key column {column} is not text or an integer"),
        )),
    }
}

/// The key part a body's value of a key column stands for.
fn key_part_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number.as_i64().map(|integer| integer.to_string()),
        _ => None,
    }
}
