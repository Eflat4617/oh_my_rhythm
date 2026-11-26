//! Rhythm's record types but the notices' (PHASE5-PLAN §2.4; docs/SYNC.md
//! "Rhythm's records"): settings rows, extensions, boards and their groups,
//! the profile, interests the person entered and topics they hid,
//! Cybercampus's courses and tasks, and 열람실's choices. Each is keyed by
//! its natural key, never a local integer id, and keeps to the rules Rhythm's
//! own writes keep (a board subscribed through its group, at least one
//! 열람실 with the displayed room among them, a changed alert rule armed
//! again).
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;

use rhythm_device_sync::{Body, Policies, RecordKey, State};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use super::core::Rows;
use super::local::{mark, park, parked, parked_keys, synced_live, unpark, waiting, waiting_keys};
use super::notices::{apply_parked_deletions, DeletedNotice, NoticeState};
use super::{shape, synced_columns, KeyOf, Kind, RecordError, Watch};

/// Rhythm's record types, parents first, after the planner's.
pub(super) fn kinds() -> Vec<Box<dyn Kind>> {
    let single =
        |name, table| Box::new(Rows::new(name, table, &["id"]).undeletable()) as Box<dyn Kind>;
    vec![
        single("settings", "settings"),
        Box::new(Extension(
            Rows::new("extension", "extension_preferences", &["extension_id"]).filtered(EXTENSIONS),
        )),
        Box::new(BOARD_GROUP),
        Box::new(BOARD),
        single("profile", "personalization_profile"),
        Box::new(Interest(
            Rows::new("interest", "personalization_interests", &["normalized"]).filtered(EXPLICIT),
        )),
        Box::new(HiddenTopic),
        // A server core's 사이버캠퍼스 notices (`course_notices.rs`): their
        // `documents` rows are the ones `notice_state` refers to.
        Box::new(super::course_notices::CourseNotice),
        Box::new(DeletedNotice),
        Box::new(NoticeState),
        // A course's meeting time: its CHECK ties the days and the times.
        Box::new(
            Rows::new("course", "cybercampus_courses", &["course_key"]).grouped(&[&[
                "weekdays",
                "start_local",
                "end_local",
            ]]),
        ),
        Box::new(CourseTask(Rows::new(
            "course_task",
            "cybercampus_tasks",
            &["course_key", "category", "item_id"],
        ))),
        Box::new(StudiumRoom(Rows::new(
            "studium_room",
            "studium_selected_rooms",
            &["room_id"],
        ))),
        Box::new(Rows::new(
            "studium_seat",
            "studium_favorite_seats",
            &["room_id", "seat_number"],
        )),
        // A rule's kind decides what its minimum may be.
        Box::new(StudiumAlert(
            Rows::new("studium_alert", "studium_alert_rules", &["room_id"])
                .undeletable()
                .grouped(&[&["kind", "minimum"]]),
        )),
        Box::new(Studium(
            Rows::new("studium", "studium_preferences", &["id"]).undeletable(),
        )),
        single("assistant_settings", "assistant_settings"),
        single("semester_settings", "semester_settings"),
        single("campus_settings", "campus_settings"),
        // The account's switches for its server's core: no row until a
        // device of an account with a server writes one (migration 057).
        Box::new(Rows::new("server_settings", "server_settings", &["id"])),
        // An AI task (B36): its CHECKs tie the state to who claimed it and
        // how it ended, so those merge as one.
        Box::new(Rows::new("ai_job", "ai_job", &["id"]).grouped(&[&[
            "state",
            "claimed_by",
            "claimed_until",
            "result",
            "error",
            "run_id",
        ]])),
    ]
}

/// A record type made of another's rows with a different write.
macro_rules! rows_kind {
    () => {
        fn name(&self) -> &'static str {
            self.0.name()
        }

        fn watches(&self) -> Vec<Watch> {
            self.0.watches()
        }

        fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
            self.0.read_all(connection)
        }

        fn read(
            &self,
            connection: &Connection,
            key: &RecordKey,
        ) -> Result<Option<Body>, RecordError> {
            self.0.read(connection, key)
        }

        fn policies(&self) -> Policies<'static> {
            self.0.policies()
        }

        fn deletable(&self) -> bool {
            self.0.deletable()
        }
    };
}

/// The one part of a one-column key.
fn only_part(record: &'static str, key: &RecordKey) -> Result<String, RecordError> {
    match key.parts().as_slice() {
        [part] => Ok(part.clone()),
        _ => Err(shape(record, format!("key {key} has the wrong parts"))),
    }
}

/// The extensions whose choice is this device's own: `proactive` registers
/// with the OS (notifications, login start, tray) and `ai` runs a model this
/// device downloaded (DECISIONS D52).
const EXTENSIONS: &str = r#"ROW."extension_id" NOT IN ('proactive','ai')"#;

/// An extension's switch. Turned off here by another device, it drops the
/// notification tokens its own switch drops (`Store::set_enabled`); the work
/// it runs stops at its next check of the switch.
struct Extension(Rows);

impl Kind for Extension {
    rows_kind!();

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        self.0.write(connection, key, state)?;
        let id = only_part("extension", key)?;
        let enabled =
            crate::storage::extension_enabled(connection, &id).map_err(RecordError::Storage)?;
        if !enabled {
            crate::storage::clear_extension_tokens(connection, &id)?;
        }
        Ok(())
    }
}

/// A table the catalog fills with a row per board or group: a row with the
/// catalog's default is no record until the person changed it (so two
/// devices' boards add up instead of the defaults of one undoing the other's
/// choices); after that it stays one, its default included. A record for a
/// board or group this build's catalog lacks is parked until it has it.
struct Seeded {
    name: &'static str,
    table: &'static str,
    column: &'static str,
    default: i64,
}

/// `sources.selected`: the boards the person chose.
const BOARD: Seeded = Seeded {
    name: "board",
    table: "sources",
    column: "selected",
    default: 0,
};
/// `source_groups.enabled`: the groups the person turned off.
const BOARD_GROUP: Seeded = Seeded {
    name: "board_group",
    table: "source_groups",
    column: "enabled",
    default: 1,
};

impl Seeded {
    fn row(&self, connection: &Connection, id: &str) -> Result<Option<i64>, RecordError> {
        Ok(connection
            .query_row(
                &format!(
                    "SELECT \"{}\" FROM \"{}\" WHERE id=?1",
                    self.column, self.table
                ),
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn body(&self, id: &str, value: i64) -> Result<Body, RecordError> {
        let mut fields = serde_json::Map::new();
        fields.insert("id".into(), Value::from(id));
        fields.insert(self.column.into(), Value::from(value));
        Ok(Body::new(&fields)?)
    }

    /// Gives the row `value` with the effects of the person's own switch.
    fn set(&self, connection: &Connection, id: &str, value: i64) -> Result<(), RecordError> {
        let result = if self.table == "sources" {
            crate::storage::select_board(connection, id, value != 0)
        } else {
            crate::storage::enable_board_group(connection, id, value != 0)
        };
        result.map_err(RecordError::Storage)
    }
}

impl Kind for Seeded {
    fn name(&self) -> &'static str {
        self.name
    }

    fn watches(&self) -> Vec<Watch> {
        let filter = if self.table == "sources" {
            r#"ROW."selected"<>0"#
        } else {
            r#"ROW."enabled"<>1"#
        };
        vec![Watch {
            filter: Some(filter),
            ..Watch::of(
                self.table,
                synced_columns(self.table),
                KeyOf::Columns(&["id"]),
            )
        }]
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        let mut keys: Vec<String> = waiting_keys(connection, self.name)?.into_iter().collect();
        let mut statement = connection.prepare(&format!(
            "SELECT id FROM \"{}\" WHERE \"{}\"<>?1",
            self.table, self.column
        ))?;
        for id in statement.query_map([self.default], |row| row.get::<_, String>(0))? {
            keys.push(RecordKey::new([id?])?.as_str().to_owned());
        }
        let mut records = BTreeMap::new();
        for text in keys {
            let key = RecordKey::parse(&text)?;
            if let Some(body) = self.read(connection, &key)? {
                records.insert(text, (key, body));
            }
        }
        Ok(records.into_values().collect())
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        let id = only_part(self.name, key)?;
        match self.row(connection, &id)? {
            Some(value) if value != self.default || synced_live(connection, self.name, key)? => {
                Ok(Some(self.body(&id, value)?))
            }
            Some(_) => Ok(None),
            None => waiting(connection, self.name, key),
        }
    }

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        let id = only_part(self.name, key)?;
        let value = match state {
            State::Live(body) => {
                let fields = body.fields();
                if let Some(unknown) = fields
                    .keys()
                    .find(|field| !["id", self.column].contains(&field.as_str()))
                {
                    return Err(shape(self.name, format!("unknown field {unknown}")));
                }
                if fields.get("id") != Some(&Value::from(id.as_str())) {
                    return Err(shape(self.name, format!("id does not match key {key}")));
                }
                match fields.get(self.column) {
                    Some(value) => match value.as_i64() {
                        Some(value @ (0 | 1)) => value,
                        _ => {
                            return Err(shape(self.name, format!("{} is not 0 or 1", self.column)))
                        }
                    },
                    None => self.default,
                }
            }
            // Gone means the catalog's default.
            State::Deleted => self.default,
        };
        if self.row(connection, &id)?.is_none() {
            return park(connection, self.name, key, state);
        }
        self.set(connection, &id, value)?;
        unpark(connection, self.name, key)
    }
}

/// The interests the person entered (`origin` `explicit`), keyed by
/// `normalized`. A learned interest is no record: each device learns its own
/// from its evidence. An entered interest of a topic this device learned
/// takes that row, as entering it here would.
const EXPLICIT: &str = r#"ROW."origin"='explicit'"#;

struct Interest(Rows);

impl Kind for Interest {
    rows_kind!();

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        self.0.write(connection, key, state)?;
        if let State::Live(_) = state {
            connection.execute(
                "UPDATE personalization_interests SET evidence_count=0,evidence_summary=NULL
                 WHERE normalized=?1 AND (evidence_count<>0 OR evidence_summary IS NOT NULL)",
                [only_part("interest", key)?],
            )?;
        }
        Ok(())
    }
}

/// The topics the person hid from learning (removing an interest hides its
/// topics). Hidden on one device, hidden on all: the set only grows. Learning
/// itself drops a hidden topic on a device (when no evidence of it is left,
/// or newer evidence brings it back there), and that stays on that device: a
/// topic whose row is gone here still reads as the record last received.
/// Entering the topic as an interest overrides it everywhere anyway.
struct HiddenTopic;

impl HiddenTopic {
    const ROWS: Rows = Rows::new("hidden_topic", "personalization_suppressed", &["topic"]);
}

impl Kind for HiddenTopic {
    fn name(&self) -> &'static str {
        "hidden_topic"
    }

    fn watches(&self) -> Vec<Watch> {
        Self::ROWS.watches()
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        let mut records: BTreeMap<String, (RecordKey, Body)> = Self::ROWS
            .read_all(connection)?
            .into_iter()
            .map(|(key, body)| (key.as_str().to_owned(), (key, body)))
            .collect();
        for text in waiting_keys(connection, self.name())? {
            if let Entry::Vacant(entry) = records.entry(text) {
                let key = RecordKey::parse(entry.key())?;
                if let Some(body) = self.read(connection, &key)? {
                    entry.insert((key, body));
                }
            }
        }
        Ok(records.into_values().collect())
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        match Self::ROWS.read(connection, key)? {
            Some(body) => Ok(Some(body)),
            None => waiting(connection, self.name(), key),
        }
    }

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        let topic = only_part("hidden_topic", key)?;
        match state {
            State::Live(body) => {
                let fields = body.fields();
                if fields.len() != 1 || fields.get("topic") != Some(&Value::from(topic.as_str())) {
                    return Err(shape(
                        "hidden_topic",
                        format!("the body is not topic {key}"),
                    ));
                }
                // Hidden from this device's evidence so far, as removing the
                // interest here would; a learned interest of it goes.
                connection.execute(
                    "INSERT INTO personalization_suppressed(topic,baseline_sequence)
                     SELECT ?1,sequence FROM personalization_activity WHERE id=1
                     ON CONFLICT(topic) DO NOTHING",
                    [&topic],
                )?;
                connection.execute(
                    "DELETE FROM personalization_interests WHERE normalized=?1 AND origin='learned'",
                    [&topic],
                )?;
            }
            State::Deleted => {
                connection.execute(
                    "DELETE FROM personalization_suppressed WHERE topic=?1",
                    [&topic],
                )?;
            }
        }
        Ok(())
    }
}

/// A Cybercampus task. A task of a course this device no longer has (another
/// device's refresh dropped the course while this one's added the task) is
/// left out, and the next push says so.
struct CourseTask(Rows);

impl Kind for CourseTask {
    rows_kind!();

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        if let (State::Live(_), Some(course)) = (state, key.parts().first()) {
            let known: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM cybercampus_courses WHERE course_key=?1)",
                [course],
                |row| row.get(0),
            )?;
            if !known {
                self.0.write(connection, key, &State::Deleted)?;
                return mark(connection, self.name(), key);
            }
        }
        self.0.write(connection, key, state)
    }
}

/// The first selected 열람실 in the catalog's order, other than `except`.
fn first_room(
    connection: &Connection,
    except: Option<&str>,
) -> Result<Option<String>, RecordError> {
    for room in crate::studium::rooms::all() {
        if Some(room.id) == except {
            continue;
        }
        let selected: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM studium_selected_rooms WHERE room_id=?1)",
            [room.id],
            |row| row.get(0),
        )?;
        if selected {
            return Ok(Some(room.id.to_owned()));
        }
    }
    Ok(None)
}

/// A selected 열람실. Unselected elsewhere, its alert tokens go and a
/// displayed room moves to the first one left, as unselecting it here does;
/// the last selected room stays (열람실 checks at least one), and the next
/// push says so.
struct StudiumRoom(Rows);

impl Kind for StudiumRoom {
    rows_kind!();

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        if let State::Live(_) = state {
            return self.0.write(connection, key, state);
        }
        let room = only_part(self.name(), key)?;
        if self.0.read(connection, key)?.is_none() {
            return Ok(());
        }
        let Some(other) = first_room(connection, Some(&room))? else {
            return mark(connection, self.name(), key);
        };
        connection.execute(
            "UPDATE studium_preferences SET view_room=?2 WHERE id=1 AND view_room=?1",
            params![room, other],
        )?;
        connection.execute("DELETE FROM studium_alert_tokens WHERE room_id=?1", [&room])?;
        self.0.write(connection, key, state)
    }
}

/// A 열람실's seat alert rule. Changed elsewhere (its version moved), it is
/// armed again and its tokens go, as a change here does.
struct StudiumAlert(Rows);

impl Kind for StudiumAlert {
    rows_kind!();

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        let room = only_part(self.name(), key)?;
        let version = |connection: &Connection| -> Result<Option<i64>, RecordError> {
            Ok(connection
                .query_row(
                    "SELECT version FROM studium_alert_rules WHERE room_id=?1",
                    [&room],
                    |row| row.get(0),
                )
                .optional()?)
        };
        let before = version(connection)?;
        self.0.write(connection, key, state)?;
        if version(connection)? != before {
            connection.execute(
                "UPDATE studium_alert_rules SET armed=1 WHERE room_id=?1",
                [&room],
            )?;
            connection.execute("DELETE FROM studium_alert_tokens WHERE room_id=?1", [&room])?;
        }
        Ok(())
    }
}

/// 열람실's settings row. A displayed room that is not selected here (another
/// device unselected it) gives way to this device's displayed room, or the
/// first selected one, and the next push says so.
struct Studium(Rows);

impl Kind for Studium {
    rows_kind!();

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        let State::Live(body) = state else {
            return self.0.write(connection, key, state);
        };
        let mut fields = body.fields();
        let Some(Value::String(room)) = fields.get("view_room").cloned() else {
            return self.0.write(connection, key, state);
        };
        let selected = |room: &str| -> Result<bool, RecordError> {
            Ok(connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM studium_selected_rooms WHERE room_id=?1)",
                [room],
                |row| row.get(0),
            )?)
        };
        if selected(&room)? {
            return self.0.write(connection, key, state);
        }
        let current: String = connection.query_row(
            "SELECT view_room FROM studium_preferences WHERE id=1",
            [],
            |row| row.get(0),
        )?;
        let shown = if selected(&current)? {
            current
        } else {
            first_room(connection, None)?
                .ok_or_else(|| shape(self.name(), "no 열람실 is selected"))?
        };
        fields.insert("view_room".into(), Value::String(shown));
        self.0
            .write(connection, key, &State::Live(Body::new(&fields)?))?;
        mark(connection, self.name(), key)
    }
}

/// The catalog's boards and groups may have changed (the catalog is written
/// at every start): applies what was parked for the ones it has now.
pub(crate) fn catalog_changed(connection: &Connection) -> Result<(), RecordError> {
    for seeded in [&BOARD_GROUP, &BOARD] {
        for key in parked_keys(connection, seeded.name)? {
            if let Some(state) = parked(connection, seeded.name, &key)? {
                if seeded
                    .row(connection, &only_part(seeded.name, &key)?)?
                    .is_some()
                {
                    seeded.write(connection, &key, &state)?;
                }
            }
        }
    }
    apply_parked_deletions(connection)
}
