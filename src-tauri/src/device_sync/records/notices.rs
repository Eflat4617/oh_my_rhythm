//! A notice's state and its permanent deletion (PHASE5-PLAN §2.4; docs/SYNC.md
//! "Notice state"): both are keyed by the notice's natural key
//! `(source_id, external_id)`, never by `documents.id`, which each device
//! numbers its own way.
//!
//! * `notice_state`: what the person did with a notice, as times: read,
//!   saved, put in 휴지통, and the 관심 표시 with when it was given. The read
//!   and saved flags follow their times; a notice the feed's first sync or a
//!   history crawl stored as read, with no time, stays read only on its
//!   device. A notice with no such state is no record, and a notice's state
//!   cleared after it synced is a record of empty times, not a deletion: only
//!   a permanent deletion ends it (a tombstone, I5). Its state reaches the
//!   notice through Rhythm's own effects, so a notice saved on another device
//!   teaches its topics here too, and learned interests are recomputed from
//!   that evidence; they never travel themselves.
//! * `deleted_notice`: a notice the person deleted permanently, which no
//!   device archives again. Writing one deletes the notice here as 휴지통's
//!   permanent deletion does.
//!
//! The state of a notice not on this device yet waits in
//! `device_sync_parked` and reaches it when the feed or a crawl stores it
//! ([`notice_arrived`]); a notice the feed removed here keeps the state it
//! last received.
use std::collections::BTreeMap;

use rhythm_device_sync::{Body, RecordKey, State};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{Map, Value};

use super::core::Rows;
use super::local::{
    mark, park, parked, parked_keys, release_files, shadow, synced_live, unpark, waiting,
    waiting_keys,
};
use super::{shape, synced_columns, KeyOf, Kind, RecordError, Watch};
use crate::planner::error::PlannerError;
use crate::storage::personalization::{
    insert_evidence, next_activity_sequence, recompute_learned_in,
};
use crate::storage::planner::PlannerPorts;
use ohmydate_app::{tasks, Unit};
use ohmydate_domain::{TaskOrigin, TaskOriginKind, TaskPatch};

const STATE: &str = "notice_state";
const DELETED: &str = "deleted_notice";
/// The body of a notice's state, each field a time or null but `feedback`
/// (`interested`, `not_interested` or null).
const FIELDS: [&str; 5] = [
    "read_at",
    "saved_at",
    "feedback",
    "feedback_updated_at",
    "trashed_at",
];
/// A notice's read or saved time: the feed's first sync stores notices as
/// read without one, and that alone is no state of the person's.
const STATE_ROW: &str = r#"ROW."read_at" IS NOT NULL OR ROW."saved_at" IS NOT NULL"#;

fn storage(error: String) -> RecordError {
    RecordError::Storage(error)
}

/// The two parts of a notice's key.
fn notice_key(record: &'static str, key: &RecordKey) -> Result<(String, String), RecordError> {
    match key.parts().as_slice() {
        [source, external] => Ok((source.clone(), external.clone())),
        _ => Err(shape(record, format!("key {key} is not a notice's"))),
    }
}

/// The notice of a natural key on this device.
fn notice(connection: &Connection, key: &RecordKey) -> Result<Option<i64>, RecordError> {
    let (source, external) = notice_key(STATE, key)?;
    Ok(connection
        .query_row(
            "SELECT id FROM documents WHERE source_id=?1 AND external_id=?2",
            params![source, external],
            |row| row.get(0),
        )
        .optional()?)
}

/// Whether the person deleted the notice permanently, here or elsewhere.
fn deleted(connection: &Connection, key: &RecordKey) -> Result<bool, RecordError> {
    let (source, external) = notice_key(STATE, key)?;
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM deleted_notices WHERE source_id=?1 AND external_id=?2)",
        params![source, external],
        |row| row.get(0),
    )?)
}

/// A notice's state as its three tables hold it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Held {
    read_at: Option<String>,
    saved_at: Option<String>,
    feedback: Option<String>,
    feedback_updated_at: Option<String>,
    trashed_at: Option<String>,
}

impl Held {
    /// The columns of [`Held`], from `documents d` with its state tables.
    const COLUMNS: &'static str = "s.read_at,s.saved_at,f.value,f.updated_at,t.trashed_at";
    const FROM: &'static str = "documents d
        LEFT JOIN document_state s ON s.document_id=d.id
        LEFT JOIN personalization_feedback f ON f.document_id=d.id
        LEFT JOIN trashed_documents t ON t.document_id=d.id";

    fn of(row: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            read_at: row.get(first)?,
            saved_at: row.get(first + 1)?,
            feedback: row.get(first + 2)?,
            feedback_updated_at: row.get(first + 3)?,
            trashed_at: row.get(first + 4)?,
        })
    }

    fn read(connection: &Connection, document: i64) -> Result<Self, RecordError> {
        Ok(connection.query_row(
            &format!("SELECT {} FROM {} WHERE d.id=?1", Self::COLUMNS, Self::FROM),
            [document],
            |row| Self::of(row, 0),
        )?)
    }

    /// Whether the person did anything with the notice.
    fn is_state(&self) -> bool {
        self != &Self::default()
    }

    fn body(&self) -> Result<Body, RecordError> {
        let text = |value: &Option<String>| value.clone().map_or(Value::Null, Value::String);
        let mut fields = Map::new();
        for (field, value) in FIELDS.iter().zip([
            &self.read_at,
            &self.saved_at,
            &self.feedback,
            &self.feedback_updated_at,
            &self.trashed_at,
        ]) {
            fields.insert((*field).to_owned(), text(value));
        }
        Ok(Body::new(&fields)?)
    }
}

/// A body field as text or null; `None` when the body lacks it, and an
/// error for anything else.
fn text_field(
    fields: &Map<String, Value>,
    field: &str,
) -> Result<Option<Option<String>>, RecordError> {
    match fields.get(field) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(text)) => Ok(Some(Some(text.clone()))),
        Some(_) => Err(shape(STATE, format!("{field} is not text or null"))),
    }
}

/// The notice's title and category, which its saved or 관심 evidence learns
/// topics from, when learning is on.
fn learning(
    connection: &Connection,
    document: i64,
) -> Result<Option<(String, Option<String>)>, RecordError> {
    let enabled: bool = connection.query_row(
        "SELECT learning_enabled FROM personalization_profile WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    if !enabled {
        return Ok(None);
    }
    Ok(Some(connection.query_row(
        "SELECT title,category FROM documents WHERE id=?1",
        [document],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?))
}

/// Gives the notice the state in `fields` (a field the body lacks stays as
/// it is) with the effects the person's own actions have: saving and 관심
/// 표시 add evidence of the notice's topics, unsaving and the other answers
/// remove it, and learned interests are recomputed (`set_document_state`,
/// `personalization_set_feedback`, `trash_documents`).
fn apply(
    connection: &Connection,
    document: i64,
    fields: &Map<String, Value>,
) -> Result<(), RecordError> {
    if let Some(unknown) = fields
        .keys()
        .find(|field| !FIELDS.contains(&field.as_str()))
    {
        return Err(shape(STATE, format!("unknown field {unknown}")));
    }
    let wanted = |field| text_field(fields, field);
    let (read_at, saved_at, feedback, feedback_at, trashed_at) = (
        wanted("read_at")?,
        wanted("saved_at")?,
        wanted("feedback")?,
        wanted("feedback_updated_at")?,
        wanted("trashed_at")?,
    );
    if let Some(Some(value)) = &feedback {
        if !matches!(value.as_str(), "interested" | "not_interested") {
            return Err(shape(STATE, format!("feedback {value} is not an answer")));
        }
    }
    connection.execute(
        "INSERT OR IGNORE INTO document_state(document_id) VALUES(?1)",
        [document],
    )?;
    let held = Held::read(connection, document)?;
    let saved: bool = connection.query_row(
        "SELECT saved FROM document_state WHERE document_id=?1",
        [document],
        |row| row.get(0),
    )?;
    let mut relearn = false;

    // A time marks the notice read; clearing the time this device had marks
    // it unread; a read flag without a time stays as it is.
    match read_at {
        Some(Some(time)) if held.read_at.as_ref() != Some(&time) => {
            connection.execute(
                "UPDATE document_state SET is_read=1,read_at=?2 WHERE document_id=?1",
                params![document, time],
            )?;
        }
        Some(None) if held.read_at.is_some() => {
            connection.execute(
                "UPDATE document_state SET is_read=0,read_at=NULL WHERE document_id=?1",
                [document],
            )?;
        }
        _ => {}
    }

    // The same for saving.
    let (now_saved, now_saved_at) = match saved_at {
        Some(Some(time)) => (true, Some(time)),
        Some(None) if held.saved_at.is_some() => (false, None),
        _ => (saved, held.saved_at.clone()),
    };
    if (now_saved, &now_saved_at) != (saved, &held.saved_at) {
        connection.execute(
            "UPDATE document_state SET saved=?2,saved_at=?3 WHERE document_id=?1",
            params![document, now_saved, now_saved_at],
        )?;
    }
    if now_saved != saved {
        let sequence = next_activity_sequence(connection).map_err(storage)?;
        if now_saved {
            if let Some((title, category)) = learning(connection, document)? {
                insert_evidence(
                    connection,
                    document,
                    "saved",
                    sequence,
                    &title,
                    category.as_deref(),
                )
                .map_err(storage)?;
            }
        } else {
            connection.execute(
                "DELETE FROM personalization_evidence WHERE document_id=?1 AND kind='saved'",
                [document],
            )?;
        }
        relearn = true;
    }

    match feedback {
        Some(None) if held.feedback.is_some() => {
            next_activity_sequence(connection).map_err(storage)?;
            connection.execute(
                "DELETE FROM personalization_feedback WHERE document_id=?1",
                [document],
            )?;
            connection.execute(
                "DELETE FROM personalization_evidence WHERE document_id=?1 AND kind='feedback'",
                [document],
            )?;
            relearn = true;
        }
        Some(Some(value)) if held.feedback.as_ref() != Some(&value) => {
            let sequence = next_activity_sequence(connection).map_err(storage)?;
            connection.execute(
                "INSERT INTO personalization_feedback(document_id,value,updated_at)
                 VALUES(?1,?2,COALESCE(?3,strftime('%Y-%m-%dT%H:%M:%fZ','now')))
                 ON CONFLICT(document_id) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
                params![document, value, feedback_at.clone().flatten()],
            )?;
            if value == "interested" {
                if let Some((title, category)) = learning(connection, document)? {
                    insert_evidence(
                        connection,
                        document,
                        "feedback",
                        sequence,
                        &title,
                        category.as_deref(),
                    )
                    .map_err(storage)?;
                }
            } else {
                connection.execute(
                    "DELETE FROM personalization_evidence WHERE document_id=?1 AND kind='feedback'",
                    [document],
                )?;
            }
            relearn = true;
        }
        _ => {
            // The same answer: only its time can move.
            if let Some(Some(time)) = feedback_at {
                connection.execute(
                    "UPDATE personalization_feedback SET updated_at=?2 WHERE document_id=?1 AND updated_at IS NOT ?2",
                    params![document, time],
                )?;
            }
        }
    }

    match trashed_at {
        Some(None) if held.trashed_at.is_some() => {
            connection.execute(
                "DELETE FROM trashed_documents WHERE document_id=?1",
                [document],
            )?;
            relearn = true;
        }
        Some(Some(time)) if held.trashed_at.as_ref() != Some(&time) => {
            connection.execute(
                "INSERT INTO trashed_documents(document_id,trashed_at) VALUES(?1,?2)
                 ON CONFLICT(document_id) DO UPDATE SET trashed_at=excluded.trashed_at",
                params![document, time],
            )?;
            relearn |= held.trashed_at.is_none();
        }
        _ => {}
    }
    if relearn {
        recompute_learned_in(connection).map_err(storage)?;
    }
    Ok(())
}

/// The state of a notice: one record over `document_state`,
/// `personalization_feedback` and `trashed_documents`.
pub(super) struct NoticeState;

impl Kind for NoticeState {
    fn name(&self) -> &'static str {
        STATE
    }

    fn watches(&self) -> Vec<Watch> {
        vec![
            Watch {
                filter: Some(STATE_ROW),
                ..Watch::of(
                    "document_state",
                    synced_columns("document_state"),
                    KeyOf::Notice("document_id"),
                )
            },
            Watch::of(
                "personalization_feedback",
                synced_columns("personalization_feedback"),
                KeyOf::Notice("document_id"),
            ),
            Watch::of(
                "trashed_documents",
                synced_columns("trashed_documents"),
                KeyOf::Notice("document_id"),
            ),
        ]
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        let mut records = BTreeMap::new();
        // 휴지통 included on purpose: being in it is part of a notice's state.
        let mut statement = connection.prepare(&format!(
            "SELECT d.source_id,d.external_id,{} FROM {}
             WHERE s.read_at IS NOT NULL OR s.saved_at IS NOT NULL
                OR f.document_id IS NOT NULL OR t.document_id IS NOT NULL",
            Held::COLUMNS,
            Held::FROM
        ))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let key = RecordKey::new([row.get::<_, String>(0)?, row.get::<_, String>(1)?])?;
            records.insert(key.as_str().to_owned(), (key, Held::of(row, 2)?.body()?));
        }
        for text in waiting_keys(connection, STATE)? {
            if records.contains_key(&text) {
                continue;
            }
            let key = RecordKey::parse(&text)?;
            if let Some(body) = self.read(connection, &key)? {
                records.insert(text, (key, body));
            }
        }
        Ok(records.into_values().collect())
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        if deleted(connection, key)? {
            return Ok(None);
        }
        let Some(document) = notice(connection, key)? else {
            return waiting(connection, STATE, key);
        };
        let held = Held::read(connection, document)?;
        if held.is_state() || synced_live(connection, STATE, key)? {
            Ok(Some(held.body()?))
        } else {
            Ok(None)
        }
    }

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        notice_key(STATE, key)?;
        match state {
            State::Live(body) => {
                let fields = body.fields();
                if let Some(unknown) = fields
                    .keys()
                    .find(|field| !FIELDS.contains(&field.as_str()))
                {
                    return Err(shape(STATE, format!("unknown field {unknown}")));
                }
                if deleted(connection, key)? {
                    // Deleted here for good: nothing holds it, and the next
                    // push says so.
                    unpark(connection, STATE, key)?;
                    return mark(connection, STATE, key);
                }
                match notice(connection, key)? {
                    Some(document) => {
                        apply(connection, document, &fields)?;
                        unpark(connection, STATE, key)
                    }
                    None => park(connection, STATE, key, state),
                }
            }
            State::Deleted => {
                unpark(connection, STATE, key)?;
                if let Some(document) = notice(connection, key)? {
                    let empty = FIELDS
                        .iter()
                        .map(|field| ((*field).to_owned(), Value::Null))
                        .collect();
                    apply(connection, document, &empty)?;
                }
                Ok(())
            }
        }
    }
}

/// A notice the person deleted permanently: `deleted_notices`' row, parked
/// while this build's catalog lacks its board.
pub(super) struct DeletedNotice;

impl DeletedNotice {
    const ROWS: Rows = Rows::new(DELETED, "deleted_notices", &["source_id", "external_id"]);
}

/// Deletes a notice as 휴지통's permanent deletion does, for a deletion made
/// on another device: its revisions, files, dates and AI results go with it,
/// the tasks made from it lose their origin through the planner (their
/// version moves, so the change goes up), its files are released for
/// deletion and learned interests are recomputed. Tasks the deleting device
/// made from it arrive with their origin cleared already; this clears the
/// ones made here meanwhile. The planner's system clock and ids stamp them,
/// as the app's own store does.
fn delete_notice(
    connection: &Connection,
    document: i64,
    source: &str,
    external: &str,
) -> Result<(), RecordError> {
    let paths: Vec<String> = {
        let mut statement = connection.prepare(
            "SELECT DISTINCT local_path FROM resources WHERE document_id=?1 AND local_path IS NOT NULL",
        )?;
        let rows = statement
            .query_map([document], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        rows
    };
    connection.execute(
        "DELETE FROM skipped_articles WHERE source_id=?1 AND external_id=?2",
        params![source, external],
    )?;
    let ports = PlannerPorts::system();
    let unit = Unit {
        connection,
        clock: ports.clock.as_ref(),
        ids: ports.ids.as_ref(),
    };
    let origin = TaskOrigin {
        kind: TaskOriginKind::Notice,
        reference: vec![source.to_owned(), external.to_owned()],
    };
    let unlink = TaskPatch {
        origin: Some(None),
        ..TaskPatch::default()
    };
    let planner = |error| RecordError::Storage(PlannerError::from(error).message);
    for task in tasks::list_by_origin(&unit, &origin).map_err(planner)? {
        tasks::update(&unit, &task.id, &unlink, task.version).map_err(planner)?;
    }
    connection.execute("DELETE FROM documents WHERE id=?1", [document])?;
    release_files(connection, &paths)?;
    recompute_learned_in(connection).map_err(storage)
}

impl Kind for DeletedNotice {
    fn name(&self) -> &'static str {
        DELETED
    }

    fn watches(&self) -> Vec<Watch> {
        Self::ROWS
            .watches()
            .into_iter()
            .map(|watch| Watch {
                also: &[STATE],
                ..watch
            })
            .collect()
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        let mut records: BTreeMap<String, (RecordKey, Body)> = Self::ROWS
            .read_all(connection)?
            .into_iter()
            .map(|(key, body)| (key.as_str().to_owned(), (key, body)))
            .collect();
        for key in parked_keys(connection, DELETED)? {
            if let Some(State::Live(body)) = parked(connection, DELETED, &key)? {
                records
                    .entry(key.as_str().to_owned())
                    .or_insert((key, body));
            }
        }
        Ok(records.into_values().collect())
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        match Self::ROWS.read(connection, key)? {
            Some(body) => Ok(Some(body)),
            None => Ok(parked(connection, DELETED, key)?.and_then(|state| state.body().cloned())),
        }
    }

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        let (source, external) = notice_key(DELETED, key)?;
        if let State::Live(_) = state {
            let known: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE id=?1)",
                [&source],
                |row| row.get(0),
            )?;
            if !known {
                return park(connection, DELETED, key, state);
            }
        }
        Self::ROWS.write(connection, key, state)?;
        unpark(connection, DELETED, key)?;
        if state.is_deleted() {
            return Ok(());
        }
        // The notice's own state is over too.
        unpark(connection, STATE, key)?;
        let document: Option<i64> = connection
            .query_row(
                "SELECT id FROM documents WHERE source_id=?1 AND external_id=?2",
                params![source, external],
                |row| row.get(0),
            )
            .optional()?;
        match document {
            Some(document) => delete_notice(connection, document, &source, &external),
            None => Ok(()),
        }
    }
}

/// A notice has just been stored (the feed's mirror, a crawl, Cybercampus):
/// gives it the state this device holds for it while it was missing, parked
/// or last received. Run in the transaction that stored it. With sync never
/// on, there is nothing to find.
pub(crate) fn notice_arrived(connection: &Connection, document: i64) -> Result<(), RecordError> {
    let (source, external): (String, String) = connection.query_row(
        "SELECT source_id,external_id FROM documents WHERE id=?1",
        [document],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let key = RecordKey::new([source, external])?;
    let state = match parked(connection, STATE, &key)? {
        Some(state) => Some(state),
        None => shadow(connection, STATE, &key)?,
    };
    if let Some(State::Live(body)) = state {
        apply(connection, document, &body.fields())?;
    }
    unpark(connection, STATE, &key)
}

/// What the account did with a notice this profile keeps no copy of: a
/// server's core holds the account's state of the public feed's notices only
/// as device sync left it waiting (parked, or else last received), since the
/// server keeps the feed once for every account (PHASE8-PLAN E1,
/// `storage/server_feed.rs`). The times of a `notice_state` body.
#[cfg(any(feature = "headless", test))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WaitingNotice {
    pub saved_at: Option<String>,
    pub feedback: Option<String>,
    pub feedback_updated_at: Option<String>,
    pub trashed_at: Option<String>,
}

/// Every notice state waiting here for a notice this profile does not hold,
/// by the notice's natural key.
#[cfg(any(feature = "headless", test))]
pub(crate) fn waiting_notices(
    connection: &Connection,
) -> Result<std::collections::HashMap<(String, String), WaitingNotice>, RecordError> {
    let text = |fields: &Map<String, Value>, name: &str| {
        fields.get(name).and_then(Value::as_str).map(str::to_owned)
    };
    let mut held = std::collections::HashMap::new();
    for key in waiting_keys(connection, STATE)? {
        let key = RecordKey::parse(&key)?;
        if notice(connection, &key)?.is_some() {
            continue;
        }
        let Some(body) = waiting(connection, STATE, &key)? else {
            continue;
        };
        let fields = body.fields();
        held.insert(
            notice_key(STATE, &key)?,
            WaitingNotice {
                saved_at: text(&fields, "saved_at"),
                feedback: text(&fields, "feedback"),
                feedback_updated_at: text(&fields, "feedback_updated_at"),
                trashed_at: text(&fields, "trashed_at"),
            },
        );
    }
    Ok(held)
}

/// The deleted notices parked for a board this build's catalog lacked, now
/// that the catalog may have it.
pub(super) fn apply_parked_deletions(connection: &Connection) -> Result<(), RecordError> {
    for key in parked_keys(connection, DELETED)? {
        if let Some(state) = parked(connection, DELETED, &key)? {
            let (source, _) = notice_key(DELETED, &key)?;
            let known: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE id=?1)",
                [&source],
                |row| row.get(0),
            )?;
            if known {
                DeletedNotice.write(connection, &key, &state)?;
            }
        }
    }
    Ok(())
}
