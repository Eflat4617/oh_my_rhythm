//! Schema 47: the "다시 맞추기 제안 자동으로 찾기" and "다시 맞추기 제안 알림"
//! choices start off and save with the other settings, a profile at 46
//! upgrades with its settings kept, and a failed 047 leaves 46 as it was.
//! Detection, the latch, quiet hours and the rate limit are in
//! `proactive::replan::tests`.
use crate::storage::proactive::ProactiveSettings;
use crate::storage::{
    temp_store, Store, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA, UNDO_CAMPUS,
    UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_NOTICE_REQUIREMENTS, UNDO_OVERLOAD_ALERTS,
    UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_REPLAN_ALERTS, UNDO_SEMESTER, UNDO_SERVER_FEED,
    UNDO_SERVER_SETTINGS, UNDO_STUDIUM_FOCUS,
};
use rusqlite::Connection;
use std::path::Path;

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
/// A profile with notifications and block reminders on, rolled back to 46.
fn schema_forty_six(path: &Path) {
    let store = Store::open(path).unwrap();
    let mut settings = store.proactive_settings().unwrap();
    settings.notifications_enabled = true;
    settings.block_reminders = true;
    store.proactive_save_settings(&settings).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}PRAGMA user_version=46;"
        ))
        .unwrap();
}

#[test]
fn the_replan_choices_start_off_and_save_with_the_other_settings() {
    let (_directory, store) = temp_store();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    let mut settings = store.proactive_settings().unwrap();
    assert!(!settings.replan_detection);
    assert!(!settings.replan_alerts);
    settings.replan_detection = true;
    let saved = store.proactive_save_settings(&settings).unwrap();
    assert!(saved.replan_detection && !saved.replan_alerts);
    settings.replan_alerts = true;
    let saved = store.proactive_save_settings(&settings).unwrap();
    assert!(saved.replan_detection && saved.replan_alerts);
    let read = store.proactive_settings().unwrap();
    assert!(read.replan_detection && read.replan_alerts);
    settings.replan_detection = false;
    settings.replan_alerts = false;
    let saved = store.proactive_save_settings(&settings).unwrap();
    assert!(!saved.replan_detection && !saved.replan_alerts);
    // Turning off the 알림·백그라운드 extension does not hide them.
    store
        .set_enabled(crate::extensions::PROACTIVE, false)
        .unwrap();
    settings.replan_detection = true;
    store.proactive_save_settings(&settings).unwrap();
    assert!(
        store
            .proactive_effective_settings()
            .unwrap()
            .replan_detection
    );
    // A save without either field is refused rather than turning it off.
    for field in ["replan_detection", "replan_alerts"] {
        let mut value = serde_json::to_value(&settings).unwrap();
        value.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<ProactiveSettings>(value).is_err(),
            "{field}"
        );
    }
}

#[test]
fn schema_forty_six_upgrades_with_the_replan_choices_off() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_six(&path);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    let settings = store.proactive_settings().unwrap();
    assert!(
        settings.notifications_enabled && settings.block_reminders,
        "kept"
    );
    assert!(
        !settings.replan_detection && !settings.replan_alerts,
        "new choices start off"
    );
    for table in ["planner_replan_alerts", "planner_replan_alert_tokens"] {
        assert_eq!(
            number(&store.connection, &format!("SELECT COUNT(*) FROM {table}")),
            0
        );
    }
}

#[test]
fn a_failed_forty_seven_keeps_schema_forty_six() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_six(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE planner_replan_alerts(sentinel TEXT);
             INSERT INTO planner_replan_alerts VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 46);
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM pragma_table_info('proactive_settings')
                  WHERE name IN ('replan_detection','replan_alerts')"
            ),
            0
        );
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM planner_replan_alerts WHERE sentinel='keep'"
            ),
            1
        );
        connection
            .execute_batch("DROP TABLE planner_replan_alerts;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    let settings = store.proactive_settings().unwrap();
    assert!(settings.notifications_enabled && settings.block_reminders);
}
