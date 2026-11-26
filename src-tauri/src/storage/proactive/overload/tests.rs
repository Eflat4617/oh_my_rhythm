//! Schema 53: a new profile has no latch, no click token and no day
//! checked, the tables refuse what the alert never writes, a profile at 52
//! upgrades with the 과부하 주 알림 choice kept, a failed 053 leaves 52 as it
//! was and a newer schema is refused untouched. The check, the latch, quiet
//! hours and the rate limit are in `proactive::overload::tests`; the restore
//! in `backup::tests`.
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA,
    UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_OVERLOAD_ALERTS, UNDO_PROVIDER,
    UNDO_REASONING_EFFORT, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
};
use rusqlite::Connection;
use std::path::Path;

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn tables(connection: &Connection) -> i64 {
    number(
        connection,
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN
           ('planner_overload_alerts','planner_overload_alert_tokens','planner_overload_check')",
    )
}
/// A profile with 과부하 주 알림 chosen, rolled back to 52.
fn schema_fifty_two(path: &Path) {
    let store = Store::open(path).unwrap();
    let mut settings = store.semester_settings().unwrap();
    settings.overload_alerts = true;
    store.semester_save_settings(&settings).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}PRAGMA user_version=52;"
        ))
        .unwrap();
}

#[test]
fn a_new_profile_has_no_latch_no_token_and_no_day_checked() {
    let (_directory, store) = temp_store();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    let connection = &store.connection;
    assert_eq!(tables(connection), 3);
    for table in ["planner_overload_alerts", "planner_overload_alert_tokens"] {
        assert_eq!(
            number(connection, &format!("SELECT COUNT(*) FROM {table}")),
            0
        );
    }
    assert_eq!(
        number(
            connection,
            "SELECT COUNT(*) FROM planner_overload_check WHERE id=1 AND checked_on IS NULL"
        ),
        1
    );
    assert!(!store.semester_settings().unwrap().overload_alerts, "off");

    connection
        .execute_batch(
            "INSERT INTO planner_overload_alerts(week_start,level,sent_at)
               VALUES('2026-11-16','overloaded','2026-11-13T12:00:00.000Z');
             INSERT INTO planner_overload_alerts(week_start,level,sent_at)
               VALUES('2026-11-16','tight','2026-11-13T12:00:00.000Z');
             UPDATE planner_overload_check SET checked_on='2026-11-13';",
        )
        .unwrap();
    for sql in [
        // One row a week and level.
        "INSERT INTO planner_overload_alerts(week_start,level,sent_at) VALUES('2026-11-16','overloaded','x')",
        "INSERT INTO planner_overload_alerts(week_start,level,sent_at) VALUES('2026-11-23','clear','x')",
        "INSERT INTO planner_overload_alerts(week_start,level,sent_at) VALUES('16 Nov','overloaded','x')",
        "INSERT INTO planner_overload_alert_tokens(token_hash,week_start,expires_at,created_at)
           VALUES('abc','2026-11-16','x','x')",
        "INSERT INTO planner_overload_alert_tokens(token_hash,week_start,expires_at,created_at)
           VALUES(printf('%064d',1),'2026-W47','x','x')",
        "INSERT INTO planner_overload_check(id,checked_on) VALUES(2,NULL)",
        "UPDATE planner_overload_check SET checked_on='13 Nov' WHERE id=1",
    ] {
        assert!(connection.execute(sql, []).is_err(), "{sql}");
    }
}

#[test]
fn schema_fifty_two_upgrades_with_the_choice_kept_and_nothing_announced() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty_two(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 52);
        assert_eq!(tables(&connection), 0);
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(store.semester_settings().unwrap().overload_alerts, "kept");
    assert_eq!(tables(&store.connection), 3);
    assert_eq!(
        number(
            &store.connection,
            "SELECT COUNT(*) FROM planner_overload_check WHERE checked_on IS NULL"
        ),
        1
    );
}

#[test]
fn a_failed_fifty_three_keeps_schema_fifty_two() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty_two(&path);
    // A table in the way of 053's last one.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE planner_overload_check(sentinel TEXT);
             INSERT INTO planner_overload_check VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 52);
        assert_eq!(
            tables(&connection),
            1,
            "the tables 053 made before failing rolled back"
        );
        assert_eq!(
            number(
                &connection,
                "SELECT COUNT(*) FROM planner_overload_check WHERE sentinel='keep'"
            ),
            1
        );
        connection
            .execute_batch("DROP TABLE planner_overload_check;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(store.semester_settings().unwrap().overload_alerts);
}

#[test]
fn a_schema_after_fifty_three_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    store
        .connection
        .execute_batch(
            "INSERT INTO planner_overload_alerts(week_start,level,sent_at)
               VALUES('2026-11-16','overloaded','2026-11-13T12:00:00.000Z');
             UPDATE planner_overload_check SET checked_on='2026-11-13';",
        )
        .unwrap();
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
        number(&connection, "SELECT COUNT(*) FROM planner_overload_alerts"),
        1
    );
    assert_eq!(
        number(
            &connection,
            "SELECT COUNT(*) FROM planner_overload_check WHERE checked_on='2026-11-13'"
        ),
        1
    );
}

#[test]
fn a_profile_rolled_back_below_fifty_two_still_upgrades() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}PRAGMA user_version=51;"
        ))
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(tables(&store.connection), 3);
}
