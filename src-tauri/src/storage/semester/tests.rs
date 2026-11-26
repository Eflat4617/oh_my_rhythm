//! Schema 49: the 학기 extension starts off with its switches' defaults, the
//! switches save together and survive a restart, a profile at 48 upgrades
//! with the extension off and everything else kept, a failed 049 leaves 48
//! as it was, a newer schema is refused untouched, and a backup carries the
//! switches with the planner's terms, classes and exams.
use ohmydate_app::commitments::{self, CommitmentCreate};
use ohmydate_app::semester::{self, TermCreate, TimetableRowInput};
use ohmydate_domain::CommitmentKind;
use rusqlite::Connection;
use std::path::Path;

use super::SemesterSettings;
use crate::extensions::{PLANNER, SEMESTER, STUDIUM};
use crate::storage::planner::{PlannerPorts, FALLBACK_TIME_ZONE};
use crate::storage::{
    Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA, UNDO_CAMPUS,
    UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_NOTICE_REQUIREMENTS, UNDO_OVERLOAD_ALERTS,
    UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_SEMESTER, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
};

const DEFAULTS: SemesterSettings = SemesterSettings {
    calendar_view: true,
    exam_prep: true,
    overload_alerts: false,
};
const CHANGED: SemesterSettings = SemesterSettings {
    calendar_view: false,
    exam_prep: false,
    overload_alerts: true,
};

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn columns(connection: &Connection, table: &str) -> Vec<String> {
    connection
        .prepare(&format!(
            "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
        ))
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}
fn semester_rows(connection: &Connection) -> i64 {
    number(
        connection,
        "SELECT COUNT(*) FROM extension_preferences WHERE extension_id='semester'",
    )
}
/// A profile with the planner and 열람실 on and the 집중 choice made.
fn profile(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.set_enabled(PLANNER, true).unwrap();
    store.set_enabled(STUDIUM, true).unwrap();
    assert!(store.studium_save_focus(true).unwrap());
    store
}
fn schema_forty_eight(path: &Path) {
    let store = profile(path);
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}PRAGMA user_version=48;"
        ))
        .unwrap();
}
fn kept(store: &Store) {
    assert!(store.enabled(PLANNER).unwrap());
    assert!(store.enabled(STUDIUM).unwrap());
    assert!(store.studium_focus().unwrap());
}

#[test]
fn the_extension_starts_off_and_its_switches_save_together() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!store.enabled(SEMESTER).unwrap(), "off until turned on");
    assert_eq!(store.semester_settings().unwrap(), DEFAULTS);
    store.semester_save_settings(&CHANGED).unwrap();
    assert_eq!(store.semester_settings().unwrap(), CHANGED);
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.semester_settings().unwrap(),
        CHANGED,
        "survives a restart"
    );
    // The row stays one row.
    assert_eq!(
        number(
            &reopened.connection,
            "SELECT COUNT(*) FROM semester_settings"
        ),
        1
    );
    assert!(reopened
        .connection
        .execute("INSERT INTO semester_settings(id) VALUES(2)", [])
        .is_err());
    assert!(reopened
        .connection
        .execute("UPDATE semester_settings SET exam_prep=2 WHERE id=1", [])
        .is_err());
}

#[test]
fn schema_forty_eight_upgrades_with_the_extension_off_and_its_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_eight(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 48);
        assert_eq!(semester_rows(&connection), 0);
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(
        !store.enabled(SEMESTER).unwrap(),
        "a new extension starts off"
    );
    assert_eq!(store.semester_settings().unwrap(), DEFAULTS);
    kept(&store);
}

#[test]
fn a_failed_forty_nine_keeps_schema_forty_eight() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_forty_eight(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE semester_settings(sentinel TEXT);
             INSERT INTO semester_settings VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 48);
        assert_eq!(
            semester_rows(&connection),
            0,
            "the extension row rolled back"
        );
        assert_eq!(
            connection
                .query_row("SELECT sentinel FROM semester_settings", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("DROP TABLE semester_settings;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.semester_settings().unwrap(), DEFAULTS);
    kept(&store);
}

#[test]
fn a_schema_after_forty_nine_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = profile(&path);
    store.semester_save_settings(&CHANGED).unwrap();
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
            "SELECT overload_alerts FROM semester_settings WHERE id=1"
        ),
        1
    );
}

#[test]
fn a_backup_carries_the_switches_terms_classes_and_exams() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let (ports, _clock) = PlannerPorts::pinned(FALLBACK_TIME_ZONE);
    let store = Store::open_with_ports(&path, ports).unwrap();
    store.set_enabled(PLANNER, true).unwrap();
    store.set_enabled(SEMESTER, true).unwrap();
    store.semester_save_settings(&CHANGED).unwrap();
    let (timetable, exam) = store
        .planner_write(|unit| {
            let term = semester::create_term(
                unit,
                &TermCreate {
                    title: "2027년 1학기".into(),
                    start_date: "2027-03-02".into(),
                    end_date: "2027-06-19".into(),
                },
            )?;
            let timetable = semester::put_timetable(
                unit,
                &term.id,
                &[TimetableRowInput {
                    id: None,
                    version: None,
                    title: "자료구조".into(),
                    weekdays: vec![1, 3],
                    start: "10:30".into(),
                    end: "11:45".into(),
                    location: Some("AS관 501".into()),
                    course_key: Some("A1B2".into()),
                }],
                term.version,
            )?;
            let exam = commitments::create(
                unit,
                &CommitmentCreate {
                    title: "자료구조 중간고사".into(),
                    start_at: "2027-04-20T01:00:00Z".into(),
                    end_at: "2027-04-20T03:00:00Z".into(),
                    time_zone: "Asia/Seoul".into(),
                    rrule: None,
                    source: None,
                    kind: Some(CommitmentKind::Exam),
                    term_id: Some(term.id.clone()),
                    course_key: Some("A1B2".into()),
                    location: Some("AS관 501".into()),
                },
            )?;
            Ok((timetable, exam))
        })
        .unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);

    let (ports, _clock) = PlannerPorts::pinned(FALLBACK_TIME_ZONE);
    let restored = Store::open_with_ports(&backup, ports).unwrap();
    assert_eq!(restored.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(restored.enabled(SEMESTER).unwrap());
    assert_eq!(restored.semester_settings().unwrap(), CHANGED);
    assert_eq!(
        columns(&restored.connection, "semester_settings"),
        [
            "id",
            "calendar_view",
            "exam_prep",
            "overload_alerts",
            "updated_at"
        ]
    );
    let event_columns = columns(&restored.connection, "commitment_event");
    for column in ["kind", "term_id", "course_key", "location"] {
        assert!(event_columns.iter().any(|name| name == column), "{column}");
    }
    let (terms, restored_timetable, owned) = restored
        .planner_read(|unit| {
            let terms = semester::terms(unit)?;
            let timetable = semester::timetable(unit, &timetable.term.id)?;
            let owned = semester::term_commitments(unit, &timetable.term.id)?;
            Ok((terms, timetable, owned))
        })
        .unwrap();
    assert_eq!(terms, std::slice::from_ref(&timetable.term));
    assert_eq!(restored_timetable, timetable);
    assert_eq!(owned, [timetable.rows[0].commitment.clone(), exam]);
}
