//! Schema 51: the 생활 정보 extension starts off with its switches' defaults,
//! the switches save together and survive a restart, a profile at 50
//! upgrades with the extension off and everything else kept, a failed 051
//! leaves 50 as it was, a newer schema is refused untouched, a backup carries
//! the switches and the rows read, and the rows and posts are selected by
//! range.
use rusqlite::Connection;
use std::path::Path;

use super::{CampusSettings, NewEvent};
use crate::archive::model::{ArticleInput, SourceDefinition};
use crate::extensions::{CAMPUS, NOTICES, PLANNER};
use crate::storage::{
    temp_store, Store, NEWER_SCHEMA, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_CAFETERIA, UNDO_CAMPUS,
    UNDO_COURSE_TIMES, UNDO_DEVICE_SYNC, UNDO_OVERLOAD_ALERTS, UNDO_PROVIDER,
    UNDO_REASONING_EFFORT, UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS,
};

const DEFAULTS: CampusSettings = CampusSettings {
    academic_calendar: true,
    dorm_menu: false,
    cafeteria_menu: false,
    cafeteria_daily: false,
};
const CHANGED: CampusSettings = CampusSettings {
    academic_calendar: false,
    dorm_menu: true,
    cafeteria_menu: true,
    cafeteria_daily: true,
};

fn number(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}
fn campus_rows(connection: &Connection) -> i64 {
    number(
        connection,
        "SELECT COUNT(*) FROM extension_preferences WHERE extension_id='campus'",
    )
}
fn event(start: &str, end: &str, title: &'static str) -> NewEvent<'static> {
    NewEvent {
        start_day: start.into(),
        end_day: end.into(),
        title,
    }
}
/// A profile with the planner and the notice feed on and the AI 도우미's
/// 공지 요건 switch off.
fn profile(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.set_enabled(PLANNER, true).unwrap();
    store.set_enabled(NOTICES, true).unwrap();
    store.assistant_save_notice_requirements(false).unwrap();
    store
}
fn schema_fifty(path: &Path) {
    let store = profile(path);
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}PRAGMA user_version=50;"
        ))
        .unwrap();
}
fn kept(store: &Store) {
    assert!(store.enabled(PLANNER).unwrap());
    assert!(store.enabled(NOTICES).unwrap());
    assert!(!store.assistant_notice_requirements().unwrap());
}

#[test]
fn the_extension_starts_off_and_its_switches_save_together() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    assert!(!store.enabled(CAMPUS).unwrap(), "off until turned on");
    assert_eq!(store.campus_settings().unwrap(), DEFAULTS);
    assert_eq!(store.campus_calendar_years().unwrap(), []);
    assert_eq!(store.campus_calendar_state().unwrap(), (vec![], None));
    store.campus_save_settings(&CHANGED).unwrap();
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.campus_settings().unwrap(),
        CHANGED,
        "survives a restart"
    );
    for sql in [
        "INSERT INTO campus_settings(id) VALUES(2)",
        "UPDATE campus_settings SET dorm_menu=2 WHERE id=1",
        "INSERT INTO campus_calendar_state(id) VALUES(2)",
        "UPDATE campus_calendar_state SET result='maybe' WHERE id=1",
        "INSERT INTO campus_calendar_years(year,fetched_at,skipped) VALUES(1999,'x',0)",
        "INSERT INTO campus_calendar_years(year,fetched_at,skipped) VALUES(2031,'x',-1)",
    ] {
        assert!(reopened.connection.execute(sql, []).is_err(), "{sql}");
    }
    reopened
        .campus_save_calendar(
            2031,
            &[event("2031-03-04", "2031-03-04", "개강")],
            0,
            &[2031],
        )
        .unwrap();
    for sql in [
        "INSERT INTO campus_events(year,position,start_day,end_day,title) VALUES(2031,1,'2031-3-4','2031-03-04','x')",
        "INSERT INTO campus_events(year,position,start_day,end_day,title) VALUES(2031,1,'2031-03-05','2031-03-04','x')",
        "INSERT INTO campus_events(year,position,start_day,end_day,title) VALUES(2031,1,'2031-03-04','2031-03-04','')",
        "INSERT INTO campus_events(year,position,start_day,end_day,title) VALUES(2031,0,'2031-03-04','2031-03-04','x')",
        "INSERT INTO campus_events(year,position,start_day,end_day,title) VALUES(2032,1,'2031-03-04','2031-03-04','x')",
    ] {
        assert!(reopened.connection.execute(sql, []).is_err(), "{sql}");
    }
}

#[test]
fn schema_fifty_upgrades_with_the_extension_off_and_its_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty(&path);
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 50);
        assert_eq!(campus_rows(&connection), 0);
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(
        !store.enabled(CAMPUS).unwrap(),
        "a new extension starts off"
    );
    assert_eq!(store.campus_settings().unwrap(), DEFAULTS);
    assert_eq!(store.campus_calendar_state().unwrap(), (vec![], None));
    kept(&store);
}

#[test]
fn a_failed_fifty_one_keeps_schema_fifty() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    schema_fifty(&path);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE campus_calendar_state(sentinel TEXT);
             INSERT INTO campus_calendar_state VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    {
        let connection = Connection::open(&path).unwrap();
        assert_eq!(number(&connection, "PRAGMA user_version"), 50);
        assert_eq!(campus_rows(&connection), 0, "the extension row rolled back");
        for table in ["campus_settings", "campus_calendar_years", "campus_events"] {
            assert_eq!(
                number(
                    &connection,
                    &format!("SELECT COUNT(*) FROM sqlite_master WHERE name='{table}'")
                ),
                0,
                "{table}"
            );
        }
        assert_eq!(
            connection
                .query_row("SELECT sentinel FROM campus_calendar_state", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
            "keep"
        );
        connection
            .execute_batch("DROP TABLE campus_calendar_state;")
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(store.campus_settings().unwrap(), DEFAULTS);
    kept(&store);
}

#[test]
fn a_schema_after_fifty_one_is_refused_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = profile(&path);
    store.campus_save_settings(&CHANGED).unwrap();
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
            "SELECT dorm_menu FROM campus_settings WHERE id=1"
        ),
        1
    );
}

#[test]
fn a_backup_carries_the_switches_and_the_rows_read() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let store = Store::open(&path).unwrap();
    store.set_enabled(CAMPUS, true).unwrap();
    store.campus_save_settings(&CHANGED).unwrap();
    store
        .campus_save_calendar(
            2031,
            &[event("2031-03-04", "2031-03-10", "수강과목 확인 및 변경")],
            2,
            &[2032, 2031],
        )
        .unwrap();
    store.backup_to(&backup).unwrap();
    drop(store);
    let restored = Store::open(&backup).unwrap();
    assert_eq!(restored.info().unwrap().schema_version, SCHEMA_VERSION);
    assert!(restored.enabled(CAMPUS).unwrap());
    assert_eq!(restored.campus_settings().unwrap(), CHANGED);
    let years = restored.campus_calendar_years().unwrap();
    assert_eq!(
        (years[0].year, years[0].events, years[0].skipped),
        (2031, 1, 2)
    );
    assert_eq!(restored.campus_calendar_state().unwrap().0, [2032, 2031]);
    assert_eq!(
        restored.campus_events("2031-03-01", "2031-03-31").unwrap()[0].title,
        "수강과목 확인 및 변경"
    );
}

#[test]
fn a_read_replaces_only_its_year_and_a_failure_keeps_every_row() {
    let (_directory, store) = temp_store();
    store
        .campus_save_calendar(
            2031,
            &[
                event("2031-03-04", "2031-03-04", "개강"),
                event("2031-12-30", "2032-01-02", "학기말성적 확인"),
            ],
            1,
            &[2032, 2031, 2030],
        )
        .unwrap();
    store
        .campus_save_calendar(
            2032,
            &[event("2032-03-02", "2032-03-02", "개강")],
            0,
            &[2032, 2031],
        )
        .unwrap();
    assert_eq!(store.campus_calendar_tab(2032).unwrap(), Some(0));
    assert_eq!(store.campus_calendar_tab(2031).unwrap(), Some(1));
    assert_eq!(
        store.campus_calendar_tab(2030).unwrap(),
        None,
        "the last read no longer offered it"
    );
    // Reading 2031 again replaces its rows, in the new page's order.
    store
        .campus_save_calendar(
            2031,
            &[event("2031-03-05", "2031-03-05", "개강")],
            0,
            &[2032, 2031],
        )
        .unwrap();
    let titles = |from: &str, to: &str| -> Vec<(i32, String)> {
        store
            .campus_events(from, to)
            .unwrap()
            .into_iter()
            .map(|event| (event.year, format!("{} {}", event.start_day, event.title)))
            .collect()
    };
    assert_eq!(
        titles("2031-03-01", "2032-03-31"),
        [
            (2031, "2031-03-05 개강".to_string()),
            (2032, "2032-03-02 개강".to_string())
        ]
    );
    store
        .campus_calendar_failed(
            2033,
            "학교 홈페이지에 2033학년도 학사 일정이 없습니다.",
            Some(&[2032]),
        )
        .unwrap();
    let (offered, last) = store.campus_calendar_state().unwrap();
    assert_eq!(offered, [2032]);
    let last = last.unwrap();
    assert_eq!((last.year, last.result.as_str()), (2033, "failed"));
    assert_eq!(
        last.error.as_deref(),
        Some("학교 홈페이지에 2033학년도 학사 일정이 없습니다.")
    );
    // A failure that learned nothing keeps the remembered years.
    store
        .campus_calendar_failed(2031, "학교 서버 응답 시간이 초과되었습니다.", None)
        .unwrap();
    assert_eq!(store.campus_calendar_state().unwrap().0, [2032]);
    assert_eq!(
        titles("2031-03-01", "2032-03-31").len(),
        2,
        "every row stays"
    );
    let years: Vec<_> = store
        .campus_calendar_years()
        .unwrap()
        .into_iter()
        .map(|year| (year.year, year.events))
        .collect();
    assert_eq!(years, [(2032, 1), (2031, 1)]);
}

#[test]
fn events_overlapping_a_bounded_range_are_selected() {
    let (_directory, store) = temp_store();
    store
        .campus_save_calendar(
            2031,
            &[
                event("2031-06-30", "2031-07-03", "학기말성적 확인"),
                event("2031-07-14", "2031-07-14", "계절수업 종강"),
                event("2031-12-30", "2032-01-02", "학기말성적 확인"),
            ],
            0,
            &[2031],
        )
        .unwrap();
    let starts = |from: &str, to: &str| -> Vec<String> {
        store
            .campus_events(from, to)
            .unwrap()
            .into_iter()
            .map(|event| event.start_day)
            .collect()
    };
    // A span shows on every day it covers.
    assert_eq!(
        starts("2031-07-01", "2031-07-31"),
        ["2031-06-30", "2031-07-14"]
    );
    assert_eq!(starts("2031-07-03", "2031-07-03"), ["2031-06-30"]);
    assert_eq!(starts("2031-07-04", "2031-07-13"), Vec::<String>::new());
    assert_eq!(starts("2032-01-01", "2032-01-31"), ["2031-12-30"]);
    assert_eq!(starts("2031-03-01", "2032-04-04").len(), 3, "400 days");
    for (from, to) in [
        ("2031-03-01", "2032-04-05"),
        ("2031-07-02", "2031-07-01"),
        ("2031-7-1", "2031-07-31"),
        ("2031-07-01", "2031-07-32"),
        ("", "2031-07-31"),
    ] {
        assert_eq!(
            store.campus_events(from, to).unwrap_err(),
            "달력 범위를 확인해 주세요.",
            "{from} {to}"
        );
    }
}

fn definition(id: &str) -> SourceDefinition {
    SourceDefinition {
        id: id.into(),
        name: "주간 메뉴".into(),
        organization: "서강대학교 · 벨라르미노 학사".into(),
        description: "공개 공지".into(),
        url: "https://new-cms.sogang.ac.kr/sgdormitory/3951/subview.do".into(),
        family: "k2web".into(),
        supported: true,
        group: None,
    }
}
fn post(external_id: &str, title: &str, published_at: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: format!(
            "https://new-cms.sogang.ac.kr/bbs/sgdormitory/1648/{external_id}/artclView.do"
        ),
        title: title.into(),
        author: None,
        category: Some("주간 메뉴".into()),
        published_at: published_at.into(),
        modified_at: None,
        original: "{}".into(),
        unsupported_body: false,
        body_html: "<p>식단</p>".into(),
        body_text: "식단".into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

#[test]
fn menu_posts_come_from_the_dorm_board_outside_trash_and_still_in_the_feed() {
    let (_directory, store) = temp_store();
    store
        .catalog(&[definition("dorm-menu"), definition("dorm-general")])
        .unwrap();
    // Not subscribed: the 기숙사 식단 switch picks the board, not the reader.
    let id = |source: &str, external: &str, title: &str, published: &str| {
        store
            .upsert_article(source, &post(external, title, published), false)
            .unwrap()
            .0
    };
    let week = id("dorm-menu", "1", "11월 9일~11월 15일 식단", "2026-11-02");
    let older = id("dorm-menu", "2", "11월 2일 ~ 11월 8일 식단", "2026-10-27");
    let trashed = id("dorm-menu", "3", "11월 16일~11월 22일 식단", "2026-11-09");
    let removed = id("dorm-menu", "4", "11월 23일~11월 29일 식단", "2026-11-16");
    id("dorm-general", "5", "11월 9일~11월 15일 식단", "2026-11-02");
    let early = id("dorm-menu", "6", "8월 3일~8월 9일 식단", "2026-07-30");
    store.trash_documents(&[trashed]).unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET removed_at='2026-11-20T00:00:00.000Z' WHERE id=?1",
            [removed],
        )
        .unwrap();
    let ids = |from: &str, to: &str| -> Vec<i64> {
        store
            .campus_dorm_menu_posts(from, to)
            .unwrap()
            .into_iter()
            .map(|(id, ..)| id)
            .collect()
    };
    assert_eq!(ids("2026-10-01", "2026-11-30"), [week, older]);
    assert_eq!(ids("2026-11-02", "2026-11-02"), [week]);
    assert_eq!(ids("2026-07-01", "2026-12-31"), [week, older, early]);
}
