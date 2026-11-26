//! The change triggers (PHASE5-PLAN §2.3, "변경 표시"): while sync is on,
//! every insert, every delete and every change of a synced column marks its
//! record in `device_sync_dirty`, in the transaction that wrote it, so the
//! changes of one transaction go up in one batch (I2). A change of a device
//! column alone marks nothing. A device with sync off has none of them (I1).
//!
//! They are made from the registry's watches: [`install`] makes the
//! profile's triggers the registry's and [`remove`] drops them all. A
//! migration that rebuilds a table drops that table's triggers, so the store
//! installs them again at every open; it also removes them before migrating,
//! so a migration runs as it would on a device with sync off
//! (`storage/device_sync.rs`).

use rusqlite::Connection;

use super::records::{condition, registry, KeyOf, Watch};

/// The name of every change trigger starts with this; no other trigger's does.
const PREFIX: &str = "device_sync_mark_";

/// The triggers the registry needs, as (name, statement).
pub(crate) fn wanted() -> Vec<(String, String)> {
    registry()
        .iter()
        .flat_map(|kind| {
            kind.watches()
                .into_iter()
                .flat_map(move |watch| statements(kind.name(), &watch))
        })
        .collect()
}

/// A watched table's three triggers.
fn statements(record: &str, watch: &Watch) -> [(String, String); 3] {
    let table = watch.table;
    let records: Vec<&str> = std::iter::once(record)
        .chain(watch.also.iter().copied())
        .collect();
    let mark = |row: &str| {
        records
            .iter()
            .map(|record| mark_statement(record, &watch.key, row))
            .collect::<Vec<_>>()
            .join("; ")
    };
    // A filtered watch marks a write whose row meets it before or after.
    let when = |rows: &[&str]| {
        watch.filter.map(|filter| {
            rows.iter()
                .map(|row| condition(filter, row))
                .collect::<Vec<_>>()
                .join(" OR ")
        })
    };
    let columns = watch
        .columns
        .iter()
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(",");
    let changed = watch
        .columns
        .iter()
        .map(|column| format!("OLD.\"{column}\" IS NOT NEW.\"{column}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    let changed = match when(&["OLD", "NEW"]) {
        Some(filter) => format!("({filter}) AND ({changed})"),
        None => changed,
    };
    let on = |row: &str| {
        when(&[row])
            .map(|filter| format!(" WHEN {filter}"))
            .unwrap_or_default()
    };
    // A row whose key changed leaves one record and joins another.
    let update = match watch.key {
        KeyOf::Columns(_) | KeyOf::Notice(_) => format!("{}; {};", mark("OLD"), mark("NEW")),
        KeyOf::Fixed(_) => format!("{};", mark("NEW")),
    };
    let name = |operation: &str| format!("{PREFIX}{table}_{operation}");
    [
        (
            name("insert"),
            format!(
                "CREATE TRIGGER {} AFTER INSERT ON \"{table}\"{} BEGIN {}; END",
                name("insert"),
                on("NEW"),
                mark("NEW")
            ),
        ),
        (
            name("update"),
            format!(
                "CREATE TRIGGER {} AFTER UPDATE OF {columns} ON \"{table}\" WHEN {changed} BEGIN {update} END",
                name("update")
            ),
        ),
        (
            name("delete"),
            format!(
                "CREATE TRIGGER {} AFTER DELETE ON \"{table}\"{} BEGIN {}; END",
                name("delete"),
                on("OLD"),
                mark("OLD")
            ),
        ),
    ]
}

/// The statement that marks `record` for the row `row` (`NEW` or `OLD`).
/// It inserts only a mark that is not there yet rather than `OR IGNORE` a
/// duplicate: a trigger's statements take the conflict policy of the
/// statement that fired it when that one has its own, and the update of an
/// upsert (`INSERT … ON CONFLICT DO UPDATE`, as `Store::set_enabled` does)
/// runs them with ABORT, so a duplicate mark would fail the person's write.
fn mark_statement(record: &str, key_of: &KeyOf, row: &str) -> String {
    let (key, from) = match key_of {
        KeyOf::Columns(_) | KeyOf::Fixed(_) => (key(key_of, row), String::new()),
        // The notice by its natural key, while it is still there.
        KeyOf::Notice(column) => (
            "json_array(CAST(d.\"source_id\" AS TEXT),CAST(d.\"external_id\" AS TEXT))".to_owned(),
            format!(" FROM documents d WHERE d.id={row}.\"{column}\""),
        ),
    };
    format!(
        "INSERT INTO device_sync_dirty(type,key) SELECT '{record}',k FROM (SELECT {key} AS k{from}) \
         WHERE NOT EXISTS(SELECT 1 FROM device_sync_dirty WHERE type='{record}' AND key=k)"
    )
}

/// The SQL of a row's record key: the canonical JSON array of its key
/// columns as text (SQLite's `json_array` writes the canonical text of an
/// array of strings, `records/tests.rs` checks), or a fixed key.
fn key(key: &KeyOf, row: &str) -> String {
    match key {
        KeyOf::Columns(columns) => format!(
            "json_array({})",
            columns
                .iter()
                .map(|column| format!("CAST({row}.\"{column}\" AS TEXT)"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        KeyOf::Fixed(text) => format!("'{}'", text.replace('\'', "''")),
        KeyOf::Notice(_) => unreachable!("a notice's key is read from documents"),
    }
}

/// The change triggers the profile has, as (name, statement), by name.
pub(crate) fn current(connection: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut statement = connection.prepare(
        "SELECT name,sql FROM sqlite_master WHERE type='trigger' AND substr(name,1,length(?1))=?1 ORDER BY name",
    )?;
    let triggers = statement
        .query_map([PREFIX], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect();
    triggers
}

/// Makes the profile's change triggers the registry's: drops the ones it
/// does not need or that differ and creates the missing ones. True when it
/// changed anything. Run it in a transaction, so a failure leaves the
/// triggers as they were.
pub(crate) fn install(connection: &Connection) -> rusqlite::Result<bool> {
    let wanted = wanted();
    let current = current(connection)?;
    let mut changed = false;
    for trigger in &current {
        if !wanted.contains(trigger) {
            connection.execute_batch(&format!("DROP TRIGGER \"{}\"", trigger.0))?;
            changed = true;
        }
    }
    for trigger in &wanted {
        if !current.contains(trigger) {
            connection.execute_batch(&trigger.1)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// Drops every change trigger. True when there was one.
pub(crate) fn remove(connection: &Connection) -> rusqlite::Result<bool> {
    let current = current(connection)?;
    for (name, _) in &current {
        connection.execute_batch(&format!("DROP TRIGGER \"{name}\""))?;
    }
    Ok(!current.is_empty())
}
