//! Schema 44 (PHASE2-PLAN §2.7): a populated schema-42 profile's calendar
//! todos become planner tasks in one transaction on the way up (after the
//! planner's tables and 043), and a failure of 044 leaves 43.
use super::*;
use crate::extensions;
use crate::storage::{
    MIGRATIONS, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_ASSISTANT, UNDO_BLOCK_REMINDERS, UNDO_CAFETERIA,
    UNDO_CAMPUS, UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_NOTICE_REQUIREMENTS,
    UNDO_OVERLOAD_ALERTS, UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_REPLAN_ALERTS, UNDO_SEMESTER,
    UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS, UNDO_STUDIUM_FOCUS, UNDO_TODO_TASKS,
};
use ohmydate_domain::ProjectKind;

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn has_table(connection: &Connection, name: &str) -> bool {
    number(
        connection,
        &format!("SELECT count(*) FROM sqlite_schema WHERE name='{name}'"),
    ) == 1
}
fn open(path: &std::path::Path) -> Result<Store, String> {
    Store::open_with_ports(path, PlannerPorts::pinned("Asia/Seoul").0)
}
fn tasks_of(store: &Store) -> Vec<Task> {
    store
        .planner_read(|unit| tasks::list_open(unit, None))
        .unwrap()
}
fn all_tasks(store: &Store) -> Vec<Task> {
    let ids: Vec<String> = store
        .connection
        .prepare("SELECT id FROM task ORDER BY created_at,id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    ids.iter()
        .map(|id| {
            store
                .planner_read(|unit| {
                    Ok(ohmydate_store::tasks::get(
                        unit.connection,
                        &Id::parse(id).unwrap(),
                    )?)
                })
                .unwrap()
                .unwrap()
        })
        .collect()
}

/// What Rhythm 42 left, before the planner existed: two notices, the second
/// in 휴지통, a todo of each kind, a sent reminder latch and a click token.
fn populated_forty_two(path: &std::path::Path) {
    let connection = Connection::open(path).unwrap();
    for migration in &MIGRATIONS[..42] {
        connection.execute_batch(migration).unwrap();
    }
    assert!(!has_table(&connection, "task"));
    connection
        .execute_batch(
            "UPDATE extension_preferences SET enabled=1 WHERE extension_id IN ('calendar','proactive');
             INSERT OR IGNORE INTO sources(id,name,organization,description,url,family,supported,subscribed)
               VALUES('sogang-academic','학사','서강대학교','','https://www.sogang.ac.kr/','sogang',1,1);
             INSERT INTO documents(id,source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical)
               VALUES(1,'sogang-academic','100','https://www.sogang.ac.kr/100','장학 공지','2026-11-01','','','h1',0),
                     (2,'sogang-academic','200','https://www.sogang.ac.kr/200','휴지통 공지','2026-11-02','','','h2',0);
             INSERT INTO trashed_documents(document_id) VALUES(2);
             INSERT INTO calendar_todos(id,title,day,time,memo,done,created_at,updated_at,document_id,reminder_minutes,reminder_sent) VALUES
               (7,'보고서 제출','2026-11-20','09:30','3층 사무실',0,'2026-11-01T00:00:00.000Z','2026-11-02T00:00:00.000Z',NULL,30,1),
               (3,'장학금 서류','2026-11-21',NULL,'',0,'2026-11-01T00:00:01.000Z','2026-11-01T00:00:01.000Z',1,1440,0),
               (5,'끝낸 일','2026-11-19',NULL,'',1,'2026-11-01T00:00:02.000Z','2026-11-01T00:00:02.000Z',NULL,NULL,0),
               (4,'버린 공지 일','2026-11-22','23:59','',0,'2026-11-01T00:00:03.000Z','2026-11-01T00:00:03.000Z',2,NULL,0),
               (9,'예전 알림','2026-11-23',NULL,'',0,'2026-11-01T00:00:04.000Z','2026-11-01T00:00:04.000Z',NULL,60,1);
             INSERT INTO calendar_reminder_tokens(token_hash,todo_id,expires_at,created_at)
               VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',7,'2999-01-01T00:00:00.000Z','2026-11-01T00:00:00.000Z');",
        )
        .unwrap();
}

#[test]
fn a_populated_profile_moves_its_todos_into_inbox_tasks() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    populated_forty_two(&path);
    let store = open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(!has_table(&store.connection, "calendar_todos"));
    assert!(has_table(&store.connection, "task_reminder_state"));
    assert_eq!(
        number(
            &store.connection,
            "SELECT count(*) FROM sqlite_schema WHERE name='calendar_todos_document_deleted'"
        ),
        0
    );
    assert_eq!(
        number(
            &store.connection,
            "SELECT count(*) FROM calendar_reminder_tokens"
        ),
        0
    );

    let moved = all_tasks(&store);
    let inbox = store.planner_read(projects::inbox).unwrap();
    assert_eq!(inbox.kind, ProjectKind::Inbox);
    // Creation order, each with a new UUIDv7 that sorts the same way.
    assert_eq!(
        moved
            .iter()
            .map(|task| task.title.as_str())
            .collect::<Vec<_>>(),
        [
            "보고서 제출",
            "장학금 서류",
            "끝낸 일",
            "버린 공지 일",
            "예전 알림"
        ]
    );
    let mut ids: Vec<&str> = moved.iter().map(|task| task.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        moved
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>()
    );
    for task in &moved {
        assert_eq!(task.project_id, inbox.id);
        assert_eq!(task.version, Version::INITIAL);
        assert_eq!(task.deleted_at, None);
        assert!(task.depends_on.is_empty());
    }
    let [timed, untimed, done, trashed, old_reminder] = moved.as_slice() else {
        panic!("five tasks");
    };
    let instant = |text: &str| Instant::parse_rfc3339(text).unwrap();
    // 09:30 in Seoul; the memo is the description and the times are kept.
    assert_eq!(timed.due_at, Some(instant("2026-11-20T00:30:00Z")));
    assert!(!timed.due_all_day);
    assert_eq!(timed.description.as_deref(), Some("3층 사무실"));
    assert_eq!(timed.reminder_minutes.map(ReminderMinutes::get), Some(30));
    assert_eq!(timed.status, TaskStatus::Todo);
    assert_eq!(timed.origin, None);
    assert_eq!(timed.created_at, instant("2026-11-01T00:00:00Z"));
    assert_eq!(timed.updated_at, instant("2026-11-02T00:00:00Z"));
    // A day without a time is due all day: the start of the next day.
    assert_eq!(untimed.due_at, Some(instant("2026-11-21T15:00:00Z")));
    assert!(untimed.due_all_day);
    assert_eq!(untimed.description, None);
    assert_eq!(
        untimed.reminder_minutes.map(ReminderMinutes::get),
        Some(1440)
    );
    assert_eq!(
        untimed.origin,
        Some(TaskOrigin {
            kind: TaskOriginKind::Notice,
            reference: vec!["sogang-academic".into(), "100".into()],
        })
    );
    assert_eq!(done.status, TaskStatus::Done);
    // A notice in 휴지통 keeps its link by natural key.
    assert_eq!(
        trashed
            .origin
            .as_ref()
            .map(|origin| origin.reference.clone()),
        Some(vec!["sogang-academic".into(), "200".into()])
    );
    // 60 minutes before 09:00 of a whole day is not a whole-day choice: the
    // reminder becomes the same morning.
    assert!(old_reminder.due_all_day);
    assert_eq!(
        old_reminder.reminder_minutes.map(ReminderMinutes::get),
        Some(0)
    );

    // The calendar reads them as before, ids now the tasks'.
    let todos = store.calendar_todos("2026-11-19", "2026-11-23").unwrap();
    assert_eq!(
        todos
            .iter()
            .map(|todo| (
                todo.title.as_str(),
                todo.day.as_str(),
                todo.time.as_deref(),
                todo.done,
                todo.document_id,
                todo.reminder_minutes
            ))
            .collect::<Vec<_>>(),
        [
            ("끝낸 일", "2026-11-19", None, true, None, None),
            (
                "보고서 제출",
                "2026-11-20",
                Some("09:30"),
                false,
                None,
                Some(30)
            ),
            (
                "장학금 서류",
                "2026-11-21",
                None,
                false,
                Some(1),
                Some(1440)
            ),
            (
                "버린 공지 일",
                "2026-11-22",
                Some("23:59"),
                false,
                None,
                None
            ),
            ("예전 알림", "2026-11-23", None, false, None, Some(0)),
        ]
    );
    assert_eq!(todos[1].id, timed.id.as_str());
    assert_eq!(todos[1].memo, "3층 사무실");
    // Restoring the trashed notice shows its link again.
    store.restore_documents(&[2]).unwrap();
    assert_eq!(
        store.calendar_todos("2026-11-22", "2026-11-22").unwrap()[0].document_id,
        Some(2)
    );

    // Sent latches follow the task they became; the others stay unsent.
    assert_eq!(
        number(
            &store.connection,
            "SELECT count(*) FROM task_reminder_state"
        ),
        2
    );
    let mut settings = store.proactive_settings().unwrap();
    settings.notifications_enabled = true;
    settings.quiet_hours.enabled = false;
    store.proactive_save_settings(&settings).unwrap();
    let seoul = |day: &str, time: &str| {
        OwnerZone::named("Asia/Seoul")
            .unwrap()
            .instant_of(
                CalendarDate::parse(day).unwrap(),
                LocalTime::parse(time).unwrap(),
            )
            .unwrap()
    };
    // 보고서 제출 was sent before the move; 장학금 서류 was not.
    assert_eq!(
        store
            .calendar_due_reminders(seoul("2026-11-20", "09:10"))
            .unwrap()
            .into_iter()
            .map(|reminder| reminder.title)
            .collect::<Vec<_>>(),
        ["장학금 서류"]
    );
    assert!(store
        .calendar_due_reminders(seoul("2026-11-23", "09:30"))
        .unwrap()
        .is_empty());
    // Moving a latched todo rearms its reminder.
    store
        .calendar_update_todo(
            timed.id.as_str(),
            &TodoInput {
                title: "보고서 제출".into(),
                day: "2026-11-20".into(),
                time: Some("10:00".into()),
                reminder_minutes: Some(30),
                ..TodoInput::default()
            },
        )
        .unwrap();
    assert_eq!(
        store
            .calendar_due_reminders(seoul("2026-11-20", "09:40"))
            .unwrap()
            .into_iter()
            .map(|reminder| reminder.title)
            .collect::<Vec<_>>(),
        ["보고서 제출", "장학금 서류"]
    );
    drop(store);

    // Reopening moves nothing twice.
    let store = open(&path).unwrap();
    assert_eq!(all_tasks(&store).len(), 5);
    assert_eq!(tasks_of(&store).len(), 4);
}

#[test]
fn a_profile_from_before_the_planner_moves_its_todos_on_the_way_up() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    {
        let connection = Connection::open(&path).unwrap();
        for migration in &MIGRATIONS[..42] {
            connection.execute_batch(migration).unwrap();
        }
        connection
            .execute_batch(
                "INSERT INTO calendar_todos(title,day,time,memo,reminder_minutes,reminder_sent)
                 VALUES('보고서','2026-11-20','09:30','',10,1),('  ','2026-13-40','25:00',char(0)||'메모',NULL,0);",
            )
            .unwrap();
    }
    let store = open(&path).unwrap();
    let moved = all_tasks(&store);
    assert_eq!(moved.len(), 2);
    assert_eq!(
        moved[0].due_at,
        Some(Instant::parse_rfc3339("2026-11-20T00:30:00Z").unwrap())
    );
    // Rows the app never wrote still move: a blank title gets a placeholder,
    // NUL is dropped and a day that is not one leaves the task without a due.
    assert_eq!(
        (
            moved[1].title.as_str(),
            moved[1].description.as_deref(),
            moved[1].due_at,
            moved[1].due_all_day
        ),
        (UNTITLED, Some("메모"), None, false)
    );
    assert_eq!(
        number(
            &store.connection,
            "SELECT count(*) FROM task_reminder_state"
        ),
        1
    );
    assert_eq!(
        store.calendar_todos("2026-11-20", "2026-11-20").unwrap()[0]
            .time
            .as_deref(),
        Some("09:30")
    );
}

#[test]
fn a_failed_forty_four_keeps_schema_forty_three_and_the_next_open_moves_once() {
    // 043 and the planner's own steps commit before 044 fails.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    populated_forty_two(&path);
    {
        // The planner's tables, as the open would create them before 043, so
        // the fifth task can be refused while 044 copies.
        let mut connection = Connection::open(&path).unwrap();
        ohmydate_store::apply_migrations(&mut connection).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_task BEFORE INSERT ON task
                 WHEN NEW.title='예전 알림' BEGIN SELECT RAISE(ABORT,'refused'); END;",
            )
            .unwrap();
    }
    assert!(open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 43);
        assert_eq!(number(&connection, "SELECT count(*) FROM task"), 0);
        assert_eq!(
            number(&connection, "SELECT count(*) FROM calendar_todos"),
            5
        );
        assert!(!has_table(&connection, "task_reminder_state"));
        assert_eq!(
            number(&connection, "SELECT count(*) FROM calendar_reminder_tokens"),
            1
        );
        connection
            .execute_batch("DROP TRIGGER refuse_task;")
            .unwrap();
    }
    let store = open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(all_tasks(&store).len(), 5);
    assert_eq!(
        number(
            &store.connection,
            "SELECT count(*) FROM task_reminder_state"
        ),
        2
    );
}

#[test]
fn rolling_back_below_forty_four_keeps_the_tasks_and_moves_new_rows_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    {
        let store = open(&path).unwrap();
        store.set_enabled(extensions::CALENDAR, true).unwrap();
        store
            .calendar_create_todo(&TodoInput {
                title: "새 할 일".into(),
                day: "2026-11-20".into(),
                ..TodoInput::default()
            })
            .unwrap();
        store
            .connection
            .execute_batch(&format!(
                "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}
                 INSERT INTO calendar_todos(title,day) VALUES('옛 할 일','2026-11-20');
                 PRAGMA user_version=43;"
            ))
            .unwrap();
    }
    let store = open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(
        store
            .calendar_todos("2026-11-20", "2026-11-20")
            .unwrap()
            .into_iter()
            .map(|todo| todo.title)
            .collect::<Vec<_>>(),
        ["새 할 일", "옛 할 일"]
    );
}

#[test]
fn planner_tasks_with_a_due_show_on_the_calendar_and_others_do_not() {
    let (_directory, store, clock) = crate::storage::planner::temp_planner_store();
    store.set_enabled(extensions::CALENDAR, true).unwrap();
    let create = |title: &str, due_at: Option<&str>, due_date: Option<&str>| {
        clock.advance_ms(1);
        store
            .planner_write(|unit| {
                tasks::create(
                    unit,
                    &TaskCreate {
                        title: title.into(),
                        due_at: due_at.map(Into::into),
                        due_date: due_date.map(Into::into),
                        ..TaskCreate::default()
                    },
                )
            })
            .unwrap()
    };
    create("마감 없음", None, None);
    let timed = create("발표", Some("2026-11-20T23:50:00+09:00"), None);
    create("종일", None, Some("2026-11-20"));
    let todos = store.calendar_todos("2026-11-20", "2026-11-20").unwrap();
    assert_eq!(
        todos
            .iter()
            .map(|todo| (todo.title.as_str(), todo.time.as_deref()))
            .collect::<Vec<_>>(),
        [("종일", None), ("발표", Some("23:50"))]
    );
    assert_eq!(store.calendar_open_todos().unwrap().len(), 2);
    // Calendar edits keep what the planner added.
    let prioritized = store
        .planner_write(|unit| {
            tasks::update(
                unit,
                &timed.id,
                &TaskPatch {
                    priority: Some(TaskPriority::new(1).unwrap()),
                    ..TaskPatch::default()
                },
                timed.version,
            )
        })
        .unwrap();
    let done = store
        .calendar_set_todo_done(prioritized.id.as_str(), true)
        .unwrap();
    assert!(done.done);
    let reopened = store
        .calendar_set_todo_done(prioritized.id.as_str(), false)
        .unwrap();
    assert!(!reopened.done);
    let stored = store
        .planner_read(|unit| tasks::get(unit, &timed.id))
        .unwrap()
        .unwrap();
    assert_eq!(
        (stored.priority.get(), stored.status),
        (1, TaskStatus::Todo)
    );
    assert_eq!(stored.version.get(), 4);
}
