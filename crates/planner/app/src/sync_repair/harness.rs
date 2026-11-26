//! Devices and a server as a sync round moves planner rows between them,
//! for the repair's tests: every row of the planner's tables is a record
//! keyed by its primary key, a round merges with `rhythm-device-sync`'s
//! three-way merge and writes the result between [`prepare`] and
//! [`Prepared::finish`], then checks foreign keys and the invariants, as
//! PHASE5-PLAN §2.3 has the app do. The owner row stays on its device (the
//! app's registry makes it one record whatever its id).

use std::collections::{BTreeMap, BTreeSet};

use ohmydate_store::invariants::{self, Broken};
use ohmydate_store::{Connection, StoreError};
use rhythm_device_sync::{Body, Policies, State, merge};
use rusqlite::types::Value;
use serde_json::{Map, Number, Value as Json};

use super::{Prepared, Round, RowKey, prepare};
use crate::testing::TestApp;
use crate::{AppError, Unit};

pub(crate) type Row = BTreeMap<String, Value>;
pub(crate) type Rows = BTreeMap<RowKey, Row>;

/// What stays on a device.
const LOCAL: &[&str] = &["schema_migration", "idempotency_record", "owner"];

struct Table {
    name: String,
    key: Vec<String>,
    columns: Vec<String>,
}

fn tables(connection: &Connection) -> Vec<Table> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_schema
              WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
                AND name NOT LIKE 'context_document_fts%'
              ORDER BY name",
        )
        .unwrap();
    let names: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .filter(|name: &String| !LOCAL.contains(&name.as_str()))
        .collect();
    names
        .into_iter()
        .map(|name| {
            let mut info = connection
                .prepare(&format!("PRAGMA table_info({name})"))
                .unwrap();
            let mut columns: Vec<(String, i64)> = info
                .query_map([], |row| {
                    Ok((row.get::<_, String>(1)?, row.get::<_, i64>(5)?))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let names = columns.iter().map(|(column, _)| column.clone()).collect();
            columns.retain(|(_, key)| *key > 0);
            columns.sort_by_key(|(_, key)| *key);
            Table {
                name,
                key: columns.into_iter().map(|(column, _)| column).collect(),
                columns: names,
            }
        })
        .collect()
}

fn key_part(value: &Value) -> String {
    match value {
        Value::Text(text) => text.clone(),
        Value::Integer(number) => number.to_string(),
        other => panic!("a key of {other:?}"),
    }
}

/// Every synced row of the file.
pub(crate) fn snapshot(connection: &Connection) -> Rows {
    let mut rows = Rows::new();
    for table in tables(connection) {
        let mut statement = connection
            .prepare(&format!(
                "SELECT {} FROM {}",
                table.columns.join(", "),
                table.name
            ))
            .unwrap();
        let found = statement
            .query_map([], |row| {
                (0..table.columns.len())
                    .map(|index| row.get::<_, Value>(index))
                    .collect::<Result<Vec<Value>, _>>()
            })
            .unwrap();
        for values in found {
            let values = values.unwrap();
            let row: Row = table.columns.iter().cloned().zip(values).collect();
            let key = table
                .key
                .iter()
                .map(|column| key_part(&row[column]))
                .collect();
            rows.insert(RowKey::new(table.name.clone(), key), row);
        }
    }
    rows
}

fn body(row: &Row) -> State {
    let mut fields = Map::new();
    for (column, value) in row {
        let json = match value {
            Value::Null => Json::Null,
            Value::Integer(number) => Json::from(*number),
            Value::Real(number) => Json::Number(Number::from_f64(*number).unwrap()),
            Value::Text(text) => Json::String(text.clone()),
            Value::Blob(_) => panic!("a blob in {column}"),
        };
        fields.insert(column.clone(), json);
    }
    State::Live(Body::new(&fields).unwrap())
}

fn row_of(state: &State) -> Option<Row> {
    let body = state.body()?;
    Some(
        body.fields()
            .into_iter()
            .map(|(column, json)| {
                let value = match json {
                    Json::Null => Value::Null,
                    Json::Number(number) => number
                        .as_i64()
                        .map_or_else(|| Value::Real(number.as_f64().unwrap()), Value::Integer),
                    Json::String(text) => Value::Text(text),
                    other => panic!("{column} holds {other}"),
                };
                (column, value)
            })
            .collect(),
    )
}

/// The three-way merge of one row: `None` deletes it.
fn merged(base: Option<&Row>, mine: Option<&Row>, theirs: Option<&Row>) -> Option<Row> {
    let base_state = base.map(body);
    let mine_state = mine.map(body);
    // A row the server lacks while the base has it was deleted there.
    let theirs_state = match (base, theirs) {
        (Some(_), None) => Some(State::Deleted),
        _ => theirs.map(body),
    };
    let result = merge(
        &Policies::CONVENTIONAL,
        base_state.as_ref(),
        mine_state.as_ref(),
        theirs_state.as_ref(),
    )
    .unwrap();
    result.state.as_ref().and_then(row_of)
}

fn write_row(connection: &Connection, key: &RowKey, row: Option<&Row>) -> Result<(), StoreError> {
    let table = tables(connection)
        .into_iter()
        .find(|table| table.name == key.table)
        .unwrap();
    match row {
        None => {
            let condition: Vec<String> = table
                .key
                .iter()
                .enumerate()
                .map(|(index, column)| format!("{column} = ?{}", index + 1))
                .collect();
            connection.execute(
                &format!(
                    "DELETE FROM {} WHERE {}",
                    table.name,
                    condition.join(" AND ")
                ),
                rusqlite::params_from_iter(key.key.iter()),
            )?;
        }
        Some(row) => {
            let columns: Vec<&String> = row.keys().collect();
            let slots: Vec<String> = (1..=columns.len())
                .map(|index| format!("?{index}"))
                .collect();
            let set: Vec<String> = columns
                .iter()
                .filter(|column| !table.key.contains(column))
                .map(|column| format!("{column} = excluded.{column}"))
                .collect();
            let names: Vec<&str> = columns.iter().map(|column| column.as_str()).collect();
            connection.execute(
                &format!(
                    "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}",
                    table.name,
                    names.join(", "),
                    slots.join(", "),
                    table.key.join(", "),
                    set.join(", ")
                ),
                rusqlite::params_from_iter(row.values()),
            )?;
        }
    }
    Ok(())
}

/// Why a round did not commit; a failing test shows it with `Debug`.
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum Failed {
    App(AppError),
    ForeignKeys(Vec<String>),
    Broken(Vec<Broken>),
}

impl From<AppError> for Failed {
    fn from(error: AppError) -> Self {
        Failed::App(error)
    }
}

impl From<StoreError> for Failed {
    fn from(error: StoreError) -> Self {
        Failed::App(error.into())
    }
}

impl From<rusqlite::Error> for Failed {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::from(error).into()
    }
}

/// A device: its app and the server's rows as it last synced them.
pub(crate) struct Device {
    pub(crate) test: TestApp,
    pub(crate) shadow: Rows,
}

impl Device {
    pub(crate) fn rows(&self) -> Rows {
        self.test
            .app
            .store()
            .read(|connection| Ok::<_, StoreError>(snapshot(connection)))
            .unwrap()
    }

    /// Another device holding a copy of this one's file and shadow.
    pub(crate) fn copy(&self, device: u8) -> Device {
        Device {
            test: self.test.copy_as_device(device),
            shadow: self.shadow.clone(),
        }
    }

    pub(crate) fn invariants(&self) -> Vec<Broken> {
        self.test.app.store().read(invariants::check).unwrap()
    }
}

/// The server: the rows of the last push.
#[derive(Default)]
pub(crate) struct Server {
    pub(crate) rows: Rows,
}

/// A device pushed `base`'s file; returns the server and that device,
/// synced.
pub(crate) fn serve(base: TestApp) -> (Server, Device) {
    let mut server = Server::default();
    let mut device = Device {
        test: base,
        shadow: Rows::new(),
    };
    server.rows = device.rows();
    device.shadow = server.rows.clone();
    (server, device)
}

/// A round with a hook that runs on the prepared file before the pulled rows
/// are written (to look at what [`prepare`] did).
pub(crate) fn round_with(
    device: &mut Device,
    server: &Server,
    before_writes: impl FnMut(&Connection, &Prepared<'_>),
) -> Result<super::Repairs, Failed> {
    round_measured(device, server, 0, before_writes)
}

/// A round that knows the server's clock is `server_offset_ms` from the
/// device's (DECISIONS D72).
pub(crate) fn round_at(
    device: &mut Device,
    server: &Server,
    server_offset_ms: i64,
) -> Result<super::Repairs, Failed> {
    round_measured(device, server, server_offset_ms, |_, _| {})
}

fn round_measured(
    device: &mut Device,
    server: &Server,
    server_offset_ms: i64,
    mut before_writes: impl FnMut(&Connection, &Prepared<'_>),
) -> Result<super::Repairs, Failed> {
    let mine = device.rows();
    let base = &device.shadow;
    let theirs = &server.rows;
    let keys: BTreeSet<&RowKey> = mine
        .keys()
        .chain(base.keys())
        .chain(theirs.keys())
        .collect();
    let pending: BTreeSet<RowKey> = keys
        .iter()
        .filter(|key| mine.get(**key) != base.get(**key))
        .map(|key| (*key).clone())
        .collect();
    let pulled: BTreeSet<RowKey> = keys
        .iter()
        .filter(|key| theirs.get(**key) != base.get(**key))
        .map(|key| (*key).clone())
        .collect();
    // Each pulled row's merged state, unless it is what this device holds.
    let writes: Vec<(&RowKey, Option<Row>)> = pulled
        .iter()
        .map(|key| {
            let row = if pending.contains(key) {
                merged(base.get(key), mine.get(key), theirs.get(key))
            } else {
                theirs.get(key).cloned()
            };
            (key, row)
        })
        .filter(|(key, row)| row.as_ref() != mine.get(*key))
        .collect();
    let test = &device.test;
    test.clock.advance_ms(1);
    let repairs = test.app.store().write(|transaction| -> Result<_, Failed> {
        transaction.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        let unit = Unit {
            connection: transaction,
            clock: test.clock.as_ref(),
            ids: test.ids(),
        };
        let prepared = prepare(
            &unit,
            Round {
                pulled: &pulled,
                pending: &pending,
                server_offset_ms,
            },
        )?;
        before_writes(transaction, &prepared);
        for (key, row) in &writes {
            write_row(transaction, key, row.as_ref())?;
        }
        let repairs = prepared.finish(&unit)?;
        let mut statement = transaction.prepare("PRAGMA foreign_key_check")?;
        let broken_keys: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        if !broken_keys.is_empty() {
            return Err(Failed::ForeignKeys(broken_keys));
        }
        let broken = invariants::check(transaction)?;
        if !broken.is_empty() {
            return Err(Failed::Broken(broken));
        }
        Ok(repairs)
    })?;
    device.shadow = theirs.clone();
    Ok(repairs)
}

/// Pulls, merges and repairs: one round, which the device commits only when
/// the file then keeps every rule.
pub(crate) fn round(device: &mut Device, server: &Server) -> Result<super::Repairs, Failed> {
    round_with(device, server, |_, _| {})
}

/// Pushes every change of a device that is up to date with the server.
pub(crate) fn push(device: &mut Device, server: &mut Server) {
    assert_eq!(device.shadow, server.rows, "a push needs the server's head");
    server.rows = device.rows();
    device.shadow = server.rows.clone();
}
