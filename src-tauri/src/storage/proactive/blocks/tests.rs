//! Schema 45: the "블록 시작 전 알림" choice starts off and saves with the
//! other notification settings, a profile at 44 upgrades with its settings
//! kept, a failed 045 leaves 44 as it was, and a newer schema is refused. The
//! window, quiet hours, rate limit and latch are in `proactive::blocks::tests`.
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_ASSISTANT,
    UNDO_BLOCK_REMINDERS, UNDO_CAFETERIA, UNDO_CAMPUS, UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC,
    UNDO_NOTICE_REQUIREMENTS, UNDO_OVERLOAD_ALERTS, UNDO_PROVIDER, UNDO_REASONING_EFFORT,
    UNDO_REPLAN_ALERTS, UNDO_SEMESTER, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS, UNDO_STUDIUM_FOCUS,
};
use rusqlite::Connection;
use std::path::Path;

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
/// A profile with notifications and block reminders on, rolled back to 44.
fn schema_forty_four(path: &Path) {
    let store = Store::open(path).unwrap();
    let mut settings = store.proactive_settings().unwrap();
    settings.notifications_enabled = true;
    settings.block_reminders = true;
    store.proactive_save_settings(&settings).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}PRAGMA user_version=44;"
        ))
        .unwrap();
}

#[test]
fn block_reminders_start_off_and_save_with_the_other_settings() {
    let (_directory, store) = temp_store();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    let mut settings = store.proactive_settings().unwrap();
    assert!(!settings.block_reminders);
    settings.block_reminders = true;
    assert!(
        store
            .proactive_save_settings(&settings)
            .unwrap()
            .block_reminders
    );
    assert!(store.proactive_settings().unwrap().block_reminders);
    settings.block_reminders = false;
    assert!(
        !store
            .proactive_save_settings(&settings)
            .unwrap()
            .block_reminders
    );
    // A save without the field is refused rather than turning it off.
    let mut value = serde_json::to_value(&settings).unwrap();
    value.as_object_mut().unwrap().remove("block_reminders");
    assert!(serde_json::from_value::<crate::storage::proactive::ProactiveSettings>(value).is_err());
}

#[test]
fn schema_forty_four_upgrades_with_block_reminders_off() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_four(&path);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    let settings = store.proactive_settings().unwrap();
    assert!(settings.notifications_enabled, "kept");
    assert!(!settings.block_reminders, "a new choice starts off");
    for table in ["planner_block_reminders", "planner_block_reminder_tokens"] {
        assert_eq!(
            number(&store.connection, &format!("SELECT COUNT(*) FROM {table}")),
            0
        );
    }
}

#[test]
fn a_failed_forty_five_keeps_schema_forty_four() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_four(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE planner_block_reminders(sentinel TEXT);
             INSERT INTO planner_block_reminders VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 44);
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM pragma_table_info('proactive_settings') WHERE name='block_reminders'"
            ),
            0
        );
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM planner_block_reminders WHERE sentinel='keep'"
            ),
            1
        );
        connection
            .execute_batch("DROP TABLE planner_block_reminders;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(store.proactive_settings().unwrap().notifications_enabled);
}

#[test]
fn a_schema_after_this_build_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    drop(Store::open(&path).unwrap());
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    assert_eq!(
        number(&Connection::open(&path).unwrap(), "PRAGMA user_version"),
        newer
    );
}
