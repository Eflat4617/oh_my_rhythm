//! What a record type reads besides its rows: the server's state this device
//! last synced (`device_sync_shadow`), the records waiting for rows this
//! device does not have yet (`device_sync_parked`), and the marks a write
//! leaves when it could not hold the state it was given.
use std::collections::BTreeSet;

use rhythm_device_sync::{Body, RecordKey, State};
use rusqlite::{params, Connection, OptionalExtension};

use super::RecordError;

fn state(record: &'static str, deleted: bool, body: Option<String>) -> Result<State, RecordError> {
    match (deleted, body) {
        (true, _) => Ok(State::Deleted),
        (false, Some(text)) => Ok(State::Live(Body::parse(&text)?)),
        (false, None) => Err(super::shape(record, "a live state without a body")),
    }
}

fn stored(
    connection: &Connection,
    table: &str,
    record: &'static str,
    key: &RecordKey,
) -> Result<Option<State>, RecordError> {
    connection
        .query_row(
            &format!("SELECT deleted,body FROM {table} WHERE type=?1 AND key=?2"),
            params![record, key.as_str()],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?
        .map(|(deleted, body)| state(record, deleted, body))
        .transpose()
}

/// The server's state of the record when this device last synced it.
pub(super) fn shadow(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
) -> Result<Option<State>, RecordError> {
    stored(connection, "device_sync_shadow", record, key)
}

/// The state parked for the record, waiting for its rows.
pub(super) fn parked(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
) -> Result<Option<State>, RecordError> {
    stored(connection, "device_sync_parked", record, key)
}

/// What this device holds of a record whose rows are not here: the state
/// parked for it, or else the server's as this device last synced it. A
/// device cannot change a record it has no rows for, so this is the state it
/// last received (a notice the feed removed here keeps its state).
pub(super) fn waiting(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
) -> Result<Option<Body>, RecordError> {
    let state = match parked(connection, record, key)? {
        Some(state) => Some(state),
        None => shadow(connection, record, key)?,
    };
    Ok(state.and_then(|state| state.body().cloned()))
}

/// Whether the server held the record live when this device last synced it.
pub(super) fn synced_live(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
) -> Result<bool, RecordError> {
    Ok(matches!(
        shadow(connection, record, key)?,
        Some(State::Live(_))
    ))
}

/// Keeps `state` for the record until its rows can hold it. `rev` is the
/// cursor this device had merged up to when it parked the state (at least 1):
/// the state is no older than that.
pub(super) fn park(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
    state: &State,
) -> Result<(), RecordError> {
    connection.execute(
        "INSERT INTO device_sync_parked(type,key,deleted,body,rev)
         VALUES(?1,?2,?3,?4,(SELECT MAX(1,cursor) FROM device_sync_config WHERE id=1))
         ON CONFLICT(type,key) DO UPDATE SET deleted=excluded.deleted,body=excluded.body,rev=excluded.rev",
        params![
            record,
            key.as_str(),
            state.is_deleted(),
            state.body().map(Body::as_str)
        ],
    )?;
    Ok(())
}

/// Drops what was parked for the record: its rows hold it now.
pub(super) fn unpark(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
) -> Result<(), RecordError> {
    connection.execute(
        "DELETE FROM device_sync_parked WHERE type=?1 AND key=?2",
        params![record, key.as_str()],
    )?;
    Ok(())
}

/// The record types that hold a record without its rows, read through
/// [`waiting`] (a notice this device never fetched, a board or a group its
/// catalog lacks, a hidden topic whose row learning dropped), each with what
/// says its rows are here (or, for a notice, that it was deleted for good)
/// for the shadow's row `s`.
const ROWLESS: [(&str, &str); 4] = [
    (
        "notice_state",
        "EXISTS(SELECT 1 FROM documents r WHERE r.source_id=json_extract(s.key,'$[0]') AND r.external_id=json_extract(s.key,'$[1]'))
         OR EXISTS(SELECT 1 FROM deleted_notices r WHERE r.source_id=json_extract(s.key,'$[0]') AND r.external_id=json_extract(s.key,'$[1]'))",
    ),
    (
        "board",
        "EXISTS(SELECT 1 FROM sources r WHERE r.id=json_extract(s.key,'$[0]'))",
    ),
    (
        "board_group",
        "EXISTS(SELECT 1 FROM source_groups r WHERE r.id=json_extract(s.key,'$[0]'))",
    ),
    (
        "hidden_topic",
        "EXISTS(SELECT 1 FROM personalization_suppressed r WHERE r.topic=json_extract(s.key,'$[0]'))",
    ),
];

/// Before the shadow goes while this device's records stay (a restore that
/// waits in `choose`): a record this device holds without its rows only
/// through the shadow is parked, so it stays this device's record as
/// [`waiting`] read it, and what was parked already stays. Plain SQL over
/// tables every profile with device sync has, since a restore runs it on
/// the backup's file before its migrations.
pub(crate) fn park_waiting(connection: &Connection) -> rusqlite::Result<()> {
    for (record, here) in ROWLESS {
        connection.execute(
            &format!(
                "INSERT OR IGNORE INTO device_sync_parked(type,key,deleted,body,rev)
                 SELECT s.type,s.key,0,s.body,MAX(1,s.rev) FROM device_sync_shadow s
                 WHERE s.type=?1 AND s.deleted=0 AND s.body IS NOT NULL AND NOT ({here})"
            ),
            [record],
        )?;
    }
    Ok(())
}

/// The keys of a type parked, and those the shadow holds live: records a
/// type may hold without rows.
pub(super) fn waiting_keys(
    connection: &Connection,
    record: &'static str,
) -> Result<BTreeSet<String>, RecordError> {
    let mut statement = connection.prepare_cached(
        "SELECT key FROM device_sync_parked WHERE type=?1
         UNION SELECT key FROM device_sync_shadow WHERE type=?1 AND deleted=0",
    )?;
    let keys = statement
        .query_map([record], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(keys)
}

/// The parked keys of a type.
pub(super) fn parked_keys(
    connection: &Connection,
    record: &'static str,
) -> Result<Vec<RecordKey>, RecordError> {
    let mut statement = connection
        .prepare_cached("SELECT key FROM device_sync_parked WHERE type=?1 ORDER BY key")?;
    let texts: Vec<String> = statement
        .query_map([record], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    texts
        .iter()
        .map(|text| RecordKey::parse(text).map_err(RecordError::from))
        .collect()
}

/// Marks the record for the next round: a write that held something other
/// than what it was given, so the push carries what this device holds.
pub(super) fn mark(
    connection: &Connection,
    record: &'static str,
    key: &RecordKey,
) -> Result<(), RecordError> {
    connection.execute(
        "INSERT OR IGNORE INTO device_sync_dirty(type,key) VALUES(?1,?2)",
        params![record, key.as_str()],
    )?;
    Ok(())
}

const RELEASED: &str =
    "CREATE TEMP TABLE IF NOT EXISTS device_sync_released_files(path TEXT PRIMARY KEY)";

/// Files of the notices a write deleted (another device's permanent
/// deletion), for whoever applied the records to delete once the store is
/// released ([`take_unused_files`]). A temporary table of this connection, so
/// a rolled back round releases nothing.
pub(super) fn release_files(connection: &Connection, paths: &[String]) -> Result<(), RecordError> {
    if paths.is_empty() {
        return Ok(());
    }
    connection.execute_batch(RELEASED)?;
    let mut insert = connection
        .prepare_cached("INSERT OR IGNORE INTO temp.device_sync_released_files(path) VALUES(?1)")?;
    for path in paths {
        insert.execute([path])?;
    }
    Ok(())
}

/// The files the applied records released that no remaining resource uses,
/// relative to the data folder, forgotten once returned. The caller deletes
/// them after it has committed and released the store, as `purge_trashed`'s
/// caller does.
pub(crate) fn take_unused_files(connection: &Connection) -> Result<Vec<String>, RecordError> {
    connection.execute_batch(RELEASED)?;
    let unused = {
        let mut statement = connection.prepare(
            "SELECT path FROM temp.device_sync_released_files f
             WHERE NOT EXISTS(SELECT 1 FROM resources r WHERE r.local_path=f.path) ORDER BY path",
        )?;
        let rows: Vec<String> = statement
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        rows
    };
    connection.execute("DELETE FROM temp.device_sync_released_files", [])?;
    Ok(unused)
}
