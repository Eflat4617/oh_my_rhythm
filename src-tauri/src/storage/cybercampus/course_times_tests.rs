//! Schema 52: a course keeps the meeting its card stated and a sync replaces
//! or clears it, a meeting out of form refuses the whole list and the schema
//! refuses half a meeting, a profile at 51 upgrades with its courses and
//! deadlines kept and no meetings, a failed 052 leaves 51 as it was, a newer
//! schema is refused untouched, and a backup carries the meetings.
use rusqlite::Connection;
use std::path::Path;

use super::{CourseInput, CourseMeeting, TaskInput};
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA,
    UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_OVERLOAD_ALERTS, UNDO_PROVIDER,
    UNDO_REASONING_EFFORT, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
};

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn text(connection: &Connection, sql: &str) -> String {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn columns(connection: &Connection) -> Vec<String> {
    let mut statement = connection
        .prepare("SELECT name FROM pragma_table_info('cybercampus_courses') ORDER BY cid")
        .unwrap();
    let names = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<String>, _>>()
        .unwrap();
    names
}
fn meeting(weekdays: &[u8], start: &str, end: &str) -> CourseMeeting {
    CourseMeeting {
        weekdays: weekdays.to_vec(),
        start: start.into(),
        end: end.into(),
    }
}
fn course(key: &str, name: &str, meeting: Option<CourseMeeting>) -> CourseInput {
    CourseInput {
        key: key.into(),
        name: name.into(),
        meeting,
    }
}
/// Each stored course's meeting, by course key.
fn meetings(store: &Store) -> Vec<(String, Option<CourseMeeting>)> {
    let mut rows: Vec<_> = store
        .cybercampus_courses()
        .unwrap()
        .into_iter()
        .map(|course| (course.course_key, course.meeting))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}
fn task(item: &str) -> TaskInput {
    TaskInput {
        category: "report".into(),
        item_id: item.into(),
        label: "과제".into(),
        title: format!("과제 {item}"),
        due_at: Some("2026-12-01T23:59".into()),
        ..TaskInput::default()
    }
}
/// A profile at schema 51 holding one course and its deadline as 51 stored them.
fn schema_fifty_one(path: &Path) {
    let store = Store::open(path).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}PRAGMA user_version=51;
             INSERT INTO cybercampus_courses(course_key,name,year,term) VALUES('K1','운영체제',2026,'3');"
        ))
        .unwrap();
    store.cybercampus_replace_tasks("K1", &[task("1")]).unwrap();
}

#[test]
fn a_course_keeps_its_meeting_and_each_sync_replaces_it() {
    let (_directory, store) = temp_store();
    assert_eq!(SCHEMA_VERSION, 60);
    let monday_wednesday = meeting(&[1, 3], "10:30", "11:45");
    store
        .cybercampus_set_courses(
            2026,
            "3",
            &[
                course("K1", "운영체제", Some(monday_wednesday.clone())),
                course("K2", "글쓰기", None),
            ],
        )
        .unwrap();
    assert_eq!(
        meetings(&store),
        [
            ("K1".into(), Some(monday_wednesday.clone())),
            ("K2".into(), None)
        ]
    );
    assert_eq!(
        text(
            &store.connection,
            "SELECT weekdays FROM cybercampus_courses WHERE course_key='K1'"
        ),
        "13",
        "ascending ISO digits"
    );
    store.cybercampus_replace_tasks("K1", &[task("1")]).unwrap();
    // The next sync states what the cards show now: a time gone is cleared.
    let thursday = meeting(&[4], "09:00", "10:15");
    store
        .cybercampus_set_courses(
            2026,
            "3",
            &[
                course("K1", "운영체제", None),
                course("K2", "글쓰기", Some(thursday.clone())),
            ],
        )
        .unwrap();
    assert_eq!(
        meetings(&store),
        [("K1".into(), None), ("K2".into(), Some(thursday))]
    );
    assert_eq!(
        store.cybercampus_tasks().unwrap().len(),
        1,
        "deadlines stay"
    );
}

#[test]
fn a_meeting_out_of_form_refuses_the_whole_list_and_the_schema_refuses_half_of_one() {
    let (_directory, store) = temp_store();
    let kept = meeting(&[2, 4], "13:30", "14:45");
    store
        .cybercampus_set_courses(2026, "3", &[course("K1", "운영체제", Some(kept.clone()))])
        .unwrap();
    for bad in [
        meeting(&[], "10:30", "11:45"),
        meeting(&[0], "10:30", "11:45"),
        meeting(&[8], "10:30", "11:45"),
        meeting(&[3, 1], "10:30", "11:45"),
        meeting(&[1, 1], "10:30", "11:45"),
        meeting(&[1], "9:00", "10:15"),
        meeting(&[1], "24:00", "24:30"),
        meeting(&[1], "10:60", "11:00"),
        meeting(&[1], "10:3a", "11:00"),
        meeting(&[1], "11:45", "10:30"),
        meeting(&[1], "10:30", "10:30"),
        meeting(&[1], "１0:30", "11:45"),
    ] {
        assert!(
            store
                .cybercampus_set_courses(
                    2026,
                    "3",
                    &[
                        course("K1", "운영체제", None),
                        course("K2", "글쓰기", Some(bad.clone()))
                    ],
                )
                .is_err(),
            "{bad:?}"
        );
        assert_eq!(meetings(&store), [("K1".into(), Some(kept.clone()))]);
    }
    store
        .connection
        .execute("INSERT INTO cybercampus_courses(course_key,name,year,term) VALUES('K2','글쓰기',2026,'3')", [])
        .unwrap();
    for sql in [
        "UPDATE cybercampus_courses SET weekdays='13' WHERE course_key='K2'",
        "UPDATE cybercampus_courses SET weekdays=NULL WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET start_local=NULL WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET end_local=NULL WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET weekdays='' WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET weekdays='08' WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET weekdays='12345671' WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET start_local='9:00' WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET start_local='24:00',end_local='24:30' WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET end_local='13:00' WHERE course_key='K1'",
        "UPDATE cybercampus_courses SET end_local='13:30' WHERE course_key='K1'",
    ] {
        assert!(store.connection.execute(sql, []).is_err(), "{sql}");
    }
    store
        .connection
        .execute_batch(
            "UPDATE cybercampus_courses SET weekdays=NULL,start_local=NULL,end_local=NULL WHERE course_key='K1';",
        )
        .unwrap();
}

#[test]
fn schema_fifty_one_upgrades_with_courses_and_deadlines_kept_and_no_meetings() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty_one(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 51);
        assert!(!columns(&connection).contains(&"weekdays".to_owned()));
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(
        meetings(&store),
        [("K1".into(), None)],
        "until the next sync"
    );
    assert_eq!(store.cybercampus_tasks().unwrap().len(), 1);
    let friday = meeting(&[5], "15:00", "18:00");
    store
        .cybercampus_set_courses(2026, "3", &[course("K1", "운영체제", Some(friday.clone()))])
        .unwrap();
    assert_eq!(meetings(&store), [("K1".into(), Some(friday))]);
    assert_eq!(store.cybercampus_tasks().unwrap().len(), 1);
}

#[test]
fn a_failed_fifty_two_keeps_schema_fifty_one() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty_one(&path);
    // A column in the way of 052's last statement.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE cybercampus_courses ADD COLUMN end_local TEXT;
             UPDATE cybercampus_courses SET end_local='keep';",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 51);
        assert_eq!(
            columns(&connection),
            [
                "course_key",
                "name",
                "year",
                "term",
                "synced_at",
                "end_local"
            ],
            "the columns 052 added before failing rolled back"
        );
        assert_eq!(
            connection
                .query_row("SELECT end_local FROM cybercampus_courses", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("ALTER TABLE cybercampus_courses DROP COLUMN end_local;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(meetings(&store), [("K1".into(), None)]);
    assert_eq!(store.cybercampus_tasks().unwrap().len(), 1);
}

#[test]
fn a_schema_after_fifty_two_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    store
        .cybercampus_set_courses(
            2026,
            "3",
            &[course(
                "K1",
                "운영체제",
                Some(meeting(&[1, 3], "10:30", "11:45")),
            )],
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
        text(&connection, "SELECT weekdays FROM cybercampus_courses"),
        "13"
    );
}

#[test]
fn a_backup_carries_the_meetings() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let store = Store::open(&path).unwrap();
    let tuesday_thursday = meeting(&[2, 4], "09:00", "10:15");
    store
        .cybercampus_set_courses(
            2026,
            "3",
            &[
                course("K1", "운영체제", Some(tuesday_thursday.clone())),
                course("K2", "글쓰기", None),
            ],
        )
        .unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);
    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(
        meetings(&restored),
        [("K1".into(), Some(tuesday_thursday)), ("K2".into(), None)]
    );
}
