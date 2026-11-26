//! The planner's tables in `rhythm.sqlite3` (PHASE2-PLAN §2.1, R3): a new
//! profile, the upgrade from Rhythm 42, rollback, and refusal of a planner
//! schema this build does not know.
use std::path::Path;

use ohmydate_app::{projects, settings, tasks};
use ohmydate_domain::{DomainError, ProjectKind, TaskCreate};
use rusqlite::Connection;

use super::planner::{temp_planner_store, PlannerPorts, TestClock};
use super::{
    Store, MIGRATIONS, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_ASSISTANT,
    UNDO_BLOCK_REMINDERS, UNDO_CAFETERIA, UNDO_CAMPUS, UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC,
    UNDO_NOTICE_REQUIREMENTS, UNDO_OVERLOAD_ALERTS, UNDO_PLANNER_EXTENSION, UNDO_PROVIDER,
    UNDO_REASONING_EFFORT, UNDO_REPLAN_ALERTS, UNDO_SEMESTER, UNDO_SERVER_FEED,
    UNDO_SERVER_SETTINGS, UNDO_STUDIUM_FOCUS, UNDO_TODO_TASKS,
};

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn has_table(connection: &Connection, name: &str) -> bool {
    number(
        connection,
        &format!("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='{name}'"),
    ) == 1
}

fn planner_schema(connection: &Connection) -> i64 {
    number(
        connection,
        "SELECT coalesce(max(version),0) FROM schema_migration",
    )
}

fn latest_planner_schema() -> i64 {
    ohmydate_store::MIGRATIONS.last().unwrap().version
}

/// What Rhythm 42 left: none of the planner's tables.
fn schema_forty_two(path: &Path) -> Connection {
    let connection = Connection::open(path).unwrap();
    for migration in &MIGRATIONS[..42] {
        connection.execute_batch(migration).unwrap();
    }
    connection
}

fn open(path: &Path, time_zone: &str) -> Result<Store, String> {
    Store::open_with_ports(path, PlannerPorts::pinned(time_zone).0)
}

fn add_task(store: &Store, title: &str) -> ohmydate_domain::Task {
    store
        .planner_write(|unit| {
            tasks::create(
                unit,
                &TaskCreate {
                    title: title.into(),
                    ..TaskCreate::default()
                },
            )
        })
        .unwrap()
}

fn task_count(store: &Store) -> i64 {
    number(&store.connection, "SELECT count(*) FROM task")
}

#[test]
fn a_new_profile_gets_the_planner_tables_one_owner_and_an_inbox() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = open(&path, "Asia/Seoul").unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    assert_eq!(planner_schema(&store.connection), latest_planner_schema());
    let owner = store.planner_read(settings::owner).unwrap();
    assert_eq!(
        (
            owner.time_zone.as_str(),
            owner.locale.as_str(),
            owner.email.as_str()
        ),
        ("Asia/Seoul", "ko-KR", "owner@rhythm.local")
    );
    assert_eq!(owner.created_at.epoch_ms(), TestClock::START_MS);
    let inbox = store.planner_read(projects::inbox).unwrap();
    assert_eq!(inbox.kind, ProjectKind::Inbox);
    assert!(!store.enabled("planner").unwrap());
    drop(store);

    // Reopening keeps the owner (a new zone is ignored) and makes no second
    // Inbox.
    let store = open(&path, "UTC").unwrap();
    assert_eq!(store.planner_read(settings::owner).unwrap(), owner);
    assert_eq!(number(&store.connection, "SELECT count(*) FROM owner"), 1);
    assert_eq!(number(&store.connection, "SELECT count(*) FROM project"), 1);
}

#[test]
fn schema_forty_two_upgrades_with_its_data_and_the_planner_off() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    {
        let connection = schema_forty_two(&path);
        assert!(!has_table(&connection, "task"));
        connection
            .execute_batch(
                "UPDATE settings SET theme='dark',clock_format='24h';
                 UPDATE extension_preferences SET enabled=1 WHERE extension_id='calendar';
                 INSERT INTO calendar_todos(title,day,time,memo) VALUES('보고서','2026-11-20','09:30','');",
            )
            .unwrap();
    }
    let store = open(&path, "Asia/Tokyo").unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(planner_schema(&store.connection), latest_planner_schema());
    assert_eq!(
        store.planner_read(settings::owner).unwrap().time_zone,
        "Asia/Tokyo"
    );
    assert!(store.planner_read(projects::inbox).is_ok());
    let settings = store.settings().unwrap();
    assert_eq!(
        (settings.theme.as_str(), settings.clock_format.as_str()),
        ("dark", "24h")
    );
    assert!(store.enabled("calendar").unwrap());
    assert!(!store.enabled("planner").unwrap());
    assert_eq!(
        store
            .calendar_todos("2026-11-20", "2026-11-20")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_profile_past_forty_two_without_planner_tables_gets_them_after_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    {
        let connection = schema_forty_two(&path);
        connection.execute_batch(MIGRATIONS[42]).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 43);
    }
    let store = open(&path, "Asia/Seoul").unwrap();
    assert_eq!(planner_schema(&store.connection), latest_planner_schema());
    assert!(store.planner_read(projects::inbox).is_ok());
}

#[test]
fn a_failed_planner_migration_leaves_schema_forty_two_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    // A table of the planner's first migration already exists, so it fails.
    schema_forty_two(&path)
        .execute_batch("CREATE TABLE task(x INTEGER);")
        .unwrap();
    assert!(open(&path, "Asia/Seoul").is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 42);
        assert_eq!(planner_schema(&connection), 0);
        assert!(!has_table(&connection, "owner"));
        assert_eq!(
            number(
                &connection,
                "SELECT count(*) FROM extension_preferences WHERE extension_id='planner'"
            ),
            0
        );
        connection.execute_batch("DROP TABLE task;").unwrap();
    }
    let store = open(&path, "Asia/Seoul").unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(planner_schema(&store.connection), latest_planner_schema());
}

#[test]
fn a_failed_forty_three_keeps_schema_forty_two_and_the_next_open_finishes_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_two(&path)
        .execute_batch(
            "CREATE TRIGGER refuse_planner BEFORE INSERT ON extension_preferences
             WHEN NEW.extension_id='planner' BEGIN SELECT RAISE(ABORT,'refused'); END;",
        )
        .unwrap();
    assert!(open(&path, "Asia/Seoul").is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 42);
        // The planner's own steps committed before 043 ran.
        assert_eq!(planner_schema(&connection), latest_planner_schema());
        assert_eq!(number(&connection, "SELECT count(*) FROM owner"), 1);
        connection
            .execute_batch("DROP TRIGGER refuse_planner;")
            .unwrap();
    }
    let store = open(&path, "UTC").unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!store.enabled("planner").unwrap());
    assert_eq!(number(&store.connection, "SELECT count(*) FROM owner"), 1);
    assert_eq!(number(&store.connection, "SELECT count(*) FROM project"), 1);
    assert_eq!(
        store.planner_read(settings::owner).unwrap().time_zone,
        "Asia/Seoul"
    );
}

#[test]
fn rolling_back_below_forty_three_reapplies_it_and_keeps_planner_data() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let task = {
        let store = open(&path, "Asia/Seoul").unwrap();
        store.set_enabled("planner", true).unwrap();
        let task = add_task(&store, "보고서");
        store
            .connection
            .execute_batch(&format!(
                "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_PLANNER_EXTENSION}PRAGMA user_version=42;"
            ))
            .unwrap();
        task
    };
    let store = open(&path, "Asia/Seoul").unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!store.enabled("planner").unwrap());
    assert_eq!(
        store
            .planner_read(|unit| tasks::get(unit, &task.id))
            .unwrap(),
        Some(task)
    );
}

#[test]
fn a_newer_planner_schema_is_refused_before_anything_is_written() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    drop(open(&path, "Asia/Seoul").unwrap());
    {
        // A newer build added planner migration 99 to a profile this build
        // would otherwise still upgrade (Rhythm 42).
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!(
                "INSERT INTO schema_migration(version,name,checksum,applied_at_ms) VALUES(99,'future','x',0);
                 {UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_PLANNER_EXTENSION}PRAGMA user_version=42;"
            ))
            .unwrap();
        let journal: String = connection
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal, "delete");
    }
    assert_eq!(
        open(&path, "Asia/Seoul").err().as_deref(),
        Some(NEWER_SCHEMA)
    );
    let connection = Connection::open(&path).unwrap();
    let journal: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal, "delete");
    assert_eq!(number(&connection, "PRAGMA user_version"), 42);
    assert_eq!(planner_schema(&connection), 99);
    assert_eq!(
        number(
            &connection,
            "SELECT count(*) FROM extension_preferences WHERE extension_id='planner'"
        ),
        0
    );
}

#[test]
fn an_edited_planner_migration_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    drop(open(&path, "Asia/Seoul").unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch("UPDATE schema_migration SET checksum='edited' WHERE version=1;")
        .unwrap();
    assert_eq!(
        open(&path, "Asia/Seoul").err().as_deref(),
        Some("계획 데이터의 형식이 이 버전의 Rhythm과 맞지 않습니다.")
    );
}

#[test]
fn planner_writes_commit_together_or_not_at_all() {
    let (_directory, store, clock) = temp_planner_store();
    let failed: Result<(), _> = store.planner_write(|unit| {
        tasks::create(
            unit,
            &TaskCreate {
                title: "남지 않는 할 일".into(),
                ..TaskCreate::default()
            },
        )?;
        Err(DomainError::invalid("title", "refused").into())
    });
    assert!(failed.is_err());
    assert_eq!(task_count(&store), 0);
    // A failed write leaves the connection usable and outside a transaction.
    assert!(store.connection.is_autocommit());

    clock.advance_ms(60_000);
    let task = add_task(&store, "보고서");
    assert_eq!(task.created_at.epoch_ms(), TestClock::START_MS + 60_000);
    assert_eq!(task_count(&store), 1);
    let read = store
        .planner_read(|unit| tasks::get(unit, &task.id))
        .unwrap();
    assert_eq!(read, Some(task));
    assert!(store.connection.is_autocommit());
}
