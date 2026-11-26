//! Schema 48: the 열람실 "집중과 함께 쓰기" choice starts off, saves alone
//! (rooms, the interval and favorites stay), needs the studium extension to
//! change, a profile at 47 upgrades with it off and everything else kept, a
//! failed 048 leaves 47 as it was, and a newer schema is refused untouched.
//! What the choice turns on is tested in `studium::focus` and
//! `proactive::blocks::tests`.
use crate::storage::{
    Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA, UNDO_CAMPUS,
    UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_NOTICE_REQUIREMENTS, UNDO_OVERLOAD_ALERTS,
    UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_SEMESTER, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
    UNDO_STUDIUM_FOCUS,
};
use rusqlite::Connection;
use std::path::Path;

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}
/// A profile with the studium extension on, two rooms (the second shown), an
/// 11-minute interval and favorites in room 6.
fn profile(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.set_enabled(crate::extensions::STUDIUM, true).unwrap();
    store
        .studium_save_preferences(&ids(&["5", "6"]), "6")
        .unwrap();
    store.studium_save_auto_interval(11).unwrap();
    store.studium_save_favorites("6", &[14, 12]).unwrap();
    store
}
fn schema_forty_seven(path: &Path) {
    let store = profile(path);
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}PRAGMA user_version=47;"
        ))
        .unwrap();
}
fn kept(store: &Store) {
    let preferences = store.studium_preferences().unwrap();
    assert_eq!(preferences.room_ids, ["5", "6"]);
    assert_eq!(preferences.view_room, "6");
    assert_eq!(store.studium_auto_interval().unwrap(), 11);
    assert_eq!(store.studium_favorites().unwrap()["6"], [12, 14]);
}

#[test]
fn focus_starts_off_and_saves_alone() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = profile(&path);
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    assert!(!store.studium_focus().unwrap(), "off until turned on");
    assert!(store.studium_save_focus(true).unwrap());
    assert!(store.studium_focus().unwrap());
    kept(&store);
    // Turning the extension off keeps the choice but refuses to change it.
    store
        .set_enabled(crate::extensions::STUDIUM, false)
        .unwrap();
    assert_eq!(
        store.studium_save_focus(false).unwrap_err(),
        "열람실 확장 기능이 꺼져 있습니다."
    );
    assert!(store.studium_focus().unwrap());
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert!(reopened.studium_focus().unwrap(), "survives a restart");
    reopened
        .set_enabled(crate::extensions::STUDIUM, true)
        .unwrap();
    assert!(!reopened.studium_save_focus(false).unwrap());
    assert!(!reopened.studium_focus().unwrap());
    kept(&reopened);
}

#[test]
fn schema_forty_seven_upgrades_with_focus_off() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_seven(&path);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!store.studium_focus().unwrap(), "a new choice starts off");
    assert!(store.enabled(crate::extensions::STUDIUM).unwrap());
    kept(&store);
}

#[test]
fn a_failed_forty_eight_keeps_schema_forty_seven() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_seven(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE studium_preferences ADD COLUMN focus TEXT;
             UPDATE studium_preferences SET focus='keep';",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 47);
        assert_eq!(
            connection
                .query_row(
                    "SELECT focus FROM studium_preferences WHERE id=1",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "keep"
        );
        assert_eq!(
            number(
                &connection,
                "SELECT interval_minutes FROM studium_preferences WHERE id=1"
            ),
            11
        );
        connection
            .execute_batch("ALTER TABLE studium_preferences DROP COLUMN focus;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!store.studium_focus().unwrap());
    kept(&store);
}

#[test]
fn a_schema_after_forty_eight_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = profile(&path);
    store.studium_save_focus(true).unwrap();
    drop(store);
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    assert_eq!(number(&connection, "PRAGMA user_version"), newer);
    assert_eq!(
        number(
            &connection,
            "SELECT focus FROM studium_preferences WHERE id=1"
        ),
        1
    );
}
